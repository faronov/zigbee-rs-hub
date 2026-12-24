//! `zigbee-rs-hub`: the zigbee-rs hub on Linux (`docs/linux.md`).
//!
//! The same application as the ESP hubs (`hub-app`: device engine,
//! registry, automations, catalog, backups, Zigbee device OTA; the web UI
//! and the WebSocket JSON API of `hub-web`; the MQTT bridge of `hub-mqtt`;
//! the Matter bridge of `hub-matter`, [`matter`])
//! as a daemon: its radio on a serial port or behind a serial-over-TCP
//! bridge ([`radio`]), its data in a directory ([`data`]), configured by
//! file, environment and command line ([`config`]), logging to stderr and
//! the journal ([`logger`]). SIGTERM and SIGINT stop it after the registry
//! is saved and the NCP session closed; SIGHUP and `hub/reboot` restart it
//! (the configuration is read again). A panic leaves a crash record for the
//! next start ([`crash`]).

// rs-matter's data model types (the Matter bridge) nest deeply.
#![recursion_limit = "256"]

mod config;
mod crash;
mod data;
mod discovery;
mod hooks;
mod logger;
#[cfg(feature = "matter")]
mod matter;
mod platform;
mod radio;
mod selfupdate;
mod space;
mod updates;

use std::ffi::OsString;
use std::net::TcpListener;
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hub_app::catalog::data::{DataFlash, MemData};
use hub_app::{App, AppConfig, CatalogSetup, OtaFlash};
use hub_host::server::{self, ServerOptions};
use hub_store::{FileFlash, JOURNAL_BYTES, SECTOR, Store};

use crate::config::{Config, Early, USAGE};
use crate::data::{DataDir, MqttSettings};
use crate::platform::{Control, Linux};

const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The catalog store (as `hubdata`'s catalog area).
const CATALOG_BYTES: u32 = 1 << 20;
/// How long a stop waits for the hub's data to be saved: below systemd's
/// 90 s (`DefaultTimeoutStopSec`), after which it kills the daemon.
const SAVE_LIMIT: Duration = Duration::from_secs(60);

/// The thread that waits for the signals (its `pthread_t`; 0 before it
/// runs). It never ends.
static SIGNALS: AtomicUsize = AtomicUsize::new(0);

/// Passes a signal another thread got on to the one that waits for it.
/// Only async-signal-safe calls.
extern "C" fn pass_on(sig: libc::c_int) {
    let t = SIGNALS.load(Ordering::Relaxed);
    if t != 0 {
        // SAFETY: a thread that never ends.
        unsafe { libc::pthread_kill(t as libc::pthread_t, sig) };
    }
}

/// Blocks the signals the daemon handles in every thread (the threads
/// started later inherit the mask); one thread takes them with `sigwait`.
/// Another can still get one: `serialport` waits with a `ppoll` that
/// unblocks every signal, and takes one sent to the process when it is
/// faster than the thread woken for it. So they have a handler
/// ([`pass_on`]). As PID 1 in a container, a signal without one would not
/// reach the process at all.
fn block_signals() -> libc::sigset_t {
    // SAFETY: plain signal-set calls on a local set; the handler is
    // async-signal-safe.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for s in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            libc::signal(s, pass_on as *const () as libc::sighandler_t);
            libc::sigaddset(&mut set, s);
        }
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        set
    }
}

/// Starts the thread that takes the signals of `set`; it runs once this
/// returns.
fn wait_signals(set: libc::sigset_t, control: Arc<Control>) {
    let (running, runs) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("signals".into())
        .spawn(move || {
            // SAFETY: always succeeds.
            SIGNALS.store(unsafe { libc::pthread_self() } as usize, Ordering::Relaxed);
            let _ = running.send(());
            loop {
                let mut sig = 0;
                // SAFETY: `set` holds blocked signals; sigwait stores one.
                if unsafe { libc::sigwait(&set, &mut sig) } != 0 {
                    continue;
                }
                if sig == libc::SIGHUP {
                    log::info!("SIGHUP: restarting");
                    control.restart.store(true, Ordering::SeqCst);
                } else {
                    log::info!("signal {sig}: stopping");
                }
                control.stop();
            }
        });
    match spawned {
        Ok(_) => {
            let _ = runs.recv();
        }
        Err(e) => log::error!("signal thread: {e}"),
    }
}

