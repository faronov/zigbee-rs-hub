//! Where the classic ESP32's random numbers get their entropy (the
//! gateway firmware's `entropy` module drives it behind one lock).
//!
//! The classic ESP32's RNG (`esp_fill_random`) is a true RNG only while
//! the radio (Wi-Fi, Bluetooth) runs or the SAR-ADC entropy source is on
//! (`bootloader_random_enable`), and that source must not run together
//! with the radio. So a read takes the radio while a Wi-Fi driver runs and
//! the SAR-ADC source otherwise; the state follows every start and every
//! stop (de-initialisation) of the Wi-Fi driver. A stop the state missed
//! leaves reads without a source: pseudo-random API tokens and network
//! keys.

/// How the RNG is read now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RngRead {
    /// As it is: the running radio is the source.
    Radio,
    /// With the SAR-ADC source on around the read.
    SarAdc,
}

/// The entropy source's state.
#[derive(Debug, Default)]
pub struct EntropySource {
    radio: bool,
}

impl EntropySource {
    /// No radio yet (the bootloader leaves the SAR-ADC source off).
    pub const fn new() -> Self {
        Self { radio: false }
    }

    /// How a read takes its entropy now.
    pub const fn read(&self) -> RngRead {
        if self.radio { RngRead::Radio } else { RngRead::SarAdc }
    }

    /// Reads with `radio` or `adc` (which turns the SAR-ADC source on
    /// around its read), as [`read`](Self::read) says.
    pub fn fill(&self, radio: impl FnOnce(), adc: impl FnOnce()) {
        match self.read() {
            RngRead::Radio => radio(),
            RngRead::SarAdc => adc(),
        }
    }

    /// Runs the Wi-Fi start `f` (driver init and start); the radio is the
    /// source once it succeeded. A failed start has dropped its driver.
    pub fn start<T, E>(&mut self, f: impl FnOnce() -> Result<T, E>) -> Result<T, E> {
        let r = f();
        self.radio = r.is_ok();
        r
    }

    /// Runs the Wi-Fi stop `f` (the driver dropped, de-initialised); the
    /// SAR-ADC source is the source again afterwards.
    pub fn stop<R>(&mut self, f: impl FnOnce() -> R) -> R {
        let r = f();
        self.radio = false;
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(e: &EntropySource) -> &'static str {
        let used = core::cell::Cell::new("");
        e.fill(|| used.set("radio"), || used.set("adc"));
        used.get()
    }

    #[test]
    fn reads_follow_every_start_and_stop_of_the_radio() {
        let mut e = EntropySource::new();
        assert_eq!(source(&e), "adc", "no radio at boot");
        assert_eq!(e.start(|| Err::<(), ()>(())), Err(()));
        assert_eq!(source(&e), "adc", "a failed start has no driver");
        e.start(|| Ok::<(), ()>(())).unwrap();
        assert_eq!(source(&e), "radio");
        // Ethernet came back: the station is de-initialised.
        let mut deinit = false;
        e.stop(|| deinit = true);
        assert!(deinit);
        assert_eq!(source(&e), "adc", "no source left after the stop without the SAR-ADC");
        e.start(|| Ok::<(), ()>(())).unwrap();
        assert_eq!((e.read(), source(&e)), (RngRead::Radio, "radio"), "a new station again");
    }
}
