//! The console on the USB-Serial-JTAG port (the board's "USB Serial/JTAG"
//! Type-C; logs on the same port): `zrh_espapp::console`'s line console
//! with its `token` and `link confirm` (as the other hubs' consoles) and
//! this board's commands. On a thread of its own; the token is printed
//! only when `token` asks for it, never logged.

use std::time::Duration;

use log::warn;
use zrh_espapp::{console, cpu};

use crate::{net, radio, settings};

/// The console thread's stack (internal RAM): the commands' formatting and
/// `atomics` (whose own threads have their stacks).
const STACK: usize = 8 * 1024;

const HELP_HEAD: &str = "\
zrh-s31hub console:\r
  hub                  firmware, ESP-IDF, radio, memory, network, application\r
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
    s += &format!("radio: absent ({})\r\n", radio::WHY);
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
