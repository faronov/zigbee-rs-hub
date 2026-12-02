//! Random bytes with an entropy source: the API token, the ZRHP backend's
//! PAN ID, extended PAN ID and network key, a rotated token.
//!
//! The classic ESP32's RNG (`esp_fill_random`) gives true random numbers
//! only while the radio (Wi-Fi, Bluetooth) runs or the SAR-ADC entropy
//! source is on (`bootloader_random_enable`); the bootloader turns that
//! source off before the application starts, and the classic ESP32 has no
//! other one (ESP-IDF Programming Guide, "Random Number Generation"). A
//! dongle on Ethernet never starts its radio, and a no-PSRAM image
//! de-initialises the station when Ethernet comes back. So [`fill`] reads
//! the RNG as it is while a Wi-Fi driver runs, and otherwise with the
//! SAR-ADC source on around the read (`hub_core::entropy`). That source
//! must not run together with the radio, the ADC or I2S: every start
//! ([`radio_start`]) and stop ([`radio_stop`]) of the Wi-Fi driver holds
//! the same lock and updates the state; the firmware uses neither the ADC
//! nor I2S.

use std::sync::Mutex;

use esp_idf_svc::sys;
use hub_core::entropy::EntropySource;

/// The source, and the lock every read, start and stop holds.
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

/// Runs the Wi-Fi start `f` (driver init and start) with [`fill`]'s
/// SAR-ADC source off; once it succeeded the RNG reads the radio.
pub fn radio_start<T, E>(f: impl FnOnce() -> Result<T, E>) -> Result<T, E> {
    source().start(f)
}

/// Runs the Wi-Fi stop `f` (the driver dropped: `esp_wifi_deinit`) with
/// [`fill`]'s SAR-ADC source off; afterwards the RNG reads with that
/// source again (without it, the station's teardown left it
/// pseudo-random).
pub fn radio_stop<R>(f: impl FnOnce() -> R) -> R {
    source().stop(f)
}
