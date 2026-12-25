//! zigbee-rs-hub on the ESP32-S31 (Espressif ESP32-S31-Function-CoreBoard-1),
//! step H4 of the hosted S31 track (docs/esp32-s31.md): the hub
//! application on ESP-IDF v6.1.1 with the **zigbee-rs ZRHP NCP in process**
//! on the S31's own 802.15.4 radio ([`ncp`]: core 1, its state in PSRAM,
//! its journals in `zbnv`), connected to the hub's normal ZRHP host through
//! an in-memory pipe; gigabit Ethernet first, the Wi-Fi station optional.
//! Bring-up: H0 boots on the board; H4 is built, not run (docs/esp32-s31.md,
//! hardware gates).
//!
//! Boot order ([`main`]):
//!
//! 1. the Rust heap in PSRAM, the panic recorders, the logger with the log
//!    ring, NVS settings, a boot report (chip, memory, partitions);
//! 2. the hub ([`start_hub`] on a thread of its own, joined): the
//!    in-process NCP started and waited for ([`ncp::start`]), then the
//!    application on the ZRHP backend over it (or, when the NCP did not
//!    start, on the absent-radio stub with the reason, [`radio`]); with
//!    the setting `radio` = `usb`, on a Zigbee dongle at the USB host port
//!    instead ([`dongle`], [`usb`]: ZRHP or EZSP, detected), its
//!    data in the `hubdata` journal ([`hubdata`]), the catalog there too,
//!    the API token from an entropy source ([`entropy`]);
//! 3. the console on the USB-Serial-JTAG port ([`console`]: `token`,
//!    `link confirm`, …);
//! 4. the network on the main task for the rest of the boot ([`net`]):
//!    Ethernet (RGMII, YT8531, DHCP), the Wi-Fi station when one is stored,
//!    mDNS (`zrh-s31-fcb1-xxxx.local`), the HTTP server (web UI, `/api`)
//!    at the first address, and the BOOT button ([`button`]: held 3–10 s,
//!    the link button that gives a waiting client the API token).
//!
//! The NCP's state is in PSRAM's `.ext_ram.bss`, so ESP-IDF does not
//! start without the PSRAM (sdkconfig.defaults).

mod api;
mod board;
mod button;
mod coex;
mod console;
mod dongle;
mod entropy;
mod eth;
mod flashtest;
mod hubdata;
mod ncp;
mod net;
mod platform;
mod radio;
mod settings;
mod usb;
#[cfg(feature = "wifi")]
mod wifi;

use std::ffi::CStr;
use std::sync::{Arc, Mutex, OnceLock};

use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::sys;
use hub_app::{App, AppConfig, CatalogSetup};
use log::{error, info, warn};
use zrh_espapp::{alloc, cpanic, cpu};

#[global_allocator]
static HEAP: alloc::PreferPsram = alloc::PreferPsram;

/// The running application.
static APP: OnceLock<App> = OnceLock::new();

/// Stack of the hub's start (internal RAM, given back when it is done), as
/// the gateways' (`firmware/gateway/src/hub.rs`).
const START_STACK: usize = 12 * 1024;
/// The application thread's stack: not the PSRAM profile's `app_stack`,
/// which is sized to the Xtensa images' checked paths
/// (`tools/stack-check.py` reads no RISC-V frames).
const APP_STACK: usize = 40 * 1024;

/// `CONFIG_APP_PROJECT_VER` (`zrh-s31hub-<version>`).
pub fn app_version() -> String {
    let d = unsafe { &*sys::esp_app_get_description() };
    unsafe { CStr::from_ptr(d.version.as_ptr()) }.to_string_lossy().into_owned()
}

/// The ESP-IDF the image is built with.
pub fn idf_version() -> String {
    unsafe { CStr::from_ptr(sys::esp_get_idf_version()) }.to_string_lossy().into_owned()
}

