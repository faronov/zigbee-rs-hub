//! zrh-safeboot: the hub's updater, the `factory` image of the safeboot
//! layout (docs/safeboot.md; the Thread BR board's S3, and the lite
//! edition's classic ESP32: `board`). It never runs the hub; it installs
//! it into the one app slot (`ota_0`) and boots it:
//!
//! - **online**: the signed release from GitHub (`hub_update::release`:
//!   the manifest's Ed25519 signature, the board's file, its size and
//!   SHA-256), when the hub asked for it ([`hub_update::handoff`]);
//! - **upload**: an image from a client (`POST /upload`: the hub's web UI,
//!   Home Assistant, curl) or from the S3's USB console (`tools/safeboot-upload.py`);
//! - every image is checked as it arrives (`hub_update::image`: chip,
//!   firmware, flash size, the board's PSRAM variant) and as a whole
//!   (`esp_ota_end`), then selected: it boots on trial, and the
//!   bootloader returns here if it never confirms itself.
//!
//! It reads the hub's NVS (Wi-Fi, the API token, the request) and never
//! writes it, nor `hubdata`, the bootloader or the partition table.
//!
//! **Trust** (docs/release-signing.md): the release keys compiled in
//! (`hub_update::release::RELEASE_KEYS`, from `keys/`) check online
//! installs; an updater with none installs them `unchecked`. [`TRUST`]
//! names those keys at a fixed place of this image (its custom app
//! description), where the hub reads them (`firmware/status` `trust`), so
//! a client can tell a keyless updater, which only a USB reflash replaces.
//! An upload is a local one: `/status` says `unauthenticated` for it.

mod net;
mod nvs;
#[cfg(all(feature = "serial", esp32s3))]
mod serial;
mod slot;
mod board;
mod state;
mod web;
#[cfg(feature = "https")]
mod install;

use std::time::Duration;

use hub_update::handoff::{self, Plan};
use log::{info, warn};

use crate::state::{Phase, ST};

/// This updater's version (`zrh-safeboot-0.2.0`).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The release keys this updater checks online installs with, in ESP-IDF's
/// custom app description: right after `esp_app_desc_t`, at
/// `hub_update::release::TRUST_OFFSET` of the image, where the hub reads
/// it from the `factory` partition (an updater from before it has none:
/// keyless). Referenced by [`trusted_keys`], so the linker keeps it.
#[unsafe(link_section = ".rodata_custom_desc")]
#[used]
pub static TRUST: [u8; hub_update::release::TRUST_LEN] = hub_update::release::TRUST_MARKER;

/// The ids of the keys in [`TRUST`] (empty: keyless).
pub fn trusted_keys() -> Vec<String> {
    // A volatile read: the marker stays in the image, read where the hub reads it.
    let m = unsafe { core::ptr::read_volatile(&raw const TRUST) };
    hub_update::release::parse_trust_marker(&m)
        .map(|k| k.iter().flatten().map(|k| hub_update::hex(&hub_update::release::key_id(k))).collect())
        .unwrap_or_default()
}

/// Logs to the console (USB-Serial-JTAG), whatever ESP-IDF's own level.
struct Console;

impl log::Log for Console {
    fn enabled(&self, m: &log::Metadata<'_>) -> bool {
        m.level() <= log::Level::Info
    }
    fn log(&self, r: &log::Record<'_>) {
        if self.enabled(r.metadata()) {
            eprintln!("safeboot {}: {}", r.level(), r.args());
        }
    }
    fn flush(&self) {}
}

static LOGGER: Console = Console;

/// Resets after a crash in a row at the updater's start (RTC memory: kept
/// through panic and watchdog resets, `CRASH_MAGIC` first).
#[unsafe(link_section = ".rtc_noinit")]
static mut CRASHES: [u32; 2] = [0; 2];
const CRASH_MAGIC: u32 = 0x5AFE_B007;
/// Crashed starts after which a valid hub image boots instead.
const CRASHES_MAX: u32 = 3;

/// This start's count of crashed starts before it (the first after the
/// hub's own crash counts too).
fn crashed_starts() -> u32 {
    use esp_idf_svc::sys;
    let crashed = matches!(
        unsafe { sys::esp_reset_reason() },
        sys::esp_reset_reason_t_ESP_RST_PANIC
            | sys::esp_reset_reason_t_ESP_RST_INT_WDT
            | sys::esp_reset_reason_t_ESP_RST_TASK_WDT
            | sys::esp_reset_reason_t_ESP_RST_WDT
    );
    // SAFETY: at the start, before other threads.
    let c = unsafe { &mut *(&raw mut CRASHES) };
    if c[0] != CRASH_MAGIC || !crashed {
        *c = [CRASH_MAGIC, 0];
    }
    if crashed {
        c[1] += 1;
    }
    c[1]
}

/// Restarts after `ms` (the HTTP answer goes out first).
pub fn restart_soon(ms: u64) {
    let _ = std::thread::Builder::new().stack_size(2048).spawn(move || {
        std::thread::sleep(Duration::from_millis(ms));
        unsafe { esp_idf_svc::sys::esp_restart() };
    });
}

