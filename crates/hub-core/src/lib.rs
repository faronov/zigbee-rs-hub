//! Portable core of `zigbee-rs-hub`.
//!
//! - [`board`]: wiring of the Espressif Thread Border Router / Zigbee Gateway
//!   board (ESP32-S3 host, ESP32-H2 NCP), checked against schematic v1.3.
//! - [`lines`]: esptool auto-reset semantics (DTR/RTS → EN/BOOT) used by the
//!   phase-0 USB bridge and, later, by the hub's NCP lifecycle.
//! - [`layout`]: S3 flash layouts (the 4 MB and 8 MB safeboot layouts) and
//!   their boot check, the `hubdata` maps.
//! - [`profile`]: board profiles (Thread BR board, SONOFF Dongle-M): NCP
//!   UART, reset/loader lines, Ethernet, LED, button, console, flash/PSRAM,
//!   with a wiring check.
//! - [`resources`]: buffer limits from the PSRAM detected at boot.
//! - [`gecko`]: the Silicon Labs Gecko bootloader's UART XMODEM path to an
//!   EFR32 NCP (the Dongle-M's MG24): GBL validation, XMODEM-CRC, the menu.
//! - [`espimage`]: ESP-IDF image headers and app descriptions, partition
//!   tables (the checks before the hub writes its own or the H2's image).
//! - [`esprom`]: the Espressif serial ROM loader (the Thread BR board's H2
//!   NCP flashed by the S3): SLIP, commands, write and MD5 verify.
//! - `zrhp` (feature `zrhp`): re-export of the `zigbee-zrhp` protocol crate.

#![no_std]

#[cfg(test)]
extern crate std;

#[cfg(feature = "zrhp")]
pub use zigbee_zrhp as zrhp;

pub mod board;
pub mod espimage;
pub mod esprom;
pub mod gecko;
pub mod layout;
pub mod lines;
pub mod profile;
pub mod resources;
