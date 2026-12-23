//! Logging, time and SNTP for the hub's platform (`hub_app::Platform`).
//!
//! The firmware's console may not be visible (the S3's hub-mode logs go to
//! UART0, which the lab host cannot see); [`Tee`] also keeps Rust log
//! lines up to Info (up to Warn in an image built with tbr-hub's
//! `log-warn`, which compiles Info out) in a small RAM ring for
//! `hub/logs` (ESP-IDF's own C logs are not in it), stamped with the local
//! time once SNTP has set the clock this boot and the app has handed over
//! the time zone, before that with the uptime (`+S.mmm`: the clock kept
//! over a restart can be minutes off, and the zone is UTC until the app's
//! first tick). The same lines also go to a 2 KiB ring in RTC memory that a
//! reset keeps: the crash report's log before the crash
//! ([`take_previous`]). SNTP
//! (`esp_sntp`) runs with the servers the app keeps, from the first time
//! the network is up; the clock survives a software restart, so the time
//! is known at boot after the first synchronisation. Nothing logs keys.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use esp_idf_svc::log::{EspIdfLogFilter, EspIdfLogger};
use esp_idf_svc::sys;
use hub_app::{KeptLog, LogRing};
use hub_core::resources::Resources;
use log::{Level, Log, Metadata, Record, info};

/// Recent log lines (`Resources::log_ring_bytes` of the image's profile:
/// 3 KiB with PSRAM, 2 KiB without, 1 KiB in the lite edition's no-PSRAM
/// images; allocated with the first line).
pub static LOGS: LogRing = LogRing::new(if cfg!(esp_idf_spiram) {
    Resources::PSRAM.log_ring_bytes
} else if cfg!(feature = "lite") {
    Resources::LITE.log_ring_bytes
} else {
    Resources::NO_PSRAM.log_ring_bytes
});

static ESP: EspIdfLogger<EspIdfLogFilter> = EspIdfLogger::new(EspIdfLogFilter::new());

/// The log lines a reset keeps (RTC slow memory, `hub_app::KeptLog`).
#[unsafe(link_section = ".rtc_noinit")]
static mut KEPT: [u8; 2048] = [0; 2048];
static KEPT_LOCK: Mutex<()> = Mutex::new(());
/// The previous boot's kept lines, until the crash report takes them.
static PREVIOUS: Mutex<Option<Vec<String>>> = Mutex::new(None);

fn keep(line: &str) {
    let _g = KEPT_LOCK.lock();
    // SAFETY: under the lock; the buffer is only used here and in `init_logger`.
    KeptLog::push(unsafe { &mut *(&raw mut KEPT) }, line);
}

/// The previous boot's last log lines (once; empty after a power-on).
pub fn take_previous() -> Vec<String> {
    PREVIOUS.lock().unwrap().take().unwrap_or_default()
}

/// The app has set the local time's offset ([`set_utc_offset`]).
static OFFSET_SET: AtomicBool = AtomicBool::new(false);

/// ESP-IDF's logger plus [`LOGS`].
pub struct Tee;

static TEE: Tee = Tee;

impl Log for Tee {
    fn enabled(&self, m: &Metadata<'_>) -> bool {
        ESP.enabled(m)
    }
    fn log(&self, r: &Record<'_>) {
        ESP.log(r);
        if r.level() <= Level::Info && ESP.enabled(r.metadata()) {
            let wall = SNTP_SYNCED.load(Ordering::Relaxed) && OFFSET_SET.load(Ordering::Relaxed);
            let line = match unix_now().filter(|_| wall) {
                // "MM-DD HH:MM:SS", local.
                Some(t) => {
                    let c = hub_app::clock::civil(t, UTC_OFFSET_S.load(Ordering::Relaxed));
                    format!("{} {} {}: {}", &c[5..], r.level(), r.target(), r.args())
                }
                // "+S.mmm" since boot.
                None => {
                    let t = unsafe { sys::esp_timer_get_time() } / 1000;
                    format!("+{}.{:03} {} {}: {}", t / 1000, t % 1000, r.level(), r.target(), r.args())
                }
            };
            LOGS.push(&line);
            keep(&line);
        }
    }
    fn flush(&self) {}
}

