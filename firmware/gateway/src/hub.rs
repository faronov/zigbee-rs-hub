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
//!
//! The lite edition (features `lite`: no `ezsp`, `files`, `self-update`
//! or `mqtt`) starts the ZRHP backend without asking the NCP (`ncp
//! backend znp` with the feature `znp`; the EZSP backend in the EZSP-only
//! image, `lite-ezsp`), keeps its data on the `hubdata`
//! partition ([`hubdata`](crate::hubdata); on the AVATTO GW90-TI's 16 MB
//! table with the Zigbee OTA image store) and hands `firmware/*` to its
//! updater on the safeboot table ([`safeboot`](crate::safeboot),
//! `docs/safeboot.md`).

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use hub_app::CatalogSetup;
use hub_app::catalog::data::DataFlash;
#[cfg(feature = "ota-store")]
use hub_app::OtaFlash;
#[cfg(feature = "remote-radio")]
use hub_app::radio::RadioConfig;
use hub_app::{App, AppConfig, Backend, SessionSink};
#[cfg(feature = "remote-radio")]
use hub_link::{TcpConfig, TcpLink};
use hub_coord::BackendKind;
use hub_core::profile::{BoardProfile, Protocol};
#[cfg(feature = "ezsp-backend")]
use hub_ezsp::SystemClock;
#[cfg(feature = "ezsp-backend")]
use hub_ezsp::coord::{EzspOptions, LinkReport};
#[cfg(feature = "ezsp-backend")]
use hub_ezsp::host::DynTransport;
#[cfg(feature = "zrhp")]
use hub_ncp::lifecycle::{Hub, HubConfig, Rng};
#[cfg(feature = "zrhp")]
use hub_ncp::transport::{DynRx, DynTx};
use hub_store::Store;
use log::{error, info, warn};
use zrh_espapp::cpu;
#[cfg(feature = "mqtt")]
use zrh_espapp::mqtt::{SETTINGS_MAX, SettingsStore};

#[cfg(feature = "hubdata")]
use crate::hubdata;
#[cfg(feature = "self-update")]
use crate::update;
#[cfg(feature = "zrhp")]
use crate::zrhp;
use crate::{platform, radio, settings, uart};
#[cfg(feature = "ezsp-backend")]
use crate::ezsp;
#[cfg(feature = "ezsp")]
use crate::ncp;
#[cfg(feature = "files")]
use crate::files;

/// The running application.
pub static APP: OnceLock<App> = OnceLock::new();
/// The ZRHP host core (the ZRHP backend only).
#[cfg(feature = "zrhp")]
static ZRHP: OnceLock<Hub> = OnceLock::new();
#[cfg(feature = "mqtt")]
static MQTT: OnceLock<hub_mqtt::MqttService> = OnceLock::new();
/// What the EZSP worker reports of the link (`hub` on the console).
#[cfg(feature = "ezsp-backend")]
static LINK: OnceLock<Arc<Mutex<LinkReport>>> = OnceLock::new();

/// Permit join of a short button press.
pub const BUTTON_PERMIT_S: u32 = 180;

/// The MQTT bridge's settings in NVS `zrh/mqtt`.
#[cfg(feature = "mqtt")]
struct MqttSettings;

#[cfg(feature = "mqtt")]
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

/// Stack of the hub's start ([`start_joined`]): internal RAM, given back
/// when the start is done. Its deepest path, the EZSP backend's (the
/// coordinator's start: the worker built and boxed, the ASH/EZSP host),
/// takes about 8 KB of frames (`tools/stack-check.py` in CI, with 1 KiB
/// left for the interrupt frame and the canary); the rest is headroom.
pub const START_STACK: usize = 12 * 1024;

/// Stack of the ZNP backend's worker thread (the backend's default is 20
/// KiB): its deepest path takes 6.2 KB (`tools/check-gateway-stacks.sh`,
/// with 4 KiB kept for the calls through trait objects: the UART, the
/// reset line).
pub const ZNP_WORKER_STACK: usize = 11 * 1024;

