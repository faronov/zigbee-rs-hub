//! What differs between the boards the updater runs on, one module each
//! (chosen by the build target): the hub's settings namespace in NVS, the
//! image a hub for the board is (`hub_update::image::Rules`), its release
//! manifest board id, the USB console and the wired network.
//!
//! - [`s3`]: the Thread BR board's ESP32-S3 (`tbr-hub`, 4 MB and 8 MB, quad
//!   or octal PSRAM): Wi-Fi, USB-Serial-JTAG (the console and the upload).
//!   With the feature `board-pr2` the SONOFF ZBBridge-PR2's (`zrh-pr2`
//!   images, 16 MB, octal PSRAM; the same USB and Wi-Fi).
//! - `lite`: the lite edition's classic ESP32 (`zrh-lite`, `zrh-lite-znp`;
//!   the HamGeek HMG-01 Plus, 4 MB, no PSRAM): LAN8720 Ethernet with the
//!   pins of `hub_core::profile::HMG01_PLUS` and Wi-Fi, the console on
//!   UART0. Released with the lite images; not yet run on a board. With
//!   the feature `board-gw90` the same for the AVATTO GW90-TI (`zrh-gw90`
//!   images, 16 MB; `hub_core::profile::AVATTO_GW90`, the same wiring);
//!   with `board-gw03` for the eWeLink ZB-GW03 (`zrh-gw03` images, 4 MB;
//!   `hub_core::profile::ZB_GW03`: its LAN8720's address and power line);
//!   with `board-teth` for the LilyGO T-ETH-Lite ESP32 (`zrh-teth` images,
//!   16 MB; `hub_core::profile::T_ETH_LITE`: an RTL8201 powered by GPIO12,
//!   clocked into GPIO0); with `board-tipoe` for the LilyGO T-Internet-POE
//!   (`zrh-tipoe` images, 4 MB; `hub_core::profile::T_INTERNET_POE`).
//! - `zbbp` (feature `board-zbbp`): the SONOFF Zigbee Bridge Pro
//!   (`zrh-zbbp`; 4 MB, 2 MB PSRAM): Wi-Fi only, the console on UART0, no
//!   pin driven but the PSRAM's (deselected) and the buzzer's (silent). An
//!   image of its own: the HMG-01 Plus's Ethernet pins are this board's
//!   radio UART, BSL line, LED, RTC bus and button, and its RMII clock pin
//!   the PSRAM's clock.
//! - `s3mg21` (feature `board-s3mg21`): the Egony S3-MG21 coordinator's
//!   ESP32-S3 (`zrh-s3-mg21`; 4 MB, 2 MB quad PSRAM): Wi-Fi only, the hub's
//!   settings in the gateway's namespace, the console on UART0, no pin
//!   driven. An image of its own: a `tbr-hub` image has the Thread BR
//!   board's H2 and pins. With `board-s3mg21-usj` the same on a V5LAN
//!   rev1.1S (`zrh-s3-mg21-usj`, no CH340C): the console on USB-Serial-JTAG.
//! - `mp10` (feature `board-mp10`): the SONOFF Dongle Max CC2674P10's
//!   ESP32-S3 (`zrh-mp10`; 16 MB, 8 MB octal PSRAM): its CH390 SPI Ethernet
//!   (`firmware/ch390`) and Wi-Fi, the hub's settings in the gateway's
//!   namespace, the console and the upload on USB-Serial-JTAG.

#[cfg(all(esp32s3, not(any(feature = "board-s3mg21", feature = "board-mp10"))))]
mod s3;
#[cfg(all(esp32s3, not(any(feature = "board-s3mg21", feature = "board-mp10"))))]
mod s3_usb;
#[cfg(all(esp32s3, not(any(feature = "board-s3mg21", feature = "board-mp10"))))]
pub use s3::*;

#[cfg(all(esp32s3, feature = "board-mp10"))]
mod mp10;
#[cfg(all(esp32s3, feature = "board-mp10"))]
pub use mp10::*;

#[cfg(all(esp32s3, feature = "board-s3mg21"))]
mod s3mg21;
#[cfg(all(esp32s3, feature = "board-s3mg21"))]
pub use s3mg21::*;

#[cfg(all(esp32, not(feature = "board-zbbp")))]
mod lite;
#[cfg(all(esp32, not(feature = "board-zbbp")))]
pub use lite::*;

#[cfg(all(esp32, feature = "board-zbbp"))]
mod zbbp;
#[cfg(all(esp32, feature = "board-zbbp"))]
pub use zbbp::*;

#[cfg(any(
    all(feature = "board-zbbp", any(feature = "board-gw90", feature = "board-gw03", feature = "board-teth", feature = "board-tipoe")),
    all(feature = "board-gw90", any(feature = "board-gw03", feature = "board-teth", feature = "board-tipoe")),
    all(feature = "board-gw03", any(feature = "board-teth", feature = "board-tipoe")),
    all(feature = "board-teth", feature = "board-tipoe")
))]
compile_error!("one board per updater build: board-zbbp, board-gw90, board-gw03, board-teth or board-tipoe");
#[cfg(all(
    feature = "board-pr2",
    any(feature = "board-zbbp", feature = "board-gw90", feature = "board-gw03", feature = "board-teth", feature = "board-tipoe")
))]
compile_error!("board-pr2 is an ESP32-S3 board: no board-zbbp, board-gw90, board-gw03, board-teth or board-tipoe with it");
#[cfg(all(feature = "board-pr2", esp32))]
compile_error!("board-pr2 is an ESP32-S3 board: build it for xtensa-esp32s3-espidf");
#[cfg(all(
    feature = "board-s3mg21",
    any(
        feature = "board-pr2",
        feature = "board-zbbp",
        feature = "board-gw90",
        feature = "board-gw03",
        feature = "board-teth",
        feature = "board-tipoe"
    )
))]
compile_error!("board-s3mg21 is an ESP32-S3 board of its own: no other board feature with it");
#[cfg(all(feature = "board-s3mg21", esp32))]
compile_error!("board-s3mg21 is an ESP32-S3 board: build it for xtensa-esp32s3-espidf");
#[cfg(all(
    feature = "board-mp10",
    any(
        feature = "board-pr2",
        feature = "board-s3mg21",
        feature = "board-zbbp",
        feature = "board-gw90",
        feature = "board-gw03",
        feature = "board-teth",
        feature = "board-tipoe"
    )
))]
compile_error!("board-mp10 is an ESP32-S3 board of its own: no other board feature with it");
#[cfg(all(feature = "board-mp10", esp32))]
compile_error!("board-mp10 is an ESP32-S3 board: build it for xtensa-esp32s3-espidf");
