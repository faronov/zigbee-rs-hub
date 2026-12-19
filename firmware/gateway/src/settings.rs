//! Settings in the NVS namespace `zrh` of the default `nvs` partition.
//!
//! On the Dongle-M that partition belongs to the stock firmware too (its
//! Wi-Fi and web settings): the firmware only adds and changes keys of its
//! own namespace, never initialises the partition over existing data
//! (`nvs_flash_init` without the erase-and-retry fallback) and keeps
//! everything else out of NVS (Wi-Fi without NVS storage, no PHY
//! calibration data).
//!
//! | Key | Content |
//! |---|---|
//! | `wifi_ssid`, `wifi_pass` | Wi-Fi station credentials |
//! | `board` | NCP wiring overrides (`BoardProfile::apply` syntax) |
//! | `led` | LED brightness, 0–100 % |
//! | `api_token` | the API token (generated at the first boot with the hub) |
//! | `mqtt` | the MQTT bridge's settings (JSON) |
//! | `eth` | `off`: no Ethernet driver (no-PSRAM images; console `net eth off`) |
//! | `wifi` | `off`: the station stays off (no-PSRAM images; console `wifi off`) |
//! | `ncp_backend` | the backend setting (`auto`, `ezsp`, `zrhp`, `znp`) |
//! | `ezsp_baud` | the UART rate an EmberZNet NCP last answered at, when not the board's (`ezsp::start_rate`) |
//!
//! The lite edition also keeps the updater's handoff in the namespace `sb`
//! (`zrh_espapp::safeboot`); the updater reads `zrh` (`wifi_ssid`,
//! `wifi_pass`, `api_token`) and `sb`, and never writes NVS.

use std::sync::{Mutex, OnceLock};

use esp_idf_svc::nvs::{EspDefaultNvsPartition, EspNvs, NvsDefault};
use log::warn;

const NAMESPACE: &str = "zrh";

static NVS: Mutex<Option<EspNvs<NvsDefault>>> = Mutex::new(None);
/// The partition, for the other namespaces (the lite edition's `sb`: the
/// updater's handoff, `zrh_espapp::safeboot`).
static PARTITION: OnceLock<EspDefaultNvsPartition> = OnceLock::new();

/// Open NVS (once, at boot).
pub fn open() {
    // `false`: no erase when the partition is full or has a newer format.
    match EspDefaultNvsPartition::take_with(false) {
        Ok(p) => {
            let _ = PARTITION.set(p.clone());
            match EspNvs::new(p, NAMESPACE, true) {
                Ok(nvs) => *NVS.lock().unwrap() = Some(nvs),
                Err(e) => warn!("NVS namespace {NAMESPACE} unavailable ({e}); settings are not persisted"),
            }
        }
        Err(e) => warn!("NVS unavailable ({e}); settings are not persisted"),
    }
}

/// The default NVS partition, once [`open`] took it.
pub fn partition() -> Option<EspDefaultNvsPartition> {
    PARTITION.get().cloned()
}

/// A string setting.
pub fn get(key: &str) -> Option<String> {
    get_long(key, 256)
}

/// A string setting of up to `max` bytes.
pub fn get_long(key: &str, max: usize) -> Option<String> {
    let g = NVS.lock().unwrap();
    let mut buf = vec![0u8; max];
    g.as_ref()?.get_str(key, &mut buf).ok().flatten().map(str::to_string)
}

/// Store (`Some`) or remove (`None`) a string setting.
pub fn set(key: &str, value: Option<&str>) -> Result<(), String> {
    let mut g = NVS.lock().unwrap();
    let nvs = g.as_mut().ok_or("NVS unavailable")?;
    match value {
        Some(v) => nvs.set_str(key, v).map_err(|e| e.to_string()),
        None => nvs.remove(key).map(|_| ()).map_err(|e| e.to_string()),
    }
}
