//! Status LED (LEDC PWM) and user button from the board profile.
//!
//! | Colour | Meaning |
//! |---|---|
//! | white flash | button pressed (white steady: held for 10 s or more; a second: the setup page's change or a request for the API token confirmed) |
//! | white, fast blink | held 3–10 s while the setup page or a request for the API token (`hub/link/start`) waits: release to confirm |
//! | magenta, fast blink | MG24 probe or bootloader banner running (bring-up boot) |
//! | yellow, blinking | joining open (permit join) |
//! | red, blinking | the MG24 does not answer (no EZSP session for [`ERROR_AFTER`]), or the hub did not start |
//! | blue, blinking | no network (Ethernet and Wi-Fi without an address) |
//! | cyan | network up, no Zigbee network up (none formed yet, or the radio's network held: not the hub's, `network/info` `held`) |
//! | green | network and Zigbee network up (bring-up boot: network up) |
//!
//! One single-colour LED (HMG-01 Plus) shows the same states as patterns:
//!
//! | Pattern | Meaning |
//! |---|---|
//! | on (button pressed) | as the white flash |
//! | blinking fast while held | held 3–10 s while the setup page or a request for the API token waits: release to confirm |
//! | blinking fast (4 Hz) | the NCP does not answer, or the hub did not start; a bring-up probe |
//! | blinking (1 Hz) | joining open |
//! | a short flash every 2 s | no network |
//! | on, a short gap every 2 s | network up, no Zigbee network |
//! | on | network and Zigbee network up |
//!
//! Brightness: setting `led` (0–100 %, default [`DEFAULT_PCT`]).
//!
//! The button (`hub_core::setup::gesture`): a **short press** (under 3 s)
//! always opens joining for [`BUTTON_PERMIT_S`](crate::hub::BUTTON_PERMIT_S)
//! s, as the web UI's "Permit join" (the setup page never takes it). A
//! **hold of 3–10 s** confirms the setup access point's page's change, or
//! gives the API token to the LAN client that asked for it with the link
//! button (`hub/link/start`; `zrh_espapp::setup::hold`: with both waiting,
//! neither): from 3 s, while one waits, the LED blinks fast (release now);
//! a confirmation taken lights it for a second; otherwise it does nothing. Held for 10 s or more the LED turns white and
//! nothing happens either (no factory reset from the button: nothing
//! destructive without the console or the web UI). Held while the dongle
//! powers up or resets, it ignores the stored board overrides for that
//! boot.

use std::sync::atomic::{AtomicU32, AtomicU8, Ordering};
use std::time::{Duration, Instant};

use hub_app::AppStatus;

use esp_idf_svc::sys;
use hub_core::profile::{BoardProfile, HostChip, Input, Led, Output};
use hub_core::setup::{Gesture, gesture};
use log::{info, warn};

use crate::{net, settings, uart};

/// Default brightness.
pub const DEFAULT_PCT: u8 = 30;
static PCT: AtomicU8 = AtomicU8::new(DEFAULT_PCT);
/// Short presses since boot.
pub static PRESSES: AtomicU32 = AtomicU32::new(0);
/// No EZSP session this long: the LED shows an error.
pub const ERROR_AFTER: Duration = Duration::from_secs(30);

const MODE: sys::ledc_mode_t = sys::ledc_mode_t_LEDC_LOW_SPEED_MODE;
const TIMER: sys::ledc_timer_t = sys::ledc_timer_t_LEDC_TIMER_0;
const MAX_DUTY: u32 = 255;

/// Set the brightness (0–100 %).
pub fn set_brightness(pct: u8) {
    PCT.store(pct.min(100), Ordering::Relaxed);
}

/// Current brightness.
pub fn brightness() -> u8 {
    PCT.load(Ordering::Relaxed)
}

fn configure(leds: &[Output]) -> Result<(), sys::EspError> {
    unsafe {
        let mut t: sys::ledc_timer_config_t = core::mem::zeroed();
        t.speed_mode = MODE;
        t.duty_resolution = sys::ledc_timer_bit_t_LEDC_TIMER_8_BIT;
        t.timer_num = TIMER;
        t.freq_hz = 5000;
        t.clk_cfg = sys::soc_periph_ledc_clk_src_legacy_t_LEDC_AUTO_CLK;
        sys::esp!(sys::ledc_timer_config(&t))?;
        for (i, o) in leds.iter().enumerate() {
            let mut c: sys::ledc_channel_config_t = core::mem::zeroed();
            c.gpio_num = o.gpio.into();
            c.speed_mode = MODE;
            c.channel = i as sys::ledc_channel_t;
            c.intr_type = sys::ledc_intr_type_t_LEDC_INTR_DISABLE;
            c.timer_sel = TIMER;
            c.duty = 0;
            c.flags.set_output_invert((!o.active_high).into());
            sys::esp!(sys::ledc_channel_config(&c))?;
        }
    }
    Ok(())
}

