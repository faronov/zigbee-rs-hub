//! The gateway's side of the maintenance API ([`hub_app::Platform`]):
//! system facts (Ethernet and Wi-Fi, the `files` region, the app slots),
//! Wi-Fi credentials (NVS `zrh`, applied at once by [`net`](crate::net)),
//! the API token in NVS, reboot, the hardware RNG, the log tail, time
//! (`zrh_espapp::logs`).

use std::time::Duration;

use esp_idf_svc::sys;
use log::warn;
use hub_devices::json;
use serde_json::Value as J;
use zrh_espapp::logs;

use crate::{board, net, settings};

/// Cargo features of the image's hub (`hub/system` `build`).
pub fn features() -> String {
    let ota = if cfg!(feature = "ota-store") {
        Some("ota-store")
    } else if cfg!(feature = "ota") {
        Some("ota")
    } else {
        None
    };
    [
        cfg!(feature = "ezsp-backend").then_some("ezsp"),
        cfg!(feature = "zrhp").then_some("zrhp"),
        cfg!(feature = "znp").then_some("znp"),
        cfg!(feature = "advanced").then_some("advanced"),
        ota,
        cfg!(feature = "mqtt").then_some("mqtt"),
        cfg!(feature = "lite").then_some("lite"),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(",")
}

/// The PSRAM the image is built for (`hub/system` `build.psram`; Home
/// Assistant picks the release image by it): the classic ESP32's quad
/// PSRAM, or none (the no-PSRAM profile).
pub const PSRAM: &str = if cfg!(esp_idf_spiram) { "quad" } else { "none" };

/// The gateway platform.
pub struct Gateway;

/// A thread that restarts the hub in a second (the API reply goes out
/// first); its error when it could not start (no internal RAM for its
/// stack): the caller says so instead of a restart that never comes.
fn reboot_soon(why: &'static str) -> Result<(), String> {
    hub_coord::thread::spawn("reboot", 3072, move || {
        warn!("{why}: rebooting in 1 s");
        std::thread::sleep(Duration::from_secs(1));
        crate::restart()
    })
    .map(drop)
    .map_err(|e| format!("the restart could not start: {e}"))
}

impl hub_app::Platform for Gateway {
    fn system_parts(&self, put: &mut dyn FnMut(&str, J)) {
        let r = zrh_espapp::resources::get();
        let desc = unsafe { &*sys::esp_app_get_description() };
        let version = unsafe { std::ffi::CStr::from_ptr(desc.version.as_ptr()) }.to_string_lossy().into_owned();
        put("version", version.into());
        put("board", board().name.into());
        put("uptime_s", json!(logs::uptime_s()));
        put("heap", logs::heap_json());
        put("wifi", json!(net::wifi_info()));
        put("ethernet", json!(net::eth_info()));
        put("reset_reason", json!(unsafe { sys::esp_reset_reason() }));
        put("crash", zrh_espapp::cpanic::system_json());
        put("build", json!({"features": features(), "psram": PSRAM}));
        put("memory_mode", json!(r.memory_mode()));
        let mut limits = json!({
            "http_sockets": r.http_sockets,
            "ws_client_bytes": r.ws_client_bytes,
            "ws_total_bytes": r.ws_total_bytes,
            "ota_streams": r.ota_streams,
        });
        if let Some(m) = r.max_devices {
            limits["max_devices"] = m.into();
        }
        if let Some(m) = r.groups_bytes {
            limits["groups_bytes"] = m.into();
        }
        put("limits", limits);
        #[cfg(feature = "files")]
        put("storage", crate::files::status_json());
        #[cfg(feature = "hubdata")]
        put("storage", crate::hubdata::status_json());
        #[cfg(feature = "self-update")]
        put("firmware", crate::update::status());
        #[cfg(feature = "safeboot")]
        put("firmware", if crate::safeboot::present() { crate::safeboot::status() } else { crate::safeboot::usb_only() });
        #[cfg(feature = "ezsp")]
        put("ncp_update", crate::ncp::status_json());
        #[cfg(feature = "ti-bsl")]
        put("ncp_bsl", crate::bsl::status_json());
        #[cfg(all(feature = "ti-bsl", not(feature = "ezsp")))]
        put("ncp_update", crate::tiflash::status_json());
        #[cfg(feature = "gecko-stream")]
        put("ncp_update", crate::geckoflash::status_json());
        put("network_mode", net::mode().into());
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
        settings::set("api_token", Some(token))
    }
    fn reboot(&self) -> Result<(), String> {
        reboot_soon("hub/reboot")
    }
    fn random(&self, buf: &mut [u8]) {
        // Token rotation: from an entropy source also without the radio.
        crate::entropy::fill(buf)
    }
    fn logs(&self, max: usize) -> Vec<String> {
        logs::lines(max)
    }
    fn features(&self) -> Vec<&'static str> {
        let mut f = vec!["wifi", "reboot", "logs", "token_rotate", "time", "crash"];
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
