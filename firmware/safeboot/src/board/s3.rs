//! The Thread BR board's ESP32-S3; with the feature `board-pr2` the SONOFF
//! ZBBridge-PR2's (`zrh-pr2-` images for 16 MB with octal PSRAM: zrh-pr2,
//! board id `sonoff-zbbridge-pr2`, and the experimental zrh-pr2-matter,
//! `sonoff-zbbridge-pr2-matter`). The updater drives none of either board's
//! pins.

use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::modem::Modem;
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::sys;
use hub_core::espimage::chip;
use hub_update::image::Rules;

/// The hub's settings in NVS (Wi-Fi, the API token): `hub_update::handoff::nvs`.
pub const SETTINGS_NS: &str = hub_update::handoff::nvs::HUB;

/// At the start: the USB PHY back to USB-Serial-JTAG ([`super::s3_usb`]);
/// `true` when the hub had given it to the OTG controller.
pub fn start_usb() -> bool {
    super::s3_usb::take_back()
}

/// Flash size in MB.
pub fn flash_mb() -> u32 {
    let mut size = 0u32;
    unsafe { sys::esp_flash_get_size(core::ptr::null_mut(), &mut size) };
    size >> 20
}

unsafe extern "C" {
    /// ESP-IDF's eFuse field (components/efuse/esp32s3/esp_efuse_table.c).
    static ESP_EFUSE_PSRAM_CAP: [*const sys::esp_efuse_desc_t; 0];
}

/// The embedded PSRAM's interface from the eFuse (`PSRAM_CAP`: 1 = 8 MB, 3 =
/// 16 MB: octal; 2 = 2 MB, 4 = 4 MB: quad; 0: none or unknown).
pub fn psram() -> Option<&'static str> {
    let mut cap = 0u8;
    let field = core::ptr::addr_of!(ESP_EFUSE_PSRAM_CAP).cast::<*const sys::esp_efuse_desc_t>().cast_mut();
    let e = unsafe { sys::esp_efuse_read_field_blob(field, (&raw mut cap).cast(), 3) };
    match (e, cap) {
        (sys::ESP_OK, 1 | 3) => Some("octal"),
        (sys::ESP_OK, 2 | 4) => Some("quad"),
        _ => None,
    }
}

/// The release manifest's board id of the hub's image here: `known` (the
/// hub's request or last good release, e.g. a devtools edition or
/// zrh-pr2-matter), else from the flash size and the PSRAM (on the PR2,
/// zrh-pr2's).
pub fn board(known: Option<&str>) -> String {
    if let Some(b) = known.filter(|b| !b.is_empty()) {
        return b.into();
    }
    if cfg!(feature = "board-pr2") {
        return PR2.into();
    }
    let opi = if psram() == Some("octal") { "-opi" } else { "" };
    format!("thread-br-s3-hub-{}mb{opi}", flash_mb())
}

/// The ZBBridge-PR2's release manifest board id.
const PR2: &str = "sonoff-zbbridge-pr2";

/// What a hub image for this board is: an ESP32-S3 `tbr-hub` image for this
/// flash size with this board's PSRAM build marker; on the ZBBridge-PR2 a
/// `zrh-pr2` image for 16 MB built for octal PSRAM (a `tbr-hub` image has
/// the Thread BR board's UART pins, the PR2's swapped).
pub fn rules() -> Rules {
    if cfg!(feature = "board-pr2") {
        let needle: (&'static [u8], &'static str) = (b";psram=octal;", "built for quad PSRAM; the ZBBridge-PR2 has octal PSRAM");
        return Rules { image: "zrh-pr2-", chip: chip::ESP32S3, flash_size: Some(4), needle: Some(needle) };
    }
    let flash = match flash_mb() {
        8 => 3,
        16 => 4,
        _ => 2,
    };
    let needle: Option<(&'static [u8], &'static str)> = match psram() {
        Some("octal") => Some((b";psram=octal;", "built for quad PSRAM; this board has octal PSRAM")),
        Some(_) => Some((b";psram=quad;", "built for octal PSRAM; this board has quad PSRAM")),
        None => None,
    };
    Rules { image: "tbr-hub-", chip: chip::ESP32S3, flash_size: Some(flash), needle }
}

/// The Wi-Fi modem, and nothing for a wired network: the Thread BR board's
/// W5500 daughter board is not driven (the hub has no Ethernet either).
pub fn split(p: Peripherals) -> (Modem<'static>, ()) {
    (p.modem, ())
}

/// No wired network.
pub fn start_wired(_: (), _: EspSystemEventLoop) {}
