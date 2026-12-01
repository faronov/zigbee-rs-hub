//! The hub application (`hub-app`) over the NCP UART, on the backend the
//! boot chose ([`ncp::boot_detect`](crate::ncp::boot_detect)): EZSP
//! (`hub_app::Backend::ezsp`, SONOFF's EmberZNet NCP) or ZRHP
//! (`hub_app::Backend::zrhp` on the ZRHP host core, the zigbee-rs NCP the
//! hub flashed onto the MG24). The same application, web UI, WebSocket
//! API, MQTT bridge, catalog and automations as the S3 hub
//! (`firmware/hub`), with the gateway's platform
//! ([`Gateway`](crate::platform::Gateway)), its data on SONOFF's `files`
//! partition, claimed at the first boot ([`files`](crate::files), RAM only
//! if that is refused), the Zigbee device OTA image store there too, the
//! `storage/*`, `firmware/*` and `ncp/*` requests, and the button's permit
//! join. Both backends keep the hub's records in the same journal; the
//! records say whose they are (a backend change makes them foreign until
//! the kept network is restored, `ncp`).

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use hub_app::catalog::data::DataFlash;
use hub_app::backend::select;
#[cfg(feature = "remote-radio")]
use hub_app::radio::RadioConfig;
use hub_app::{App, AppConfig, Backend, CatalogSetup, OtaFlash, SessionSink};
#[cfg(feature = "remote-radio")]
use hub_link::{TcpConfig, TcpLink};
use hub_coord::BackendKind;
use hub_core::profile::BoardProfile;
use hub_ezsp::SystemClock;
use hub_ezsp::coord::{EzspOptions, LinkReport};
use hub_ezsp::host::DynTransport;
use hub_ncp::lifecycle::{Hub, HubConfig, Rng};
use hub_ncp::transport::{DynRx, DynTx};
use hub_store::Store;
use log::{error, info, warn};
use zrh_espapp::cpu;
use zrh_espapp::mqtt::{SETTINGS_MAX, SettingsStore};

use crate::{ezsp, files, lines, ncp, platform, radio, settings, uart, update, zrhp};

/// The running application.
pub static APP: OnceLock<App> = OnceLock::new();
/// The ZRHP host core (the ZRHP backend only).
static ZRHP: OnceLock<Hub> = OnceLock::new();
static MQTT: OnceLock<hub_mqtt::MqttService> = OnceLock::new();
/// What the EZSP worker reports of the link (`hub` on the console).
static LINK: OnceLock<Arc<Mutex<LinkReport>>> = OnceLock::new();

/// Permit join of a short button press.
pub const BUTTON_PERMIT_S: u32 = 180;

/// The MQTT bridge's settings in NVS `zrh/mqtt`.
struct MqttSettings;

impl SettingsStore for MqttSettings {
    fn load(&self) -> Option<String> {
        settings::get_long("mqtt", SETTINGS_MAX)
    }
    fn save(&self, json: &str) -> Result<(), String> {
        if json.len() >= SETTINGS_MAX {
            return Err(format!("settings too long ({} B)", json.len()));
        }
        settings::set("mqtt", Some(json))
    }
}

/// The API token (generated and stored at the first boot with the hub,
/// from an entropy source: `entropy`).
pub fn token() -> String {
    settings::get("api_token").unwrap_or_else(|| {
        let t = crate::entropy::token();
        if let Err(e) = settings::set("api_token", Some(&t)) {
            warn!("API token not stored: {e}");
        }
        t
    })
}