fn main() {
    sys::link_patches();
    alloc::init();
    cpanic::init();
    zrh_espapp::logs::init_logger();
    hub_coord::thread::set_namer(cpu::task_name);
    log::log!(
        cpanic::boot_log_level(),
        "zrh-s31hub {} on {} (commit {}), ESP-IDF {}, reset: {}",
        env!("CARGO_PKG_VERSION"),
        board::NAME,
        cpanic::COMMIT,
        idf_version(),
        cpanic::reset_kind()
    );
    if let Some(p) = cpanic::last() {
        warn!("last ESP-IDF panic: {p}");
    }
    if let Some(p) = cpanic::last_panic() {
        warn!("previous boot panicked: {p}");
    }
    settings::open();
    boot_report();
    // The two app slots: this image confirms itself (no trial logic yet).
    unsafe { sys::esp_ota_mark_app_valid_cancel_rollback() };
    let sys_loop = match EspSystemEventLoop::take() {
        Ok(l) => l,
        Err(e) => {
            error!("event loop: {e}: no network");
            loop {
                std::thread::sleep(std::time::Duration::from_secs(3600));
            }
        }
    };
    if zrh_espapp::resources::app_allowed() {
        let spawned = cpu::like_caller(|| hub_coord::thread::spawn("hub-start", START_STACK, start_hub));
        match spawned {
            Ok(h) => {
                let _ = h.join();
            }
            Err(e) => error!("hub not started: no thread for its start ({e})"),
        }
    } else {
        error!("{}", no_psram());
    }
    info!("{}", memory_report());
    console::start();
    // Lost updates between the two HP cores on PSRAM would corrupt the Rust
    // heap's reference counts: measured once per boot (a hardware gate).
    let _ = hub_coord::thread::spawn("atomics", 4096, || info!("atomics check:\r\n{}", cpu::atomics()));
    net::run(net::Parts {
        sys_loop,
        #[cfg(feature = "wifi")]
        modem: esp_idf_svc::hal::peripherals::Peripherals::take().ok().map(|p| p.modem),
    })
}

/// Chip, memory and partitions, once at boot.
fn boot_report() {
    // The chip revision is in ESP-IDF's own boot lines (no binding for it).
    let mut flash: u32 = 0;
    unsafe { sys::esp_flash_get_size(core::ptr::null_mut(), &mut flash) };
    let psram = unsafe { sys::heap_caps_get_total_size(sys::MALLOC_CAP_SPIRAM) };
    info!(
        "chip: ESP32-S31 package {}, {} cores; flash {} MiB; PSRAM {} KiB (the board has {} MiB)",
        unsafe { sys::esp_efuse_get_pkg_ver() },
        sys::CONFIG_FREERTOS_NUMBER_OF_CORES,
        flash / (1024 * 1024),
        psram / 1024,
        board::host::PSRAM_MB
    );
    for label in [c"zbnv", c"hubdata", c"coredump", c"otadata", c"scratch"] {
        match zrh_espapp::flash::partition(label) {
            Some(p) => {
                let p = unsafe { &*p };
                info!("partition {}: 0x{:06X}, {} KiB", label.to_string_lossy(), p.address, p.size / 1024)
            }
            None => warn!("partition {}: none (flash partitions.csv: docs/esp32-s31.md)", label.to_string_lossy()),
        }
    }
    info!("{}", memory_report());
}

/// Internal RAM and PSRAM free now and at their lowest.
pub fn memory_report() -> String {
    let (free, min) = zrh_espapp::logs::dram_heap();
    let ps = |f: fn(u32) -> usize| f(sys::MALLOC_CAP_SPIRAM) / 1024;
    format!(
        "memory: internal {} KiB free (least {} KiB), PSRAM {} KiB free",
        free / 1024,
        min / 1024,
        ps(|c| unsafe { sys::heap_caps_get_free_size(c) })
    )
}

fn no_psram() -> String {
    "PSRAM not detected: the hub application (web UI, API) is not started".into()
}

/// The API token (generated at the first boot from an entropy source).
fn token() -> String {
    settings::get("api_token").unwrap_or_else(|| {
        let t = entropy::token();
        if let Err(e) = settings::set("api_token", Some(&t)) {
            warn!("API token not stored: {e}");
        }
        t
    })
}

