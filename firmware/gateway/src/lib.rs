//! zigbee-rs-hub gateway firmware for host boards described by a
//! [`BoardProfile`]: the SONOFF Dongle Max (Dongle-M: classic ESP32 +
//! EFR32MG24 with SONOFF's EmberZNet NCP or, once the hub replaced it, the
//! zigbee-rs ZRHP NCP; Ethernet) and, untested, the SMLIGHT SLZB-06 family
//! (classic ESP32 without PSRAM, LAN8720, EmberZNet) and the lite
//! edition's HamGeek HMG-01 Plus (4 MB classic ESP32 without PSRAM,
//! LAN8720, CC2652P7 with the zigbee-rs ZRHP NCP; feature `lite`,
//! `firmware/lite`, `docs/lite-edition.md`) and, field-tested, the SONOFF
//! Zigbee Bridge Pro (classic ESP32 with 2 MB PSRAM, Wi-Fi only, CC2652P1F
//! on Z-Stack: `lite-znp` built with PSRAM support, `firmware/zbbp`,
//! `docs/zbbridge-pro.md`) and, field-tested, the AVATTO GW90-TI (the HMG-01
//! Plus's wiring on 16 MB, no usable PSRAM: `lite-znp` with `catalog-full`
//! and `ota-store` on its 16 MB safeboot table, `firmware/gw90`,
//! `docs/avatto-gw90.md`) and, untested, the SONOFF Dongle Max CC2674P10
//! (Dongle-MP10: ESP32-S3R8 with 8 MB octal PSRAM, a CC2674P10 on Z-Stack,
//! the WCH CH390 SPI Ethernet; `znp` and `ti-bsl` with `eth-ch390` on the
//! 16 MB safeboot table, `firmware/mp10`, `docs/sonoff-dongle-mp10.md`).
//! The Thread BR board
//! keeps its own firmware (`firmware/hub`); what both need from ESP-IDF
//! for the hub application is shared (`firmware/espapp`).
//!
//! Boot order ([`run`]):
//!
//! 1. the NCP lines released ([`lines::init`]): on the Dongle-M GPIO12
//!    (MG24 bootloader entry, the ESP32's MTDI flash-voltage strap) low and
//!    GPIO15 (MG24 nRESET) high, before anything else;
//! 2. the Rust heap in PSRAM, the panic recorders, the logger with the log
//!    ring, console, settings ([`settings`], own NVS namespace, never
//!    erased), boot report: chip, memory, partitions, `files`, straps, last
//!    panic ([`esp`]);
//! 3. the NCP UART at the profile's rate ([`uart`]) and an MG24 reset into
//!    its application;
//! 4. the hub ([`hub`], started on a thread of its own and joined: the
//!    main task's 8 KiB stack stays the console's): on a remote radio over
//!    TCP ([`radio`]: the MG24 held in reset), or the backend chosen
//!    ([`ncp`]: the setting, or the MG24 asked: EZSP, ZRHP, or its Gecko
//!    bootloader after an update that did not finish), the application on
//!    it over the NCP UART, its data on SONOFF's `files` partition, claimed
//!    at the first boot ([`files`]; RAM only if that is refused), the API
//!    token from an entropy source ([`entropy`]), the `storage/*`,
//!    `firmware/*` ([`update`]: self-update into the other app slot) and
//!    `ncp/*` requests ([`ncp`]: the MG24's firmware replaced through its
//!    Gecko bootloader), MQTT;
//! 5. network: Ethernet, Wi-Fi station as the fallback, the setup access
//!    point when neither comes up ([`net`]); the HTTP server (web UI,
//!    WebSocket API, the setup page) once an interface has an address or
//!    the access point opens;
//! 6. LED and button ([`led`]: short press = permit join, or the setup
//!    page's confirmation), then the console on the calling thread
//!    ([`console`], with Improv Serial), with the way back to SONOFF's
//!    application in `ota_0` ([`slots`]).
//!
//! With the feature `znp` the hub runs on the ZNP backend ([`znp`]: a TI
//! Z-Stack 3.x.0 coordinator on the NCP UART), without asking the NCP: in
//! an image without `zrhp` always (`zrh-lite-znp`), else with the setting
//! `ncp backend znp`.
//!
//! With `ezsp-backend` and without `ezsp` (`lite-ezsp`, `zrh-gw03`) the
//! hub runs on the EZSP backend, also without asking the NCP.
//!
//! Cargo features pick the parts: `zrhp` ([`zrhp`]), `znp` ([`znp`]),
//! `ezsp-backend` ([`ezsp`], [`gecko`]), `ezsp` (also [`ncp`]),
//! `files` ([`files`], [`slots`]), `self-update` ([`update`]), `mqtt`,
//! `hubdata` ([`hubdata`]), `safeboot` ([`safeboot`]: updates through the
//! updater of the lite edition's safeboot table), `ti-bsl` ([`bsl`],
//! [`tiflash`]) and `gecko-stream` ([`geckoflash`]);
//! the 16 MB gateways' images have the default set, the lite edition
//! `lite` with `zrhp` and `ti-bsl` (`zrh-lite`), `lite-znp` (`lite` with
//! `znp`, `ti-bsl` and its device limit: `zrh-lite-znp`) or `lite-ezsp`
//! (`lite` with `ezsp-backend`, `gecko-stream` and its device limit:
//! `zrh-gw03`).
//!
//! `restart bringup` boots once without the hub: the bring-up console
//! with the MG24 probes ([`ezsp`], [`gecko`]). An image built for PSRAM
//! that finds none does not start the hub either (a page says why); an
//! image built without PSRAM support (`firmware/slzb06`) runs it in the
//! no-PSRAM profile (`docs/no-psram.md`), its HTTP server started at boot.
//!
//! The 16 MB gateways keep their stock partition table; the lite edition
//! runs on its own (`firmware/lite/partitions-safeboot.csv`; the GW90-TI's
//! `firmware/gw90/partitions.csv`). No Bluetooth
//! (off in sdkconfig, its RAM stays with the heap) and no network access to
//! the MG24 UART (a remote radio is a client connection to another device's
//! bridge).