/// Selects the app slot and restarts into it (its image on trial). A
/// failed select is not tried again by the idle exit.
pub fn boot_app(why: &str) -> Result<(), String> {
    if let Err(e) = slot::select() {
        warn!("selecting the hub: {e}");
        let mut s = ST.lock().unwrap();
        s.select_failed = true;
        s.set(Phase::Failed, &format!("selecting the hub: {e}"));
        return Err(e);
    }
    info!("booting the hub: {why}");
    ST.lock().unwrap().set(Phase::Rebooting, why);
    restart_soon(500);
    Ok(())
}

#[cfg(feature = "https")]
fn run_plan(plan: &Plan) {
    match plan {
        Plan::Install(r) => install::start(install::Job::request(r), "the hub's request"),
        Plan::Reinstall(g) => {
            // Unless a client acts first (the page, an upload).
            let deadline = handoff::REINSTALL_AFTER_S;
            let g = g.clone();
            let _ = std::thread::Builder::new().stack_size(4096).spawn(move || {
                std::thread::sleep(Duration::from_secs(u64::from(deadline)));
                if !ST.lock().unwrap().touched {
                    install::start(install::Job::good(&g), "the last good release");
                }
            });
        }
        Plan::Upload | Plan::Idle => {}
    }
}

#[cfg(not(feature = "https"))]
fn run_plan(_: &Plan) {}

fn main() {
    esp_idf_svc::sys::link_patches();
    let usb_taken_back = board::start_usb();
    let _ = log::set_logger(&LOGGER).map(|()| log::set_max_level(log::LevelFilter::Info));
    if usb_taken_back {
        info!("USB PHY back to USB-Serial-JTAG (the hub's bridge had it)");
    }
    let crashes = crashed_starts();
    let settings = nvs::read();
    let app = slot::app();
    // The updater itself crashing at every start: a valid hub is better.
    if crashes >= CRASHES_MAX && app.state == handoff::AppState::Valid {
        warn!("{crashes} crashed starts in a row: booting the hub");
        if slot::select().is_ok() {
            unsafe { esp_idf_svc::sys::esp_restart() };
        }
    }
    let board_id = board::board(settings.request.as_ref().map(|r| r.board.as_str()).or(settings.good.as_ref().map(|g| g.board.as_str())));
    let (plan, why) = handoff::plan(settings.request.as_ref(), &app, settings.good.as_ref());
    info!(
        "zrh-safeboot {VERSION}: board {board_id}, hub firmware {:?} ({:?}), request {:?}, plan {plan:?}: {why}",
        app.version, app.state, settings.request
    );
    {
        let mut s = ST.lock().unwrap();
        s.board = board_id.clone();
        s.app = app.clone();
        s.request = settings.request.clone();
        s.good = settings.good.clone();
        s.fails = settings.fails;
        s.plan = plan.clone();
        s.set(if plan == Plan::Upload { Phase::Waiting } else { Phase::Idle }, &why);
    }
    #[cfg(feature = "https")]
    match zrh_espupdate::https::set_roots(&install::roots()) {
        Ok(n) => info!("TLS: {n} trusted roots"),
        // No online install (`/status` `online: false`, the page says so);
        // uploads still work.
        Err(e) => warn!("TLS roots: {e}: online install unavailable"),
    }
    #[cfg(feature = "https")]
    {
        ST.lock().unwrap().trust = zrh_espupdate::https::trust_available();
    }
    // lwIP before the HTTP server's socket: the network thread's Wi-Fi
    // would initialize it too, but later (a socket before it aborts).
    if unsafe { esp_idf_svc::sys::esp_netif_init() } != esp_idf_svc::sys::ESP_OK {
        warn!("lwIP did not start");
    }
    net::start(&settings);
    let _server = web::start(settings.token.clone());
    #[cfg(all(feature = "serial", esp32s3))]
    serial::start();
    // The plan's network work waits for an address.
    for _ in 0..120 {
        if net::up() {
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    run_plan(&plan);
    // After a while without a client: back to the hub it found, untouched
    // (after longer waits while the hub's runs keep failing, `sb/fails`), or
    // (nothing bootable) the last good release once (`handoff::idle_exit`).
    if settings.fails > 0 {
        warn!(
            "the hub failed {} runs in a row: it boots again after {} min without a client",
            settings.fails,
            handoff::idle_exit_after_s(settings.fails) / 60
        );
    }
    let mut reinstalled = false;
    loop {
        std::thread::sleep(Duration::from_secs(5));
        let s = ST.lock().unwrap();
        let slot = handoff::SlotNow { app: s.app.state, written: s.slot_written, select_failed: s.select_failed, fails: s.fails };
        let can_fetch = cfg!(feature = "https") && s.trust && s.good.is_some();
        let exit = handoff::idle_exit(slot, s.idle_s(), s.busy(), can_fetch, reinstalled);
        let good = s.good.clone();
        drop(s);
        match exit {
            handoff::IdleExit::Stay => {}
            handoff::IdleExit::Boot => {
                let why = format!("no client for {} min", handoff::idle_exit_after_s(slot.fails) / 60);
                if let Err(e) = boot_app(&why) {
                    warn!("{e}");
                }
            }
            handoff::IdleExit::Reinstall => {
                reinstalled = true;
                #[cfg(feature = "https")]
                if let Some(g) = good {
                    info!("no client for 10 min and no bootable hub: installing the last good release, {}", g.version);
                    install::start(install::Job::good(&g), "the last good release (no bootable hub)");
                }
                #[cfg(not(feature = "https"))]
                let _ = good;
            }
        }
    }
}
