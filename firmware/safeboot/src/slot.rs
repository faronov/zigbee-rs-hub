//! The hub's app slot (`ota_0`) from the updater (`factory`): what it
//! holds, the board's image rules, the writer.

use std::ffi::CStr;

use esp_idf_svc::sys;
use hub_core::espimage::chip;
use hub_update::handoff::{App, AppState};
use hub_update::image::{Check, Refused, Rules};

use crate::state::ST;

fn part() -> *const sys::esp_partition_t {
    unsafe {
        sys::esp_partition_find_first(
            sys::esp_partition_type_t_ESP_PARTITION_TYPE_APP,
            sys::esp_partition_subtype_t_ESP_PARTITION_SUBTYPE_APP_OTA_0,
            core::ptr::null(),
        )
    }
}

/// The app slot's image and state.
pub fn app() -> App {
    let p = part();
    if p.is_null() {
        return App { version: None, state: AppState::Empty };
    }
    // A full check of the image (segments, appended SHA-256): an
    // interrupted write fails it.
    let mut sha = [0u8; 32];
    if unsafe { sys::esp_partition_get_sha256(p, sha.as_mut_ptr()) } != sys::ESP_OK {
        return App { version: None, state: AppState::Empty };
    }
    let mut d: sys::esp_app_desc_t = unsafe { core::mem::zeroed() };
    let version = (unsafe { sys::esp_ota_get_partition_description(p, &mut d) } == sys::ESP_OK)
        .then(|| unsafe { CStr::from_ptr(d.version.as_ptr()) }.to_string_lossy().into_owned());
    let mut st: sys::esp_ota_img_states_t = 0;
    let state = match unsafe { sys::esp_ota_get_state_partition(p, &mut st) } {
        sys::ESP_OK => match st {
            sys::esp_ota_img_states_t_ESP_OTA_IMG_NEW | sys::esp_ota_img_states_t_ESP_OTA_IMG_PENDING_VERIFY => AppState::Trial,
            sys::esp_ota_img_states_t_ESP_OTA_IMG_ABORTED => AppState::Aborted,
            sys::esp_ota_img_states_t_ESP_OTA_IMG_INVALID => AppState::Empty,
            _ => AppState::Valid,
        },
        // No otadata entry (the hub erased it to come here, or installed over USB).
        _ => AppState::Valid,
    };
    App { version, state }
}

/// Flash size in MB.
pub fn flash_mb() -> u32 {
    let mut size = 0u32;
    unsafe { sys::esp_flash_get_size(core::ptr::null_mut(), &mut size) };
    size >> 20
}

unsafe extern "C" {
    /// ESP-IDF's eFuse field (components/efuse/esp32s3/esp_efuse_table.c).
    static ESP_EFUSE_PSRAM_CAP: [*const sys::esp_efuse_desc_t; 0];
}

/// The embedded PSRAM's interface from the eFuse (`PSRAM_CAP`: 1 = 8 MB, 3 =
/// 16 MB: octal; 2 = 2 MB, 4 = 4 MB: quad; 0: none or unknown).
pub fn psram() -> Option<&'static str> {
    let mut cap = 0u8;
    let e = unsafe { sys::esp_efuse_read_field_blob(core::ptr::addr_of!(ESP_EFUSE_PSRAM_CAP).cast::<*const sys::esp_efuse_desc_t>().cast_mut(), (&raw mut cap).cast(), 3) };
    match (e, cap) {
        (sys::ESP_OK, 1 | 3) => Some("octal"),
        (sys::ESP_OK, 2 | 4) => Some("quad"),
        _ => None,
    }
}

/// The release manifest's board id of the hub's image here: `known` (the
/// hub's request or last good release, e.g. a devtools edition), else from
/// the flash size and the PSRAM.
pub fn board(known: Option<&str>) -> String {
    if let Some(b) = known.filter(|b| !b.is_empty()) {
        return b.into();
    }
    let opi = if psram() == Some("octal") { "-opi" } else { "" };
    format!("thread-br-s3-hub-{}mb{opi}", flash_mb())
}

/// What a hub image for this board is: an ESP32-S3 `tbr-hub` image for this
/// flash size with this board's PSRAM build marker.
pub fn rules() -> Rules {
    let flash = match flash_mb() {
        8 => 3,
        16 => 4,
        _ => 2,
    };
    let needle: Option<(&'static [u8], &'static str)> = match psram() {
        Some("octal") => Some((b";psram=octal;", "built for quad PSRAM; this board has octal PSRAM")),
        Some(_) => Some((b";psram=quad;", "built for octal PSRAM; this board has quad PSRAM")),
        None => None,
    };
    Rules { image: "tbr-hub-", chip: chip::ESP32S3, flash_size: Some(flash), needle }
}

fn esp(what: &str, e: sys::esp_err_t) -> Result<(), String> {
    if e == sys::ESP_OK { Ok(()) } else { Err(format!("{what}: error {e}")) }
}

/// Selects the app slot for the next boot (its image on trial).
pub fn select() -> Result<(), String> {
    let p = part();
    if p.is_null() {
        return Err("no app slot".into());
    }
    esp("esp_ota_set_boot_partition", unsafe { sys::esp_ota_set_boot_partition(p) })
}

/// Writes an image into the app slot, checked as it arrives
/// (`hub_update::image`); erases nothing before its start is checked.
pub struct Writer {
    check: Check,
    handle: Option<sys::esp_ota_handle_t>,
}

impl Writer {
    /// An image of `size` bytes with `sha256` (if known).
    pub fn new(size: Option<u32>, sha256: Option<[u8; 32]>) -> Self {
        Writer { check: Check::new(rules(), size, sha256), handle: None }
    }

    /// The next piece.
    pub fn write(&mut self, data: &[u8]) -> Result<(), Refused> {
        self.check.feed(data)?;
        let fail = |m: String| Refused { code: "failed", message: m };
        if self.handle.is_none() {
            let mut h: sys::esp_ota_handle_t = 0;
            ST.lock().unwrap().slot_written = true;
            esp("esp_ota_begin", unsafe { sys::esp_ota_begin(part(), sys::OTA_WITH_SEQUENTIAL_WRITES as usize, &mut h) }).map_err(fail)?;
            self.handle = Some(h);
        }
        let h = self.handle.expect("begun");
        esp("esp_ota_write", unsafe { sys::esp_ota_write(h, data.as_ptr().cast(), data.len()) }).map_err(fail)
    }

    /// The image's version, once its start was checked.
    pub fn version(&self) -> Option<&str> {
        self.check.version()
    }

    /// Bytes written.
    pub fn written(&self) -> u32 {
        self.check.written()
    }

    /// After the last piece: size, SHA-256, build marker, then the whole
    /// image in flash (`esp_ota_end`); selects it. Its version.
    pub fn finish(mut self) -> Result<String, Refused> {
        self.check.finish()?;
        let h = self.handle.take().ok_or(Refused { code: "invalid_value", message: "nothing written".into() })?;
        let fail = |m: String| Refused { code: "failed", message: m };
        esp("esp_ota_end (the image is not valid)", unsafe { sys::esp_ota_end(h) }).map_err(fail)?;
        select().map_err(fail)?;
        ST.lock().unwrap().slot_written = false;
        Ok(self.check.version().unwrap_or_default().to_string())
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            unsafe { sys::esp_ota_abort(h) };
        }
    }
}