/// Replaces `EspLogger::initialize_default()`; first takes the previous
/// boot's kept lines.
pub fn init_logger() {
    {
        let _g = KEPT_LOCK.lock();
        // SAFETY: under the lock, before the first line of this boot.
        let kept = unsafe { &mut *(&raw mut KEPT) };
        *PREVIOUS.lock().unwrap() = KeptLog::lines(kept).filter(|l| !l.is_empty());
        KeptLog::reset(kept);
    }
    if log::set_logger(&TEE).is_ok() {
        ESP.filter().initialize();
    }
}

/// Unix time, None before the clock is set.
pub fn unix_now() -> Option<i64> {
    let mut t: sys::time_t = 0;
    unsafe { sys::time(&mut t) };
    let t = (i64::from(t) >= hub_app::clock::VALID_AFTER_UNIX).then_some(i64::from(t));
    // The crash record's time: only from a clock SNTP set this boot.
    if let Some(t) = t.filter(|_| SNTP_SYNCED.load(Ordering::Relaxed)) {
        crate::cpanic::note_wall(t);
    }
    t
}

/// The local time's offset (the app keeps it; newlib's TZ code is not
/// linked).
static UTC_OFFSET_S: AtomicI32 = AtomicI32::new(0);

/// The SNTP servers and the client (started once the network is up,
/// restarted when the servers change).
type Sntp = (Vec<String>, Option<esp_idf_svc::sntp::EspSntp<'static>>);
static SNTP: Mutex<Sntp> = Mutex::new((Vec::new(), None));
static NET_UP: AtomicBool = AtomicBool::new(false);
/// SNTP has synchronised the clock since boot.
static SNTP_SYNCED: AtomicBool = AtomicBool::new(false);

fn start_sntp(s: &mut Sntp) -> Result<(), String> {
    let mut conf = esp_idf_svc::sntp::SntpConf::default();
    for (slot, name) in conf.servers.iter_mut().zip(s.0.iter().map(String::as_str).chain(std::iter::repeat(""))) {
        *slot = name;
    }
    let client = esp_idf_svc::sntp::EspSntp::new_with_callback(&conf, |_| {
        if !SNTP_SYNCED.swap(true, Ordering::Relaxed) {
            info!("time: synchronised by SNTP");
        }
    })
    .map_err(|e| format!("SNTP: {e}"))?;
    s.1 = Some(client);
    Ok(())
}

/// The network came up or went down: SNTP starts with the first time up.
pub fn network_changed(up: bool) {
    NET_UP.store(up, Ordering::Relaxed);
    let mut s = SNTP.lock().unwrap();
    if up
        && s.1.is_none()
        && !s.0.is_empty()
        && let Err(e) = start_sntp(&mut s)
    {
        log::warn!("{e}");
    }
}

/// `Platform::time_source`.
pub fn time_source() -> Option<&'static str> {
    if SNTP_SYNCED.load(Ordering::Relaxed) {
        return Some("sntp");
    }
    unix_now().map(|_| "rtc")
}

/// `Platform::set_utc_offset`: from now on, log lines with a wall time.
pub fn set_utc_offset(offset_s: i32) {
    UTC_OFFSET_S.store(offset_s, Ordering::Relaxed);
    OFFSET_SET.store(true, Ordering::Relaxed);
}

/// `Platform::set_time`: use these SNTP servers (now, if the network is up).
pub fn set_time(servers: &[String]) -> Result<(), String> {
    let mut s = SNTP.lock().unwrap();
    s.0 = servers.to_vec();
    s.1 = None;
    if NET_UP.load(Ordering::Relaxed) { start_sntp(&mut s) } else { Ok(()) }
}

/// `Platform::logs`.
pub fn lines(max: usize) -> Vec<String> {
    LOGS.lines(max)
}

/// The byte-accessible internal RAM (DRAM): thread stacks, FreeRTOS
/// objects, C and DMA buffers come from it. Admission checks (job threads,
/// streams, Wi-Fi, MQTT, joining) use it.
pub const DRAM_CAPS: u32 = sys::MALLOC_CAP_INTERNAL | sys::MALLOC_CAP_8BIT;