#[cfg(feature = "ti-bsl")]
pub mod bsl;
pub mod console;
pub mod entropy;
pub mod esp;
#[cfg(esp32)]
pub mod eth;
// The S3 boards' SPI Ethernet under the same name (one Ethernet per image).
#[cfg(all(not(esp32), feature = "eth-ch390"))]
#[path = "eth_ch390.rs"]
pub mod eth;
#[cfg(feature = "ezsp-backend")]
pub mod ezsp;
#[cfg(feature = "files")]
pub mod files;
#[cfg(feature = "ezsp-backend")]
pub mod gecko;
#[cfg(feature = "gecko-stream")]
pub mod geckoflash;
pub mod hub;
#[cfg(feature = "hubdata")]
pub mod hubdata;
pub mod led;
pub mod lines;
#[cfg(feature = "ezsp")]
pub mod ncp;
pub mod net;
pub mod platform;
pub mod radio;
#[cfg(any(feature = "ti-bsl", feature = "gecko-stream"))]
pub mod radio_update;
#[cfg(feature = "safeboot")]
pub mod safeboot;
pub mod settings;
#[cfg(feature = "files")]
pub mod slots;
pub mod uart;
#[cfg(feature = "self-update")]
pub mod update;
#[cfg(feature = "ti-bsl")]
pub mod tiflash;
#[cfg(feature = "zrhp")]
pub mod zrhp;
#[cfg(feature = "znp")]
pub mod znp;

/// The host protocol of the radio firmware a backend talks to: its line
/// settings are [`hub_core::profile::NcpUart::link`]`(protocol(kind))`.
pub fn protocol(kind: hub_coord::BackendKind) -> hub_core::profile::Protocol {
    use hub_coord::BackendKind as K;
    use hub_core::profile::Protocol as P;
    match kind {
        K::Zrhp => P::Zrhp,
        K::Ezsp => P::Ezsp,
        K::Znp => P::Znp,
    }
}

