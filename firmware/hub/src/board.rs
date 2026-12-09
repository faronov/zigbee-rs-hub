//! The board this image is for (`hub_core::profile`): the Thread BR board,
//! or the SONOFF ZBBridge-PR2 with the feature `board-pr2` (`zrh-pr2`). The
//! H2's lines are the bridge's (`tbr_bridge::pins`); here the rest of the
//! PR2's: its buzzer held silent from the start, and its two LEDs, which
//! show the hub's state in hub mode:
//!
//! | Blue "Wi-Fi" LED (GPIO5) | Meaning |
//! |---|---|
//! | blinking fast while the pinhole button is held | held long enough (3 s) with a setup page's change or a request for the API token waiting: release it now |
//! | on | the Wi-Fi has an address |
//! | a short flash every 2 s | no network yet (connecting, or the setup access point) |
//! | blinking fast (4 Hz) | the hub did not start (the partition table refused, the wrong image for the chip, or no app [`ERROR_AFTER`] after the boot) |
//!
//! | Green "Zigbee" LED (GPIO6) | Meaning |
//! |---|---|
//! | on | the Zigbee network is up |
//! | blinking (1 Hz) | joining open |
//! | a short flash every 2 s | the radio answers, no Zigbee network |
//! | blinking fast (4 Hz) | the H2 does not answer (no ZRHP session for [`ERROR_AFTER`]) |
//! | off | the hub is starting (or did not start: the blue LED says so) |
//!
//! They run from the start of hub mode, before the hub, so a hub that does
//! not start shows it too. Off in bridge mode. Both lit while high (`led
//! test` at the unit).

use hub_core::profile::{self, BoardProfile};

/// This image's board.
#[cfg(not(feature = "board-pr2"))]
pub const BOARD: &BoardProfile = &profile::THREAD_BR;
/// This image's board.
#[cfg(feature = "board-pr2")]
pub const BOARD: &BoardProfile = &profile::ZBBRIDGE_PR2;

/// The firmware's name in versions and logs (`CONFIG_APP_PROJECT_VER` is
/// `<name>-<version>`).
pub const FIRMWARE: &str = if cfg!(feature = "matter-bridge") {
    "zrh-pr2-matter"
} else if cfg!(feature = "board-pr2") {
    "zrh-pr2"
} else {
    "tbr-hub"
};

/// The zigbee-rs NCP release's board id of this board's H2 image
/// (`ncp/update/status` `release_board`): the Thread BR board's (4 MB,
/// RTS/CTS on GPIO4/5), or the ZBBridge-PR2's (2 MB, RTS/CTS on its spare
/// lines GPIO11/12).
#[cfg(feature = "app")]
pub const NCP_RELEASE_BOARD: &str = NCP_TARGET.release_board;

/// The H2 NCP images this board takes (`hub_app::espncp::Target`): its
/// release board and the board names compiled into them.
#[cfg(all(feature = "app", not(feature = "board-pr2")))]
pub const NCP_TARGET: &hub_app::espncp::Target = &hub_app::espncp::THREAD_BR;
/// The H2 NCP images this board takes (`hub_app::espncp::Target`): its
/// release board and the board names compiled into them.
#[cfg(all(feature = "app", feature = "board-pr2"))]
pub const NCP_TARGET: &hub_app::espncp::Target = &hub_app::espncp::ZBBRIDGE_PR2;

/// The H2's firmware, as `ncp/update/status` names it.
#[cfg(feature = "app")]
pub const H2_NCP: &str = if cfg!(feature = "board-pr2") { "the ZBBridge-PR2's H2 NCP" } else { "the Thread BR board's H2 NCP" };

/// What the setup page asks to hold 3-10 s (`net`'s GPIO0: the PR2's
/// pinhole button, found with `pins watch` at the unit).
#[cfg(feature = "app")]
pub const SETUP_PRESS: &str = if cfg!(feature = "board-pr2") { "the pinhole button" } else { "the S3's BOOT button" };

/// What the setup page says the LED does meanwhile (the PR2's blue LED,
/// `start_led`; the Thread BR board drives none).
#[cfg(feature = "app")]
pub const SETUP_LED: Option<&str> = if cfg!(feature = "board-pr2") {
    Some("the blue LED blinks fast once you have held it long enough: release it then")
} else {
    None
};

/// How the link button (`hub/link/start`) is pressed, as the client shows
/// it: GPIO0 held 3-10 s (`net`; or the console's `link confirm`).
#[cfg(feature = "app")]
pub const LINK_PRESS: &str = if cfg!(feature = "board-pr2") {
    "hold the pinhole button for 3–10 s (the blue LED blinks fast once held long enough), then release it"
} else {
    "hold the S3's BOOT button for 3–10 s, then release it"
};

/// The host lines of the H2 link to try, in order (the profile's).
pub fn lines() -> Vec<hub_ncp::transport::Line> {
    BOARD.uart.lines().map(|l| hub_ncp::transport::Line { baud: l.baud, flow: l.flow }).collect()
}

/// The line `SYS_SET_UART` moves a session to (the profile's; the PR2's
/// 2 Mbaud with RTS/CTS, none on the Thread BR board).
pub fn boost() -> Option<hub_ncp::transport::Line> {
    BOARD.uart.boost.map(|l| hub_ncp::transport::Line { baud: l.baud, flow: l.flow })
}

