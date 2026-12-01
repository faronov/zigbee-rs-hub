//! The running image's trial after an update, and the updaters' threads.
//!
//! The bootloader has app rollback (`CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE`,
//! release images after 0.4.4): an image selected by an update boots on
//! trial and confirms itself ([`confirm_when_healthy`]) once it has run
//! [`CONFIRM_AFTER`] with its API reachable (hub mode: the app started and
//! Wi-Fi up with an address, or an API session open, e.g. over USB; bridge
//! mode: the console runs). Any reset before that, a crash or a power cut,
//! makes the bootloader leave it. A bootloader of 0.4.4 or older (installed
//! over USB) has no rollback (`trial: no_rollback`).
//!
//! The S3's own `firmware/*` comes with the safeboot layout (the 8 MB
//! table's A/B slots cannot hold the image with the online update); until
//! then the S3 is updated over USB, its H2 through `ncp/update/*`.

use std::time::Duration;

use hub_app::selfupdate::Trial;
use log::{info, warn};
use zrh_espapp::ota;

/// Healthy run before an image on trial confirms itself.
pub const CONFIRM_AFTER: Duration = Duration::from_secs(60);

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
