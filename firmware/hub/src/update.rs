//! The hub's own firmware on the S3's safeboot layout (docs/safeboot.md):
//! the updater (`factory`, `firmware/safeboot`) installs it, the hub asks
//! for that and confirms itself afterwards (`zrh_espapp::safeboot`, shared
//! with the lite edition; this module gives it the S3's facts).
//!
//! - **Install**: [`hand_over`] arms the restart, stores a request in NVS
//!   (`sb/req`, `hub_update::handoff`) and boots the updater
//!   ([`to_safeboot`]). `firmware/safeboot` (the hook) and `hub safeboot` on
//!   the console use it.
//! - **At boot** ([`at_boot`], after [`init`]): the request's outcome, the
//!   quick resets.
//! - **Trial** ([`confirm_when_healthy`]): hub mode: the app started and
//!   Wi-Fi up with an address, or an API session open, and the app thread
//!   answering ([`app_answers`]); bridge mode: the console runs.
//! - **Crash loop**: `main` sends the hub to the updater instead of the
//!   bridge's safe mode ([`safeboot_present`]).

use zrh_espapp::safeboot::Host;
pub use zrh_espapp::safeboot::{
    FirmwareHook, add_failed_run, app_answers, at_boot, confirm_when_healthy, hand_over, safeboot_present, spawn, status, to_safeboot,
    updater_unavailable,
};

/// This image's release manifest board id.
fn board() -> Option<&'static str> {
    let layout = *crate::LAYOUT.get_or_init(|| crate::esp::flash_layout().1.layout());
    crate::resources::board_id(layout)
}

/// The S3's facts for the handoff: NVS (`mode`), the board id, the app,
/// the restart. Before [`at_boot`].
pub fn init() {
    zrh_espapp::safeboot::init(Host { nvs: crate::mode::partition, board, app: || crate::APP.get(), restart: crate::mode::restart });
}
