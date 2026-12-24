//! The S3 side of the maintenance API ([`hub_app::Platform`]): system facts,
//! Wi-Fi credentials (NVS, applied at once by `net`), the API token in NVS,
//! reboot and boot mode, `esp_fill_random`, and the log tail of
//! `zrh_espapp::logs::LOGS` (logger, SNTP and time: `zrh_espapp::logs`).

use std::time::Duration;

use esp_idf_svc::sys;
use log::warn;
use hub_devices::json;
use serde_json::Value as J;
use zrh_espapp::logs;

use crate::mode::{self, Mode};
use crate::net;

pub use zrh_espapp::logs::{init_logger, network_changed as wifi_changed};

/// The S3 platform.
pub struct S3;

fn reboot_soon(why: &'static str) {
    let _ = hub_coord::thread::spawn("reboot", 3072, move || {
        warn!("{why}: rebooting in 1 s");
        // The API reply goes out first.
        std::thread::sleep(Duration::from_secs(1));
        mode::restart()
    });
}

impl hub_app::Platform for S3 {
    fn system(&self) -> J {
        let boot = crate::BOOT.get().copied();
        let r = crate::resources::get();
        #[allow(unused_mut)]
        let mut v = json!({
            "version": format!("{} {}", crate::board::FIRMWARE, env!("CARGO_PKG_VERSION")),
            "uptime_s": logs::uptime_s(),
            "heap": logs::heap_json(),
            "mode": boot.map(|b| if b.once { "hub (once)" } else { "hub" }),
            "persisted_mode": match mode::stored() { Some(Mode::Hub) => "hub", Some(Mode::Bridge) => "bridge", None => "unknown" },
            "wifi": net::info(),
            "reset_reason": unsafe { sys::esp_reset_reason() },
            // The previous boot's crash (cpanic::system_json) and the
            // crashed boots in a row (0 after 10 min up).
            "crash": zrh_espapp::cpanic::system_json(),
            "build": {
                "features": crate::resources::features(),
                "psram": crate::resources::psram_mode(),
                "board": crate::LAYOUT.get().and_then(|l| crate::resources::board_id(*l)),
            },
            "memory_mode": r.memory_mode(),
            "limits": {
                "http_sockets": r.http_sockets,
                "ws_client_bytes": r.ws_client_bytes,
                "ws_total_bytes": r.ws_total_bytes,
            },
        });
        v["crash"]["streak"] = crate::crash_streak().into();
        #[cfg(feature = "ota")]
        {
            v["limits"]["ota_streams"] = r.ota_streams.into();
        }
        if crate::update::safeboot_present() {
            v["firmware"] = crate::update::status();
        }
        // `hub/identify` makes the PR2's buzzer beep.
        #[cfg(feature = "board-pr2")]
        {
            v["identify"] = "buzzer".into();
        }
        // The hub's data in RAM only (another table, no usable hubdata).
        if let Some(why) = crate::RAM_ONLY.get() {
            v["storage"] = json!({
                "partition": "hubdata",
                "in_use": false,
                "ram_only": why,
                "warning": hub_app::platform::ram_only_warning(why),
            });
        }
        v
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
    fn wifi_channel(&self) -> Option<u8> {
        net::ap().map(|(channel, _)| channel)
    }
    fn set_wifi(&self, ssid: &str, password: &str) -> Result<(), String> {
        net::configure(ssid, password)
    }
    fn save_token(&self, token: &str) -> Result<(), String> {
        mode::set_str("api_token", Some(token))
    }
    #[cfg(feature = "board-pr2")]
    fn identify(&self, ms: u32) -> Option<Result<(), String>> {
        Some(crate::buzzer::identify(ms))
    }
    fn reboot(&self) -> Result<(), String> {
        reboot_soon("hub/reboot");
        Ok(())
    }
    fn set_mode(&self, m: &str) -> Result<(), String> {
        mode::store(if m == "bridge" { Mode::Bridge } else { Mode::Hub })?;
        reboot_soon("hub/mode/set");
        Ok(())
    }
    fn random(&self, buf: &mut [u8]) {
        zrh_espapp::fill_random(buf)
    }
    fn logs(&self, max: usize) -> Vec<String> {
        logs::lines(max)
    }
    fn features(&self) -> Vec<&'static str> {
        let mut f = vec!["wifi", "reboot", "mode", "logs", "token_rotate", "time", "crash"];
        if cfg!(feature = "remote-radio") {
            f.push("radio");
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
    fn coredump_kept(&self) -> bool {
        zrh_espapp::coredump::kept()
    }
    fn coredump(&self) -> Option<hub_app::crash::Coredump> {
        zrh_espapp::coredump::info()
    }
    fn coredump_read(&self, offset: usize, buf: &mut [u8]) -> Result<usize, String> {
        zrh_espapp::coredump::read(offset, buf)
    }
    fn coredump_erase(&self) -> Result<(), String> {
        zrh_espapp::coredump::erase()
    }
    fn boot_id(&self) -> Option<u32> {
        Some(zrh_espapp::cpanic::boot_id())
    }
    #[cfg(feature = "remote-radio")]
    fn radio_setting(&self) -> Option<String> {
        crate::radio::stored()
    }
    #[cfg(feature = "remote-radio")]
    fn set_radio_setting(&self, json: &str) -> Result<(), String> {
        crate::radio::store(json)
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