fn show(on: &[bool]) {
    let duty = MAX_DUTY * u32::from(brightness()) / 100;
    for (i, &on) in on.iter().enumerate() {
        unsafe {
            sys::ledc_set_duty(MODE, i as sys::ledc_channel_t, if on { duty } else { 0 });
            sys::ledc_update_duty(MODE, i as sys::ledc_channel_t);
        }
    }
}

fn configure_in(host: HostChip, i: &Input) {
    // gpio_config, not gpio_reset_pin: the latter always enables the pull-up,
    // which input-only pads (ESP32 GPIO34–39, the Dongle-M button) lack; a
    // pull-up only where the pad has one (`BoardProfile::check` refuses a
    // profile that asks otherwise).
    let pull_up = i.pull_up && host.has_pulls(i.gpio);
    let cfg = sys::gpio_config_t {
        pin_bit_mask: 1u64 << i.gpio,
        mode: sys::gpio_mode_t_GPIO_MODE_INPUT,
        pull_up_en: if pull_up { sys::gpio_pullup_t_GPIO_PULLUP_ENABLE } else { sys::gpio_pullup_t_GPIO_PULLUP_DISABLE },
        pull_down_en: sys::gpio_pulldown_t_GPIO_PULLDOWN_DISABLE,
        intr_type: sys::gpio_int_type_t_GPIO_INTR_DISABLE,
        ..Default::default()
    };
    unsafe {
        sys::gpio_config(&cfg);
    }
}

fn pressed(i: &Input) -> bool {
    let level = unsafe { sys::gpio_get_level(i.gpio.into()) } != 0;
    level != i.active_low
}

/// The button held down for 100 ms at boot (the escape from stored board
/// overrides).
pub(crate) fn held_at_boot(host: HostChip, i: &Input) -> bool {
    configure_in(host, i);
    (0..5).all(|_| {
        let p = pressed(i);
        std::thread::sleep(Duration::from_millis(20));
        p
    })
}

/// What the LED shows besides the network.
#[derive(Clone, Copy)]
struct Hub {
    /// The hub's status, `None` in a bring-up boot.
    status: Option<(bool, bool, u32)>,
    /// The EZSP session has been down for [`ERROR_AFTER`].
    stuck: bool,
}

fn hub_now(session_since: &mut Instant) -> Hub {
    let status = crate::hub::APP.get().map(|a| {
        let AppStatus { session_up, network_up, permit_join_s, .. } = a.status();
        (session_up, network_up, permit_join_s)
    });
    if status.is_none_or(|(session, _, _)| session) {
        *session_since = Instant::now();
    }
    // The hub did not start (no PSRAM, the UART taken): an error too.
    let missing = status.is_none() && !crate::bringup();
    Hub { status, stuck: missing || session_since.elapsed() >= ERROR_AFTER }
}

/// (r, g, b) at LED tick `t` (125 ms).
fn colour(t: u32, flash: bool, hub: Hub) -> [bool; 3] {
    let blink = |period: u32| t % period < period / 2;
    if flash {
        return [true; 3];
    }
    if uart::owner() == Some(uart::User::Console) {
        let on = blink(2);
        return [on, false, on];
    }
    if hub.status.is_some_and(|(_, _, permit)| permit > 0) {
        let on = blink(8);
        return [on, on, false];
    }
    if hub.stuck {
        return [blink(8), false, false];
    }
    match (net::up(), hub.status) {
        (false, _) => [false, false, blink(8)],
        (true, Some((_, false, _))) => [false, true, true],
        (true, _) => [false, true, false],
    }
}

/// The single LED at tick `t` (125 ms): the same states as [`colour`].
fn single(t: u32, flash: bool, hub: Hub) -> bool {
    let blink = |period: u32| t % period < period / 2;
    if flash {
        return true;
    }
    if uart::owner() == Some(uart::User::Console) || hub.stuck {
        return blink(2);
    }
    if hub.status.is_some_and(|(_, _, permit)| permit > 0) {
        return blink(8);
    }
    match (net::up(), hub.status) {
        (false, _) => t % 16 == 0,
        (true, Some((_, false, _))) => t % 16 != 0,
        (true, _) => true,
    }
}

