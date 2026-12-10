//! Random bytes with an entropy source (the API token, a rotated token),
//! as the gateways' (`firmware/gateway/src/entropy.rs`): ESP-IDF's RNG is
//! a true RNG only while the radio runs or the SAR-ADC entropy source is
//! on (`bootloader_random_enable`); a board on Ethernet may never start
//! its Wi-Fi. The SAR-ADC source must not run with the radio: the Wi-Fi
//! start ([`radio_start`]) and the in-process NCP's 802.15.4 start
//! ([`ieee802154_start`]) hold the same lock. Once 802.15.4 runs (for the
//! rest of the boot: an NCP reset restarts the chip) the RF is on whatever
//! Wi-Fi does, and every read takes the RNG as it is.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use esp_idf_svc::sys;
use hub_core::entropy::EntropySource;

static SOURCE: Mutex<EntropySource> = Mutex::new(EntropySource::new());
/// The 802.15.4 radio runs (the RF is on for the rest of the boot).
static IEEE802154: AtomicBool = AtomicBool::new(false);

fn source() -> std::sync::MutexGuard<'static, EntropySource> {
    SOURCE.lock().unwrap_or_else(|p| p.into_inner())
}

/// Fills `buf` with random bytes from an entropy source.
pub fn fill(buf: &mut [u8]) {
    let s = source();
    let (ptr, len) = (buf.as_mut_ptr().cast(), buf.len());
    if IEEE802154.load(Ordering::Acquire) {
        unsafe { sys::esp_fill_random(ptr, len) };
        return;
    }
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

/// Runs the 802.15.4 radio start `f` with [`fill`]'s SAR-ADC source off;
/// once it succeeded the RNG reads the radio.
pub fn ieee802154_start<T, E>(f: impl FnOnce() -> Result<T, E>) -> Result<T, E> {
    let _source = source();
    let r = f();
    if r.is_ok() {
        IEEE802154.store(true, Ordering::Release);
    }
    r
}

/// The 802.15.4 radio stopped (the NCP failed after its start): the
/// SAR-ADC source again while no Wi-Fi runs.
pub fn ieee802154_stopped() {
    let _source = source();
    IEEE802154.store(false, Ordering::Release);
}
