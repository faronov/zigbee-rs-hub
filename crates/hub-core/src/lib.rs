//! Portable core of `zigbee-rs-hub`.
//!
//! - [`board`]: wiring of the Espressif Thread Border Router / Zigbee Gateway
//!   board (ESP32-S3 host, ESP32-H2 NCP), checked against schematic v1.3.
//! - [`entropy`]: where the classic ESP32's RNG gets its entropy (the
//!   radio, or the SAR-ADC source), following the Wi-Fi driver.
//! - [`lines`]: esptool auto-reset semantics (DTR/RTS → EN/BOOT) used by the
//!   phase-0 USB bridge and, later, by the hub's NCP lifecycle.
//! - [`layout`]: flash layouts (the S3's 4 MB and 8 MB safeboot layouts,
//!   the lite edition's 4 MB tables) and their boot check, the `hubdata`
//!   maps.
//! - [`profile`]: board profiles (Thread BR board, SONOFF Dongle-M,
//!   SMLIGHT SLZB-06, HamGeek HMG-01 Plus): NCP
//!   UART, reset/loader lines, Ethernet, LED, button, console, flash/PSRAM,
//!   with a wiring check.
//! - [`resources`]: buffer limits from the PSRAM detected at boot.
//! - [`improv`]: Improv Serial packets on the console (Wi-Fi credentials
//!   right after a USB install from the web flasher).
//! - [`setup`]: the setup access point of a hub without a network: when it
//!   opens and closes, the button press that guards its page, the phones'
//!   connectivity checks it answers with its page (captive portal).
//! - [`dns`]: the setup access point's captive DNS and the hub's own name
//!   on the LAN by multicast DNS (`<host>.local`, `_http._tcp`,
//!   `_zigbee-rs-hub._tcp`), as bytes.
//! - [`link`]: the link button: a LAN client without the API token gets it
//!   when someone at the hub holds its button (`hub/link/start`).
//! - [`gecko`]: the Silicon Labs Gecko bootloader's UART XMODEM path to an
//!   EFR32 NCP (the Dongle-M's MG24): GBL validation, XMODEM-CRC, the menu.
//! - [`espimage`]: ESP-IDF image headers and app descriptions, partition
//!   tables (the checks before the hub writes its own or the H2's image).
//! - [`esprom`]: the Espressif serial ROM loader (the Thread BR board's H2
//!   NCP flashed by the S3): SLIP, commands, write and MD5 verify.
//! - [`tibsl`]: the TI CC13xx/CC26xx ROM serial bootloader: packets, a
//!   session, the radio's flash written from a stream with its CCFG
//!   checked first and written last (the lite edition's CC2652 radios).
//! - [`errtext`]: ESP-IDF error codes as hex text, for the images built
//!   without ESP-IDF's error name table.
//! - [`rgmii`]: the ESP32-S31's RGMII TX clock against its PSRAM speed
//!   (both on the MPLL): the check firmware/s31hub's build runs.
//! - `zrhp` (feature `zrhp`): re-export of the `zigbee-zrhp` protocol crate.

#![no_std]

#[cfg(test)]
extern crate std;

#[cfg(feature = "zrhp")]
pub use zigbee_zrhp as zrhp;

pub mod board;
pub mod dns;
pub mod entropy;
pub mod errtext;
pub mod espimage;
pub mod esprom;
pub mod gecko;
pub mod improv;
pub mod iram_heap;
pub mod layout;
pub mod lines;
pub mod link;
pub mod profile;
pub mod resources;
pub mod rgmii;
pub mod setup;
pub mod tibsl;