/// Starts the application (before the network: the HTTP server starts
/// when an interface has an address).
pub fn start(board: &BoardProfile) -> Option<App> {
    let remote = radio::boot_config();
    // The backend first, while the UART is free (the probes use it); on a
    // remote radio the MG24 is held in reset, neither probed nor driven.
    let local = match remote {
        #[cfg(not(feature = "remote-radio"))]
        Some(r) => match *r {},
        #[cfg(feature = "remote-radio")]
        Some(r) => {
            lines::hold_in_reset();
            info!("hub: remote radio {} (backend {}): the MG24 is held in reset", r.radio.url(), r.backend.as_str());
            None
        }
        None => {
            let detection = ncp::boot_detect(board);
            match uart::claim(uart::User::Backend) {
                Ok(c) => Some((detection, c)),
                Err(u) => {
                    error!("hub not started: the MG24 UART is in use ({u:?})");
                    return None;
                }
            }
        }
    };
    // The token first (from an entropy source, before Wi-Fi), then the
    // first boot's claim.
    let api_token = token();
    let on_flash = files::boot();
    let store = if on_flash {
        match files::journal().map(|(f, base)| Store::open_with_base(f, base)) {
            Some(Ok(s)) => {
                info!("host store: files journal {:?}", s.stats());
                s
            }
            r => {
                let e = match r {
                    Some(Err(e)) => e,
                    _ => std::io::Error::other("no journal area in the files partition"),
                };
                warn!("host store: files journal unusable ({e}); RAM only");
                files::journal_unusable(e.to_string());
                Store::unavailable(&e)
            }
        }
    } else {
        Store::volatile()
    };
    let r = zrh_espapp::resources::get();
    let mut cfg = AppConfig {
        hub_name: format!("zigbee-rs-hub {} ({})", crate::esp::app_version(), board.name),
        api_token,
        // The application thread (engine handlers, serde_json) and a
        // maintenance job's (network map, backup): internal RAM.
        stack_size: r.app_stack,
        admin_stack: r.admin_stack,
        // The example definitions take ~90 KB decoded (PSRAM).
        builtin_catalog: r.builtin_catalog,
        ota_streams: r.ota_streams,
        kept_map_bytes: r.kept_map_bytes,
        passive_paths: r.passive_paths,
        paths_reply_bytes: r.paths_reply_bytes(),
        max_devices: r.max_devices,
        diag_frames: r.diag_frames,
        join_min_free: r.join_min_free,
        platform: Some(Arc::new(platform::Gateway)),
        ..Default::default()
    };
    let mut catalog = None;
    if on_flash {
        match files::ota_store() {
            Some(f) => cfg.ota_flash = OtaFlash::new(Box::new(f)),
            None => warn!("OTA image store: no ota_store area; streamed images only"),
        }
        catalog = files::catalog().map(|f| CatalogSetup {
            flash: Arc::new(Mutex::new(Box::new(f) as Box<dyn DataFlash>)),
            extra_keys: Vec::new(),
        });
    }
    let host_name = format!("zigbee-rs-hub {}", crate::esp::app_version());
    let (backend, running) = match (local, remote) {
        #[cfg(not(feature = "remote-radio"))]
        (None, Some(r)) => match *r {},
        #[cfg(feature = "remote-radio")]
        (None, Some(r)) => match start_remote(r, store, host_name) {
            Some(b) => {
                let k = b.kind;
                (b, k)
            }
            None => return None,
        },
        (Some((detection, claim)), _) => (start_local(board, &detection, claim, store, host_name), detection.backend),
        (None, None) => return None,
    };
    // The MQTT bridge connects as soon as it has the app's snapshot: lwIP
    // must exist by then, the network starts it later (or never, unconfigured).
    zrh_espapp::init_lwip();
    let app = cpu::named(c"hub-app", || App::start_backend(backend, cfg, catalog));
    app.add_hook(Box::new(files::StorageHook));
    app.add_hook(Box::new(update::FirmwareHook));
    app.add_hook(Box::new(ncp::NcpHook));
    let _ = MQTT.set(zrh_espapp::mqtt::start(&app, r, Arc::new(MqttSettings)));
    if let Some(sid) = app.connect_trusted(Box::new(LocalSink)) {
        let _ = LOCAL.set(sid);
    }
    let _ = APP.set(app.clone());
    match (radio::link(), running) {
        (Some(l), k) => info!("hub: application started on the {k} backend on the remote radio {}", l.url()),
        (None, BackendKind::Zrhp) => info!("hub: application started on the ZRHP backend (zigbee-rs NCP)"),
        #[cfg(feature = "znp")]
        (None, BackendKind::Znp) => info!("hub: application started on the ZNP backend ({} Bd)", board.uart.line.baud),
        (None, _) => info!("hub: application started on the EZSP backend ({} Bd)", board.uart.line.baud),
    }
    if radio::link().is_none() {
        ncp::after_start();
    }
    Some(app)
}

