//! Wi-Fi and 802.15.4 on the C5's one 2.4 GHz RF (docs/esp32-c5.md,
//! "Coexistence"): ESP-IDF's software coexistence arbitrates between the
//! Wi-Fi station and the in-process NCP's radio. What this image sets:
//!
//! - **802.15.4 in the arbiter** ([`wifi_started`]):
//!   `esp_coex_wifi_i154_enable` once the station runs (as ESP-IDF's Zigbee
//!   gateway and Thread border router examples do). Without it the arbiter
//!   does not count 802.15.4 as active;
//! - **Wi-Fi modem sleep, minimum** (`WIFI_PS_MIN_MODEM`, ESP-IDF's
//!   station default, set explicitly): the station wakes for every DTIM
//!   beacon only, which leaves the RF to 802.15.4 between them (ESP-IDF's
//!   Zigbee gateway example sets the same);
//! - **the 802.15.4 priorities** ([`apply`], setting `coex`):
//!   `esp_ieee802154_set_coex_config` with the priority of the radio's
//!   idle, RX/TX and ACK-awaited RX/TX states. A coordinator keeps its
//!   receiver on, so `txrx` is its priority nearly all the time;
//! - **the Wi-Fi band** (setting `wifi_band`): `2g`, `5g` or `auto`. On
//!   5 GHz Wi-Fi does not occupy 2.4 GHz air, but the RF is still shared in
//!   time.
//!
//! The settings take effect from the next `restart`. The automatic ACK's
//! priority is the driver's own (`IEEE802154_MIDDLE`, set at every enable).

use esp_idf_svc::sys;
use esp_idf_svc::sys::{
    ieee802154_coex_event_t_IEEE802154_HIGH as HIGH, ieee802154_coex_event_t_IEEE802154_IDLE as IDLE,
    ieee802154_coex_event_t_IEEE802154_LOW as LOW, ieee802154_coex_event_t_IEEE802154_MIDDLE as MIDDLE,
};
use log::{info, warn};
use serde_json::{Value as J, json};

use crate::settings;

// `esp_ieee802154_set_coex_config` and its getter (ESP-IDF v6.1.1
// `esp_ieee802154.h`, not in esp-idf-sys's bindings; the type is
// `esp_coex_i154.h`'s). The driver keeps the configuration in a static
// that its enable does not reset, so it may be set before the NCP starts.
unsafe extern "C" {
    fn esp_ieee802154_set_coex_config(config: sys::esp_ieee802154_coex_config_t);
    fn esp_ieee802154_get_coex_config() -> sys::esp_ieee802154_coex_config_t;
}

/// The 802.15.4 priority profiles (setting `coex`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    /// Above an idle (sleeping, beacon-listening) Wi-Fi: RX/TX `MIDDLE`,
    /// ACK-awaited RX/TX `HIGH`, idle `LOW`. The default.
    Coordinator,
    /// ESP-IDF's defaults: RX/TX `LOW`, ACK-awaited `MIDDLE`, idle `IDLE`.
    Idf,
}

impl Profile {
    /// The stored profile (default [`Profile::Coordinator`]).
    pub fn stored() -> Profile {
        match settings::get("coex").as_deref() {
            Some("idf") => Profile::Idf,
            _ => Profile::Coordinator,
        }
    }

    fn parse(s: &str) -> Option<Profile> {
        match s {
            "coordinator" => Some(Profile::Coordinator),
            "idf" => Some(Profile::Idf),
            _ => None,
        }
    }

    /// The setting's value.
    pub fn as_str(self) -> &'static str {
        match self {
            Profile::Coordinator => "coordinator",
            Profile::Idf => "idf",
        }
    }

    fn config(self) -> sys::esp_ieee802154_coex_config_t {
        let (idle, txrx, txrx_at) = match self {
            Profile::Coordinator => (LOW, MIDDLE, HIGH),
            Profile::Idf => (IDLE, LOW, MIDDLE),
        };
        sys::esp_ieee802154_coex_config_t { idle, txrx, txrx_at }
    }
}

/// The Wi-Fi band (setting `wifi_band`).
fn band() -> (&'static str, sys::wifi_band_mode_t) {
    match settings::get("wifi_band").as_deref() {
        Some("2g") => ("2g", sys::wifi_band_mode_t_WIFI_BAND_MODE_2G_ONLY),
        Some("5g") => ("5g", sys::wifi_band_mode_t_WIFI_BAND_MODE_5G_ONLY),
        _ => ("auto", sys::wifi_band_mode_t_WIFI_BAND_MODE_AUTO),
    }
}

/// The 802.15.4 priorities of the stored profile, before the NCP starts.
pub fn apply() {
    let p = Profile::stored();
    unsafe { esp_ieee802154_set_coex_config(p.config()) };
    info!("coex: 802.15.4 priorities {}", p.as_str());
}

/// The station started (before it connects): the band, modem sleep and
/// 802.15.4 in the arbiter.
pub fn wifi_started() {
    let (name, mode) = band();
    if let Err(e) = sys::esp!(unsafe { sys::esp_wifi_set_band_mode(mode) }) {
        warn!("coex: Wi-Fi band {name}: {e}");
    }
    if let Err(e) = sys::esp!(unsafe { sys::esp_wifi_set_ps(sys::wifi_ps_type_t_WIFI_PS_MIN_MODEM) }) {
        warn!("coex: Wi-Fi modem sleep: {e}");
    }
    match sys::esp!(unsafe { sys::esp_coex_wifi_i154_enable() }) {
        Ok(()) => info!("coex: Wi-Fi ({name}, modem sleep min) and 802.15.4 under software coexistence"),
        Err(e) => warn!("coex: esp_coex_wifi_i154_enable: {e}"),
    }
}

/// Stores the profile (console `coex`).
pub fn set_profile(s: &str) -> Result<String, String> {
    let p = Profile::parse(s).ok_or("coex: coordinator | idf")?;
    settings::set("coex", Some(p.as_str()))?;
    Ok(format!("coex {} from the next restart", p.as_str()))
}

/// Stores the band (console `wifi band`).
pub fn set_band(s: &str) -> Result<String, String> {
    if !matches!(s, "2g" | "5g" | "auto") {
        return Err("wifi band: 2g | 5g | auto".into());
    }
    settings::set("wifi_band", Some(s))?;
    Ok(format!("Wi-Fi band {s} from the next restart"))
}

fn name(e: sys::ieee802154_coex_event_t) -> &'static str {
    match e {
        HIGH => "high",
        MIDDLE => "middle",
        LOW => "low",
        IDLE => "idle",
        _ => "?",
    }
}

/// `hub/system` `coex` and the console's `coex`.
pub fn status_json() -> J {
    let c = unsafe { esp_ieee802154_get_coex_config() };
    let mut ps = sys::wifi_ps_type_t_WIFI_PS_NONE;
    let ps = (unsafe { sys::esp_wifi_get_ps(&mut ps) } == sys::ESP_OK).then_some(ps);
    json!({
        "profile": Profile::stored().as_str(),
        "ieee802154": {"idle": name(c.idle), "txrx": name(c.txrx), "txrx_at": name(c.txrx_at), "ack": "middle"},
        "wifi_band": band().0,
        "wifi_ps": ps.map(|p| match p {
            sys::wifi_ps_type_t_WIFI_PS_NONE => "none",
            sys::wifi_ps_type_t_WIFI_PS_MIN_MODEM => "min_modem",
            sys::wifi_ps_type_t_WIFI_PS_MAX_MODEM => "max_modem",
            _ => "?",
        }),
    })
}