fn read_file(p: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(p) {
        Ok(t) => Ok(Some(t)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", p.display())),
    }
}

/// The API token: configured, or generated once and kept in `token`.
fn token(
    cfg: &Config,
    data: &DataDir,
    rng: &hub_ncp::lifecycle::Rng,
) -> Result<(String, Option<std::path::PathBuf>), String> {
    if let Some(t) = &cfg.token {
        if t.len() < 16 {
            log::warn!(
                "the configured API token is short ({} characters): anyone on the network may guess it",
                t.len()
            );
        }
        crash::secret(t);
        return Ok((t.clone(), None));
    }
    let file = data.file("token");
    if let Some(t) = data
        .read("token")
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
    {
        log::info!("API token from {}", file.display());
        crash::secret(&t);
        return Ok((t, Some(file)));
    }
    let mut b = [0u8; 12];
    rng(&mut b);
    let t: String = b.iter().map(|x| format!("{x:02x}")).collect();
    data.write("token", t.as_bytes(), 0o600)
        .map_err(|e| format!("{}: {e}", file.display()))?;
    crash::secret(&t);
    // Only on stderr: not in `hub/logs` or a crash record.
    logger::console(format_args!(
        "API token generated: {t} (kept in {}; the web UI can rotate it)",
        file.display()
    ));
    log::info!(
        "API token generated (kept in {}; printed on stderr only)",
        file.display()
    );
    Ok((t, Some(file)))
}

/// Stops the app once its data are saved; whether they are within `limit`.
/// On a slow disk that takes a while, and the process's end would cut it
/// off.
fn stop_app(app: &App, limit: Duration) -> bool {
    let start = Instant::now();
    if app.shutdown_within(limit.min(Duration::from_secs(5))) {
        return true;
    }
    log::warn!(
        "the hub's data are still being saved (a slow disk?): waiting up to {} s",
        limit.as_secs()
    );
    let saved = app.shutdown_within(limit.saturating_sub(start.elapsed()));
    if saved {
        log::info!("saved after {} s", start.elapsed().as_secs());
    } else {
        log::error!(
            "the hub's data were not saved within {} s: stopping anyway, the last changes may be lost",
            limit.as_secs()
        );
    }
    saved
}

/// Runs the hub until a signal or `hub/reboot`; whether to restart.
fn run(cfg: &Config, signals: libc::sigset_t) -> Result<bool, String> {
    log::info!(
        "zigbee-rs-hub {VERSION} ({}/{}) starting",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    if let Some(f) = &cfg.file {
        log::info!("configuration: {}", f.display());
    }
    let data = DataDir::open(&cfg.data_dir)
        .map_err(|e| format!("data directory {}: {e}", cfg.data_dir.display()))?;
    // Before the radio: a port in use ends the start here.
    let bind = cfg.bind_addr();
    let listener = TcpListener::bind(&bind).map_err(|e| format!("{bind}: {e}"))?;
    // The add-on: the Supervisor's ingress proxy connects to the port it
    // assigned (`ingress_port: 0` in the add-on, on the host's network),
    // `port` stays the one for the network's clients.
    let addon = discovery::addon_info();
    let ingress = match addon.as_ref().and_then(discovery::ingress_port) {
        Some(p) if p != cfg.port => {
            let a = cfg.bind_addr_on(p);
            Some((
                a.clone(),
                TcpListener::bind(&a).map_err(|e| format!("{a} (ingress): {e}"))?,
            ))
        }
        _ => None,
    };
    let control = Arc::new(Control::default());
    wait_signals(signals, control.clone());
    let rng = radio::urandom();
    let started_at = Instant::now();
    let boot_id = {
        let mut b = [0u8; 4];
        rng(&mut b);
        u32::from_le_bytes(b)
    };
    crash::install(data.path(), boot_id, started_at);
    let (token, token_file) = token(cfg, &data, &rng)?;
    // Removed once the app keeps it (`Platform::crash_stored`).
    let previous_crash = crash::take(data.path());
    if let Some(c) = &previous_crash {
        log::warn!(
            "the previous run crashed: {} (hub/crash)",
            c.panic.as_deref().unwrap_or("a panic")
        );
    }

    let journal = data.file("journal.bin");
    let store = FileFlash::open(&journal, JOURNAL_BYTES / SECTOR, SECTOR)
        .and_then(|f| Store::open(Box::new(f)))
        .map_err(|e| format!("{}: {e}", journal.display()))?;
    log::info!("host store: {} ({:?})", journal.display(), store.stats());

    let started = radio::start(cfg, &data, store, rng.clone())?;
    let zrhp_radio = started.info.kind == hub_coord::BackendKind::Zrhp;
    let info = started.info.clone();
    let status: Arc<dyn Fn() -> serde_json::Value + Send + Sync> = Arc::new(move || info.status());
    let info = started.info.clone();
    let ncp_status: Arc<dyn Fn() -> serde_json::Value + Send + Sync> =
        Arc::new(move || info.ncp_status());

    let space = space::Space::new(cfg.space_reserve);
    let policy = updates::effective(&cfg.updates, data.read(updates::FILE).as_deref());
    log::info!(
        "updates: automatic catalog updates {}, device OTA images {}, radio firmware {}, the hub's own {}",
        if policy.catalog { "on" } else { "off" },
        policy.ota.as_str(),
        policy.ncp.as_str(),
        if cfg.self_update.enabled { "on" } else { "off" }
    );

    let catalog_file = data.file("catalog.bin");
    let flash: Box<dyn DataFlash> = Box::new(
        MemData::file(&catalog_file, CATALOG_BYTES)
            .map_err(|e| format!("{}: {e}", catalog_file.display()))?,
    );
    // The full catalog by default; downloaded by the hub itself (HTTPS
    // with the pinned roots) unless built without `https` (MIPS).
    #[cfg(feature = "https")]
    let fetch = hub_host::https::Https::setup(concat!("zigbee-rs-hub/", env!("CARGO_PKG_VERSION")));
    // The same client downloads NCP releases (`ncp/update/online`).
    #[cfg(feature = "https")]
    let ncp_fetch = Some(hub_app::catalog::FetchSetup {
        fetch: fetch.fetch.clone(),
        stack: fetch.stack,
    });
    #[cfg(not(feature = "https"))]
    let ncp_fetch: Option<hub_app::catalog::FetchSetup> = None;
    // The hub's own update downloads with it too.
    #[cfg(feature = "https")]
    let self_fetch = Some(fetch.fetch.clone());
    #[cfg(not(feature = "https"))]
    let self_fetch = None;
    let catalog = CatalogSetup {
        extra_keys: cfg.catalog_key.into_iter().collect(),
        #[cfg(feature = "https")]
        fetch: Some(fetch),
        automatic: policy.catalog,
        prune: true,
        ..CatalogSetup::new(Arc::new(Mutex::new(flash)))
    };
    let ota_flash = ota_store(cfg, &data, &space, policy.ota)?;
    let exe = selfupdate::exe().map(Path::to_path_buf);
    let owner = exe
        .as_deref()
        .filter(|_| cfg.self_update.enabled)
        .and_then(selfupdate::package_owner);
    let refused = selfupdate::refusal(&cfg.self_update, platform::runtime(), exe.as_deref(), owner);
    if let Some(e) = &exe {
        selfupdate::clean_up(e, &cfg.self_update.stage_dir, Some(e));
    }
    match &refused {
        None => log::info!(
            "self-update: on for {}",
            exe.as_deref()
                .map_or("?".into(), |e| e.display().to_string())
        ),
        Some(why) if cfg.self_update.enabled => log::warn!("self-update: {why}"),
        Some(_) => {}
    }
    let self_update = selfupdate::SelfUpdate::new(
        cfg.self_update.clone(),
        refused.clone(),
        exe,
        space.clone(),
        self_fetch,
        control.clone(),
    );
    let platform = Linux {
        started: started_at,
        rng: rng.clone(),
        control: control.clone(),
        token_file,
        data_dir: data.path().to_path_buf(),
        wifi_channel: cfg.wifi_channel,
        radio: status,
        boot_id,
        crashed: previous_crash.is_some(),
        crash_boot: previous_crash.as_ref().and_then(|c| c.boot_id.clone()),
        crash: Mutex::new(previous_crash),
        space: space.clone(),
        updates: serde_json::json!({
            "catalog": policy.catalog,
            "ota": policy.ota.as_str(),
            "ncp": policy.ncp.as_str(),
            "self_update": cfg.self_update.enabled,
        }),
        firmware: Some(self_update.clone()),
    };
    let app_cfg = AppConfig {
        hub_name: cfg
            .name
            .clone()
            .unwrap_or_else(|| format!("zigbee-rs-hub {VERSION} (Linux)")),
        api_token: token.clone(),
        platform: Some(Arc::new(platform)),
        ota_flash,
        // No device OTA at all: no image is served, not even a streamed one.
        ota_streams: if policy.ota == updates::Ota::Off {
            0
        } else {
            AppConfig::default().ota_streams
        },
        ..Default::default()
    };
    let app = App::start_backend(started.backend, app_cfg, Some(catalog));
    for h in hooks::unsupported() {
        app.add_hook(Box::new(h));
    }
    let self_update_json = serde_json::json!({
        "enabled": cfg.self_update.enabled,
        "allowed": refused.is_none(),
        "why_not": refused,
        "unsigned": cfg.self_update.unsigned,
    });
    app.add_hook(Box::new(selfupdate::Hook(self_update)));
    let disk = {
        let (space, dir) = (space.clone(), data.path().to_path_buf());
        Box::new(move || space.json(&dir))
    };
    app.add_hook(Box::new(updates::Hook {
        file: data.file(updates::FILE),
        configured: cfg.updates,
        running: policy,
        self_update: self_update_json,
        disk,
    }));
    // A ZRHP radio (a zigbee-rs NCP on USB) is updated over its own link
    // (`FW_*`), the release downloaded by the hub itself unless
    // `ncp_updates` is `manual`; the other backends' radios are not updated
    // here.
    match policy.ncp {
        updates::Ncp::Off => app.add_hook(Box::new(hooks::Ncp(ncp_status, hooks::NCP_OFF))),
        _ if !zrhp_radio => app.add_hook(Box::new(hooks::Ncp(ncp_status, hooks::NCP_NOT_ZRHP))),
        ncp => app.add_hook(Box::new(hub_app::ncpfw::Hook::new(
            &app,
            None,
            ncp_fetch.filter(|_| ncp == updates::Ncp::Online),
            Some(ncp_status),
        ))),
    }
    #[cfg(feature = "sim")]
    if let Some(h) = hub_host::simdev::SimHook::new() {
        app.add_hook(Box::new(h));
    }
    let transport: hub_mqtt::TransportFactory =
        Arc::new(|| Box::new(hub_mqtt::tcp::TcpTransport::new()) as Box<dyn hub_mqtt::Transport>);
    let mqtt = hub_mqtt::MqttService::start(
        &app,
        Arc::new(MqttSettings(data.file("mqtt.json"))),
        transport,
        hub_mqtt::ServiceConfig::default(),
    );
    #[cfg(feature = "matter")]
    let matter_on = cfg.matter
        && matter::start(
            &app,
            data.path(),
            matter::Settings {
                port: cfg.matter_port,
                interface: cfg.matter_interface.clone(),
            },
            rng.clone(),
        )
        .map_err(|e| log::error!("matter: {e}"))
        .is_ok();
    #[cfg(not(feature = "matter"))]
    let matter_on = false;
    if !matter_on {
        app.add_hook(Box::new(hooks::Unsupported {
            prefix: "matter/",
            why: if cfg!(feature = "matter") {
                "the Matter bridge is off in the configuration (matter = false)"
            } else {
                "this build has no Matter bridge"
            },
        }));
    }

    let opts = ServerOptions {
        trusted_proxy: cfg.trusted_proxy,
        ..Default::default()
    };
    let serve = |name: &str, listener: TcpListener| {
        let (app, stop, opts) = (app.clone(), control.stop.clone(), opts.clone());
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || server::run(&app, listener, opts, stop, None))
            .map_err(|e| format!("server thread: {e}"))
    };
    let mut servers = vec![serve("http-server", listener)?];
    log::info!("web UI on http://{bind}/, WebSocket API on ws://{bind}/api");
    if let Some((a, l)) = ingress {
        servers.push(serve("http-ingress", l)?);
        log::info!("Home Assistant ingress on {a}");
    }
    if cfg.ha_discovery {
        let app = app.clone();
        let ready = Box::new(move || app.status().coordinator_ieee.is_some());
        discovery::announce(cfg.port, token, ready, addon.as_ref());
    }

    // A serial radio lost for good (unplugged; in a container its device
    // node is stale after a replug): exit, and the service manager starts
    // the daemon again.
    let serial = started.info.serial.clone();
    let lost_limit = match (&serial, cfg.serial_reopen) {
        (None, _) => None,
        (Some(_), false) => Some(Duration::ZERO),
        (Some(_), true) => cfg.exit_on_radio_loss,
    };
    let mut failure = None;
    while !control.stop.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(100));
        if let (Some(limit), Some(link)) = (lost_limit, &serial)
            && let Some(lost) = link.lost_for()
            && lost >= limit
        {
            let why = link.status().last_error.unwrap_or_default();
            let f = format!(
                "radio {}: lost for {} s ({why}); exiting so that the service manager (systemd, Docker, \
                 the Supervisor) starts the hub again",
                link.path(),
                lost.as_secs()
            );
            log::error!("{f}");
            failure = Some(format!("radio {} lost", link.path()));
            control.stop();
        }
    }
    log::info!("stopping");
    for server in servers {
        match server.join() {
            Ok(Err(e)) => log::warn!("server: {e}"),
            Err(_) => log::warn!("server thread panicked"),
            Ok(Ok(())) => {}
        }
    }
    let st = app.status();
    // Before what waits for others: a broker that hangs does not cost data.
    stop_app(&app, SAVE_LIMIT);
    mqtt.stop();
    if let Some(hub) = &started.zrhp {
        hub.shutdown();
        let _ = hub.client().wait_state(Duration::from_secs(2), |s| {
            s == hub_ncp::SessionState::Stopped
        });
    }
    if let Some(t) = &started.info.tcp {
        t.shutdown();
    }
    if let Some(s) = &serial {
        s.stop();
    }
    #[cfg(feature = "sim")]
    if let Some(s) = &started.sim {
        s.stop();
    }
    log::info!(
        "stopped: {} devices, registry writes {} errors {}, APS accepted {} failed {}",
        st.devices,
        st.registry_writes,
        st.registry_errors,
        st.aps.accepted,
        st.aps.failed
    );
    if let Some(f) = failure {
        return Err(f);
    }
    Ok(control.restart.load(Ordering::SeqCst))
}

