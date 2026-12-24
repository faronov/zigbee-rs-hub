//! The board's side of the maintenance API ([`hub_app::Platform`]): system
//! facts (the radio: the in-process NCP or the USB dongle; Ethernet, Wi-Fi, PSRAM,
//! `hubdata`), the API
//! token and Wi-Fi credentials in NVS, reboot, the hardware RNG, the log
//! tail, time.

use std::time::Duration;

use esp_idf_svc::sys;
use log::warn;
use serde_json::{Value as J, json};
use zrh_espapp::logs;

use crate::{board, dongle, hubdata, ncp, net, settings};

/// The S31 platform.
pub struct S31;

/// A thread that restarts the hub in a second (the API reply goes out
/// first).
fn reboot_soon(why: &'static str) -> Result<(), String> {
    hub_coord::thread::spawn("reboot", 3072, move || {
        warn!("{why}: rebooting in 1 s");
        std::thread::sleep(Duration::from_secs(1));
        unsafe { sys::esp_restart() }
    })
    .map(drop)
    .map_err(|e| format!("the restart could not start: {e}"))
}

/// `hub/system` `radio`: the source this boot runs and its state.
fn radio_json() -> J {
    match dongle::source() {
        dongle::Source::Usb => dongle::status_json(),
        dongle::Source::Inproc => {
            let mut j = ncp::status_json();
            j["source"] = "inproc".into();
            j["setting"] = dongle::setting().as_str().into();
            j
        }
    }
}

impl hub_app::Platform for S31 {
    fn system(&self) -> J {
        let r = zrh_espapp::resources::get();
        json!({
            "version": crate::app_version(),
            "board": board::NAME,
            "board_facts": board::facts(),
            "idf": crate::idf_version(),
            "uptime_s": logs::uptime_s(),
            "heap": logs::heap_json(),
            "radio": radio_json(),
            "ethernet": net::eth_info(),
            "wifi": net::wifi_info(),
            "reset_reason": unsafe { sys::esp_reset_reason() },
            "crash": zrh_espapp::cpanic::system_json(),
            "build": {"features": if cfg!(feature = "wifi") { "wifi" } else { "" }, "psram": "octal"},
            "storage": hubdata::status_json(),
            "memory_mode": r.memory_mode(),
            "limits": {
                "http_sockets": r.http_sockets,
                "ws_client_bytes": r.ws_client_bytes,
                "ws_total_bytes": r.ws_total_bytes,
            },
        })
    }
    fn heap(&self) -> Option<(usize, usize)> {
        Some(logs::dram_heap())
    }
    fn data_heap_free(&self) -> Option<usize> {
        Some(logs::data_heap_free())
    }
    fn stack_high_water(&self) -> Option<usize> {
        Some(logs::stack_high_water())
    }
    #[cfg(feature = "wifi")]
    fn set_wifi(&self, ssid: &str, password: &str) -> Result<(), String> {
        net::configure(ssid, password)
    }
    fn save_token(&self, token: &str) -> Result<(), String> {
        settings::set("api_token", Some(token))
    }
    fn reboot(&self) -> Result<(), String> {
        reboot_soon("hub/reboot")
    }
    fn random(&self, buf: &mut [u8]) {
        crate::entropy::fill(buf)
    }
    fn logs(&self, max: usize) -> Vec<String> {
        logs::lines(max)
    }
    fn features(&self) -> Vec<&'static str> {
        let mut f = vec!["reboot", "logs", "token_rotate", "time", "crash"];
        if cfg!(feature = "wifi") {
            f.push("wifi");
        }
        f
    }
    fn take_crash(&self) -> Option<hub_app::crash::Report> {
        zrh_espapp::cpanic::take_report()
    }
    fn crash_stored(&self) {
        zrh_espapp::cpanic::report_stored()
    }
    fn firmware(&self) -> Option<hub_app::crash::Firmware> {
        Some(zrh_espapp::cpanic::firmware_id())
    }
    fn boot_id(&self) -> Option<u32> {
        Some(zrh_espapp::cpanic::boot_id())
    }
    fn time_source(&self) -> Option<&'static str> {
        logs::time_source()
    }
    fn set_utc_offset(&self, offset_s: i32) {
        logs::set_utc_offset(offset_s)
    }
    fn set_time(&self, servers: &[String]) -> Result<(), String> {
        logs::set_time(servers)
    }
}
