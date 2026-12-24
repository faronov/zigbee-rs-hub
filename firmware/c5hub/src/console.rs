//! The console on the USB-Serial-JTAG port (the board's "ESP32-C5 USB"
//! Type-C; logs on the same port): firmware/s31hub's commands without the
//! USB dongle's, with the Wi-Fi station's setup (the C5's only network) and
//! the coexistence gates' (`coex`, `wifi band`, `wifi scan`). The token is
//! printed only when `token` asks for it, never logged.

use std::time::Duration;

use log::warn;
use zrh_espapp::{console, cpu};

use crate::{api, coex, flashtest, ncp, net, settings};

const STACK: usize = 8 * 1024;

const HELP_HEAD: &str = "\
zrh-c5hub console:\r
  hub                  firmware, ESP-IDF, radio, memory, Wi-Fi, application\r
  start [noradio]      (hold-start builds) start the hub; noradio: without\r
                       the in-process NCP\r
  radio                the in-process NCP: the 802.15.4 counters, its thread\r
                       and its zbnv flash operations\r
  ncp echo [n] [gap]   n SYS_ECHO round trips to the in-process NCP, gap ms\r
                       apart (default 20, 37): the host's request latency\r
  ncp restart [n]      restart the in-process NCP n times, timed, with the\r
                       heaps before/after\r
  ncp restart-probe [n]\r
                       n restarts with the heaps after each step\r
  ncp hang-test        the reset guard's test (docs/esp32-s31.md)\r
  api <json>           one hub API request (owner session; nothing logged)\r
  api-listen <secs> [topics...]\r
                       print the API events of those topics (default all)\r
  flashtest <n> scratch [gap_ms]\r
                       n erase + program cycles of a 4 KiB sector of the\r
                       `scratch` partition, each timed, with the radio's\r
                       counters before and after (docs/esp32-s31.md)\r
  wifi set <ssid> [pw] store the Wi-Fi station's network and join it now\r
  wifi clear           forget it (from the next boot)\r
  wifi scan            one Wi-Fi scan now (count and time; no names)\r
  wifi band 2g|5g|auto the station's band from the next restart\r
  coex [coordinator|idf]\r
                       the coexistence state, or the 802.15.4 priority\r
                       profile from the next restart (docs/esp32-c5.md)\r
";
const HELP_TAIL: &str = "\
  cpu [ms]             CPU use per task\r
  stacks               every task's least free stack\r
  restart              restart the ESP32-C5\r
  crash                panic on purpose (tests the crash report)\r
";

/// Starts the console thread.
pub fn start() {
    let spawned = hub_coord::thread::spawn("console", STACK, || console::run("zrh-c5hub console", command));
    if let Err(e) = spawned {
        warn!("console: not started: {e}");
    }
}

/// `hold-start`'s gate: set by the console's `start`.
static START: (std::sync::Mutex<bool>, std::sync::Condvar) = (std::sync::Mutex::new(false), std::sync::Condvar::new());

/// `start noradio`: the hub starts on the absent-radio stub (bring-up).
static NO_RADIO: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The console asked to start without the radio.
pub fn no_radio() -> bool {
    NO_RADIO.load(std::sync::atomic::Ordering::Relaxed)
}

/// Waits for the console's `start` (feature `hold-start`).
pub fn wait_start() {
    let mut started = START.0.lock().unwrap();
    while !*started {
        started = START.1.wait(started).unwrap();
    }
}

fn reply(r: Result<String, String>) -> String {
    r.map_or_else(|e| format!("error: {e}\r\n"), |m| m + "\r\n")
}