/// The Zigbee device OTA image store (`ota.bin`): with `ota_images` `store`
/// and `ota_store_mb` above 0 (the file created or grown only with room on
/// the data directory's file system: else no store, as with `stream`);
/// otherwise none, and a file left from before deleted (its space back).
fn ota_store(
    cfg: &Config,
    data: &DataDir,
    space: &space::Space,
    mode: updates::Ota,
) -> Result<OtaFlash, String> {
    let f = data.file("ota.bin");
    let have = std::fs::metadata(&f).map_or(0, |m| m.len());
    let want = u64::from(cfg.ota_store_mb) << 20;
    if mode != updates::Ota::Store || want == 0 {
        if have > 0 && std::fs::remove_file(&f).is_ok() {
            log::info!(
                "ota: {} removed ({} KiB): images are not stored (ota_images {}, ota_store_mb {})",
                f.display(),
                have / 1024,
                mode.as_str(),
                cfg.ota_store_mb
            );
        }
        return Ok(OtaFlash::default());
    }
    if have > want {
        // A smaller store than before: the images go, the space comes back.
        log::warn!(
            "ota: {} is {} MiB, ota_store_mb {}: the store starts empty",
            f.display(),
            have >> 20,
            cfg.ota_store_mb
        );
        std::fs::remove_file(&f).map_err(|e| format!("{}: {e}", f.display()))?;
    } else if want > have
        && let Err(e) = space.check(
            data.path(),
            "the OTA image store (ota_store_mb)",
            want - have,
        )
    {
        log::warn!(
            "ota: no image store: {e}; images are streamed (ota_images stream, or a smaller ota_store_mb)"
        );
        return Ok(OtaFlash::default());
    }
    let sectors = cfg.ota_store_mb * (1 << 20) / SECTOR;
    Ok(OtaFlash::new(Box::new(
        FileFlash::open(&f, sectors, SECTOR).map_err(|e| format!("{}: {e}", f.display()))?,
    )))
}

