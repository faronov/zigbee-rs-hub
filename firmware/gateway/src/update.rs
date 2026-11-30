//! The hub's own firmware update (`firmware/*` requests, maintenance
//! feature `firmware`; `hub_app::selfupdate`, shared with the Thread BR
//! board's 8 MB images): an image uploaded through the API in chunks goes
//! into the other app slot with ESP-IDF's OTA functions, is checked (an
//! ESP32 image of the running one's family, `zrh-donglem` or `zrh-slzb06`,
//! from its first chunk on; at the end the upload's SHA-256 and
//! `esp_ota_end`'s header, chip, segment and appended SHA-256 checks) and
//! selected in `otadata`; the client then reboots the hub (`hub/reboot`,
//! which saves the registry first). No rollback: SONOFF's bootloader has
//! none (docs/dongle-max.md).
//!
//! On the Dongle Max the hub runs from `ota_1` after its installation, so
//! **its first update writes over SONOFF's application in `ota_0`**, the
//! way back to the stock firmware (`stock confirm`). That needs
//! `"replace_stock": true` in `firmware/begin`; later updates alternate
//! between the two slots.

use std::sync::OnceLock;

use hub_app::selfupdate::{Firmware, Policy};
use hub_core::espimage::chip;
use serde_json::Value as J;
use zrh_espapp::ota::EspOta;

/// The release manifest's board of this image: the Dongle Max's PSRAM
/// images only (the SLZB-06 and the no-PSRAM images have no release asset).
fn board() -> Option<&'static str> {
    (crate::board().id == "dongle-m" && crate::platform::PSRAM != "none")
        .then_some(if cfg!(feature = "dev") { "sonoff-dongle-max-devtools" } else { "sonoff-dongle-max" })
}

/// The update service.
pub fn firmware() -> &'static Firmware {
    static FW: OnceLock<Firmware> = OnceLock::new();
    FW.get_or_init(|| {
        // The running image's family (`CONFIG_APP_PROJECT_VER` up to the
        // version): `zrh-donglem-`, `zrh-slzb06-`.
        let family: &'static str = Box::leak(format!("{}-", crate::esp::app_family()).into_boxed_str());
        let policy = Policy {
            image: family,
            chip: chip::ESP32,
            flash_size: None,
            needle: None,
            stock: Some(crate::slots::STOCK_PROJECT),
            app_slot: false,
            board: board(),
        };
        Firmware::new(Box::new(EspOta::new(false)), policy)
    })
}

/// `firmware/status`, also in `hub/system`.
pub fn status() -> J {
    firmware().status()
}