/// Stack of the EZSP backend's worker thread (the backend's default, for
/// hosts that do not check it, is 16 KiB): its deepest path takes 7.9 KB
/// (`tools/check-gateway-stacks.sh`, with 4 KiB kept for the calls through
/// trait objects).
pub const EZSP_WORKER_STACK: usize = 12 * 1024;

/// Starts the application on a thread of its own and waits for it: not on
/// the ESP-IDF main task, whose 8 KiB (`CONFIG_ESP_MAIN_TASK_STACK_SIZE`)
/// stay for good (the console runs on it). On it, 0.5.0's start overflowed
/// that stack on the EZSP backend (SONOFF's EmberZNet NCP): the main task's
/// frames, the start's and the EZSP coordinator's came to about 9 KB. The
/// thread runs where the main task did (core 0, its priority); what it
/// used of its stack is logged.
pub fn start_joined(board: &BoardProfile) {
    let b = *board;
    let spawned = cpu::like_caller(|| hub_coord::thread::spawn("hub-start", START_STACK, move || start_thread(&b)));
    match spawned {
        // The image aborts on a panic: the join returns.
        Ok(h) => {
            let _ = h.join();
        }
        Err(e) => error!("hub not started: no thread for its start ({e}; {START_STACK} B of internal RAM)"),
    }
}

/// The start thread's body (out of line: `tools/stack-check.py` takes it
/// as the thread's root).
#[inline(never)]
fn start_thread(board: &BoardProfile) {
    let started = start(board).is_some();
    let left = zrh_espapp::logs::stack_high_water();
    let used = START_STACK.saturating_sub(left);
    if left < 2048 {
        warn!("hub: the start used {used} B of its {START_STACK} B stack, {left} B never used: START_STACK is too small");
    } else {
        info!("hub: {} on its own thread, {used} B of its {START_STACK} B stack used", if started { "started" } else { "not started" });
    }
}