/// The internal RAM `hub/system` `heap` reports, for diagnostics only. An
/// image with PSRAM support counts all of it: on the classic ESP32 (the
/// Dongle Max) also ~30–55 KB of IRAM that only 32-bit loads and stores
/// reach (no Rust data, stack or buffer goes there), so it is never an
/// admission figure ([`DRAM_CAPS`], `heap.dram`). A no-PSRAM image counts
/// DRAM only.
pub const INTERNAL_ALL_CAPS: u32 = if cfg!(esp_idf_spiram) { sys::MALLOC_CAP_INTERNAL } else { DRAM_CAPS };

/// `Platform::heap`: byte-accessible internal RAM ([`DRAM_CAPS`]) free and
/// its largest block.
pub fn dram_heap() -> (usize, usize) {
    unsafe { (sys::heap_caps_get_free_size(DRAM_CAPS), sys::heap_caps_get_largest_free_block(DRAM_CAPS)) }
}

/// `Platform::data_heap_free`: internal RAM and, on modules with it, the
/// PSRAM Rust data prefer. Not the IRAM heap ([`crate::iram`]): what a
/// request stages needs DRAM as well, and that is what runs out.
pub fn data_heap_free() -> usize {
    unsafe { sys::heap_caps_get_free_size(sys::MALLOC_CAP_8BIT) }
}

/// `Platform::stack_high_water` (ESP-IDF counts the stack in bytes).
pub fn stack_high_water() -> usize {
    unsafe { sys::uxTaskGetStackHighWaterMark(std::ptr::null_mut()) as usize }
}

/// `hub/system` `heap`: free, minimum free and largest block of internal
/// RAM ([`INTERNAL_ALL_CAPS`]), total PSRAM.
pub fn heap_json() -> serde_json::Value {
    let (free, min, largest, psram) = unsafe {
        (
            sys::heap_caps_get_free_size(INTERNAL_ALL_CAPS),
            sys::heap_caps_get_minimum_free_size(INTERNAL_ALL_CAPS),
            sys::heap_caps_get_largest_free_block(INTERNAL_ALL_CAPS),
            sys::heap_caps_get_total_size(sys::MALLOC_CAP_SPIRAM),
        )
    };
    let mut v = hub_devices::json!({"free": free, "min_free": min, "largest_block": largest, "psram": psram});
    // The classic ESP32 with PSRAM: `free` counts IRAM too, which only
    // 32-bit accesses reach; thread stacks, FreeRTOS objects and C buffers
    // need the byte-accessible part (DRAM), what runs out first and what
    // the admission checks use.
    if INTERNAL_ALL_CAPS != DRAM_CAPS
        && unsafe { sys::heap_caps_get_total_size(DRAM_CAPS) != sys::heap_caps_get_total_size(INTERNAL_ALL_CAPS) }
    {
        let (free, min, largest) = unsafe {
            (
                sys::heap_caps_get_free_size(DRAM_CAPS),
                sys::heap_caps_get_minimum_free_size(DRAM_CAPS),
                sys::heap_caps_get_largest_free_block(DRAM_CAPS),
            )
        };
        v["dram"] = hub_devices::json!({"free": free, "min_free": min, "largest_block": largest});
    }
    // A no-PSRAM image: the Rust heap's share of it.
    if let Some((live, peak, blocks)) = crate::alloc::rust_heap() {
        v["rust"] = hub_devices::json!({"bytes": live, "peak": peak, "blocks": blocks});
    }
    // The IRAM heap of Rust data: a heap of its own, not in `free`.
    #[cfg(esp_idf_esp32_iram_as_8bit_accessible_memory)]
    {
        let i = crate::iram::stats();
        v["iram"] = hub_devices::json!({"total": i.total, "free": i.free, "min_free": i.min_free, "largest_block": i.largest_block,
            "to_dram": {"count": i.to_dram.0, "bytes": i.to_dram.1}});
    }
    // With PSRAM: Rust allocations it could not take, which went to
    // internal RAM instead.
    if let Some((count, bytes)) = crate::alloc::psram_fallbacks() {
        v["psram_fallback"] = hub_devices::json!({"count": count, "bytes": bytes});
    }
    v
}

/// Uptime in seconds.
pub fn uptime_s() -> i64 {
    (unsafe { sys::esp_timer_get_time() }) / 1_000_000
}
