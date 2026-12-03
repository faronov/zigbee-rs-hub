//! What differs between the boards the updater runs on, one module each
//! (chosen by the build target): the hub's settings namespace in NVS, the
//! image a hub for the board is (`hub_update::image::Rules`), its release
//! manifest board id, the USB console and the wired network.
//!
//! - [`s3`]: the Thread BR board's ESP32-S3 (`tbr-hub`, 4 MB and 8 MB, quad
//!   or octal PSRAM): Wi-Fi, USB-Serial-JTAG (the console and the upload).
//! - `lite`: the lite edition's classic ESP32 (`zrh-lite`, `zrh-lite-znp`;
//!   the HamGeek HMG-01 Plus, 4 MB, no PSRAM): LAN8720 Ethernet with the
//!   pins of `hub_core::profile::HMG01_PLUS` and Wi-Fi, the console on
//!   UART0. Released with the lite images; not yet run on a board.

#[cfg(esp32s3)]
mod s3;
#[cfg(esp32s3)]
mod s3_usb;
#[cfg(esp32s3)]
pub use s3::*;

#[cfg(esp32)]
mod lite;
#[cfg(esp32)]
pub use lite::*;