fn command(words: &[&str]) -> String {
    #[cfg(feature = "boot-trace")]
    crate::trace::step(b'r');
    if let Some(r) = console::common(words, || settings::get("api_token")) {
        return r;
    }
    match words {
        [] => String::new(),
        ["help"] => [HELP_HEAD, console::COMMON_HELP, HELP_TAIL].concat(),
        ["hub"] => status_text(),
        ["start", rest @ ..] if rest.is_empty() || rest == ["noradio"] => {
            NO_RADIO.store(rest == ["noradio"], std::sync::atomic::Ordering::Relaxed);
            *START.0.lock().unwrap() = true;
            START.1.notify_all();
            "starting the hub\r\n".into()
        }
        ["radio"] => format!("radio: in-process NCP\r\n{}", ncp::radio_text()),
        ["ncp", "restart-probe", rest @ ..] => {
            let n = rest.first().and_then(|s| s.parse().ok()).unwrap_or(2u32).clamp(1, 20);
            ncp::restart_probe(n)
        }
        ["ncp", "hang-test"] => ncp::hang_test(),
        ["api", rest @ ..] if !rest.is_empty() => api::api(rest),
        ["api-listen", secs, topics @ ..] => api::listen(secs, topics),
        ["ncp", "echo", rest @ ..] => {
            let n = rest.first().and_then(|s| s.parse().ok()).unwrap_or(20u32).clamp(1, 1000);
            let gap = rest.get(1).and_then(|s| s.parse().ok()).unwrap_or(37u64).clamp(0, 10_000);
            ncp::echo_test(n, gap)
        }
        ["ncp", "restart", rest @ ..] => {
            let n = rest.first().and_then(|s| s.parse().ok()).unwrap_or(1u32).clamp(1, 100);
            ncp::restart_test(n)
        }
        ["flashtest", n, area, rest @ ..] => flashtest::command(n, area, rest.first().copied()),
        ["flashtest", ..] => "usage: flashtest <n> scratch [gap_ms]\r\n".into(),
        ["wifi", "set", ssid, rest @ ..] => match net::configure(ssid, &rest.join(" ")) {
            Ok(()) => "stored; joining now\r\n".into(),
            Err(e) => format!("error: {e}\r\n"),
        },
        ["wifi", "clear"] => match net::clear() {
            Ok(()) => "Wi-Fi network removed (the station stops at the next boot)\r\n".into(),
            Err(e) => format!("error: {e}\r\n"),
        },
        ["wifi", "scan"] => reply(net::scan()),
        ["wifi", "band", b] => reply(coex::set_band(b)),
        ["coex"] => format!("coex: {}\r\n", coex::status_json()),
        ["coex", p] => reply(coex::set_profile(p)),
        ["cpu", rest @ ..] => {
            let ms = rest.first().and_then(|s| s.parse().ok()).unwrap_or(2000u64).clamp(100, 30_000);
            cpu::report(Duration::from_millis(ms))
        }
        ["stacks"] => cpu::stacks(),
        ["restart"] => {
            console::reply("restarting\r\n");
            std::thread::sleep(Duration::from_millis(100));
            unsafe { esp_idf_svc::sys::esp_restart() }
        }
        ["crash"] => panic!("console: crash"),
        _ => format!("unknown command {:?} (`help`)\r\n", words.join(" ")),
    }
}

/// `hub`: what the hub is and how it runs.
fn status_text() -> String {
    let mut s = format!("{} on ESP-IDF {}\r\n", crate::app_version(), crate::idf_version());
    s += &format!("radio: {}\r\n", ncp::summary());
    s += &format!("{}\r\n", crate::memory_report());
    s += &format!("wifi: {}\r\n", net::wifi_info());
    s += &match crate::APP.get().map(|a| a.status()) {
        Some(a) => format!(
            "app: {} devices, {} API sessions, registry writes {} errors {}, catalog {}\r\n",
            a.devices,
            a.sessions,
            a.registry_writes,
            a.registry_errors,
            a.catalog_unavailable.as_deref().map_or("store open".to_string(), |why| format!("none: {why}")),
        ),
        None => "app: not running (no PSRAM?)\r\n".into(),
    };
    s
}
