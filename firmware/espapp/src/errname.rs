//! ESP-IDF error codes as hex where ESP-IDF has no name for them.
//!
//! `esp_err_to_name` is wrapped (`--wrap`, the firmwares' build.rs). The
//! 4 MB images are built without ESP-IDF's name table
//! (`CONFIG_ESP_ERR_TO_NAME_LOOKUP=n`, about 7 KB of flash): ESP-IDF then
//! names every code `UNKNOWN ERROR` (`ERROR` with the table, for a code it
//! does not know). The wrapper gives such a code as hex instead (`0x105`,
//! `-0x1` for `ESP_FAIL`; `hub_core::errtext`), to every caller: ESP-IDF's
//! and esp-idf-svc's logs, `EspError`'s `Display` (only the name). Names
//! ESP-IDF has are passed through.

use core::ffi::{CStr, c_char};

use esp_idf_svc::sys;
use hub_core::errtext::ErrTexts;

/// Room for twice the distinct codes a boot is likely to meet (a few
/// network, flash and driver errors; one slot per code, 17 B each); beyond
/// that, and for a call that finds its code still being written by
/// another task, ESP-IDF's own text.
static TEXTS: ErrTexts<32> = ErrTexts::new();

unsafe extern "C" {
    fn __real_esp_err_to_name(code: sys::esp_err_t) -> *const c_char;
}

#[unsafe(no_mangle)]
unsafe extern "C" fn __wrap_esp_err_to_name(code: sys::esp_err_t) -> *const c_char {
    // SAFETY: ESP-IDF's static text.
    let name = unsafe { __real_esp_err_to_name(code) };
    if !matches!(unsafe { CStr::from_ptr(name) }.to_bytes(), b"UNKNOWN ERROR" | b"ERROR") {
        return name;
    }
    if code == sys::ESP_OK {
        return c"ESP_OK".as_ptr();
    }
    TEXTS.get(code).map_or(name, CStr::as_ptr)
}
