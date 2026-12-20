//! The Egony S3-MG21 coordinator (`zrh-s3-mg21`; ESP32-S3FH4R2 Super Mini,
//! 4 MB flash, 2 MB quad PSRAM, Wi-Fi only; docs/egony-s3-mg21.md): the
//! S3's 4 MB safeboot table, its own image and board id, the hub's settings
//! in the gateway's NVS namespace. No wired network; the console on UART0
//! (the V5LAN's CH340C: firmware/safeboot/sdkconfig.s3mg21), the upload over
//! the S3's USB-Serial-JTAG (the Super Mini's own USB-C) as on the other S3
//! boards, usable only with the carrier unpowered (two supplies otherwise). The updater drives none of the board's pins: the radio's lines
//! stay as the S3's reset left them (inputs).
//!
//! With the feature `board-s3mg21-usj`: the same board on a V5LAN rev1.1S
//! carrier (`zrh-s3-mg21-usj`, board id `s3-mg21-usj`), which has no CH340C:
//! the console and the upload both on USB-Serial-JTAG (the S3's default,
//! sdkconfig.defaults.esp32s3). Either updater takes either image (both
//! start with `zrh-s3-mg21-`): the two differ only in their console port.

use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::modem::Modem;
use esp_idf_svc::hal::peripherals::Peripherals;
use hub_core::espimage::chip;
use hub_core::profile::BoardProfile;
use hub_update::image::Rules;

/// The board.
#[cfg(not(feature = "board-s3mg21-usj"))]
const PROFILE: &BoardProfile = &hub_core::profile::S3_MG21;
#[cfg(feature = "board-s3mg21-usj")]
const PROFILE: &BoardProfile = &hub_core::profile::S3_MG21_USJ;

/// The hub's settings in NVS (Wi-Fi, the API token): the gateway's.
pub const SETTINGS_NS: &str = "zrh";

/// The release manifest's board id.
pub const BOARD: &str = PROFILE.id;

/// Nothing to take back: the hub (the gateway firmware) never gives the
/// S3's USB PHY to the OTG controller.
pub fn start_usb() -> bool {
    false
}

/// The release manifest's board id (`known`, else this board's).
pub fn board(known: Option<&str>) -> String {
    known.filter(|b| !b.is_empty()).unwrap_or(BOARD).into()
}

/// What a hub image for this board is: an ESP32-S3 `zrh-s3-mg21` image for
/// 4 MB flash (header code 2). A `tbr-hub` image (the Thread BR board's
/// H2 and pins) is refused; one build only, so no PSRAM build marker.
pub fn rules() -> Rules {
    Rules { image: "zrh-s3-mg21-", chip: chip::ESP32S3, flash_size: Some(2), needle: None }
}

/// The Wi-Fi modem; no wired network.
pub fn split(p: Peripherals) -> (Modem<'static>, ()) {
    (p.modem, ())
}

/// No wired network.
pub fn start_wired(_: (), _: EspSystemEventLoop) {}