/// Starts the application (before the network: the HTTP server starts
/// when an interface has an address), on the calling thread: [`start_joined`].
fn start(board: &BoardProfile) -> Option<App> {
    let remote = radio::boot_config();
    // The backend first, while the UART is free (the probes use it); on a
    // remote radio the MG24 is held in reset, neither probed nor driven.
    let local = match remote {
        #[cfg(not(feature = "remote-radio"))]
        Some(r) => match *r {},
        #[cfg(feature = "remote-radio")]
        Some(r) => {
            crate::lines::hold_in_reset();
            info!("hub: remote radio {} (backend {}): the MG24 is held in reset", r.radio.url(), r.backend.as_str());
            None
        }
        None => {
            let kind = local_backend(board);
            match uart::claim(uart::User::Backend) {
                Ok(c) => Some((kind, c)),
                Err(u) => {
                    error!("hub not started: the NCP UART is in use ({u:?})");
                    return None;
                }
            }
        }
    };
    // The token first (from an entropy source, before Wi-Fi), then the
    // first boot's claim.
    let api_token = token();
    let store = open_store();
    let r = zrh_espapp::resources::get();
    // Mutated with an OTA image store (the `files` region's, the 16 MB
    // table's `hubdata`) only.
    #[allow(unused_mut)]
    let mut cfg = AppConfig {
        hub_name: format!("zigbee-rs-hub {} ({})", crate::esp::app_version(), board.name),
        api_token,
        // The application thread (engine handlers, serde_json) and a
        // maintenance job's (network map, backup): internal RAM.
        stack_size: r.app_stack,
        admin_stack: r.admin_stack,
        // The example definitions take ~90 KB decoded (PSRAM).
        builtin_catalog: r.builtin_catalog,
        kept_map_bytes: r.kept_map_bytes,
        passive_paths: r.passive_paths,
        paths_reply_bytes: r.paths_reply_bytes(),
        health_devices: r.health_devices,
        health_hours: r.health_hours,
        max_devices: r.max_devices,
        group_requests: r.group_requests,
        groups_bytes: r.groups_bytes,
        diag_frames: r.diag_frames,
        diag_frames_bytes: r.diag_frames_bytes,
        #[cfg(feature = "cold-data")]
        cold_cache: r.cold_cache,
        join_min_free: r.join_min_free,
        load_min_free: r.load_min_free,
        inbound: hub_app::InboundLimits::of(r),
        job_worker: r.job_worker,
        #[cfg(feature = "ota")]
        ota_streams: r.ota_streams,
        platform: Some(Arc::new(platform::Gateway)),
        link: link_button(board),
        ..Default::default()
    };
    #[allow(unused_mut, unused_assignments)]
    let mut catalog: Result<zrh_espapp::catalog::HubData, String> = Err("no data region for it in this image".into());
    #[cfg(feature = "files")]
    {
        if files::in_use() {
            match files::ota_store() {
                Some(f) => cfg.ota_flash = OtaFlash::new(Box::new(f)),
                None => warn!("OTA image store: no ota_store area; streamed images only"),
            }
        }
        catalog = files::catalog();
    }
    #[cfg(feature = "hubdata")]
    {
        // The 16 MB table's `hubdata` has the store; the lite map has none.
        #[cfg(feature = "ota-store")]
        if hubdata::in_use() {
            match hubdata::ota_store() {
                Some(f) => cfg.ota_flash = OtaFlash::new(Box::new(f)),
                None => warn!("OTA image store: no ota_store area in hubdata; streamed images only"),
            }
        }
        catalog = hubdata::catalog();
    }
    // Without it the app answers `catalog/status` with the reason
    // (`unavailable`) and `hub/system` has it (`app.catalog_unavailable`).
    let catalog = match catalog {
        Ok(f) => Some(catalog_setup(Box::new(f))),
        Err(why) => {
            warn!("catalog: none: {why}");
            cfg.catalog_unavailable = Some(why);
            None
        }
    };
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
        (Some((kind, claim)), _) => (start_local(board, kind, claim, store, host_name), kind),
        (None, None) => return None,
    };
    // The MQTT bridge connects as soon as it has the app's snapshot: lwIP
    // must exist by then, the network starts it later (or never, unconfigured).
    zrh_espapp::init_lwip();
    let app = start_app(backend, cfg, catalog);
    #[cfg(feature = "files")]
    app.add_hook(Box::new(files::StorageHook));
    // `firmware/*`: the A/B self-update; on the lite edition's safeboot
    // table the hand-off to the updater (NVS `sb` request,
    // `esp_ota_set_boot_partition(factory)`, restart; docs/safeboot.md).
    #[cfg(feature = "self-update")]
    app.add_hook(update::firmware().hook());
    #[cfg(feature = "safeboot")]
    if crate::safeboot::present() {
        app.add_hook(Box::new(crate::safeboot::FirmwareHook));
    }
    #[cfg(feature = "ezsp")]
    app.add_hook(Box::new(ncp::NcpHook));
    // The TI radio flashed through its ROM bootloader (the lite edition).
    #[cfg(all(feature = "ti-bsl", not(feature = "ezsp")))]
    app.add_hook(Box::new(crate::tiflash::TiHook));
    // The EFR32 radio flashed through its Gecko bootloader, streamed (the
    // EZSP-only lite image).
    #[cfg(feature = "gecko-stream")]
    app.add_hook(Box::new(crate::geckoflash::GeckoHook));
    #[cfg(feature = "mqtt")]
    let _ = MQTT.set(zrh_espapp::mqtt::start(&app, r, Arc::new(MqttSettings)));
    if let Some(sid) = app.connect_trusted(Box::new(LocalSink)) {
        let _ = LOCAL.set(sid);
    }
    let _ = APP.set(app.clone());
    setup_page(board);
    match (radio::link(), running) {
        (Some(l), k) => info!("hub: application started on the {k} backend on the remote radio {}", l.url()),
        (None, BackendKind::Zrhp) => info!("hub: application started on the ZRHP backend (zigbee-rs NCP)"),
        #[cfg(feature = "znp")]
        (None, BackendKind::Znp) => info!("hub: application started on the ZNP backend ({} Bd)", board.uart.line_for(Protocol::Znp).baud),
        (None, _) => info!("hub: application started on the EZSP backend ({} Bd)", crate::uart::baud()),
    }
    #[cfg(feature = "ezsp")]
    if radio::link().is_none() {
        ncp::after_start();
    }
    #[cfg(all(feature = "ti-bsl", not(feature = "ezsp")))]
    if radio::link().is_none() {
        crate::tiflash::after_start();
    }
    #[cfg(feature = "gecko-stream")]
    if radio::link().is_none() {
        crate::geckoflash::after_start();
    }
    Some(app)
}