/// The hub's backend: its ZRHP host on the in-process NCP, or (the NCP did
/// not start) the absent-radio stub with the reason; with `radio` = `usb`,
/// the backend on the USB dongle ([`dongle`]: the in-process NCP and the
/// S31's 802.15.4 radio stay off).
fn backend(store: hub_store::Store) -> hub_app::Backend {
    if dongle::source() == dongle::Source::Usb {
        return dongle::backend(store);
    }
    coex::apply();
    let (rx, tx) = match ncp::start() {
        Ok(ends) => ends,
        Err(why) => {
            error!("hub: no Zigbee radio: {why}");
            return radio::backend(store, format!("the in-process NCP did not start: {why}"));
        }
    };
    let r = zrh_espapp::resources::get();
    let mut cfg = hub_ncp::lifecycle::HubConfig::default();
    cfg.driver.host_name = format!("zigbee-rs-hub {}", env!("CARGO_PKG_VERSION"));
    // The pipe has no line: one entry, never switched.
    cfg.driver.lines = vec![hub_ncp::transport::Line::BR_DEFAULT];
    if let Some(stack) = r.zrhp_driver_stack {
        cfg.driver.stack_size = stack;
    }
    if let Some(stack) = r.zrhp_lifecycle_stack {
        cfg.lifecycle_stack = stack;
    }
    let rng: hub_ncp::Rng = Arc::new(entropy::fill);
    let control: Box<dyn hub_ncp::transport::NcpControl> = Box::new(ncp::Control);
    let hub = cpu::named(c"zrhp", || hub_ncp::Hub::start(cfg, rx, tx, Some(control), store, rng));
    ncp::set_hub(hub.clone());
    let mut backend = hub_app::Backend::zrhp(hub);
    // No PTA: Wi-Fi and 802.15.4 share the S31's RF under ESP-IDF's own
    // coexistence (sdkconfig.defaults), not the NCP's `coex_enable`.
    backend.radio = None;
    backend
}

/// Starts the application on the in-process NCP (the start thread).
#[inline(never)]
fn start_hub() {
    let api_token = token();
    let store = hubdata::open_store();
    let backend = backend(store);
    let r = zrh_espapp::resources::get();
    let mut cfg = AppConfig {
        hub_name: format!("zigbee-rs-hub {} ({})", app_version(), board::NAME),
        api_token,
        stack_size: APP_STACK,
        admin_stack: r.admin_stack,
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
        join_min_free: r.join_min_free,
        load_min_free: r.load_min_free,
        inbound: hub_app::InboundLimits::of(r),
        job_worker: r.job_worker,
        platform: Some(Arc::new(platform::S31)),
        link: Some(link_button()),
        ..Default::default()
    };
    let catalog = match hubdata::catalog() {
        Ok(f) => Some(CatalogSetup {
            full_default: r.psram_bytes > 0,
            ..CatalogSetup::new(Arc::new(Mutex::new(Box::new(f))))
        }),
        Err(why) => {
            warn!("catalog: none: {why}");
            cfg.catalog_unavailable = Some(why);
            None
        }
    };
    zrh_espapp::init_lwip();
    let app = cpu::named(c"hub-app", || App::start_backend(backend, cfg, catalog));
    let _ = APP.set(app);
    info!("hub: application started; radio: {}", radio_summary());
}

/// The radio in one line (the console's `hub`, the start's log).
pub fn radio_summary() -> String {
    match dongle::source() {
        dongle::Source::Inproc => ncp::summary(),
        dongle::Source::Usb => dongle::summary(),
    }
}

/// The link button (`hub/link/start`): the BOOT button held 3–10 s
/// (`button`) or the console's `link confirm`.
fn link_button() -> Arc<hub_app::LinkButton> {
    let link = Arc::new(hub_app::LinkButton::new(button::LINK_PRESS));
    zrh_espapp::setup::set_link(link.clone());
    link
}

/// The HTTP server (web UI, API), once per boot, at the first address.
pub fn start_server() {
    static STARTED: Mutex<bool> = Mutex::new(false);
    let mut started = STARTED.lock().unwrap();
    if *started {
        return;
    }
    let server = match APP.get().cloned() {
        Some(app) => zrh_espapp::http::api_server(app),
        None if !zrh_espapp::resources::app_allowed() => {
            zrh_espapp::http::wrong_image_server("psram_missing", no_psram())
        }
        None => return,
    };
    match server {
        Ok(s) => {
            // Runs for the rest of the boot.
            std::mem::forget(s);
            *started = true;
            info!("api: http://<address>/ (web UI), ws://<address>/api; {}", memory_report());
        }
        Err(e) => warn!("api server: {e}"),
    }
}
