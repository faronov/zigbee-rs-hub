//! The ESP32-S31's RGMII transmit clock and its PSRAM speed (ESP-IDF
//! v6.1.1): a build-time check (firmware/s31hub/build.rs) that the image's
//! sdkconfig lets the internal EMAC clock gigabit Ethernet at all.
//!
//! What ESP-IDF v6.1.1 does (sources):
//!
//! - The EMAC in RGMII mode drives TX_CLK from an internal PLL through an
//!   integer divider: 125 MHz at 1000 Mbit/s, 25 MHz at 100 Mbit/s,
//!   2.5 MHz at 10 Mbit/s (`esp_eth/src/mac/esp_eth_mac_esp.c`:
//!   `RX_TX_*_SPEED_CLK_HZ`, `emac_set_freq_ref_out_clock`: `div = pll /
//!   out`, then within 100 ppm of `out`, so in effect exactly).
//! - The PLL is `CONFIG_ETH_EMAC_RGMII_TX_CLK_SRC`: automatic picks the
//!   first internal source, the MPLL (`esp_hal_emac/esp32s31/emac_clk.c`);
//!   the EMAC asks it for the first multiple of 125 MHz on its 20 MHz grid
//!   (500 MHz). The CPLL's grid (40 MHz steps up to 320 MHz) has no multiple
//!   of 125 MHz; the APLL is set to any frequency.
//! - The octal PSRAM claims the MPLL first, at boot, at **500 MHz with
//!   `CONFIG_SPIRAM_SPEED_250M` and 400 MHz with any other speed**
//!   (`esp_psram/device/esp_psram_impl_ap_oct.c`:
//!   `AP_OCT_PSRAM_MPLL_DEFAULT_FREQ_MHZ`, the bus clock divided down from
//!   it). The EMAC then gets the MPLL as it runs ("MPLL is occupied
//!   already"): 400 MHz / 3 = 133.3 MHz, not 125 ("EMAC out frequency
//!   cannot be used", seen on the board at 200 MHz PSRAM).
//!
//! So with PSRAM on the MPLL, Ethernet needs 250 MHz PSRAM (500 MHz MPLL:
//! 125, 25 and 2.5 MHz divide it).

/// The RGMII TX_CLK of each link speed (1000, 100, 10 Mbit/s).
pub const TX_CLOCKS_HZ: [u32; 3] = [125_000_000, 25_000_000, 2_500_000];

/// `CONFIG_ETH_EMAC_RGMII_TX_CLK_SRC_*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxClockSource {
    /// `_AUTO`: the first internal source, the MPLL.
    Auto,
    /// `_MPLL`.
    Mpll,
    /// `_CPLL`.
    Cpll,
    /// `_APLL`.
    Apll,
}

/// Why the EMAC cannot make the RGMII clocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClockError {
    /// The PLL runs at `pll_hz`, which `out_hz` does not divide.
    NotDivisible {
        /// The PLL's frequency.
        pll_hz: u32,
        /// The TX_CLK it cannot make.
        out_hz: u32,
    },
    /// The CPLL's grid has no multiple of 125 MHz.
    CpllGrid,
}

/// The MPLL frequency the octal PSRAM sets at boot for `CONFIG_SPIRAM_SPEED`
/// (MHz).
pub const fn psram_mpll_hz(spiram_speed_mhz: u32) -> u32 {
    if spiram_speed_mhz == 250 {
        500_000_000
    } else {
        400_000_000
    }
}

/// The PLL frequency the EMAC's TX_CLK divides on the ESP32-S31, given the
/// source and the PSRAM speed (`None`: no PSRAM), or why every link speed's
/// clock cannot be made.
pub fn check(source: TxClockSource, spiram_speed_mhz: Option<u32>) -> Result<u32, ClockError> {
    let pll_hz = match (source, spiram_speed_mhz) {
        (TxClockSource::Cpll, _) => return Err(ClockError::CpllGrid),
        // Set exactly to 125 MHz.
        (TxClockSource::Apll, _) => TX_CLOCKS_HZ[0],
        (TxClockSource::Auto | TxClockSource::Mpll, Some(mhz)) => psram_mpll_hz(mhz),
        // The EMAC's own choice: the first multiple of 125 MHz on the 20 MHz grid.
        (TxClockSource::Auto | TxClockSource::Mpll, None) => 500_000_000,
    };
    match TX_CLOCKS_HZ
        .iter()
        .find(|&&out| !pll_hz.is_multiple_of(out))
    {
        Some(&out_hz) => Err(ClockError::NotDivisible { pll_hz, out_hz }),
        None => Ok(pll_hz),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn psram_at_250_mhz_leaves_the_mpll_at_500() {
        assert_eq!(check(TxClockSource::Auto, Some(250)), Ok(500_000_000));
        assert_eq!(check(TxClockSource::Mpll, Some(250)), Ok(500_000_000));
    }

    #[test]
    fn psram_at_other_speeds_holds_the_mpll_at_400_which_125_mhz_does_not_divide() {
        for mhz in [40, 100, 200] {
            assert_eq!(
                check(TxClockSource::Auto, Some(mhz)),
                Err(ClockError::NotDivisible {
                    pll_hz: 400_000_000,
                    out_hz: 125_000_000
                }),
                "{mhz} MHz"
            );
        }
    }

    #[test]
    fn without_psram_or_on_the_apll_every_speed_divides() {
        assert_eq!(check(TxClockSource::Auto, None), Ok(500_000_000));
        assert_eq!(check(TxClockSource::Apll, Some(200)), Ok(125_000_000));
    }

    #[test]
    fn the_cpll_cannot_make_125_mhz() {
        assert_eq!(check(TxClockSource::Cpll, None), Err(ClockError::CpllGrid));
        // Its grid: 40 MHz steps up to 320 MHz, none a multiple of 125 MHz.
        assert!((1..=8).all(|n| !(40_000_000u32 * n).is_multiple_of(125_000_000)));
    }
}
