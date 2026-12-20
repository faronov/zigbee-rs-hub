//! The lite edition's updates through its updater (feature `safeboot`, in
//! `lite`; docs/safeboot.md, "The classic ESP32"; docs/lite-edition.md,
//! "Updates"): `zrh_espapp::safeboot` (shared with the S3) with this
//! board's facts, the crash loop's way to the updater, and the trial's
//! health check.
//!
//! On the safeboot table (`firmware/lite/partitions-safeboot.csv`, the
//! AVATTO GW90-TI's `firmware/gw90/partitions.csv`: the updater in
//! `factory`, the hub in `ota_0`) the hub serves `firmware/*`
//! ([`FirmwareHook`]: `firmware/safeboot` stores the request in NVS `sb` and
//! boots the updater), reports the last request's outcome at boot
//! ([`at_boot`]), and an image on trial confirms itself once it has run a
//! minute healthy: an interface up with an address (Ethernet or the Wi-Fi
//! station, whichever runs: one at a time without PSRAM) and the app
//! answering `hub/time` ([`healthy`]). On any other table (0.5.0's interim
//! one, the proxy's) none of this applies and the image confirms itself at
//! once, as before.

use esp_idf_svc::sys;
use log::warn;
use zrh_espapp::safeboot::Host;
pub use zrh_espapp::safeboot::{
    FirmwareHook, add_failed_run, at_boot, confirm_when_healthy, hand_over, safeboot_present as present, status, to_safeboot,
};

/// The release manifest's board id of this image: on the HMG-01 Plus
/// `hmg01-plus` (`zrh-lite`), `hmg01-plus-znp` (`zrh-lite-znp`); on the
/// Zigbee Bridge Pro `zbbridge-pro` (`zrh-zbbp`); on the AVATTO GW90-TI
/// `avatto-gw90` (`zrh-gw90`); on the eWeLink ZB-GW03 `eachen-zb-gw03`
/// (`zrh-gw03`); on the Egony S3-MG21 `s3-mg21` (`zrh-s3-mg21`), on its
/// V5LAN rev1.1S `s3-mg21-usj` (`zrh-s3-mg21-usj`); on the
/// LilyGO T-ETH-Lite ESP32 `t-eth-lite` (`zrh-teth`), on the T-Internet-POE
/// `t-internet-poe` (`zrh-tipoe`; neither released yet); on the SONOFF
/// Dongle-MP10 `sonoff-dongle-mp10` (`zrh-mp10`). None on
/// another board (the memory proxy): nothing is
/// recorded as good there.
fn board() -> Option<&'static str> {
    use hub_core::profile::{AVATTO_GW90, DONGLE_MP10, HMG01_PLUS, S3_MG21, S3_MG21_USJ, T_ETH_LITE, T_INTERNET_POE, ZB_GW03, ZBBRIDGE_PRO};
    match crate::BOARD.get()?.id {
        id if id == HMG01_PLUS.id => Some(if cfg!(feature = "znp") { "hmg01-plus-znp" } else { "hmg01-plus" }),
        id if id == ZBBRIDGE_PRO.id => Some(ZBBRIDGE_PRO.id),
        id if id == AVATTO_GW90.id => Some(AVATTO_GW90.id),
        id if id == ZB_GW03.id => Some(ZB_GW03.id),
        id if id == S3_MG21.id => Some(S3_MG21.id),
        id if id == S3_MG21_USJ.id => Some(S3_MG21_USJ.id),
        id if id == T_ETH_LITE.id => Some(T_ETH_LITE.id),
        id if id == T_INTERNET_POE.id => Some(T_INTERNET_POE.id),
        id if id == DONGLE_MP10.id => Some(DONGLE_MP10.id),
        _ => None,
    }
}

/// The board's facts for the handoff; after the settings are open and the
/// board is set, before [`at_boot`].
pub fn init() {
    zrh_espapp::safeboot::init(Host { nvs: crate::settings::partition, board, app: || crate::hub::APP.get(), restart: crate::restart });
}

/// Crashed boots in a row (RTC memory: [`STREAK_MAGIC`] `| n`).
#[unsafe(link_section = ".rtc_noinit")]
static mut CRASH_STREAK: u32 = 0;
const STREAK_MAGIC: u32 = 0x4353_0000;
/// Crashes the hub restarts from; the next one in a row boots the updater
/// (as the S3).
const MAX_CRASH_RESTARTS: u32 = 3;
/// A boot this long without a crash ends the streak.
const HEALTHY_UPTIME_US: u64 = 10 * 60 * 1_000_000;

fn streak() -> u32 {
    let v = unsafe { (&raw const CRASH_STREAK).read_volatile() };
    if v >> 16 == STREAK_MAGIC >> 16 { v & 0xFFFF } else { 0 }
}

fn set_streak(n: u32) {
    unsafe { (&raw mut CRASH_STREAK).write_volatile(STREAK_MAGIC | n) };
}

unsafe extern "C" fn healthy_uptime(_: *mut core::ffi::c_void) {
    set_streak(0);
    set_waits(0);
}