/// Replaces the process with a new start of the daemon (same arguments
/// and environment): the binary started (replaced by a self-update), or a
/// new binary staged for the restart, checked again and run from its open
/// file, which installs itself first ([`selfupdate::SELF_INSTALL`]).
fn restart(argv: &[OsString]) -> ExitCode {
    use std::os::unix::process::CommandExt;
    if let Some(s) = selfupdate::staged_install() {
        match selfupdate::open_staged(&s) {
            Ok(f) => {
                log::info!(
                    "restarting: {} installs itself as {}",
                    s.file.display(),
                    s.target.display()
                );
                let mut args: Vec<OsString> = vec![
                    selfupdate::SELF_INSTALL.into(),
                    s.target.clone().into_os_string(),
                    hub_update::hex(&s.sha256).into(),
                    s.size.to_string().into(),
                ];
                args.extend(argv[1..].iter().cloned());
                let e = selfupdate::exec_open(&f, &s.file, &args);
                log::error!("restart: {}: {e}", s.file.display());
            }
            // The old binary is untouched: it starts again.
            Err(e) => log::error!(
                "restart: the staged {} is not installed: {e}",
                s.file.display()
            ),
        }
    }
    let exe = argv
        .first()
        .filter(|a| Path::new(a).components().count() > 1)
        .map(std::path::PathBuf::from)
        .or_else(|| selfupdate::exe().map(Path::to_path_buf));
    let Some(exe) = exe else {
        log::error!("restart: the executable is unknown");
        return ExitCode::FAILURE;
    };
    log::info!("restarting");
    let e = std::process::Command::new(&exe).args(&argv[1..]).exec();
    log::error!("restart: {}: {e}", exe.display());
    ExitCode::FAILURE
}