/// The backend on the MG24, as the boot detected it.
fn start_local(board: &BoardProfile, detection: &select::Detection, claim: uart::Claim, store: Store, host_name: String) -> Backend {
    match detection.backend {
        BackendKind::Zrhp => {
            // The UART stays the backend's for the whole boot.
            std::mem::forget(claim);
            // Its first minute counts for the crash guard (ncp).
            ncp::guard_backend_start();
            let mut hc = HubConfig::default();
            hc.driver.host_name = host_name;
            hc.driver.lines = zrhp::LINES.to_vec();
            if let Some(stack) = zrh_espapp::resources::get().zrhp_driver_stack {
                hc.driver.stack_size = stack;
            }
            let rng: Rng = Arc::new(crate::entropy::fill);
            let hub = cpu::named(c"zrhp", || {
                let (rx, tx): (DynRx, DynTx) = (Box::new(zrhp::Rx(zrhp::Gate::Backend)), Box::new(zrhp::Tx(zrhp::Gate::Backend)));
                Hub::start(hc, rx, tx, Some(Box::new(zrhp::Mg24Lines)), store, rng)
            });
            let _ = ZRHP.set(hub.clone());
            Backend::zrhp(hub)
        }
        // A TI Z-Stack coordinator on the NCP UART (`ncp backend znp`).
        #[cfg(feature = "znp")]
        BackendKind::Znp => {
            // Boxed, as the remote radio's: the backend's code once.
            let port: hub_znp::host::DynTransport = Box::new(crate::znp::BackendPort::from_claim(claim));
            let opts = hub_znp::coord::ZnpOptions {
                baud: board.uart.line.baud,
                flow_control: board.uart.line.flow,
                line: Some(Arc::new(crate::znp::BoardLine)),
                ..Default::default()
            };
            Backend::znp(port, hub_znp::SystemClock::default(), opts, store)
        }
        _ => {
            let port = ezsp::BackendPort::from_claim(claim);
            let link = LINK.get_or_init(Arc::default).clone();
            let opts = EzspOptions {
                baud: board.uart.line.baud,
                flow_control: board.uart.line.flow,
                link: Some(link),
                line: Some(Arc::new(ezsp::Mg24Line)),
                ..Default::default()
            };
            let port: DynTransport = Box::new(port);
            Backend::ezsp(port, SystemClock::default(), opts, store)
        }
    }
}