fn short_press() {
    PRESSES.fetch_add(1, Ordering::Relaxed);
    if crate::hub::APP.get().is_none() {
        return;
    }
    match crate::hub::permit_join(crate::hub::BUTTON_PERMIT_S) {
        Ok(()) => info!("button: permit join for {} s", crate::hub::BUTTON_PERMIT_S),
        Err(e) => warn!("button: permit join: {e}"),
    }
}

/// Start the LED/button thread if the board has either.
pub fn start(board: &BoardProfile) {
    if let Some(p) = settings::get("led").and_then(|s| s.parse().ok()) {
        set_brightness(p);
    }
    let leds: Option<Vec<Output>> = match board.led {
        Led::Rgb { rgb } => Some(rgb.to_vec()),
        Led::Single { led } => Some(vec![led]),
        // No gateway has two; the network LED would show the single LED's patterns.
        Led::Pair { network, .. } => Some(vec![network]),
        Led::None => None,
    };
    let rgb = leds.filter(|l| match configure(l) {
        Ok(()) => true,
        Err(e) => {
            warn!("led: {e}");
            false
        }
    });
    let button = board.button;
    if rgb.is_none() && button.is_none() {
        return;
    }
    if let Some(b) = &button {
        configure_in(board.host, b);
    }
    // Without PSRAM a smaller stack (no formatting on this thread but the
    // button's log lines).
    let stack = if cfg!(esp_idf_spiram) { 4096 } else { 3072 };
    let spawned = hub_coord::thread::spawn("led", stack, move || {
        let mut t = 0u32;
        let mut down_since: Option<Instant> = None;
        let mut flash_until = Instant::now();
        let mut session_since = Instant::now();
        // While held in the confirmation's window: whether a setup page or
        // a request for the API token waits (checked once per hold).
        let mut confirm_hint: Option<bool> = None;
        loop {
            let mut held = Gesture::Ignore;
            if let Some(btn) = &button {
                match (pressed(btn), down_since) {
                    (true, None) => down_since = Some(Instant::now()),
                    (true, Some(since)) => held = gesture(since.elapsed().as_millis() as u64),
                    (false, Some(since)) => {
                        down_since = None;
                        confirm_hint = None;
                        let ms = since.elapsed().as_millis() as u64;
                        match gesture(ms) {
                            Gesture::Ignore => {}
                            Gesture::PermitJoin => {
                                info!("button: pressed for {ms} ms");
                                flash_until = Instant::now() + Duration::from_millis(250);
                                short_press();
                            }
                            Gesture::SetupConfirm => match zrh_espapp::setup::hold(ms) {
                                zrh_espapp::setup::Hold::Setup(what) => {
                                    info!("button: held for {ms} ms: the setup page's change confirmed ({what})");
                                    flash_until = Instant::now() + Duration::from_secs(1);
                                }
                                zrh_espapp::setup::Hold::Link => flash_until = Instant::now() + Duration::from_secs(1),
                                zrh_espapp::setup::Hold::Voided => {}
                                zrh_espapp::setup::Hold::Nothing => {
                                    info!("button: held for {ms} ms: nothing waits for a confirmation (setup page, API token)")
                                }
                            },
                            Gesture::TooLong => info!("button: held for {} s: no function", ms / 1000),
                        }
                    }
                    _ => {}
                }
            }
            if held == Gesture::SetupConfirm && confirm_hint.is_none() {
                confirm_hint = Some(zrh_espapp::setup::hold_waiting());
            }
            // Button every 25 ms, LED every 125 ms.
            if let Some(leds) = &rgb
                && t.is_multiple_of(5)
            {
                let hub = hub_now(&mut session_since);
                // Held 10 s: steady; held 3-10 s with a setup page or a link
                // waiting: fast blink (release now to confirm).
                let release_now = held == Gesture::SetupConfirm && confirm_hint == Some(true) && (t / 5) % 2 == 0;
                let flash = held == Gesture::TooLong || release_now || Instant::now() < flash_until;
                if leds.len() == 3 {
                    show(&colour(t / 5, flash, hub));
                } else {
                    show(&[single(t / 5, flash, hub)]);
                }
            }
            t = t.wrapping_add(1);
            std::thread::sleep(Duration::from_millis(25));
        }
    });
    if let Err(e) = spawned {
        warn!("led thread: {e}");
    }
}
