//! The hub's own firmware update on the 8 MB layout (`firmware/*`,
//! `hub_app::selfupdate`, shared with the Dongle Max): an image goes into
//! the inactive app slot (taken over from the devices' OTA image store),
//! checked before anything is written (an ESP32-S3 `tbr-hub` image for
//! 8 MB of flash), while it arrives (this board's PSRAM variant) and at
//! the end (SHA-256, `esp_ota_end`), then selected for the next boot.
//!
//! The bootloader has app rollback (`CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE`,
//! release images after 0.4.4): the new image boots on trial and confirms itself
//! ([`confirm_when_healthy`]) once it has run [`CONFIRM_AFTER`] with its API
//! reachable (hub mode: the app started and Wi-Fi up with an address, or an
//! API session open, e.g. over USB; bridge mode: the console runs). Any
//! reset before that, a crash or a power cut, boots the previous image. A
//! bootloader of 0.4.4 or older (installed over USB) has no rollback: the
//! update works, without the way back (`trial: no_rollback`) until the next
//! USB install.
//!
//! Only the 8 MB images have the service (feature `ota-store`, which the
//! 8 MB builds enable: the inactive slot is shared with the OTA image
//! store), and only on the 8 MB layout. The 4 MB dev layout has one app
//! slot: `firmware/*` answers `unsupported` (hub-app's optional services).

use std::sync::OnceLock;
use std::time::Duration;

use hub_app::selfupdate::{Firmware, Trial};
use log::{info, warn};
use zrh_espapp::ota;

/// Healthy run before an image on trial confirms itself.
pub const CONFIRM_AFTER: Duration = Duration::from_secs(60);
/// Flash size code of the 8 MB images' header.
#[cfg(feature = "ota-store")]
const FLASH_8MB: u8 = 3;

static FW: OnceLock<Firmware> = OnceLock::new();

/// The update service (8 MB layout only).
#[cfg(feature = "ota-store")]
pub fn start() -> &'static Firmware {
    FW.get_or_init(|| {
        let policy = hub_app::selfupdate::Policy {
            image: "tbr-hub-",
            chip: hub_core::espimage::chip::ESP32S3,
            flash_size: Some(FLASH_8MB),
            needle: Some((
                crate::resources::psram_marker(),
                if crate::resources::psram_mode() == "octal" {
                    "built for quad PSRAM; this board has octal PSRAM (the hub application would not start)"
                } else {
                    "built for octal PSRAM; this board has quad PSRAM or none (the hub application would not start)"
                },
            )),
            stock: None,
            app_slot: true,
            board: crate::resources::board_id(hub_core::layout::Layout::Production),
        };
        Firmware::new(Box::new(ota::EspOta::new(true)), policy)
    })
}

/// `firmware/status` once the service runs.
pub fn status() -> Option<serde_json::Value> {
    FW.get().map(Firmware::status)
}

/// A thread (one `spawn` instantiation for the updaters' closures).
pub fn spawn(name: &str, stack: usize, f: Box<dyn FnOnce() + Send>) -> std::io::Result<()> {
    std::thread::Builder::new().name(name.into()).stack_size(stack).spawn(f).map(drop)
}

/// An image on trial confirms itself once `healthy` holds after
/// [`CONFIRM_AFTER`] of uptime (checked every second, on a thread).
pub fn confirm_when_healthy(healthy: impl Fn() -> bool + Send + 'static) {
    match ota::trial(true) {
        Trial::Pending => {}
        Trial::NoRollback => {
            warn!("firmware: this image was selected by an update, but the bootloader has no rollback (0.4.4 or older)");
            return;
        }
        _ => return,
    }
    info!("firmware: on trial; it confirms itself after {} s of healthy run (a reset before boots the previous image)", CONFIRM_AFTER.as_secs());
    let spawned = spawn("fw-trial", 4096, Box::new(move || {
        loop {
            std::thread::sleep(Duration::from_secs(1));
            let up = Duration::from_micros(unsafe { esp_idf_svc::sys::esp_timer_get_time() } as u64);
            if up >= CONFIRM_AFTER && healthy() {
                break;
            }
        }
        match ota::confirm() {
            Ok(true) => info!("firmware: confirmed; the previous image is no longer the rollback target"),
            Ok(false) => {}
            Err(e) => warn!("firmware: {e}"),
        }
    }));
    if let Err(e) = spawned {
        warn!("firmware: the trial thread: {e}");
    }
}