/// [`App::start_backend`], out of line: it starts the backend's
/// coordinator through its closure (a `Box<dyn FnOnce>`, which a static
/// call graph does not show); the CI's stack check adds the coordinators'
/// closures to this function (`tools/stack-check.py --dyn`).
#[inline(never)]
fn start_app(backend: Backend, cfg: AppConfig, catalog: Option<hub_app::CatalogSetup>) -> App {
    cpu::named(c"hub-app", || App::start_backend(backend, cfg, catalog))
}

/// The setup access point's page (`net`, `zrh_espapp::setup`): its facts.
/// The link button (`hub/link/start`): the board's button held 3–10 s
/// (`led`), or the console's `link confirm`; shared with the setup page's
/// hold (`zrh_espapp::setup::hold`).
fn link_button(board: &BoardProfile) -> Option<Arc<hub_app::LinkButton>> {
    let press = if board.button.is_some() {
        "hold the hub's button for 3–10 s (its LED blinks fast once held long enough), then release it"
    } else {
        "type `link confirm` on the hub's USB console"
    };
    let b = Arc::new(hub_app::LinkButton::new(press));
    zrh_espapp::setup::set_link(b.clone());
    Some(b)
}

fn setup_page(board: &BoardProfile) {
    let ethernet_only: fn() -> Result<(), String> = || crate::net::set_ethernet_only(true);
    zrh_espapp::setup::init(zrh_espapp::setup::Host {
        board: board.name,
        press: if board.button.is_some() { "the hub's button" } else { "nothing (no button on this board)" },
        led: (board.button.is_some() && board.led != hub_core::profile::Led::None)
            .then_some("its LED blinks fast once you have held it long enough: release it then; the LED lights for a second when the hub takes the change"),
        set_wifi: crate::net::configure,
        ethernet_only: (board.ethernet != hub_core::profile::Ethernet::None).then_some(ethernet_only),
        net: || hub_devices::json!({"eth": crate::net::eth_info(), "wifi": crate::net::wifi_info()}),
    });
}

/// The catalog on the board's data region: the full catalog by default with
/// PSRAM (the Dongle Max), on demand without (the SLZB-06, the lite
/// edition); the hub downloads it itself with `catalog-fetch` (TLS).
fn catalog_setup(flash: Box<dyn DataFlash>) -> CatalogSetup {
    CatalogSetup {
        full_default: zrh_espapp::resources::get().psram_bytes > 0,
        #[cfg(feature = "catalog-fetch")]
        fetch: zrh_espapp::catalog::fetcher(Box::leak(format!("zigbee-rs-hub/{}", crate::esp::app_version()).into_boxed_str())),
        ..CatalogSetup::new(Arc::new(Mutex::new(flash)))
    }
}

