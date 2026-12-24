//! Spike: zigbee-rs-hub alone on an ESP32-C5 (ESP32-C5-DevKitC-1,
//! docs/esp32-c5.md): firmware/s31hub's H4 build (docs/esp32-s31.md) on a
//! single-core chip, to compare the "hub with the NCP in process" design on
//! a much smaller part. The hub application on ESP-IDF v6.1.1 with the
//! **zigbee-rs ZRHP NCP in process** on the C5's own 802.15.4 radio
//! ([`ncp`]: its state in PSRAM, its journals in `zbnv`), connected to the
//! hub's normal ZRHP host through an in-memory pipe; the Wi-Fi station is
//! the only network, sharing the 2.4 GHz RF with 802.15.4 ([`coex`]).
//!
//! The in-process NCP, the console API, `flashtest`, `hubdata`, the
//! entropy source, settings and the button are firmware/s31hub's sources
//! (`#[path]` modules: one copy of the code); this crate has the board, the
//! network (Wi-Fi only), the console, the platform and the coexistence.
//!
//! Boot order ([`main`]), as on the S31:
//!
//! 1. the Rust heap in PSRAM, the panic recorders, the logger, NVS
//!    settings, a boot report;
//! 2. the 802.15.4 coexistence priorities ([`coex::apply`]), then the hub
//!    ([`start_hub`]): the in-process NCP started and waited for, then the
//!    application on its ZRHP backend (or on the absent-radio stub with
//!    the reason, [`radio`]);
//! 3. the console on the USB-Serial-JTAG port;
//! 4. the network on the main task ([`net`]): the Wi-Fi station when one
//!    is stored, mDNS, the HTTP server at the first address, the BOOT
//!    button.

#[path = "../../s31hub/src/api.rs"]
mod api;
mod board;
#[path = "../../s31hub/src/button.rs"]
mod button;
mod coex;
mod console;
#[path = "../../s31hub/src/entropy.rs"]
mod entropy;
#[path = "../../s31hub/src/flashtest.rs"]
mod flashtest;
#[path = "../../s31hub/src/hubdata.rs"]
mod hubdata;
#[path = "../../s31hub/src/ncp/mod.rs"]
mod ncp;
mod net;
mod platform;
#[path = "../../s31hub/src/radio.rs"]
mod radio;
#[path = "../../s31hub/src/settings.rs"]
mod settings;
#[cfg(feature = "boot-trace")]
mod trace;
mod wifi;

use std::ffi::CStr;
use std::sync::{Arc, Mutex, OnceLock};

use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::sys;
use hub_app::{App, AppConfig, CatalogSetup};
use log::{error, info, warn};
use zrh_espapp::{alloc, cpanic, cpu};

/// A bring-up trace step (feature `boot-trace`, [`trace`]).
macro_rules! step {
    ($t:expr) => {
        #[cfg(feature = "boot-trace")]
        trace::step($t);
    };
}

#[global_allocator]
static HEAP: alloc::PreferPsram = alloc::PreferPsram;

/// The running application.
static APP: OnceLock<App> = OnceLock::new();

/// Stack of the hub's start (internal RAM, given back when it is done).
const START_STACK: usize = 12 * 1024;

/// `CONFIG_APP_PROJECT_VER` (`zrh-c5hub-<version>`).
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
    #[cfg(feature = "boot-trace")]
    trace::arm();
    step!(b'A');
    #[cfg(feature = "boot-trace")]
    trace::start_heartbeat();
    alloc::init();
    cpanic::init();
    step!(b'B');
    zrh_espapp::logs::init_logger();
    hub_coord::thread::set_namer(cpu::task_name);
    log::log!(
        cpanic::boot_log_level(),
        "zrh-c5hub {} on {} (commit {}), ESP-IDF {}, reset: {}",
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
    step!(b'C');
    settings::open();
    step!(b'D');
    boot_report();
    step!(b'E');
    let sys_loop = match EspSystemEventLoop::take() {
        Ok(l) => l,
        Err(e) => {
            error!("event loop: {e}: no network");
            loop {
                std::thread::sleep(std::time::Duration::from_secs(3600));
            }
        }
    };
    step!(b'F');
    coex::apply();
    step!(b'G');
    // Bring-up: with `hold-start` the console runs first and the hub (with
    // the radio) starts only on its `start`, so a boot that loses the USB
    // console can be bisected.
    if cfg!(feature = "hold-start") {
        console::start();
        info!("hold-start: `start` on the console starts the hub and the radio; {}", memory_report());
        step!(b'H');
        console::wait_start();
        step!(b'S');
    }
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
    step!(b'I');
    info!("{}", memory_report());
    if !cfg!(feature = "hold-start") {
        console::start();
    }
    step!(b'J');
    net::run(net::Parts { sys_loop, modem: esp_idf_svc::hal::peripherals::Peripherals::take().ok().map(|p| p.modem) })
}

