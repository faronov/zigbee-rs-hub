//! ESP-IDF's app slots as an update sees them
//! ([`hub_update::slot::OtaSlot`]): the slot an update writes (the other OTA
//! slot; from the updater's `factory`, `ota_0`) written with `esp_ota_begin`
//! (sequential writes), validated by `esp_ota_end`, selected with
//! `esp_ota_set_boot_partition`; the running image's trial state with a
//! rollback bootloader, and its confirmation.

use std::ffi::CStr;

use esp_idf_svc::sys;
use hub_update::slot::{OtaSlot, Target, Trial};

fn text(b: &[core::ffi::c_char]) -> String {
    unsafe { CStr::from_ptr(b.as_ptr()) }.to_string_lossy().into_owned()
}

fn label(p: *const sys::esp_partition_t) -> String {
    if p.is_null() { "-".into() } else { text(unsafe { &(*p).label }) }
}

/// Project and version of the app in `p`.
pub fn app_in(p: *const sys::esp_partition_t) -> Option<(String, String)> {
    if p.is_null() {
        return None;
    }
    let mut d: sys::esp_app_desc_t = unsafe { core::mem::zeroed() };
    (unsafe { sys::esp_ota_get_partition_description(p, &mut d) } == sys::ESP_OK).then(|| (text(&d.project_name), text(&d.version)))
}

/// The slot an update writes.
pub fn target() -> *const sys::esp_partition_t {
    unsafe { sys::esp_ota_get_next_update_partition(core::ptr::null()) }
}

/// The running image's trial state (`rollback`: the firmware is built with
/// `CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE`).
pub fn trial(rollback: bool) -> Trial {
    if !rollback {
        return Trial::Off;
    }
    let mut state: sys::esp_ota_img_states_t = 0;
    let running = unsafe { sys::esp_ota_get_running_partition() };
    if unsafe { sys::esp_ota_get_state_partition(running, &mut state) } != sys::ESP_OK {
        // No otadata entry: installed over USB.
        return Trial::Confirmed;
    }
    match state {
        sys::esp_ota_img_states_t_ESP_OTA_IMG_PENDING_VERIFY => Trial::Pending,
        // The bootloader turns NEW into PENDING_VERIFY when it has rollback.
        sys::esp_ota_img_states_t_ESP_OTA_IMG_NEW => Trial::NoRollback,
        _ => Trial::Confirmed,
    }
}

/// Confirms the running image if it is on trial (cancels the rollback);
/// whether it was.
pub fn confirm() -> Result<bool, String> {
    if trial(true) != Trial::Pending {
        return Ok(false);
    }
    match unsafe { sys::esp_ota_mark_app_valid_cancel_rollback() } {
        sys::ESP_OK => Ok(true),
        e => Err(format!("esp_ota_mark_app_valid_cancel_rollback: error {e}")),
    }
}

/// The app slots of this chip's partition table.
pub struct EspOta {
    rollback: bool,
    handle: Option<sys::esp_ota_handle_t>,
    part: *const sys::esp_partition_t,
}

// The partition is a static ESP-IDF table entry; the handle is ESP-IDF's.
unsafe impl Send for EspOta {}

impl EspOta {
    /// `rollback`: the firmware's bootloader may put an update on trial.
    pub fn new(rollback: bool) -> Self {
        EspOta { rollback, handle: None, part: core::ptr::null() }
    }
}

fn esp_err(what: &str, e: sys::esp_err_t) -> String {
    format!("{what}: error {e}")
}

impl OtaSlot for EspOta {
    fn running(&self) -> String {
        label(unsafe { sys::esp_ota_get_running_partition() })
    }

    fn version(&self) -> String {
        text(unsafe { &(*sys::esp_app_get_description()).version })
    }

    fn target(&self) -> Option<Target> {
        let t = target();
        (!t.is_null()).then(|| Target { label: label(t), size: unsafe { (*t).size }, holds: app_in(t) })
    }

    fn begin(&mut self, _size: u32) -> Result<(), String> {
        self.abort();
        let t = target();
        if t.is_null() {
            return Err("no other app slot".into());
        }
        let mut handle: sys::esp_ota_handle_t = 0;
        match unsafe { sys::esp_ota_begin(t, sys::OTA_WITH_SEQUENTIAL_WRITES as usize, &mut handle) } {
            sys::ESP_OK => {
                self.handle = Some(handle);
                self.part = t;
                Ok(())
            }
            e => Err(esp_err("esp_ota_begin", e)),
        }
    }

    fn write(&mut self, data: &[u8]) -> Result<(), String> {
        let h = self.handle.ok_or("no update begun")?;
        match unsafe { sys::esp_ota_write(h, data.as_ptr().cast(), data.len()) } {
            sys::ESP_OK => Ok(()),
            e => Err(esp_err("esp_ota_write", e)),
        }
    }

    fn abort(&mut self) {
        if let Some(h) = self.handle.take() {
            unsafe { sys::esp_ota_abort(h) };
        }
    }

    fn finish(&mut self) -> Result<(String, String), String> {
        let h = self.handle.take().ok_or("no update begun")?;
        // Frees the handle whatever the verdict: header, chip, segments,
        // appended SHA-256.
        match unsafe { sys::esp_ota_end(h) } {
            sys::ESP_OK => app_in(self.part).ok_or_else(|| "no application description in the image".into()),
            e => Err(esp_err("esp_ota_end", e)),
        }
    }

    fn activate(&mut self) -> Result<(), String> {
        if self.part.is_null() {
            return Err("no update written".into());
        }
        match unsafe { sys::esp_ota_set_boot_partition(self.part) } {
            sys::ESP_OK => Ok(()),
            e => Err(esp_err("esp_ota_set_boot_partition", e)),
        }
    }

    fn trial(&self) -> Trial {
        trial(self.rollback)
    }
}