/// The store: the journal on the board's data region, RAM only without one.
fn open_store() -> Store {
    // The journal's region (when the boot has one) and the journal in it
    // with its base ring (sectors; the rest is room to extend into).
    #[cfg(feature = "files")]
    let region = files::boot().then(|| ("files", files::journal()));
    #[cfg(all(feature = "hubdata", not(feature = "files")))]
    let region = hubdata::boot().then(|| ("hubdata", hubdata::journal()));
    #[cfg(not(any(feature = "files", feature = "hubdata")))]
    let region: Option<(&str, Option<(Box<dyn hub_store::Flash>, u32)>)> = None;
    let Some((name, journal)) = region else { return volatile_store(None) };
    let e = match journal.map(|(f, base)| Store::open_with_base(f, base)) {
        Some(Ok(s)) => {
            info!("host store: {name} journal {:?}", s.stats());
            return s;
        }
        Some(Err(e)) => e,
        None => std::io::Error::other(format!("no journal area in the {name} partition")),
    };
    warn!("host store: {name} journal unusable ({e}); RAM only");
    #[cfg(feature = "files")]
    files::journal_unusable(e.to_string());
    volatile_store(Some(&e))
}

/// The RAM-only store (`error`: standing in for a journal that could not
/// be opened): the journal's 128 KiB with PSRAM; 32 KiB without (one
/// allocation: no-PSRAM heaps have no 128 KiB block, and the boot aborted
/// out of memory).
fn volatile_store(error: Option<&std::io::Error>) -> Store {
    let sectors = if cfg!(esp_idf_spiram) { hub_store::JOURNAL_BYTES / hub_store::SECTOR } else { 8 };
    match error {
        Some(e) => Store::unavailable_sectors(e, sectors),
        None => Store::volatile_sectors(sectors),
    }
}

/// The local NCP's backend: as the boot detected it (EZSP builds: the
/// setting, or the MG24 asked), else ZRHP; ZNP in a ZNP-only image, or
/// when set (`ncp backend znp`) in an image with both.
#[cfg_attr(feature = "ezsp", allow(unused_variables))]
fn local_backend(board: &BoardProfile) -> BackendKind {
    #[cfg(feature = "ezsp")]
    return ncp::boot_detect(board).backend;
    // The EZSP-only image: its backend whatever the NCP runs (an EmberZNet
    // too old for the host says so in its session's error).
    #[cfg(all(feature = "ezsp-backend", not(feature = "ezsp")))]
    {
        let _ = board;
        BackendKind::Ezsp
    }
    #[cfg(not(feature = "ezsp-backend"))]
    {
        let _ = board;
        let znp = cfg!(feature = "znp") && (cfg!(not(feature = "zrhp")) || settings::get("ncp_backend").as_deref() == Some("znp"));
        if znp { BackendKind::Znp } else { BackendKind::Zrhp }
    }
}

/// Why the NCP's watchdog must not reset it now (an NCP updater has it).
pub fn ncp_hold() -> Option<&'static str> {
    #[cfg(feature = "ezsp")]
    return ncp::watchdog_hold();
    #[cfg(all(feature = "ti-bsl", not(feature = "ezsp")))]
    return crate::bsl::hold().or_else(crate::tiflash::hold);
    #[cfg(feature = "gecko-stream")]
    return crate::geckoflash::hold();
    #[cfg(not(any(feature = "ezsp", feature = "ti-bsl", feature = "gecko-stream")))]
    None
}

/// Tells a zigbee-rs NCP that the update resets it next
/// ([`Hub::announce_reset`]); EmberZNet needs no notice.
pub fn announce_reset() {
    #[cfg(feature = "zrhp")]
    if let Some(h) = ZRHP.get()
        && !h.announce_reset(hub_ncp::lifecycle::ANNOUNCE_WAIT)
    {
        warn!("ncp: the NCP did not take the announced restart: a hard reset");
    }
}

