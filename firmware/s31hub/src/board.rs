//! The board: Espressif ESP32-S31-Function-CoreBoard-1 (V1.0), the
//! ESP32-S31-WROOM-3 module (ESP32-S31, 16 MB flash, 16 MB in-package
//! PSRAM). Sources: the board's user guide and schematic V1.0
//! (dl.espressif.com/schematics/esp32-s31-function-coreboard-1-schematics.pdf,
//! 2026-05-13), ESP-IDF v6.1.1's `ETH_ESP32_EMAC_DEFAULT_CONFIG()` for the
//! ESP32-S31 (the same pins). Status: **bring-up** (RFC 0001's term): it
//! boots on one board (ESP32-S31NRV16 v0.0: PSRAM, the EMAC and the YT8531
//! at MDIO address 0); the Ethernet link is not proven yet.
//!
//! Kept in the shape of RFC 0001's board file (`docs/rfc/0001-*.md` §6.3)
//! for a board without host/NCP separation: `host`, `ethernet`, `usb_host`,
//! `leds`, `button`, and no `ncp`/`link` (the radio is the host chip's own,
//! integrated 802.15.4, or a dongle on the USB host port). It is not in `boards/` yet:
//! `tools/boardc` has neither an `esp32s31` chip file nor boards without an
//! NCP, and `hub_core::profile::BoardProfile` needs a link.

use serde_json::{Value as J, json};

/// Hardware id (`board.id`): the host name and mDNS name derive from it
/// (`zrh-<id>-xxxx`); never renamed once released.
pub const ID: &str = "s31-fcb1";
/// Display name.
pub const NAME: &str = "ESP32-S31-Function-CoreBoard-1";

/// `host`: chip, flash, PSRAM, console.
pub mod host {
    /// ESP-IDF target.
    pub const IDF_TARGET: &str = "esp32s31";
    /// Rust target.
    pub const RUST_TARGET: &str = "riscv32imafc-esp-espidf";
    /// Flash (MB).
    pub const FLASH_MB: u32 = 16;
    /// In-package PSRAM (MB), octal (the only mode ESP-IDF has for the S31).
    pub const PSRAM_MB: u32 = 16;
    /// The console: USB-Serial-JTAG (the "USB Serial/JTAG" Type-C).
    pub const CONSOLE: &str = "usb-serial-jtag";
}

/// `ethernet`: kind `rgmii`, the internal EMAC to a Motorcomm YT8531DC-CA
/// (U8). Straps (schematic page 3, "Default"): PHYAD0..2 pulled down
/// (their pull-ups R53/R54/R57 not fitted): PHY address 0; RXDLY pulled up
/// (R60 to GND not fitted): the PHY's ~2 ns RX clock delay on; TXDLY and
/// PLLOFF pulled down. 25 MHz crystal on the PHY (no reference clock from
/// the ESP32-S31). MDIO pulled up (R66, 4.7 kΩ).
pub mod ethernet {
    /// The PHY part.
    pub const PHY: &str = "YT8531DC";
    /// Its MDIO address (straps).
    pub const PHY_ADDR: i32 = 0;
    /// MDC (GPIO5) and MDIO (GPIO6).
    pub const MDC: i32 = 5;
    pub const MDIO: i32 = 6;
    /// ETH_PHY_RST (RESET_N, active low).
    pub const RESET: i32 = 7;
    /// ETH_INTN (INT_N/PME_N through R83, 0 Ω): not used (the driver polls
    /// the link).
    pub const INT: i32 = 4;
    /// RGMII: TXD0..3, TX_CTL, TX_CLK.
    pub const TXD: [i32; 4] = [8, 9, 10, 11];
    pub const TX_CTL: i32 = 12;
    pub const TX_CLK: i32 = 13;
    /// RGMII: RX_CLK, RX_CTL, RXD0..3.
    pub const RX_CLK: i32 = 14;
    pub const RX_CTL: i32 = 15;
    pub const RXD: [i32; 4] = [19, 18, 17, 16];
}