#[cfg(not(any(feature = "zrhp", feature = "znp", feature = "ezsp-backend")))]
compile_error!("the gateway firmware needs a coordinator backend: feature zrhp (also with ezsp), znp or ezsp-backend");
// Without `ezsp` (the MG24's backend detection) nothing chooses between
// the EZSP backend and another one: `ezsp-backend` is the image's only.
#[cfg(all(feature = "ezsp-backend", not(feature = "ezsp"), any(feature = "zrhp", feature = "znp")))]
compile_error!("feature ezsp-backend without ezsp is the EZSP-only image (lite-ezsp): without zrhp or znp");
// One radio flasher per image: the MG24's (`ezsp`, its `files` store), the
// TI ROM bootloader's (`ti-bsl`) or the streamed Gecko one.
#[cfg(all(feature = "gecko-stream", any(feature = "ezsp", feature = "ti-bsl")))]
compile_error!("feature gecko-stream is the EZSP-only image's radio flasher: without ezsp or ti-bsl");
// `Resources::LITE_ZNP` leaves no room for the ZRHP host core.
#[cfg(all(feature = "lite-znp", feature = "zrhp"))]
compile_error!("feature lite-znp is the ZNP-only lite image: without zrhp");

use std::sync::OnceLock;
use std::time::Duration;

use esp_idf_svc::hal::peripherals::Peripherals;
use hub_core::profile::BoardProfile;
use log::{error, info, warn};
use zrh_espapp::{alloc, cpanic};

#[global_allocator]
static HEAP: alloc::PreferPsram = alloc::PreferPsram;

/// The board as running (profile + overrides).
pub static BOARD: OnceLock<BoardProfile> = OnceLock::new();

/// The image's own profile, without overrides (`board set` checks against
/// it). Kept here rather than looked up in `hub_core::profile::ALL`, which
/// would link every board's profile into every image.
pub static SHIPPED: OnceLock<&'static BoardProfile> = OnceLock::new();

/// The running board.
pub fn board() -> &'static BoardProfile {
    BOARD.get().expect("board set at boot")
}

/// Restart the host.
pub fn restart() -> ! {
    std::thread::sleep(Duration::from_millis(100));
    unsafe { esp_idf_svc::sys::esp_restart() }
}

const BRINGUP_ONCE: u32 = u32::from_le_bytes(*b"BRU1");
/// `restart bringup`: survives `esp_restart` (random after power-on),
/// cleared on use.
#[unsafe(link_section = ".rtc_noinit")]
static mut ONE_SHOT: u32 = 0;
static BRINGUP: OnceLock<bool> = OnceLock::new();

/// This boot runs without the hub (`restart bringup`).
pub fn bringup() -> bool {
    BRINGUP.get().copied().unwrap_or(false)
}

/// Restart once without the hub.
pub fn restart_bringup() -> ! {
    unsafe { (&raw mut ONE_SHOT).write_volatile(BRINGUP_ONCE) };
    restart()
}

/// The firmware's `main`.
pub fn run(profile: &'static BoardProfile) -> ! {
    start(profile);
    console::run()
}

