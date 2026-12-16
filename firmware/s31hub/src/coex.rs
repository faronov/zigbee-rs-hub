//! Wi-Fi and the in-process NCP's 802.15.4 radio on the S31's one 2.4 GHz
//! RF (docs/esp32-s31.md, "Wi-Fi and 802.15.4 coexistence"). `CONFIG_ESP_COEX_SW_COEXIST_ENABLE`
//! builds ESP-IDF's software coexistence in, but the arbiter counts 802.15.4
//! as active only after `esp_coex_wifi_i154_enable` (ESP-IDF v6.1.1
//! `esp_coex/src/coexist.c`: `coex_enable` and
//! `esp_coex_ieee802154_status_enable`), which ESP-IDF's Zigbee gateway and
//! Thread border router examples call once Wi-Fi runs: without it the
//! station found no access point at all on the board while the NCP ran.
//! What this image sets:
//!
//! - **the 802.15.4 priorities** ([`apply`], before the NCP starts):
//!   `esp_ieee802154_set_coex_config` with ESP-IDF's defaults, idle `IDLE`,
//!   RX/TX `LOW`, ACK-awaited RX/TX `MIDDLE`, set explicitly. A coordinator
//!   keeps its receiver on, so RX/TX is its priority nearly all the time:
//!   above `LOW` (RX/TX `MIDDLE`, ACK-awaited `HIGH`, as the C5 spike, PR #292,
//!   first chose) the station found its access point but never associated
//!   on the board (authentication timed out), so Wi-Fi gets the RF during
//!   its scans, connects, beacons and traffic, and 802.15.4 loses frames
//!   meanwhile (docs/esp32-s31.md, "Wi-Fi and 802.15.4 coexistence"). The
//!   automatic ACK's priority is the driver's own (`MIDDLE`, set at every
//!   enable);
//! - **Wi-Fi modem sleep, minimum** and **802.15.4 in the arbiter**
//!   ([`wifi_started`], once the station runs): `WIFI_PS_MIN_MODEM`
//!   (ESP-IDF's station default, set explicitly: the station wakes for
//!   every DTIM beacon) and `esp_coex_wifi_i154_enable`.
//!
//! Only with the in-process radio: with `radio` = `usb` the S31's 802.15.4
//! radio stays off and Wi-Fi keeps the RF.

use esp_idf_svc::sys;
use esp_idf_svc::sys::{
    ieee802154_coex_event_t_IEEE802154_HIGH as HIGH, ieee802154_coex_event_t_IEEE802154_IDLE as IDLE,
    ieee802154_coex_event_t_IEEE802154_LOW as LOW, ieee802154_coex_event_t_IEEE802154_MIDDLE as MIDDLE,
};
use log::info;

use crate::dongle;

// ESP-IDF v6.1.1 `esp_ieee802154.h` (not in esp-idf-sys's bindings; the type
// is `esp_coex_i154.h`'s). The driver keeps the configuration in a static
// that its enable does not reset, so it is set before the NCP starts.
unsafe extern "C" {
    fn esp_ieee802154_set_coex_config(config: sys::esp_ieee802154_coex_config_t);
    fn esp_ieee802154_get_coex_config() -> sys::esp_ieee802154_coex_config_t;
}

fn inproc() -> bool {
    dongle::source() == dongle::Source::Inproc
}

/// The 802.15.4 priorities, before the in-process NCP starts.
pub fn apply() {
    if !inproc() {
        return;
    }
    unsafe {
        esp_ieee802154_set_coex_config(sys::esp_ieee802154_coex_config_t { idle: IDLE, txrx: LOW, txrx_at: MIDDLE })
    };
    info!("coex: 802.15.4 priorities idle idle, rx/tx low, ack-awaited middle");
}

/// The station started (before it connects): modem sleep and 802.15.4 in
/// the arbiter.
#[cfg(feature = "wifi")]
pub fn wifi_started() {
    if let Err(e) = sys::esp!(unsafe { sys::esp_wifi_set_ps(sys::wifi_ps_type_t_WIFI_PS_MIN_MODEM) }) {
        log::warn!("coex: Wi-Fi modem sleep: {e}");
    }
    if !inproc() {
        return;
    }
    match sys::esp!(unsafe { sys::esp_coex_wifi_i154_enable() }) {
        Ok(()) => info!("coex: Wi-Fi (modem sleep min) and 802.15.4 under software coexistence"),
        Err(e) => log::warn!("coex: esp_coex_wifi_i154_enable: {e}"),
    }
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

#[cfg(feature = "wifi")]
fn wifi_ps() -> &'static str {
    let mut ps = sys::wifi_ps_type_t_WIFI_PS_NONE;
    if unsafe { sys::esp_wifi_get_ps(&mut ps) } != sys::ESP_OK {
        return "(Wi-Fi not started)";
    }
    match ps {
        sys::wifi_ps_type_t_WIFI_PS_NONE => "none",
        sys::wifi_ps_type_t_WIFI_PS_MIN_MODEM => "min modem",
        sys::wifi_ps_type_t_WIFI_PS_MAX_MODEM => "max modem",
        _ => "?",
    }
}

#[cfg(not(feature = "wifi"))]
fn wifi_ps() -> &'static str {
    "(no Wi-Fi in this image)"
}

/// The console's `coex`.
pub fn text() -> String {
    let c = unsafe { esp_ieee802154_get_coex_config() };
    format!(
        "coex: 802.15.4 idle {}, rx/tx {}, ack-awaited {} ({}); Wi-Fi power save {}\r\n",
        name(c.idle),
        name(c.txrx),
        name(c.txrx_at),
        if inproc() { "in-process radio" } else { "radio usb: 802.15.4 off" },
        wifi_ps(),
    )
}
