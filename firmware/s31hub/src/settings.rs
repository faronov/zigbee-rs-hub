//! Settings in the NVS namespace `zrh` of the `nvs` partition (as the
//! gateways', `firmware/gateway/src/settings.rs`).
//!
//! | Key | Content |
//! |---|---|
//! | `wifi_ssid`, `wifi_pass` | Wi-Fi station credentials (feature `wifi`) |
//! | `api_token` | the API token (generated at the first boot) |
//! | `radio`, `usb_backend`, `usb_seen` | the radio source and the USB dongle's backend (`crate::dongle`) |

use std::sync::{Mutex, OnceLock};

use esp_idf_svc::nvs::{EspDefaultNvsPartition, EspNvs, NvsDefault};
use log::warn;

const NAMESPACE: &str = "zrh";

static NVS: Mutex<Option<EspNvs<NvsDefault>>> = Mutex::new(None);
static PARTITION: OnceLock<EspDefaultNvsPartition> = OnceLock::new();

/// Opens NVS (once, at boot); a partition that is full or of a newer format
/// is erased (it is this image's own).
pub fn open() {
    match EspDefaultNvsPartition::take() {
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

/// The default NVS partition, once [`open`] took it (Wi-Fi's calibration).
#[cfg_attr(not(feature = "wifi"), allow(dead_code))]
pub fn partition() -> Option<EspDefaultNvsPartition> {
    PARTITION.get().cloned()
}

/// A string setting (up to 256 bytes).
pub fn get(key: &str) -> Option<String> {
    let g = NVS.lock().unwrap();
    let mut buf = vec![0u8; 256];
    g.as_ref()?.get_str(key, &mut buf).ok().flatten().map(str::to_string)
}

/// Stores (`Some`) or removes (`None`) a string setting.
pub fn set(key: &str, value: Option<&str>) -> Result<(), String> {
    let mut g = NVS.lock().unwrap();
    let nvs = g.as_mut().ok_or("NVS unavailable")?;
    match value {
        Some(v) => nvs.set_str(key, v).map_err(|e| e.to_string()),
        None => nvs.remove(key).map(|_| ()).map_err(|e| e.to_string()),
    }
}