/// `--self-install TARGET SHA256 SIZE ARGS…` (a staged new binary at the
/// restart): checks the running binary against `SHA256` and `SIZE`,
/// installs it as `TARGET` and starts that with `ARGS`. If the check fails
/// the old `TARGET` (untouched) starts instead; if the copy fails after the
/// old binary is gone, the hub goes on from here. The arguments to go on
/// with.
fn self_install(argv: Vec<OsString>) -> Vec<OsString> {
    use std::os::unix::process::CommandExt;
    if argv.get(1).is_none_or(|a| a != selfupdate::SELF_INSTALL) || argv.len() < 5 {
        return argv;
    }
    let target = std::path::PathBuf::from(&argv[2]);
    let rest: Vec<OsString> = std::iter::once(target.clone().into_os_string())
        .chain(argv[5..].iter().cloned())
        .collect();
    let expect = argv[3]
        .to_str()
        .and_then(hub_update::unhex32)
        .zip(argv[4].to_str().and_then(|s| s.parse::<u64>().ok()));
    let installed = match expect {
        None => Err(std::io::Error::other(
            "--self-install: SHA256 SIZE expected",
        )),
        Some((sha, size)) => selfupdate::open_self().and_then(|mut me| {
            selfupdate::install_staged(&mut me, selfupdate::exe(), &target, size, &sha)
        }),
    };
    match installed {
        Ok(()) => eprintln!("zigbee-rs-hub: installed as {}", target.display()),
        Err(e) if target.exists() => {
            eprintln!(
                "zigbee-rs-hub: the staged binary is not installed: {e}; starting {} again",
                target.display()
            )
        }
        Err(e) => {
            eprintln!(
                "zigbee-rs-hub: installing as {} failed: {e}; running from the staged copy (until the host \
                 restarts: reinstall the hub)",
                target.display()
            );
            return rest;
        }
    }
    let e = std::process::Command::new(&target).args(&rest[1..]).exec();
    eprintln!("zigbee-rs-hub: {}: {e}", target.display());
    std::process::exit(1)
}

