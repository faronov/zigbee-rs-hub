//! Random bytes with an entropy source (the API token, a rotated token),
//! as the gateways' (`firmware/gateway/src/entropy.rs`): ESP-IDF's RNG is
//! a true RNG only while the radio runs or the SAR-ADC entropy source is
//! on (`bootloader_random_enable`); a board on Ethernet may never start
//! its radio. The SAR-ADC source must not run with the radio: the Wi-Fi
//! start ([`radio_start`]) holds the same lock.

use std::sync::Mutex;

use esp_idf_svc::sys;
use hub_core::entropy::EntropySource;

static SOURCE: Mutex<EntropySource> = Mutex::new(EntropySource::new());

fn source() -> std::sync::MutexGuard<'static, EntropySource> {
    SOURCE.lock().unwrap_or_else(|p| p.into_inner())
}

/// Fills `buf` with random bytes from an entropy source.
pub fn fill(buf: &mut [u8]) {
    let s = source();
    let (ptr, len) = (buf.as_mut_ptr().cast(), buf.len());
    s.fill(
        || unsafe { sys::esp_fill_random(ptr, len) },
        || unsafe {
            sys::bootloader_random_enable();
            sys::esp_fill_random(ptr, len);
            sys::bootloader_random_disable();
        },
    );
}

/// A new API token: 12 random bytes, lower-case hex.
pub fn token() -> String {
    let mut b = [0u8; 12];
    fill(&mut b);
    zrh_espapp::hex(&b)
}

/// Runs the Wi-Fi start `f` with [`fill`]'s SAR-ADC source off; once it
/// succeeded the RNG reads the radio.
#[cfg(feature = "wifi")]
pub fn radio_start<T, E>(f: impl FnOnce() -> Result<T, E>) -> Result<T, E> {
    source().start(f)
}
