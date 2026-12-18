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

use std::ffi::OsString;
use std::net::TcpListener;
use std::path::Path;
use std::process::ExitCode;
use std::sync::atomic::Ordering;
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

extern "C" fn no_op(_: libc::c_int) {}

/// Blocks the signals the daemon handles in every thread (the threads
/// started later inherit the mask); one thread takes them with `sigwait`.
/// They get a handler too: as PID 1 in a container, a signal without one
/// would not reach the process at all.
fn block_signals() -> libc::sigset_t {
    // SAFETY: plain signal-set calls on a local set; the handler does nothing.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for s in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            libc::signal(s, no_op as *const () as libc::sighandler_t);
            libc::sigaddset(&mut set, s);
        }
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        set
    }
}

fn wait_signals(set: libc::sigset_t, control: Arc<Control>) {
    let spawned = std::thread::Builder::new()
        .name("signals".into())
        .spawn(move || {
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
    if let Err(e) = spawned {
        log::error!("signal thread: {e}");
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
    let catalog = CatalogSetup {
        extra_keys: cfg.catalog_key.into_iter().collect(),
        #[cfg(feature = "https")]
        fetch: Some(fetch),
        ..CatalogSetup::new(Arc::new(Mutex::new(flash)))
    };
    let ota_flash = if cfg.ota_store_mb > 0 {
        let f = data.file("ota.bin");
        let sectors = cfg.ota_store_mb * (1 << 20) / SECTOR;
        OtaFlash::new(Box::new(
            FileFlash::open(&f, sectors, SECTOR).map_err(|e| format!("{}: {e}", f.display()))?,
        ))
    } else {
        OtaFlash::default()
    };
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
    };
    let app_cfg = AppConfig {
        hub_name: cfg
            .name
            .clone()
            .unwrap_or_else(|| format!("zigbee-rs-hub {VERSION} (Linux)")),
        api_token: token.clone(),
        platform: Some(Arc::new(platform)),
        ota_flash,
        ..Default::default()
    };
    let app = App::start_backend(started.backend, app_cfg, Some(catalog));
    for h in hooks::unsupported() {
        app.add_hook(Box::new(h));
    }
    // A ZRHP radio (a zigbee-rs NCP on USB) is updated over its own link
    // (`FW_*`); the other backends' radios are not updated here.
    if zrhp_radio {
        app.add_hook(Box::new(hub_app::ncpfw::Hook::new(
            &app,
            None,
            ncp_fetch,
            Some(ncp_status),
        )));
    } else {
        app.add_hook(Box::new(hooks::Ncp(ncp_status)));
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
    mqtt.stop();
    let st = app.status();
    if !app.shutdown() {
        log::warn!("the application did not stop within 5 s");
    }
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

/// Replaces the process with a new start of the daemon (same arguments
/// and environment).
fn restart(argv: &[OsString]) -> ExitCode {
    use std::os::unix::process::CommandExt;
    let exe = argv
        .first()
        .filter(|a| Path::new(a).components().count() > 1)
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::current_exe().ok());
    let Some(exe) = exe else {
        log::error!("restart: the executable is unknown");
        return ExitCode::FAILURE;
    };
    log::info!("restarting");
    let e = std::process::Command::new(&exe).args(&argv[1..]).exec();
    log::error!("restart: {}: {e}", exe.display());
    ExitCode::FAILURE
}

fn main() -> ExitCode {
    let argv: Vec<OsString> = std::env::args_os().collect();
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
                if v["backend"].is_null() {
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