/// The NCP that never answered since the start (left in its ROM loader by
/// an interrupted flash, a crashed firmware) is reset once, when nothing
/// came within `wait` (ZRHP only; in EZSP builds the boot's detection
/// resets it).
pub fn reset_if_silent(wait: std::time::Duration) {
    #[cfg(feature = "zrhp")]
    if let Some(h) = ZRHP.get()
        && radio::link().is_none()
        && h.reset_if_silent(wait)
    {
        info!("hub: the NCP was reset (silent since the start)");
    }
    // The ZNP backend resets a radio that does not answer itself.
    #[cfg(not(feature = "zrhp"))]
    let _ = wait;
}

/// The backend on the local NCP.
#[cfg_attr(not(feature = "zrhp"), allow(unused_variables))]
fn start_local(board: &BoardProfile, kind: BackendKind, claim: uart::Claim, store: Store, host_name: String) -> Backend {
    match kind {
        // A TI Z-Stack coordinator on the NCP UART (`ncp backend znp`).
        #[cfg(feature = "znp")]
        BackendKind::Znp => {
            // Boxed, as the remote radio's: the backend's code once.
            let port: hub_znp::host::DynTransport = Box::new(crate::znp::BackendPort::from_claim(claim));
            // Z-Stack's rate, not another firmware's (`NcpUart::link`).
            let line = board.uart.line_for(Protocol::Znp);
            let opts = hub_znp::coord::ZnpOptions {
                baud: line.baud,
                flow_control: line.flow,
                line: Some(Arc::new(crate::znp::BoardLine)),
                worker_stack: ZNP_WORKER_STACK,
                ..Default::default()
            };
            Backend::znp(port, hub_znp::SystemClock::default(), opts, store)
        }
        #[cfg(feature = "ezsp-backend")]
        BackendKind::Ezsp => {
            // The EZSP-only image asks nothing first (`ncp::boot_detect`
            // resets the NCP in the others): out of a bootloader the radio
            // may have sampled its entry line in at power-up (the ZB-GW03's
            // PA00 on GPIO12, low at an ESP32 reset), into its firmware.
            #[cfg(not(feature = "ezsp"))]
            crate::lines::reset_to_app();
            let port = ezsp::BackendPort::from_claim(claim);
            let link = LINK.get_or_init(Arc::default).clone();
            // EmberZNet's rate, not another firmware's (`NcpUart::link`);
            // the one an NCP answered at last, and the usual others when
            // it gives no RSTACK there (`EzspOptions::rates`).
            let line = board.uart.line_for(Protocol::Ezsp);
            let baud = ezsp::start_rate(board);
            crate::uart::set_backend_baud(baud);
            let opts = EzspOptions {
                baud,
                flow_control: line.flow,
                rates: ezsp::rates(board),
                line_rate: Some(Arc::new(ezsp::UartRate)),
                link: Some(link),
                line: Some(Arc::new(ezsp::ResetLine)),
                worker_stack: EZSP_WORKER_STACK,
                ..Default::default()
            };
            let port: DynTransport = Box::new(port);
            Backend::ezsp(port, SystemClock::default(), opts, store)
        }
        #[cfg(feature = "zrhp")]
        _ => {
            // The UART stays the backend's for the whole boot.
            std::mem::forget(claim);
            // Its first minute counts for the crash guard (ncp).
            #[cfg(feature = "ezsp")]
            ncp::guard_backend_start();
            let mut hc = HubConfig::default();
            hc.driver.host_name = host_name;
            hc.driver.lines = zrhp::lines(board);
            let r = zrh_espapp::resources::get();
            if let Some(stack) = r.zrhp_driver_stack {
                hc.driver.stack_size = stack;
            }
            if let Some(stack) = r.zrhp_lifecycle_stack {
                hc.lifecycle_stack = stack;
            }
            let rng: Rng = Arc::new(crate::entropy::fill);
            let hub = cpu::named(c"zrhp", || {
                let (rx, tx): (DynRx, DynTx) = (Box::new(zrhp::Rx::new(zrhp::Gate::Backend)), Box::new(zrhp::Tx(zrhp::Gate::Backend)));
                Hub::start(hc, rx, tx, Some(Box::new(zrhp::NcpLines)), store, rng)
            });
            let _ = ZRHP.set(hub.clone());
            Backend::zrhp(hub)
        }
        #[cfg(not(feature = "zrhp"))]
        _ => unreachable!("local_backend picks a backend of the image"),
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
            let res = zrh_espapp::resources::get();
            if let Some(stack) = res.zrhp_driver_stack {
                hc.driver.stack_size = stack;
            }
            if let Some(stack) = res.zrhp_lifecycle_stack {
                hc.lifecycle_stack = stack;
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
                worker_stack: ZNP_WORKER_STACK,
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
                worker_stack: EZSP_WORKER_STACK,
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
    #[cfg(feature = "files")]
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
    #[cfg(not(feature = "zrhp"))]
    {
        let _ = args;
        "the NCP log comes with the ZRHP backend (the zigbee-rs NCP)\r\n".into()
    }
    #[cfg(feature = "zrhp")]
    zrhp_ncp_log(args)
}

#[cfg(feature = "zrhp")]
fn zrhp_ncp_log(args: &[&str]) -> String {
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
         store: {}\r\n\
         catalog: {}\r\n",
        radio::backend().or_else(backend_kind).map_or("-", BackendKind::as_str),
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
        store_text(),
        a.catalog_unavailable.as_ref().map_or("store open".to_string(), |why| format!("!!! none: {why}")),
    );
    #[cfg(feature = "ezsp")]
    let ncp = ncp::status_text();
    #[cfg(not(feature = "ezsp"))]
    let ncp = String::new();
    radio::status_text() + &ncp + &text + &link_text() + &zrhp_text()
}

/// Where the hub's data are (`hub` on the console).
fn store_text() -> String {
    #[cfg(feature = "files")]
    return files::ram_only_reason().map_or("files region".into(), |why| format!("!!! RAM only, lost at every restart: {why}"));
    #[cfg(all(feature = "hubdata", not(feature = "files")))]
    return hubdata::ram_only_reason().map_or("hubdata partition".into(), |why| format!("!!! RAM only, lost at every restart: {why}"));
    #[cfg(not(any(feature = "files", feature = "hubdata")))]
    "RAM only".into()
}

/// The backend the hub runs on its local NCP (`ncp/update/status`).
#[cfg(any(feature = "ti-bsl", feature = "gecko-stream"))]
pub fn running_backend() -> Option<&'static str> {
    backend_kind().map(BackendKind::as_str)
}

/// The backend the hub runs on its local NCP.
fn backend_kind() -> Option<BackendKind> {
    #[cfg(feature = "ezsp")]
    return ncp::running();
    #[cfg(all(not(feature = "ezsp"), feature = "zrhp"))]
    return APP.get().map(|_| if ZRHP.get().is_some() { BackendKind::Zrhp } else { BackendKind::Znp });
    #[cfg(all(feature = "ezsp-backend", not(feature = "ezsp")))]
    return APP.get().map(|_| BackendKind::Ezsp);
    #[cfg(not(any(feature = "ezsp-backend", feature = "zrhp")))]
    APP.get().map(|_| BackendKind::Znp)
}

/// The ZRHP host core: session, NCP firmware, last error.
#[cfg(not(feature = "zrhp"))]
fn zrhp_text() -> String {
    String::new()
}

/// The ZRHP host core: session, NCP firmware, last error.
#[cfg(feature = "zrhp")]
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
#[cfg(not(feature = "ezsp-backend"))]
fn link_text() -> String {
    String::new()
}

/// The EZSP link: sessions, the last start's phases, counters, and the
/// configuration values that did not fit the NCP.
#[cfg(feature = "ezsp-backend")]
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
