//! Request families of the ESP hubs that the Linux hub does not have,
//! answered `unsupported` (not `invalid_format`), and `ncp/status`:
//!
//! - `ncp/*` of a radio that is not a ZRHP NCP, or with `ncp_updates =
//!   "off"`: `ncp/status` reports the radio and the backend; its firmware
//!   is not updated here (no `ncp_update`). A ZRHP radio (a zigbee-rs NCP)
//!   has `hub_app::ncpfw::Hook` instead: `ncp/update/*` over its own link
//!   (`FW_*`).
//! - `storage/*` (the SONOFF Dongle Max's flash claim): the data directory
//!   needs none.
//! - `matter/*` when the Matter bridge is off in the configuration
//!   (`matter = false`) or not in the build (`crate::matter` otherwise).
//!
//! `firmware/*` (the hub's own update) is [`crate::selfupdate`]'s.

use std::sync::Arc;

use hub_devices::hub::ApiError;
use serde_json::Value as J;

/// Answers every request of `prefix` `unsupported`, saying `why`.
pub struct Unsupported {
    pub prefix: &'static str,
    pub why: &'static str,
}

impl hub_app::RequestHook for Unsupported {
    fn prefix(&self) -> &'static str {
        self.prefix
    }
    fn request(&mut self, _ty: &str, _req: &J) -> Result<J, ApiError> {
        Err(ApiError::new("unsupported", self.why))
    }
}

/// The hooks of [`Unsupported`] families.
pub fn unsupported() -> [Unsupported; 1] {
    [Unsupported {
        prefix: "storage/",
        why: "the Linux hub keeps its data in its data directory",
    }]
}

/// Why the radio's firmware is not updated: its backend.
pub const NCP_NOT_ZRHP: &str = "the Linux hub does not update the radio's firmware yet: use the vendor's flasher, then restart the hub";
/// Why the radio's firmware is not updated: the configuration.
pub const NCP_OFF: &str = "radio firmware updates are off in the hub's configuration (ncp_updates)";

/// `ncp/*`: the radio's status; the rest `unsupported`, saying why.
pub struct Ncp(pub Arc<dyn Fn() -> J + Send + Sync>, pub &'static str);

impl hub_app::RequestHook for Ncp {
    fn prefix(&self) -> &'static str {
        "ncp/"
    }
    fn request(&mut self, ty: &str, _req: &J) -> Result<J, ApiError> {
        match ty {
            "ncp/status" => {
                let mut v = (self.0)();
                v["update"] = serde_json::json!({"supported": false});
                Ok(v)
            }
            _ => Err(ApiError::new("unsupported", self.1)),
        }
    }
}