/// Everything before the console, out of line: its frame is not on the
/// main task's stack under the console's commands
/// (tools/check-gateway-stacks.sh).
#[inline(never)]
fn start(profile: &'static BoardProfile) {
    esp_idf_svc::sys::link_patches();
    // First: NCP lines released (GPIO12 low on the Dongle-M).
    let early = lines::init(profile);
    console::route(profile.console);
    alloc::init();
    cpanic::init();
    zrh_espapp::logs::init_logger();
    hub_coord::thread::set_namer(zrh_espapp::cpu::task_name);
    console::init(profile.console);
    let _ = BRINGUP.set(unsafe { (&raw mut ONE_SHOT).replace(0) } == BRINGUP_ONCE);
    log::log!(
        cpanic::boot_log_level(),
        "zrh-gateway {} on {}{} (commit {}), reset: {}",
        env!("CARGO_PKG_VERSION"),
        profile.name,
        if bringup() { " (bring-up boot)" } else { "" },
        cpanic::COMMIT,
        cpanic::reset_kind()
    );
    if let Err(e) = early {
        error!("NCP control lines: {e}");
    }
    settings::open();

    let _ = SHIPPED.set(profile);
    let mut board = *profile;
    if let Some(o) = settings::get("board") {
        // Escape hatch: the button held at power-up or reset boots with the
        // profile's wiring (`board clear` then removes the overrides).
        if profile.button.as_ref().is_some_and(|b| led::held_at_boot(profile.host, b)) {
            warn!("button held at boot: board overrides {o:?} ignored for this boot (`board clear` removes them)");
        } else {
            match board.apply(&o) {
                Ok(()) => info!("board overrides applied: {o}"),
                Err(e) => error!("board overrides {o:?} ignored: {e}"),
            }
        }
    }
    let _ = BOARD.set(board);
    if board.control != profile.control
        && let Err(e) = lines::init(&board)
    {
        error!("NCP control lines: {e}");
    }
    for line in esp::boot_report(&board) {
        info!("{line}");
    }
    if board.untested {
        warn!("{}: untested board profile (pins from vendor sources, not run on a unit)", board.name);
    }
    if let Some(p) = cpanic::last() {
        warn!("last ESP-IDF panic: {p}");
    }
    if let Some(p) = cpanic::last_panic() {
        warn!("previous boot panicked: {p}");
    }
    // The lite edition on its safeboot table: the updater's last request,
    // the quick resets and the crash loop (each may boot the updater).
    #[cfg(feature = "safeboot")]
    {
        safeboot::init();
        safeboot::at_boot();
        safeboot::crash_loop();
    }

    match uart::init(&board.uart, board.uart.line.baud) {
        Ok(()) => info!("NCP UART{}: tx {} rx {} at {} Bd, no flow control", board.uart.port, board.uart.tx, board.uart.rx, board.uart.line.baud),
        Err(e) => error!("NCP UART: {e}"),
    }
    // The hub before the network: the HTTP server starts with the first
    // address. As the stock firmware, the NCP starts from a reset into its
    // application (also leaves a bootloader entered before a host
    // restart): the hub's backend detection makes it (`ncp::boot_detect`),
    // except for a zigbee-rs NCP that runs and answers, whose log waits
    // for the backend's LOG credit; without the hub, here.
    let app_allowed = zrh_espapp::resources::app_allowed();
    if bringup() || !app_allowed {
        lines::reset_to_app();
    }
    if bringup() {
        info!("bring-up boot: the hub does not start (`restart` boots it again)");
    } else if !app_allowed {
        error!("{}", no_psram());
    } else {
        info!("before the hub: {}", esp::memory_report());
        // On a thread of its own: the main task's stack is too small for it.
        hub::start_joined(&board);
    }
    info!("{}", esp::memory_report());

    match Peripherals::take() {
        Ok(p) => net::start(
            net::NetParts {
                modem: p.modem,
                #[cfg(esp32)]
                eth: eth::EthParts::from_profile(
                    &board.ethernet,
                    p.mac,
                    (p.pins.gpio19, p.pins.gpio21, p.pins.gpio22, p.pins.gpio25, p.pins.gpio26, p.pins.gpio27),
                    p.pins.gpio0,
                    p.pins.gpio17,
                ),
                #[cfg(all(not(esp32), feature = "eth-ch390"))]
                eth: eth::EthParts::from_profile(&board.ethernet),
            },
            move |up| on_network(up, app_allowed),
            move || on_setup_ap(app_allowed),
        ),
        Err(e) => error!("peripherals: {e}"),
    }
    // Without PSRAM the server's 8 KiB stack and sessions come from the
    // internal heap: taken now, while it is in one piece (at the first
    // address Wi-Fi's start had left no block that large). It listens on
    // every interface; the network's coming up only starts SNTP then.
    if cfg!(not(esp_idf_spiram)) && app_allowed && hub::APP.get().is_some() {
        unsafe { esp_idf_svc::sys::esp_netif_init() };
        start_server(app_allowed);
    }
    led::start(&board);
    // The lite edition on its safeboot table: an image the updater put on
    // trial confirms itself once healthy (an interface up, the app
    // answering), else restarts unconfirmed and the updater puts the last
    // good release back; one installed over USB is recorded as good.
    #[cfg(feature = "safeboot")]
    if safeboot::present() {
        safeboot::confirm_when_healthy(safeboot::healthy);
    } else {
        confirm_now();
    }
    #[cfg(not(feature = "safeboot"))]
    confirm_now();
    // Without the EZSP builds' detection (which resets the NCP at boot): a
    // radio that never answers (left in its ROM bootloader) is reset once.
    if cfg!(not(feature = "ezsp")) && !bringup() {
        hub::reset_if_silent(std::time::Duration::from_secs(10));
    }
    main_stack_report();
}

