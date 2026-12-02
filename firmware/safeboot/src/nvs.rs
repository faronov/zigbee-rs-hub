//! The hub's NVS, read only: Wi-Fi settings and the API token (the
//! board's settings namespace: `hub` on the S3, `zrh` on the lite board), the request and the last good release (namespace `sb`, written
//! by the hub). Opened with ESP-IDF's plain `nvs_flash_init`: a partition
//! that needs erasing (a newer format, no free page) is left alone and read
//! as empty; the updater then runs with an access point and no token.

use std::ffi::CString;

use esp_idf_svc::sys;
use hub_update::handoff::{Good, Request, nvs};
use log::warn;

/// What the updater reads.
#[derive(Debug, Default)]
pub struct Settings {
    pub ssid: Option<String>,
    pub pass: String,
    /// The API token (`None`: none stored: no authentication).
    pub token: Option<String>,
    pub request: Option<Request>,
    pub good: Option<Good>,
    /// The hub's failed runs in a row (`sb/fails`).
    pub fails: u8,
}

struct Handle(sys::nvs_handle_t);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { sys::nvs_close(self.0) };
    }
}

fn open(ns: &str) -> Option<Handle> {
    let ns = CString::new(ns).ok()?;
    let mut h: sys::nvs_handle_t = 0;
    (unsafe { sys::nvs_open(ns.as_ptr(), sys::nvs_open_mode_t_NVS_READONLY, &mut h) } == sys::ESP_OK).then_some(Handle(h))
}

fn get_u8(h: &Handle, key: &str) -> Option<u8> {
    let key = CString::new(key).ok()?;
    let mut v: u8 = 0;
    (unsafe { sys::nvs_get_u8(h.0, key.as_ptr(), &mut v) } == sys::ESP_OK).then_some(v)
}

fn get(h: &Handle, key: &str) -> Option<String> {
    let key = CString::new(key).ok()?;
    let mut len: usize = 0;
    if unsafe { sys::nvs_get_str(h.0, key.as_ptr(), core::ptr::null_mut(), &mut len) } != sys::ESP_OK || len == 0 || len > 4000 {
        return None;
    }
    let mut buf = vec![0u8; len];
    if unsafe { sys::nvs_get_str(h.0, key.as_ptr(), buf.as_mut_ptr().cast(), &mut len) } != sys::ESP_OK {
        return None;
    }
    buf.truncate(len.saturating_sub(1));
    String::from_utf8(buf).ok()
}

/// Reads what the updater needs.
pub fn read() -> Settings {
    let mut s = Settings::default();
    let e = unsafe { sys::nvs_flash_init() };
    if e != sys::ESP_OK {
        warn!("NVS: error {e}: no settings (access point, no token)");
        return s;
    }
    if let Some(h) = open(crate::board::SETTINGS_NS) {
        s.ssid = get(&h, nvs::WIFI_SSID).filter(|v| !v.is_empty());
        s.pass = get(&h, nvs::WIFI_PASS).unwrap_or_default();
        s.token = get(&h, nvs::TOKEN).filter(|v| !v.is_empty());
    }
    if let Some(h) = open(nvs::SB) {
        s.request = get(&h, nvs::REQUEST).and_then(|v| Request::parse(&v).map_err(|e| warn!("request: {e}")).ok());
        s.good = get(&h, nvs::GOOD).and_then(|v| Good::parse(&v).map_err(|e| warn!("last good: {e}")).ok());
        s.fails = get_u8(&h, nvs::FAILS).unwrap_or(0);
    }
    s
}
