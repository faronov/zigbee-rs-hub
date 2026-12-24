//! The board's side of the maintenance API ([`hub_app::Platform`]): system
//! facts (the in-process NCP, Wi-Fi and the coexistence, PSRAM, `hubdata`),
//! the API token and Wi-Fi credentials in NVS, reboot, the hardware RNG,
//! the log tail, time. firmware/s31hub's without Ethernet and the USB
//! dongle.

use std::time::Duration;

use esp_idf_svc::sys;
use log::warn;
use serde_json::{Value as J, json};
use zrh_espapp::logs;

use crate::{board, hubdata, ncp, net, settings};

/// The C5 platform.
pub struct C5;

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

/// `hub/system` `radio`: the in-process NCP (the only source here).
fn radio_json() -> J {
    let mut j = ncp::status_json();
    j["source"] = "inproc".into();
    j
}

/// `hub/system` `firmware`: updates over USB only. The 8 MB table has one
/// app slot (`factory`) and the full `hubdata`, so there is no updater, no
/// second slot and no `otadata`; no `firmware/*` hook is registered (those
/// requests answer `unsupported`). No `board`: there is no release for this
/// board, so the web UI shows no release check. `note` is the web UI's
/// Settings › Firmware text (hub-web shows a hub's own note).
fn firmware_json() -> J {
    json!({
        "method": "usb",
        "layout": "single-slot",
        "note": "This board's layout has one app slot, so the hub cannot update itself and has no updater: install new firmware over USB.",
        "version": crate::app_version(),
    })
}

impl hub_app::Platform for C5 {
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
            "wifi": net::wifi_info(),
            "reset_reason": unsafe { sys::esp_reset_reason() },
            "crash": zrh_espapp::cpanic::system_json(),
            "build": {"features": "wifi", "psram": "quad"},
            "storage": hubdata::status_json(),
            "firmware": firmware_json(),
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
        vec!["reboot", "logs", "token_rotate", "time", "crash", "wifi"]
    }
    fn take_crash(&self) -> Option<hub_app::crash::Report> {
        zrh_espapp::cpanic::take_report()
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
