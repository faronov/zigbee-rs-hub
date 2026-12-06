//! The board this image is for (`hub_core::profile`): the Thread BR board,
//! or the SONOFF ZBBridge-PR2 with the feature `board-pr2` (`zrh-pr2`). The
//! H2's lines are the bridge's (`tbr_bridge::pins`); here the rest of the
//! PR2's: its buzzer and GPIO6 held low from the start, and its LED, which
//! shows the hub's state in hub mode (one LED, the gateways' patterns):
//!
//! | Pattern | Meaning |
//! |---|---|
//! | blinking fast (4 Hz) | the H2 does not answer (no ZRHP session for [`ERROR_AFTER`]), or the app did not start (the partition table refused, the wrong image for the chip, or no app [`ERROR_AFTER`] after the boot) |
//! | blinking (1 Hz) | joining open |
//! | a short flash every 2 s | no network (the Wi-Fi without an address) |
//! | on, a short gap every 2 s | network up, no Zigbee network (or the app still starting) |
//! | on | network and Zigbee network up |
//!
//! It runs from the start of hub mode, before the hub, so a hub that does
//! not start shows it too. Off in bridge mode. Its active level is not known
//! (SONOFF's firmware drives it with PWM): lit while high is assumed
//! (`board::pr2::LED`).

use hub_core::profile::{self, BoardProfile};

/// This image's board.
#[cfg(not(feature = "board-pr2"))]
pub const BOARD: &BoardProfile = &profile::THREAD_BR;
/// This image's board.
#[cfg(feature = "board-pr2")]
pub const BOARD: &BoardProfile = &profile::ZBBRIDGE_PR2;

/// The firmware's name in versions and logs (`CONFIG_APP_PROJECT_VER` is
/// `<name>-<version>`).
pub const FIRMWARE: &str = if cfg!(feature = "board-pr2") { "zrh-pr2" } else { "tbr-hub" };

/// The zigbee-rs NCP release's board id of this board's H2 image
/// (`ncp/update/status` `release_board`): the Thread BR board's (4 MB,
/// RTS/CTS), or the ZBBridge-PR2's (its H2 has 2 MB of flash and no RTS/CTS
/// lines).
pub const NCP_RELEASE_BOARD: &str = if cfg!(feature = "board-pr2") { "sonoff-zbbridge-pr2-h2-ncp" } else { "thread-br-h2-ncp" };

/// The H2's firmware, as `ncp/update/status` names it.
#[cfg(feature = "app")]
pub const H2_NCP: &str = if cfg!(feature = "board-pr2") { "the ZBBridge-PR2's H2 NCP" } else { "the Thread BR board's H2 NCP" };

/// What the setup page asks to hold 3-10 s (`net`'s GPIO0). On the PR2
/// SONOFF's firmware reads GPIO0 and GPIO1 as buttons (inputs with pull-ups);
/// which one the case's button is was not checked, so the page also names
/// the console's `setup confirm`.
#[cfg(feature = "app")]
pub const SETUP_PRESS: &str =
    if cfg!(feature = "board-pr2") { "the button on GPIO0 (the S3's BOOT; not verified on the PR2)" } else { "the S3's BOOT button" };

/// How the link button (`hub/link/start`) is pressed, as the client shows
/// it: GPIO0 held 3-10 s (`net`), or the console's `link confirm`, which is
/// the PR2's sure way (see [`SETUP_PRESS`]).
#[cfg(feature = "app")]
pub const LINK_PRESS: &str = if cfg!(feature = "board-pr2") {
    "type `link confirm` on the hub's USB console (or hold the button on GPIO0 for 3–10 s, if the PR2's button is on it: not verified)"
} else {
    "hold the S3's BOOT button for 3–10 s, then release it"
};

/// The host lines of the H2 link to try, in order (the profile's).
pub fn lines() -> Vec<hub_ncp::transport::Line> {
    BOARD.uart.lines().map(|l| hub_ncp::transport::Line { baud: l.baud, flow: l.flow }).collect()
}

/// No ZRHP session this long: the LED shows an error.
#[cfg(feature = "board-pr2")]
pub const ERROR_AFTER: std::time::Duration = std::time::Duration::from_secs(30);

#[cfg(feature = "board-pr2")]
fn output(gpio: i32, level: bool) {
    use esp_idf_svc::sys;
    unsafe {
        sys::gpio_reset_pin(gpio);
        sys::gpio_set_level(gpio, level.into());
        sys::gpio_set_direction(gpio, sys::gpio_mode_t_GPIO_MODE_OUTPUT);
        sys::gpio_set_level(gpio, level.into());
    }
}

/// The lines driven from the start (both modes): the PR2's buzzer silent,
/// GPIO6 low as SONOFF's firmware holds it, the LED off.
pub fn init() {
    #[cfg(feature = "board-pr2")]
    {
        use hub_core::board::pr2;
        if let Some(b) = BOARD.buzzer {
            output(b.gpio.into(), b.level(false));
        }
        output(pr2::HELD_LOW, false);
        if let profile::Led::Single { led } = BOARD.led {
            output(led.gpio.into(), led.level(false));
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

/// The LED's thread, from the start of hub mode.
#[cfg(feature = "app")]
pub fn start_led() {
    #[cfg(feature = "board-pr2")]
    {
        use std::time::{Duration, Instant};
        let profile::Led::Single { led } = BOARD.led else { return };
        let spawned = hub_coord::thread::spawn("led", 3072, move || {
            let mut t = 0u32;
            let mut session_since = Instant::now();
            let mut state = (false, None::<(bool, bool, u32)>);
            loop {
                // The state twice a second, the LED every 125 ms.
                if t.is_multiple_of(4) {
                    let status = crate::APP.get().map(|a| {
                        let s = a.status();
                        (s.session_up, s.network_up, s.permit_join_s)
                    });
                    // Since the boot without an app, else since the last session.
                    if status.is_some_and(|(session, _, _)| session) {
                        session_since = Instant::now();
                    }
                    state = (crate::net::up(), status);
                }
                let stuck = NOT_STARTED.load(std::sync::atomic::Ordering::Relaxed) || session_since.elapsed() >= ERROR_AFTER;
                let on = pattern(t, state.0, state.1, stuck);
                if !LED_TEST.load(std::sync::atomic::Ordering::SeqCst) {
                    unsafe { esp_idf_svc::sys::gpio_set_level(led.gpio.into(), led.level(on).into()) };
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

/// The LED at tick `t` (125 ms): `net` the Wi-Fi has an address, `hub`
/// the app's (session, Zigbee network, permit join seconds; `None` while it
/// starts), `stuck` no session for [`ERROR_AFTER`] or no app.
#[cfg(all(feature = "app", feature = "board-pr2"))]
fn pattern(t: u32, net: bool, hub: Option<(bool, bool, u32)>, stuck: bool) -> bool {
    let blink = |period: u32| t % period < period / 2;
    if stuck {
        return blink(2);
    }
    if hub.is_some_and(|(_, _, permit)| permit > 0) {
        return blink(8);
    }
    match (net, hub) {
        (false, _) => t % 16 == 0,
        (true, None | Some((_, false, _))) => t % 16 != 0,
        (true, _) => true,
    }
}