/// No ZRHP session this long: the LED shows an error.
#[cfg(feature = "board-pr2")]
pub const ERROR_AFTER: std::time::Duration = std::time::Duration::from_secs(30);

/// `gpio` a plain output at `level` (the PR2's buzzer and LEDs).
#[cfg(feature = "board-pr2")]
pub(crate) fn output(gpio: i32, level: bool) {
    use esp_idf_svc::sys;
    unsafe {
        sys::gpio_reset_pin(gpio);
        sys::gpio_set_level(gpio, level.into());
        sys::gpio_set_direction(gpio, sys::gpio_mode_t_GPIO_MODE_OUTPUT);
        sys::gpio_set_level(gpio, level.into());
    }
}

/// The lines driven from the start (both modes): the PR2's buzzer silent,
/// its LEDs off.
pub fn init() {
    #[cfg(feature = "board-pr2")]
    {
        if let Some(b) = BOARD.buzzer {
            output(b.gpio.into(), b.level(false));
        }
        if let profile::Led::Pair { network, zigbee } = BOARD.led {
            output(network.gpio.into(), network.level(false));
            output(zigbee.gpio.into(), zigbee.level(false));
        }
    }
}

/// `led test` drives the LED pins: the LED thread leaves them alone.
#[cfg(feature = "board-pr2")]
pub static LED_TEST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The app will not start this boot (the partition table refused, the
/// wrong image, no remote radio): the LED says so at once.
static NOT_STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// This boot's hub runs without its app (see [`NOT_STARTED`]).
pub fn app_not_started() {
    NOT_STARTED.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// The LEDs' thread, from the start of hub mode.
#[cfg(feature = "app")]
pub fn start_led() {
    #[cfg(feature = "board-pr2")]
    {
        use std::sync::atomic::Ordering;
        use std::time::{Duration, Instant};
        let profile::Led::Pair { network, zigbee } = BOARD.led else { return };
        let spawned = hub_coord::thread::spawn("led", 3072, move || {
            let mut t = 0u32;
            let started = Instant::now();
            let mut session_since = Instant::now();
            let mut state = (false, None::<(bool, bool, u32)>);
            // While held in the confirmation's window: whether a setup page's
            // change or a request for the API token waits (once per hold).
            let mut confirm_hint: Option<bool> = None;
            loop {
                let held = crate::net::held_ms().map(hub_core::setup::gesture);
                if held != Some(hub_core::setup::Gesture::SetupConfirm) {
                    confirm_hint = None;
                } else if confirm_hint.is_none() {
                    confirm_hint = Some(zrh_espapp::setup::hold_waiting());
                }
                let release_now = confirm_hint == Some(true);
                // The state twice a second, the LEDs every 125 ms.
                if t.is_multiple_of(4) {
                    let status = crate::APP.get().map(|a| {
                        let s = a.status();
                        (s.session_up, s.network_up, s.permit_join_s)
                    });
                    if status.is_none_or(|(session, _, _)| session) {
                        session_since = Instant::now();
                    }
                    state = (crate::net::up(), status);
                }
                let not_started = NOT_STARTED.load(Ordering::Relaxed) || state.1.is_none() && started.elapsed() >= ERROR_AFTER;
                let radio_stuck = session_since.elapsed() >= ERROR_AFTER;
                if !LED_TEST.load(Ordering::SeqCst) {
                    let n = if release_now { blink(t, 2) } else { network_pattern(t, state.0, not_started) };
                    let z = zigbee_pattern(t, state.1, radio_stuck);
                    unsafe {
                        esp_idf_svc::sys::gpio_set_level(network.gpio.into(), network.level(n).into());
                        esp_idf_svc::sys::gpio_set_level(zigbee.gpio.into(), zigbee.level(z).into());
                    }
                }
                t = t.wrapping_add(1);
                std::thread::sleep(Duration::from_millis(125));
            }
        });
        if let Err(e) = spawned {
            log::warn!("led thread: {e}");
        }
    }
}

/// `period` ticks of 125 ms, on for the first half.
#[cfg(all(feature = "app", feature = "board-pr2"))]
fn blink(t: u32, period: u32) -> bool {
    t % period < period / 2
}

/// The blue LED at tick `t` (125 ms): `net` the Wi-Fi has an address,
/// `not_started` the hub's app did not start.
#[cfg(all(feature = "app", feature = "board-pr2"))]
fn network_pattern(t: u32, net: bool, not_started: bool) -> bool {
    if not_started {
        blink(t, 2)
    } else {
        net || t % 16 == 0
    }
}

/// The green LED at tick `t`: `hub` the app's (session, Zigbee network,
/// permit join seconds; `None` while it starts), `radio_stuck` no ZRHP
/// session for [`ERROR_AFTER`].
#[cfg(all(feature = "app", feature = "board-pr2"))]
fn zigbee_pattern(t: u32, hub: Option<(bool, bool, u32)>, radio_stuck: bool) -> bool {
    match hub {
        None => false,
        Some(_) if radio_stuck => blink(t, 2),
        Some((_, _, permit)) if permit > 0 => blink(t, 8),
        Some((_, network, _)) => network || t % 16 == 0,
    }
}