fn main() -> ExitCode {
    // The binary's path before anything can replace it.
    let _ = selfupdate::exe();
    let argv = self_install(std::env::args_os().collect());
    let signals = block_signals();
    // The journal holds the network key: files of the daemon are its own.
    // SAFETY: umask only sets the process's file mode mask.
    unsafe { libc::umask(0o077) };
    let args: Vec<String> = argv[1..]
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let env: Vec<(String, String)> = std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .collect();
    let cfg = match Config::load(&args, &env, read_file) {
        Ok(Ok(c)) => c,
        Ok(Err(Early::Help)) => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Ok(Err(Early::Version)) => {
            println!("zigbee-rs-hub {VERSION}");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("zigbee-rs-hub: {e}");
            return ExitCode::from(2);
        }
    };
    if cfg.check {
        print!("{}", cfg.describe());
        return ExitCode::SUCCESS;
    }
    logger::init(cfg.log_level, std::env::var_os("JOURNAL_STREAM").is_some());
    // What answered on stdout (JSON), the probes' log on stderr.
    if cfg.probe {
        return match radio::probe(&cfg, radio::urandom()) {
            Ok(v) => {
                println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
                // A ZiGate: only the right image (and variant) succeeds.
                if v["backend"].is_null() || v["usable"] == false {
                    ExitCode::FAILURE
                } else {
                    ExitCode::SUCCESS
                }
            }
            Err(e) => {
                log::error!("{e}");
                ExitCode::FAILURE
            }
        };
    }
    match run(&cfg, signals) {
        Ok(true) => restart(&argv),
        Ok(false) => ExitCode::SUCCESS,
        Err(e) => {
            log::error!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(all(test, feature = "sim"))]
mod tests {
    use super::*;
    use hub_app::{Backend, SessionSink};
    use hub_store::{Flash, MemFlash, kv};
    use std::io;
    use std::sync::atomic::AtomicU64;

    /// A disk whose next write takes `delay` ms once that is set.
    #[derive(Clone)]
    struct SlowDisk {
        flash: Arc<Mutex<MemFlash>>,
        delay: Arc<AtomicU64>,
    }

    impl Flash for SlowDisk {
        fn sector_size(&self) -> u32 {
            self.flash.lock().unwrap().sector_size()
        }
        fn sectors(&self) -> u32 {
            self.flash.lock().unwrap().sectors()
        }
        fn read(&mut self, offset: u32, buf: &mut [u8]) -> io::Result<()> {
            self.flash.lock().unwrap().read(offset, buf)
        }
        fn write(&mut self, offset: u32, data: &[u8]) -> io::Result<()> {
            std::thread::sleep(Duration::from_millis(self.delay.swap(0, Ordering::SeqCst)));
            self.flash.lock().unwrap().write(offset, data)
        }
        fn erase(&mut self, sector: u32) -> io::Result<()> {
            self.flash.lock().unwrap().erase(sector)
        }
    }

    struct Replies(std::sync::mpsc::Sender<String>);

    impl SessionSink for Replies {
        fn send(&mut self, text: &str) -> bool {
            self.0.send(text.into()).is_ok()
        }
    }

    #[test]
    fn a_stop_waits_for_a_slow_disk() {
        let disk = SlowDisk {
            flash: Arc::new(Mutex::new(MemFlash::new(JOURNAL_BYTES / SECTOR, SECTOR))),
            delay: Arc::default(),
        };
        // What a start would find on the disk now.
        let groups = |d: &SlowDisk| {
            let copy = d.flash.lock().unwrap().clone();
            let store = Mutex::new(Store::open(Box::new(copy)).unwrap());
            kv::with(&store, |s| s.keys("grp/").len())
        };
        let (_sim, ncp, clock) = hub_znp::sim::Sim::new(hub_znp::sim::SimConfig::default());
        let store = Store::open(Box::new(disk.clone())).unwrap();
        let backend = Backend::znp(ncp, clock, Default::default(), store);
        let app = App::start_backend(backend, AppConfig::default(), None);
        assert!(app.wait(Duration::from_secs(60), |s| s.endpoint_registered));
        let (tx, replies) = std::sync::mpsc::channel();
        let session = app.connect_trusted(Box::new(Replies(tx))).unwrap();
        let create = r#"{"id":1,"type":"groups/create","name":"Kitchen","hub_member":false}"#;
        disk.delay.store(7_000, Ordering::SeqCst);
        assert!(app.text(session, create.into()));
        let reply = std::iter::from_fn(|| replies.recv_timeout(Duration::from_secs(60)).ok())
            .find(|t| t.contains(r#""id":1"#))
            .expect("a reply");
        assert!(reply.contains(r#""success":true"#), "{reply}");
        assert_eq!(groups(&disk), 0, "saved before the stop");

        assert!(!stop_app(&app, Duration::from_millis(100)));
        assert_eq!(groups(&disk), 0);
        assert!(stop_app(&app, SAVE_LIMIT));
        assert_eq!(groups(&disk), 1);
    }
}
