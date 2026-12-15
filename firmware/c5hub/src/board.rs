//! The board: Espressif ESP32-C5-DevKitC-1 with the ESP32-C5-WROOM-1
//! module (ESP32-C5 revision v1.0: one RISC-V HP core at 240 MHz, 384 KB HP
//! SRAM; 8 MB flash; quad PSRAM: 4 MB on the N8R4, 8 MB on the N8R8, the
//! boot report reads what is fitted). Sources: the board's user guide v1.2
//! (RGB LED on GPIO27, the ordering table) and zigbee-rs's ESP32 platform
//! guide (BOOT on GPIO28 from the DevKitC-1 schematic v1.1). Status:
//! **untested** (RFC 0001's term): built, not run.
//!
//! In the shape of RFC 0001's board file for a board without host/NCP
//! separation, as firmware/s31hub's: `host`, `leds`, `button`, and no
//! `ncp`/`link` (the radio is the chip's own 802.15.4). No Ethernet and no
//! USB host: the Wi-Fi station is the only network.

use serde_json::{Value as J, json};

/// Hardware id (`board.id`): the host and mDNS names derive from it
/// (`zrh-<id>-xxxx`).
pub const ID: &str = "c5-devkitc1";
/// Display name.
pub const NAME: &str = "ESP32-C5-DevKitC-1";

/// `host`: chip, flash, PSRAM, console.
pub mod host {
    /// ESP-IDF target.
    pub const IDF_TARGET: &str = "esp32c5";
    /// Rust target (RV32IMAC: no F extension).
    pub const RUST_TARGET: &str = "riscv32imac-esp-espidf";
    /// Flash (MB): the lab board's XMC part.
    pub const FLASH_MB: u32 = 8;
    /// The smallest PSRAM of the board's variants (MB, quad): N8R4.
    pub const PSRAM_MB_MIN: u32 = 4;
    /// The console: USB-Serial-JTAG (the "ESP32-C5 USB" Type-C).
    pub const CONSOLE: &str = "usb-serial-jtag";
}

/// `leds`: the addressable RGB LED (WS2812-type) on GPIO27, a strapping
/// pin. Not driven.
pub const RGB_LED: i32 = 27;

/// `button`: BOOT (GPIO28, the boot-mode strapping pin: held low at reset
/// enters the ROM loader), active low: the link button (`crate::button`).
pub const BOOT_BUTTON: i32 = 28;

/// The in-process NCP's chip facts (`crate::ncp`, firmware/s31hub's).
pub mod inproc {
    use esp_idf_svc::hal::cpu::Core;

    /// Basic cluster `ModelIdentifier` of the coordinator.
    pub const MODEL: &str = "ESP32-C5-Hub";
    /// `SYS_NEGOTIATE.chip`: 0. zigbee-rs's ZRHP chip table (host-protocol
    /// §7.1) has no ESP32-C5 yet; a value is assigned there before this
    /// leaves the spike. The hub does not interpret it.
    pub const CHIP: u8 = 0;
    /// `SYS_GET_INFO.board`.
    pub const BOARD: &str = "esp32-c5-devkitc-1";
    /// The only core: the NCP thread shares it with Wi-Fi, lwIP, the hub's
    /// threads and the radio interrupt (docs/esp32-c5.md, "One core").
    pub const CORE: Core = Core::Core0;
    /// ESP-IDF v5.5.1 `hal/<chip>/ieee802154_ll.h`'s range for the H2/C5
    /// (zigbee-rs `products/esp32-zigbee-ncp/src/radio.rs`), 3 dB steps. On
    /// v6.1.1 the PHY library's table decides (`bt_bb_get_tx_pwr_table`):
    /// to be read on the board.
    pub const TX_POWER_RANGE: (i8, i8) = (-24, 20);
}

/// `hub/system` `board_facts`: what this image takes the board to be.
pub fn facts() -> J {
    json!({
        "id": ID,
        "status": "untested",
        "host": {
            "idf_target": host::IDF_TARGET,
            "rust_target": host::RUST_TARGET,
            "flash_mb": host::FLASH_MB,
            "psram_mb_min": host::PSRAM_MB_MIN,
            "console": host::CONSOLE,
            "cores": 1,
        },
        "radio": "integrated 802.15.4 (the in-process NCP), sharing the 2.4 GHz RF with Wi-Fi (software coexistence)",
        "button": {"gpio": BOOT_BUTTON, "role": "link"},
        "not_driven": {"rgb_led": RGB_LED},
    })
}