/// The main task's least free stack after the start-up (the console keeps
/// running on it): a warning when little is left. The hub starts on a
/// thread of its own (`hub::start_joined`); `tools/stack-check.py` checks
/// the main task's deepest static path in CI.
fn main_stack_report() {
    let size = esp_idf_svc::sys::CONFIG_ESP_MAIN_TASK_STACK_SIZE as usize;
    let left = zrh_espapp::logs::stack_high_water();
    if left < 1536 {
        warn!("main task: {left} B of its {size} B stack never used after the start-up: little left for the console");
    } else {
        info!("main task: {} B of its {size} B stack used by the start-up", size.saturating_sub(left));
    }
}

/// Only a bootloader with app rollback puts an image on trial
/// (PENDING_VERIFY); then this confirms it once the core runs. Anything
/// else is left as is (SONOFF's bootloader very likely has no rollback:
/// docs/dongle-max.md). A table without `otadata` (the lite edition's
/// 0.5.0 interim table) has no trial to confirm.
fn confirm_now() {
    if esp::has_otadata() {
        unsafe { esp_idf_svc::sys::esp_ota_mark_app_valid_cancel_rollback() };
    }
}

fn no_psram() -> String {
    "PSRAM not detected: the hub application (web UI, API, MQTT) is not started; the console still runs".into()
}

/// The network came up (an interface has an address) or went down: SNTP,
/// and the HTTP server at the first time up (it listens on every
/// interface for the rest of the boot). Runs on a short-lived thread: the
/// caller is the Ethernet or Wi-Fi thread, whose stacks are small.
fn on_network(up: bool, app_allowed: bool) {
    // Without PSRAM the server runs already: SNTP only, a smaller stack.
    let stack = if cfg!(esp_idf_spiram) { 8192 } else { 4096 };
    let spawned = hub_coord::thread::spawn("net-up", stack, move || network_changed(up, app_allowed));
    if let Err(e) = spawned {
        warn!("network: {e}");
    }
}

/// The setup access point opened: the HTTP server must run (its page).
fn on_setup_ap(app_allowed: bool) {
    if cfg!(esp_idf_spiram) {
        let spawned = hub_coord::thread::spawn("net-ap", 8192, move || start_server(app_allowed));
        if let Err(e) = spawned {
            warn!("network: {e}");
        }
    }
}

fn network_changed(up: bool, app_allowed: bool) {
    zrh_espapp::logs::network_changed(up);
    // A remote radio's link connects now, not after its retry delay.
    if up && let Some(l) = radio::link() {
        l.kick();
    }
    if up {
        start_server(app_allowed);
    }
}

/// The HTTP server (web UI, API), once per boot.
fn start_server(app_allowed: bool) {
    static SERVER: std::sync::Mutex<bool> = std::sync::Mutex::new(false);
    let mut started = SERVER.lock().unwrap();
    if *started {
        return;
    }
    let server = match (hub::APP.get().cloned(), app_allowed) {
        (Some(app), _) => zrh_espapp::http::api_server(app),
        (None, false) => zrh_espapp::http::wrong_image_server("psram_missing", no_psram()),
        (None, true) => return,
    };
    match server {
        Ok(s) => {
            // Runs for the rest of the boot.
            std::mem::forget(s);
            *started = true;
            info!("api: http://<address>/ (web UI), ws://<address>/api; {}", esp::memory_report());
        }
        Err(e) => warn!("api server: {e}"),
    }
}