/// Recovery waits in a row of a crash loop with the updater broken (RTC
/// memory, [`STREAK_MAGIC`] `| n`; `hub_update::handoff::after_crash`).
#[unsafe(link_section = ".rtc_noinit")]
static mut RECOVERY_WAITS: u32 = 0;

fn waits() -> u32 {
    let v = unsafe { (&raw const RECOVERY_WAITS).read_volatile() };
    if v >> 16 == STREAK_MAGIC >> 16 { v & 0xFFFF } else { 0 }
}

fn set_waits(n: u32) {
    unsafe { (&raw mut RECOVERY_WAITS).write_volatile(STREAK_MAGIC | n.min(0xFFFF)) };
}

/// At boot, after [`at_boot`]: a crashed boot counts; after
/// [`MAX_CRASH_RESTARTS`] in a row the updater starts instead (never
/// returns then; it boots the hub again ever more rarely while its runs
/// keep failing). 10 minutes without a crash end the streak (an
/// `esp_timer`: no thread's stack for it).
pub fn crash_loop() {
    if !present() {
        return;
    }
    if !zrh_espapp::cpanic::crashed_last_boot() {
        set_streak(0);
    } else {
        let n = streak() + 1;
        if n <= MAX_CRASH_RESTARTS {
            warn!("previous boot crashed: restarting the hub ({n} of {MAX_CRASH_RESTARTS})");
            set_streak(n);
        } else {
            set_streak(0);
            let broken = zrh_espapp::safeboot::updater_unavailable();
            match zrh_espapp::safeboot::after_crash(n, MAX_CRASH_RESTARTS, !broken, waits()) {
                zrh_espapp::safeboot::AfterCrash::Wait(s) => {
                    // The updater broken: not every few seconds a start that
                    // crashes; a wait (the ROM loader over the UART stays
                    // reachable for esptool), twice as long each time, then
                    // the hub again, whose API can install the updater.
                    set_waits(waits() + 1);
                    warn!("crash loop with the updater broken: waiting {s} s, then the hub again (install the updater: Settings › Firmware, or esptool)");
                    std::thread::sleep(std::time::Duration::from_secs(u64::from(s)));
                    crate::restart();
                }
                _ => {
                    if to_safeboot(None, "crash loop").is_ok() {
                        add_failed_run();
                        crate::restart();
                    }
                }
            }
        }
    }
    if !zrh_espapp::safeboot::updater_unavailable() {
        set_waits(0);
    }
    let args = sys::esp_timer_create_args_t {
        callback: Some(healthy_uptime),
        name: c"crash-streak".as_ptr(),
        ..Default::default()
    };
    let mut timer: sys::esp_timer_handle_t = core::ptr::null_mut();
    let started = unsafe { sys::esp_timer_create(&args, &mut timer) == sys::ESP_OK && sys::esp_timer_start_once(timer, HEALTHY_UPTIME_US) == sys::ESP_OK };
    if !started {
        warn!("firmware: the crash streak's timer did not start");
    }
}

/// The trial's health: the hub runs with an interface up (Ethernet or the
/// Wi-Fi station, one at a time on the lite board) and its app thread
/// answers `hub/time`. A bring-up boot (`restart bringup`: no hub, the
/// console) counts as healthy, as the S3's bridge mode.
pub fn healthy() -> bool {
    if crate::bringup() {
        return true;
    }
    crate::net::up() && crate::hub::APP.get().is_some_and(zrh_espapp::safeboot::app_answers)
}

/// `hub/system` `firmware` on a table without the updater (API 1.11):
/// updates over USB only (`board`: the release manifest's board id, for the
/// web UI's check for a newer release). On 0.5.0's interim table (the app in `factory`
/// at 0xF0000, no `otadata`) `layout` `lite-interim` and the region before
/// the app kept free for the updater (`reserved_kib`, 896): one USB install
/// of a release with the updater moves the board to the safeboot table, as
/// `note` (API 1.14) says for the web UI.
pub fn usb_only() -> serde_json::Value {
    let running = unsafe { sys::esp_ota_get_running_partition() };
    let factory = !running.is_null() && unsafe { (*running).subtype } == sys::esp_partition_subtype_t_ESP_PARTITION_SUBTYPE_APP_FACTORY;
    let at = if running.is_null() { 0 } else { unsafe { (*running).address } };
    let mut v = hub_devices::json!({"method": "usb", "board": board(), "version": zrh_espapp::safeboot::version()});
    if factory && !crate::esp::has_otadata() && at > 0x10000 {
        v["layout"] = "lite-interim".into();
        v["reserved_kib"] = ((at - 0x10000) / 1024).into();
        v["note"] = hub_core::layout::lite::INTERIM_NOTE.into();
    }
    v
}

/// `safeboot` on the console: the updater at the next boot, now (nothing
/// changed when the restart cannot be armed).
pub fn console() -> String {
    match hand_over(None, "console", 500) {
        Ok(()) => "restarting into the updater (it waits for an upload or an install on this address, port 80)\r\n".into(),
        Err(e) => format!("error: {e}\r\n"),
    }
}