/// The backend on the remote radio `r` (its link started; the bridge is
/// reached once the network is up): the setting's, or the one detected
/// when it was set. No NCP control lines, no crash guard (it guards the
/// MG24's ZRHP paths), no restore of a network kept by an MG24 update.
#[cfg(feature = "remote-radio")]
fn start_remote(r: &RadioConfig, store: Store, host_name: String) -> Option<Backend> {
    let addr = r.remote()?.clone();
    // Not before an interface is up: lwIP does not exist yet (the
    // network's callback kicks it).
    let link = match TcpLink::start(TcpConfig { wait_for_kick: true, ..TcpConfig::new(addr) }) {
        Ok(l) => l,
        Err(e) => {
            error!("hub not started: the remote radio's link: {e}");
            return None;
        }
    };
    let kind = r.remote_backend().unwrap_or(BackendKind::Ezsp);
    let _ = radio::LINK.set((link.clone(), kind));
    let backend = match kind {
        BackendKind::Zrhp => {
            let mut hc = HubConfig::default();
            hc.driver.host_name = host_name;
            hub_link::zrhp::driver(&mut hc.driver, r.baud);
            if let Some(stack) = zrh_espapp::resources::get().zrhp_driver_stack {
                hc.driver.stack_size = stack;
            }
            hc.remote = Some(Arc::new(link.clone()));
            let rng: Rng = Arc::new(crate::entropy::fill);
            let (rx, tx): (DynRx, DynTx) = (Box::new(link.port()), Box::new(link.port()));
            let hub = cpu::named(c"zrhp", || Hub::start(hc, rx, tx, None, store, rng));
            hub_link::zrhp::attach(&link, &hub);
            let _ = ZRHP.set(hub.clone());
            Backend::zrhp(hub)
        }
        // A TI Z-Stack radio (images with the ZNP backend): no reset line,
        // the watchdog's reset is SYS_RESET_REQ, the NCP checked after
        // each new connection.
        #[cfg(feature = "znp")]
        BackendKind::Znp => {
            let report = Arc::new(std::sync::Mutex::new(hub_znp::coord::LinkReport::default()));
            hub_link::znp::attach(&link, &report);
            let opts = hub_znp::coord::ZnpOptions {
                baud: r.baud.unwrap_or(0),
                link: Some(report),
                remote: Some(Arc::new(link.clone())),
                ..Default::default()
            };
            let port: hub_znp::host::DynTransport = Box::new(link.port());
            Backend::znp(port, hub_znp::SystemClock::default(), opts, store)
        }
        _ => {
            let report = LINK.get_or_init(Arc::default).clone();
            hub_link::ezsp::attach(&link, &report);
            let opts = EzspOptions {
                baud: r.baud.unwrap_or(0),
                flow_control: false,
                link: Some(report),
                remote: Some(Arc::new(link.clone())),
                ..Default::default()
            };
            let port: DynTransport = Box::new(link.port());
            Backend::ezsp(port, SystemClock::default(), opts, store)
        }
    };
    Some(backend.remote(link))
}

/// Stops the application for `stock confirm` (it saves the registry
/// first), then closes the `files` gate: no write of the app, of a
/// maintenance job thread or of anything else holding a window reaches the
/// region afterwards. Refused while a maintenance job runs (it writes the
/// records from its own thread) or when the app does not stop.
pub fn stop() -> Result<(), String> {
    if let Some(app) = APP.get() {
        let jobs = app.status().jobs;
        if jobs > 0 {
            return Err(format!(
                "{jobs} maintenance job(s) running (network/jobs: a scan, a channel change, a network reset or restore): wait for it or cancel it"
            ));
        }
        if !app.shutdown() {
            return Err("the hub did not stop within 5 s".into());
        }
    }
    files::close_gate();
    Ok(())
}

/// Replies to the board's own requests (button, console): logged.
struct LocalSink;

impl SessionSink for LocalSink {
    fn send(&mut self, text: &str) -> bool {
        if text.contains("\"success\":false") {
            warn!("hub: {text}");
        } else if text.contains("\"type\":\"result\"") {
            info!("hub: {text}");
        }
        true
    }
}

/// The board's API session (trusted, in process).
static LOCAL: OnceLock<u64> = OnceLock::new();
static NEXT_ID: AtomicU32 = AtomicU32::new(1);

