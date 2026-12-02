//! The hub's app slot (`ota_0`) from the updater (`factory`): what it
//! holds, the writer (with the board's image rules, `crate::board`).

use std::ffi::CStr;

use esp_idf_svc::sys;
use hub_update::handoff::{App, AppState};
use hub_update::otadata::SlotState;
use hub_update::image::{Check, Refused};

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
    // From the otadata entries as the bootloader reads them: a trial that
    // failed in one sector is not taken for valid by another.
    let state = match zrh_espupdate::ota::slot_state(0) {
        Some(SlotState::New | SlotState::Pending) => AppState::Trial,
        Some(SlotState::Failed) => AppState::Aborted,
        // No entry (the hub erased otadata to come here, or installed over USB), or confirmed.
        Some(SlotState::None | SlotState::Valid) | None => AppState::Valid,
    };
    App { version, state }
}

fn esp(what: &str, e: sys::esp_err_t) -> Result<(), String> {
    if e == sys::ESP_OK { Ok(()) } else { Err(format!("{what}: error {e}")) }
}

fn factory() -> *const sys::esp_partition_t {
    unsafe {
        sys::esp_partition_find_first(
            sys::esp_partition_type_t_ESP_PARTITION_TYPE_APP,
            sys::esp_partition_subtype_t_ESP_PARTITION_SUBTYPE_APP_FACTORY,
            core::ptr::null(),
        )
    }
}

/// Selects the app slot for the next boot (its image on one trial): the
/// image verified first (otadata untouched when it does not), then otadata
/// erased (by selecting `factory`) and one entry for the slot. A second
/// select would write the same sequence number into the other sector, and
/// a crash on trial would boot the image again from there
/// (`hub_update::otadata`); call it once per boot of the hub.
pub fn select() -> Result<(), String> {
    let p = part();
    if p.is_null() {
        return Err("no app slot".into());
    }
    let mut sha = [0u8; 32];
    if unsafe { sys::esp_partition_get_sha256(p, sha.as_mut_ptr()) } != sys::ESP_OK {
        return Err("the app slot holds no valid image".into());
    }
    esp("esp_ota_set_boot_partition(factory)", unsafe { sys::esp_ota_set_boot_partition(factory()) })?;
    esp("esp_ota_set_boot_partition", unsafe { sys::esp_ota_set_boot_partition(p) })
}

/// Writes an image into the app slot, checked as it arrives
/// (`hub_update::image`); erases nothing before its start is checked. A
/// write that does not finish (cut short, refused at its end) erases the
/// slot's first sector: the slot then reads empty, also after a reset, and
/// an image that failed its checks is never booted.
pub struct Writer {
    check: Check,
    handle: Option<sys::esp_ota_handle_t>,
    begun: bool,
    done: bool,
}

impl Writer {
    /// An image of `size` bytes with `sha256` (if known).
    pub fn new(size: Option<u32>, sha256: Option<[u8; 32]>) -> Self {
        Writer { check: Check::new(crate::board::rules(), size, sha256), handle: None, begun: false, done: false }
    }

    /// The next piece.
    pub fn write(&mut self, data: &[u8]) -> Result<(), Refused> {
        self.check.feed(data)?;
        let fail = |m: String| Refused { code: "failed", message: m };
        if self.handle.is_none() {
            let mut h: sys::esp_ota_handle_t = 0;
            ST.lock().unwrap().slot_written = true;
            self.begun = true;
            esp("esp_ota_begin", unsafe { sys::esp_ota_begin(part(), sys::OTA_WITH_SEQUENTIAL_WRITES as usize, &mut h) }).map_err(fail)?;
            self.handle = Some(h);
        }
        let h = self.handle.expect("begun");
        esp("esp_ota_write", unsafe { sys::esp_ota_write(h, data.as_ptr().cast(), data.len()) }).map_err(fail)
    }

    /// Bytes written.
    pub fn written(&self) -> u32 {
        self.check.written()
    }

    /// After the last piece: size, SHA-256, build marker, then the whole
    /// image in flash (`esp_ota_end`). Its version; the caller boots it
    /// (`crate::boot_app`, which selects it once).
    pub fn finish(mut self) -> Result<String, Refused> {
        self.check.finish()?;
        let h = self.handle.take().ok_or(Refused { code: "invalid_value", message: "nothing written".into() })?;
        let fail = |m: String| Refused { code: "failed", message: m };
        esp("esp_ota_end (the image is not valid)", unsafe { sys::esp_ota_end(h) }).map_err(fail)?;
        self.done = true;
        let version = self.check.version().unwrap_or_default().to_string();
        let mut s = ST.lock().unwrap();
        s.slot_written = false;
        s.select_failed = false;
        s.app = App { version: Some(version.clone()), state: AppState::Valid };
        Ok(version)
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            unsafe { sys::esp_ota_abort(h) };
        }
        if self.begun && !self.done {
            let e = unsafe { sys::esp_partition_erase_range(part(), 0, 4096) };
            if e == sys::ESP_OK {
                log::info!("the app slot's write did not finish: its first sector erased (the slot reads empty)");
            } else {
                log::warn!("erasing the app slot's first sector: error {e}");
            }
            ST.lock().unwrap().app = App { version: None, state: AppState::Empty };
        }
    }
}
