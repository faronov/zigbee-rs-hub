//! The ZBBridge-PR2's buzzer (B1, GPIO14; passive: SONOFF's firmware drives
//! it with LEDC at 2.7 kHz): the console's `beep [ms] [hz]` and the API's
//! `hub/identify` ("find my hub", `hub_app::Platform::identify`), in hub
//! and bridge mode. A square wave from LEDC timer 1, channel 2 (SONOFF's
//! channel; the hub's LEDs are plain GPIO outputs, no LEDC), then the pin
//! is a plain output low again, as `board::init` leaves it.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use esp_idf_svc::sys;
use hub_core::board::pr2;

/// `beep`'s defaults: SONOFF's tone, briefly.
pub const DEFAULT_MS: u32 = 200;
pub const DEFAULT_HZ: u32 = 2700;
/// The longest beep.
pub const MAX_MS: u32 = 3000;
/// The tones it plays (a passive buzzer's useful range).
pub const HZ: std::ops::RangeInclusive<u32> = 200..=8000;

/// One sound at a time (the console's and the API's).
static BUSY: Mutex<()> = Mutex::new(());
/// An identify runs (a second one is refused).
static IDENTIFYING: AtomicBool = AtomicBool::new(false);

const MODE: sys::ledc_mode_t = sys::ledc_mode_t_LEDC_LOW_SPEED_MODE;
const TIMER: sys::ledc_timer_t = sys::ledc_timer_t_LEDC_TIMER_1;
const CHANNEL: sys::ledc_channel_t = sys::ledc_channel_t_LEDC_CHANNEL_2;

fn tone_on(hz: u32) -> Result<(), String> {
    let timer = sys::ledc_timer_config_t {
        speed_mode: MODE,
        duty_resolution: sys::ledc_timer_bit_t_LEDC_TIMER_10_BIT,
        timer_num: TIMER,
        freq_hz: hz,
        ..Default::default()
    };
    sys::esp!(unsafe { sys::ledc_timer_config(&timer) }).map_err(|e| format!("LEDC timer: {e}"))?;
    let channel = sys::ledc_channel_config_t {
        gpio_num: pr2::BUZZER,
        speed_mode: MODE,
        channel: CHANNEL,
        timer_sel: TIMER,
        // Half of the 10-bit period: a square wave.
        duty: 512,
        ..Default::default()
    };
    sys::esp!(unsafe { sys::ledc_channel_config(&channel) }).map_err(|e| format!("LEDC channel: {e}"))
}

fn tone_off() {
    unsafe { sys::ledc_stop(MODE, CHANNEL, 0) };
    crate::board::output(pr2::BUZZER, false);
}

/// Sounds `hz` for `ms` (capped at [`MAX_MS`]); blocks meanwhile. `busy`
/// while another sound plays.
pub fn beep(ms: u32, hz: u32) -> Result<(), String> {
    if !HZ.contains(&hz) {
        return Err(format!("{hz} Hz: {}-{} Hz", HZ.start(), HZ.end()));
    }
    let _g = BUSY.try_lock().map_err(|_| "busy: the buzzer sounds already".to_string())?;
    let r = tone_on(hz);
    if r.is_ok() {
        std::thread::sleep(Duration::from_millis(ms.min(MAX_MS).into()));
    }
    tone_off();
    r
}

/// "Find my hub" for `ms`: short beeps (200 ms in every 700 ms) on a thread
/// of its own; returns at once.
pub fn identify(ms: u32) -> Result<(), String> {
    if IDENTIFYING.swap(true, Ordering::SeqCst) {
        return Err("busy: the hub identifies itself already".into());
    }
    let spawned = hub_coord::thread::spawn("identify", 3072, move || {
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_millis(ms.into()) {
            if let Err(e) = beep(DEFAULT_MS, DEFAULT_HZ) {
                log::warn!("identify: {e}");
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        IDENTIFYING.store(false, Ordering::SeqCst);
    });
    spawned.map(|_| ()).map_err(|e| {
        IDENTIFYING.store(false, Ordering::SeqCst);
        format!("identify thread: {e}")
    })
}

/// `beep [ms] [hz]` on the console.
pub fn command(args: &[&str]) -> String {
    let num = |s: Option<&&str>, d: u32| s.map_or(Ok(d), |s| s.parse::<u32>().map_err(|_| ()));
    let (Ok(ms), Ok(hz)) = (num(args.first(), DEFAULT_MS), num(args.get(1), DEFAULT_HZ)) else {
        return format!("beep [ms] [hz]: up to {MAX_MS} ms, {}-{} Hz (default {DEFAULT_MS} ms at {DEFAULT_HZ} Hz)\r\n", HZ.start(), HZ.end());
    };
    if args.len() > 2 || ms == 0 {
        return format!("beep [ms] [hz]: up to {MAX_MS} ms, {}-{} Hz\r\n", HZ.start(), HZ.end());
    }
    match beep(ms, hz) {
        Ok(()) => format!("beep: {} ms at {hz} Hz{}\r\n", ms.min(MAX_MS), if ms > MAX_MS { " (capped)" } else { "" }),
        Err(e) => format!("beep: {e}\r\n"),
    }
}
