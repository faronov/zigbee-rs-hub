//! The console on the USB-Serial-JTAG port (the board's "USB Serial/JTAG"
//! Type-C; logs on the same port): `zrh_espapp::console`'s line console
//! with its `token` and `link confirm` (as the other hubs' consoles) and
//! this board's commands. On a thread of its own; the token is printed
//! only when `token` asks for it, never logged.

use std::time::Duration;

use log::warn;
use zrh_espapp::{console, cpu};

use crate::{api, coex, dongle, flashtest, ncp, net, settings};

/// The console thread's stack (internal RAM): the commands' formatting and
/// `atomics` (whose own threads have their stacks).
const STACK: usize = 8 * 1024;

const HELP_HEAD: &str = "\
zrh-s31hub console:\r
  hub                  firmware, ESP-IDF, radio, memory, network, application\r
  radio                the radio source (inproc, usb) and its state: the\r
                       802.15.4 counters, the in-process NCP's thread and its\r
                       zbnv flash operations; or the USB dongle and its port\r
  radio use inproc|usb the radio source from the next `restart` (usb: a dongle\r
                       on the USB-A port; the S31's 802.15.4 radio stays off)\r
  radio usb-backend auto|zrhp|ezsp\r
                       the USB dongle's backend from the next `restart`\r
  coex                 Wi-Fi/802.15.4 coexistence: the 802.15.4 priorities\r
                       and the Wi-Fi power save mode\r
  ncp echo [n] [gap]   n SYS_ECHO round trips to the in-process NCP, gap ms\r
                       apart (default 20, 37): the host's request latency\r
  ncp restart [n]      restart the in-process NCP n times (teardown and a new\r
                       composition each, the hub's resume), timed, with the\r
                       heaps before/after\r
  ncp restart-probe [n]\r
                       n restarts with the heaps after each step (Break,\r
                       teardown, radio new/drop, compose, the hub's resume)\r
  ncp hang-test        the reset guard's test: the next composition hangs,\r
                       a host SYS_RESET ends the session, the hub's reset\r
                       line between sessions must be accepted; the chip\r
                       restarts 10 s later (docs/esp32-s31.md)\r
  api <json>           one hub API request (owner session; nothing logged),\r
                       e.g. api {\"type\": \"network/info\"}\r
  api-listen <secs> [topics...]\r
                       print the API events of those topics (default all)\r
  flashtest <n> scratch [gap_ms]\r
                       n erase + program cycles of a 4 KiB sector of the\r
                       `scratch` partition, each timed, with the radio's\r
                       counters before and after (docs/esp32-s31.md)\r
";
const HELP_WIFI: &str = if cfg!(feature = "wifi") {
    "\
  wifi set <ssid> [pw] store the Wi-Fi station's network and join it now\r
  wifi clear           forget it (from the next boot)\r
"
} else {
    ""
};
const HELP_TAIL: &str = "\
  cpu [ms]             CPU use per task\r
  stacks               every task's least free stack\r
  atomics              lost updates of atomic adds from both cores (PSRAM and\r
                       internal RAM)\r
  restart              restart the ESP32-S31\r
  crash                panic on purpose (tests the crash report)\r
";

/// Starts the console thread.
pub fn start() {
    let spawned = hub_coord::thread::spawn("console", STACK, || console::run("zrh-s31hub console", command));
    if let Err(e) = spawned {
        warn!("console: not started: {e}");
    }
}

fn command(words: &[&str]) -> String {
    if let Some(r) = console::common(words, || settings::get("api_token")) {
        return r;
    }
    match words {
        [] => String::new(),
        ["help"] => [HELP_HEAD, console::COMMON_HELP, HELP_WIFI, HELP_TAIL].concat(),
        ["hub"] => status_text(),
        ["radio"] => match dongle::source() {
            dongle::Source::Inproc => {
                format!("radio: source inproc (setting {})\r\n{}", dongle::setting().as_str(), ncp::radio_text())
            }
            dongle::Source::Usb => dongle::text(),
        },
        ["radio", "use", s] => dongle::set_source(s).map_or_else(|e| format!("error: {e}\r\n"), |m| m + "\r\n"),
        ["radio", "usb-backend", s] => {
            dongle::set_backend(s).map_or_else(|e| format!("error: {e}\r\n"), |m| m + "\r\n")
        }
        ["coex"] => coex::text(),
        ["radio", ..] => "usage: radio | radio use inproc|usb | radio usb-backend auto|zrhp|ezsp\r\n".into(),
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
        #[cfg(feature = "wifi")]
        ["wifi", "set", ssid, rest @ ..] => match net::configure(ssid, &rest.join(" ")) {
            Ok(()) => "stored; joining now\r\n".into(),
            Err(e) => format!("error: {e}\r\n"),
        },
        #[cfg(feature = "wifi")]
        ["wifi", "clear"] => match net::clear() {
            Ok(()) => "Wi-Fi network removed (the station stops at the next boot)\r\n".into(),
            Err(e) => format!("error: {e}\r\n"),
        },
        ["cpu", rest @ ..] => {
            let ms = rest.first().and_then(|s| s.parse().ok()).unwrap_or(2000u64).clamp(100, 30_000);
            cpu::report(Duration::from_millis(ms))
        }
        ["stacks"] => cpu::stacks(),
        ["atomics"] => cpu::atomics(),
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
    s += &format!("radio: {}\r\n", crate::radio_summary());
    s += &format!("{}\r\n", crate::memory_report());
    s += &format!("ethernet: {}\r\nwifi: {}\r\n", net::eth_info(), net::wifi_info());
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
