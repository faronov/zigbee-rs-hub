//! ESP-IDF glue shared by the zigbee-rs-hub firmwares: `firmware/hub`
//! (ESP32-S3 of the Thread BR board, ZRHP) and `firmware/gateway` (the
//! classic ESP32 of the SONOFF Dongle Max, EZSP). Each firmware keeps its
//! board, boot and network code; what the hub application needs from
//! ESP-IDF is here, once.
//!
//! | Module | Contents |
//! |---|---|
//! | [`alloc`] | Rust heap preferring PSRAM (the firmware declares the `#[global_allocator]`) |
//! | [`cpanic`] | the crash recorder: the last ESP-IDF panic (with the firmware, the crashed boot, a backtrace) and the last Rust panic message in RTC memory, failed allocations, the reset's kind; (feature `app`) the crash report |
//! | `coredump` | (feature `app`) the core dump in flash (S3 images): summary, ELF reads, erase |
//! | [`cpu`] | CPU use per task, thread names (`hub_coord::thread`'s namer), atomics check between the cores |
//! | [`errname`] | `esp_err_to_name` wrapped: a code ESP-IDF has no name for (every code without its name table, the 4 MB images) as hex |
//! | [`flash`] | a window of a data partition as `hub_store::Flash` (journal, OTA image store, `files` region) |
//! | [`nofloat`] | C's printf and scanf without floating point (16 KB of newlib nothing uses) |
//! | `iram` | (`CONFIG_ESP32_IRAM_AS_8BIT_ACCESSIBLE_MEMORY`) the classic ESP32's IRAM as a second heap for Rust data (docs/iram-heap.md) |
//! | [`resources`] | the buffer limits of this boot (`hub_core::resources`) |
//! | `catalog` | (feature `app`) a window of a data partition, mapped, as the catalog's `DataFlash` |
//! | `http` | (feature `app`) the HTTP server: web UI, web tools, `/api` |
//! | `ws` | (feature `app`) the `/api` WebSocket endpoint |
//! | `logs` | (feature `app`) the logger with the log ring for `hub/logs` and the lines a reset keeps, SNTP and the local time offset |
//! | `local` | (feature `app`) a trusted in-process API session for the firmware's own jobs |
//! | `ota` | (feature `app`) the app slots for the hub's own update (`hub_app::selfupdate`), trial and confirmation: `zrh_espupdate::ota` |
//! | `setup` | (feature `app`) the setup access point's page and requests, the web UI and API refused through it, its captive portal, the hold that confirms a change or the link button's request (`hub_core::setup`) |
//! | `names` | (feature `app`) the setup access point's captive DNS and the hub's `<host>.local` by mDNS, served by the network thread (`hub_core::dns`) |
//! | `safeboot` | (feature `app`) the hub's side of the safeboot layout's updater (the S3, the lite edition): the request in NVS, the trial's confirmation, `firmware/*` |
//! | `mqtt` | (feature `mqtt`) the MQTT bridge on esp-mqtt (or `mqtt-lite`: its own client) |
//! | [`wifiguard`] | the Wi-Fi driver's timer arms that the guard (`firmware/components/wifi_timer_guard`) skipped instead of ESP-IDF's assert |

pub mod alloc;
#[cfg(feature = "app")]
pub mod catalog;
#[cfg(feature = "app")]
pub mod coredump;
pub mod cpanic;
pub mod cpu;
pub mod errname;
pub mod flash;
#[cfg(esp_idf_esp32_iram_as_8bit_accessible_memory)]
pub mod iram;
#[cfg(feature = "app")]
pub mod http;
#[cfg(feature = "app")]
pub mod local;
#[cfg(feature = "app")]
pub mod logs;
#[cfg(feature = "app")]
pub mod names;
#[cfg(feature = "mqtt")]
pub mod mqtt;
pub mod nofloat;
#[cfg(feature = "app")]
pub use zrh_espupdate::ota;
pub mod resources;
#[cfg(feature = "app")]
pub mod safeboot;
#[cfg(feature = "app")]
pub mod setup;
pub mod wifiguard;
#[cfg(feature = "app")]
pub mod ws;

use std::sync::Arc;

/// The hardware RNG (`esp_fill_random`).
pub fn rng() -> Arc<dyn Fn(&mut [u8]) + Send + Sync> {
    Arc::new(|buf: &mut [u8]| fill_random(buf))
}

/// Fills `buf` from the hardware RNG.
pub fn fill_random(buf: &mut [u8]) {
    unsafe { esp_idf_svc::sys::esp_fill_random(buf.as_mut_ptr().cast(), buf.len()) }
}

/// Starts lwIP (its `tcpip` thread) unless it runs: call before any thread
/// that may open a socket (the MQTT bridge). Until then a socket call
/// aborts the hub (`tcpip_send_msg_wait_sem`, invalid mbox: a bare
/// `abort()` with the silent assertions), and the network starts lwIP
/// only with its interface: later, or never while the Wi-Fi is not
/// configured. Afterwards a connection made before the network is up just
/// fails (no route, no DNS server) and its owner retries. Idempotent, as
/// `esp_netif_init` (the interfaces call it again).
pub fn init_lwip() {
    let e = unsafe { esp_idf_svc::sys::esp_netif_init() };
    if e != esp_idf_svc::sys::ESP_OK {
        log::error!("lwIP: esp_netif_init: {e}");
    }
}

/// Lower-case hex.
pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// A new API token: 12 random bytes, hex.
pub fn new_token() -> String {
    let mut b = [0u8; 12];
    fill_random(&mut b);
    hex(&b)
}

// At the end of the file: the lines above (and their panic locations)
// stay where the images measured them.
/// (feature `app`) The line console of the images on a USB-Serial-JTAG
/// console (the ESP32-S31) and the commands every hub console has
/// (`token`, `link confirm`).
#[cfg(feature = "app")]
pub mod console;