/// Chip, memory and partitions, once at boot.
fn boot_report() {
    let mut flash: u32 = 0;
    unsafe { sys::esp_flash_get_size(core::ptr::null_mut(), &mut flash) };
    let psram = unsafe { sys::heap_caps_get_total_size(sys::MALLOC_CAP_SPIRAM) };
    let internal = unsafe { sys::heap_caps_get_total_size(sys::MALLOC_CAP_INTERNAL) };
    info!(
        "chip: ESP32-C5 package {}, {} core; flash {} MiB; PSRAM {} KiB (the board has at least {} MiB); \
         internal heap {} KiB",
        unsafe { sys::esp_efuse_get_pkg_ver() },
        sys::CONFIG_FREERTOS_NUMBER_OF_CORES,
        flash / (1024 * 1024),
        psram / 1024,
        board::host::PSRAM_MB_MIN,
        internal / 1024
    );
    for label in [c"zbnv", c"hubdata", c"coredump", c"scratch"] {
        match zrh_espapp::flash::partition(label) {
            Some(p) => {
                let p = unsafe { &*p };
                info!("partition {}: 0x{:06X}, {} KiB", label.to_string_lossy(), p.address, p.size / 1024)
            }
            None => warn!("partition {}: none (flash partitions.csv: docs/esp32-c5.md)", label.to_string_lossy()),
        }
    }
    info!("{}", memory_report());
}

/// Internal RAM and PSRAM free now and at their lowest, and the internal
/// heap's largest block.
pub fn memory_report() -> String {
    let (free, min) = zrh_espapp::logs::dram_heap();
    let largest = unsafe { sys::heap_caps_get_largest_free_block(sys::MALLOC_CAP_INTERNAL | sys::MALLOC_CAP_8BIT) };
    let ps = |f: fn(u32) -> usize| f(sys::MALLOC_CAP_SPIRAM) / 1024;
    format!(
        "memory: internal {} KiB free (least {} KiB, largest block {} KiB), PSRAM {} KiB free (least {} KiB)",
        free / 1024,
        min / 1024,
        largest / 1024,
        ps(|c| unsafe { sys::heap_caps_get_free_size(c) }),
        ps(|c| unsafe { sys::heap_caps_get_minimum_free_size(c) })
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
/// not start) the absent-radio stub with the reason.
fn backend(store: hub_store::Store) -> hub_app::Backend {
    if console::no_radio() {
        return radio::backend(store, "the radio is held off on the console (`start noradio`)".into());
    }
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
    // No PTA: Wi-Fi and 802.15.4 share the C5's RF under ESP-IDF's software
    // coexistence (`coex`), not the NCP's `coex_enable`.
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
        stack_size: r.app_stack,
        admin_stack: r.admin_stack,
        builtin_catalog: r.builtin_catalog,
        kept_map_bytes: r.kept_map_bytes,
        passive_paths: r.passive_paths,
        paths_reply_bytes: r.paths_reply_bytes(),
        health_devices: r.health_devices,
        health_hours: r.health_hours,
        max_devices: r.max_devices,
        diag_frames: r.diag_frames,
        diag_frames_bytes: r.diag_frames_bytes,
        join_min_free: r.join_min_free,
        inbound: hub_app::InboundLimits::of(r),
        job_worker: r.job_worker,
        platform: Some(Arc::new(platform::C5)),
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
    info!("hub: application started; radio: {}", ncp::summary());
}

/// The link button (`hub/link/start`): the BOOT button held 3–10 s or the
/// console's `link confirm`.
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
            std::mem::forget(s);
            *started = true;
            info!("api: http://<address>/ (web UI), ws://<address>/api; {}", memory_report());
        }
        Err(e) => warn!("api server: {e}"),
    }
}