/// Opens joining for `secs` (0 closes it), as `network/permit_join`; the
/// result is logged.
pub fn permit_join(secs: u32) -> Result<(), String> {
    let (Some(app), Some(&sid)) = (APP.get(), LOCAL.get()) else {
        return Err("the hub is not running".into());
    };
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    app.text(sid, format!(r#"{{"id":{id},"type":"network/permit_join","duration_s":{secs}}}"#));
    Ok(())
}

/// `ncp log [on|off|level <0-5>]` on the console: the zigbee-rs NCP's log
/// in the hub's (`network/ncp_log`).
pub fn ncp_log(args: &[&str]) -> String {
    let Some(hub) = ZRHP.get() else {
        return "the NCP log comes with the ZRHP backend (the zigbee-rs NCP)\r\n".into();
    };
    let level = match args {
        [] => None,
        ["on"] => Some(3),
        ["off"] => Some(0),
        ["level", n] => match n.parse::<u8>() {
            Ok(l) if l <= 5 => Some(l),
            _ => return "usage: ncp log [on|off|level <0-5>]\r\n".into(),
        },
        _ => return "usage: ncp log [on|off|level <0-5>]\r\n".into(),
    };
    if let Some(l) = level
        && let Err(e) = hub.set_ncp_log(l)
    {
        return format!("error: {e}\r\n");
    }
    let s = hub.ncp_log();
    format!(
        "NCP log level {} (0 off, 1 error ... 5 trace): {} records shown, {} over the rate limit, {} dropped by the NCP\r\n",
        s.level, s.forwarded, s.suppressed, s.dropped
    )
}

/// `hub` on the console.
pub fn status_text() -> String {
    let Some(app) = APP.get() else {
        return "hub: not running (bring-up boot, or no PSRAM)\r\n".into();
    };
    let a = app.status();
    let text = format!(
        "hub: {} session {}, Zigbee network {}, permit join {} s\r\n\
         app: {} devices ({} restored, {} imported), {} API sessions, registry writes {} errors {}, APS ok {} busy {} failed {} delivered {} not delivered {} unconfirmed {}\r\n\
         store: {}\r\n",
        radio::backend().or_else(ncp::running).map_or("-", BackendKind::as_str),
        if a.session_up { "up" } else { "down" },
        if a.network_up { "up" } else { "not up" },
        a.permit_join_s,
        a.devices,
        a.restored,
        a.imported,
        a.sessions,
        a.registry_writes,
        a.registry_errors,
        a.aps.accepted,
        a.aps.busy,
        a.aps.failed,
        a.aps.delivered,
        a.aps.not_delivered,
        a.aps.unconfirmed,
        files::ram_only_reason().map_or("files region".into(), |why| format!("!!! RAM only, lost at every restart: {why}")),
    );
    radio::status_text() + &ncp::status_text() + &text + &link_text() + &zrhp_text()
}

/// The ZRHP host core: session, NCP firmware, last error.
fn zrhp_text() -> String {
    let Some(h) = ZRHP.get() else { return String::new() };
    let st = h.status();
    let ncp = st.ncp.as_ref().map_or("-".into(), |s| {
        format!("{} (build {})", s.negotiated.fw, s.negotiated.build_id.iter().map(|b| format!("{b:02x}")).collect::<String>())
    });
    format!(
        "zrhp: session {:?}, NCP {ncp}, {} resumes, {} NCP restarts{}\r\n",
        st.session,
        st.resumes,
        st.ncp_restarts,
        st.last_error.map_or(String::new(), |e| format!(", last error: {e}"))
    )
}

/// The EZSP link: sessions, the last start's phases, counters, and the
/// configuration values that did not fit the NCP.
fn link_text() -> String {
    let Some(r) = LINK.get().map(|l| l.lock().unwrap_or_else(|p| p.into_inner()).clone()) else {
        return String::new();
    };
    let mut s = format!(
        "ezsp: {} session(s), {} failed start(s); last start {}\r\nezsp link: {}\r\n",
        r.sessions,
        r.failed_starts,
        r.start.map_or("none yet".into(), |t| t.to_string()),
        r.counters,
    );
    if !r.fitted.is_empty() {
        let f: Vec<String> = r.fitted.iter().map(|f| format!("{:?} {} of {}", f.id, f.took, f.asked)).collect();
        s += &format!("ezsp config (the NCP's memory): {}\r\n", f.join(", "));
    }
    s
}