/// `usb_host`: the USB 2.0 Type-A port J4 ("USB High Speed Host") on the
/// module's USB_DP/USB_DM (module pins 40/41: the S31's high-speed USB OTG
/// with its UTMI PHY; GPIO33/34 are USB1P1, the USB-Serial-JTAG). VBUS
/// (VBUS_OUT) comes from a TI TPS2051CDBVR power switch (U5, 500 mA current
/// limit) whose EN (VBUS_EN) is pulled up to VCC_5V by R25 (10 kΩ; R29 to
/// GND not fitted): **always on, no GPIO** drives it. Its FLG (over-current)
/// goes only to test point TP1 (pull-up R23): no GPIO reads it. Schematic
/// V1.0 page 2 ("02_ESP32-S31"); the user guide: "the ESP32-S31 acts as a
/// USB host, providing up to 500 mA". The hub drives it as a Zigbee
/// dongle's serial port (`crate::usb`, `radio` = `usb`).
pub mod usb_host {
    /// The connector.
    pub const CONNECTOR: &str = "J4, USB 2.0 Type-A";
    /// The controller and PHY.
    pub const PHY: &str = "USB OTG high speed, UTMI";
    /// The VBUS switch.
    pub const VBUS_SWITCH: &str = "TPS2051CDBVR (U5), 500 mA";
    /// The switch's EN: none (pulled up, VBUS always on).
    pub const VBUS_ENABLE_GPIO: Option<i32> = None;
    /// The switch's FLG: none (test point TP1 only).
    pub const OVERCURRENT_GPIO: Option<i32> = None;
}

/// `leds`: the addressable RGB LED (WS2812-type) on GPIO60. Not driven in
/// H0 (an RMT driver for it is a later step); declared like RFC 0001's
/// `[[present]]`.
pub const RGB_LED: i32 = 60;

/// `button`: BOOT (GPIO61, a strapping pin: held low at reset enters the
/// ROM loader), active low: the link button (`crate::button`).
pub const BOOT_BUTTON: i32 = 61;

/// The in-process NCP's chip facts (`crate::ncp`, shared with
/// firmware/c5hub).
pub mod inproc {
    use esp_idf_svc::hal::cpu::Core;

    /// Basic cluster `ModelIdentifier` of the coordinator.
    pub const MODEL: &str = "ESP32-S31-Hub";
    /// `SYS_NEGOTIATE.chip`: 13, the ESP32-S31 (as zigbee-rs's S31 NCP image).
    pub const CHIP: u8 = 13;
    /// `SYS_GET_INFO.board`.
    pub const BOARD: &str = "esp32-s31-function-coreboard-1";
    /// The NCP thread's core: the hub's network, Wi-Fi and ESP-IDF's own
    /// tasks default to core 0; the radio interrupt is allocated on core 1
    /// too (`esp_ieee802154_enable` from the NCP thread).
    pub const CORE: Core = Core::Core1;
    /// The PHY library's TX power table on the ESP32-S31
    /// (`bt_bb_get_tx_pwr_table`, read on the lab board: -24..=21 dBm in
    /// 3 dB steps; zigbee-rs `products/esp32-zigbee-ncp/src/radio.rs`).
    pub const TX_POWER_RANGE: (i8, i8) = (-24, 21);
}

/// `hub/system` `board_facts`: what this image takes the board to be.
pub fn facts() -> J {
    json!({
        "id": ID,
        "status": "bring-up",
        "host": {
            "idf_target": host::IDF_TARGET,
            "rust_target": host::RUST_TARGET,
            "flash_mb": host::FLASH_MB,
            "psram_mb": host::PSRAM_MB,
            "console": host::CONSOLE,
        },
        "ethernet": {
            "kind": "rgmii",
            "phy": ethernet::PHY,
            "phy_addr": ethernet::PHY_ADDR,
            "mdc": ethernet::MDC,
            "mdio": ethernet::MDIO,
            "reset": ethernet::RESET,
            "int": ethernet::INT,
        },
        "radio": "integrated 802.15.4 (the in-process NCP), or a dongle on the USB host port",
        "usb_host": {
            "connector": usb_host::CONNECTOR,
            "phy": usb_host::PHY,
            "vbus_switch": usb_host::VBUS_SWITCH,
            "vbus_enable_gpio": usb_host::VBUS_ENABLE_GPIO,
            "overcurrent_gpio": usb_host::OVERCURRENT_GPIO,
        },
        "button": {"gpio": BOOT_BUTTON, "role": "link"},
        "not_driven": {"rgb_led": RGB_LED},
    })
}
