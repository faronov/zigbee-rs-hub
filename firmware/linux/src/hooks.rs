//! Request families of the ESP hubs that the Linux hub does not have,
//! answered `unsupported` (not `invalid_format`), and `ncp/status`:
//!
//! - `firmware/*` (the hub's self-update): a package, the Docker image or
//!   the Home Assistant add-on updates the daemon; `hub/info`
//!   `maintenance` has no `firmware`, so Home Assistant shows no update
//!   entity for the hub.
//! - `ncp/*` of a radio that is not a ZRHP NCP: `ncp/status` reports the
//!   radio and the backend; its firmware is not updated here (no
//!   `ncp_update`). A ZRHP radio (a zigbee-rs NCP) has `hub_app::ncpfw::Hook`
//!   instead: `ncp/update/*` over its own link (`FW_*`).
//! - `storage/*` (the SONOFF Dongle Max's flash claim): the data directory
//!   needs none.
//! - `matter/*` when the Matter bridge is off in the configuration
//!   (`matter = false`) or not in the build (`crate::matter` otherwise).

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
pub fn unsupported() -> [Unsupported; 2] {
    [
        Unsupported {
            prefix: "firmware/",
            why: "the Linux hub is updated by its package, Docker image or Home Assistant add-on, not over the API",
        },
        Unsupported {
            prefix: "storage/",
            why: "the Linux hub keeps its data in its data directory",
        },
    ]
}

/// `ncp/*`: the radio's status; the rest `unsupported`.
pub struct Ncp(pub Arc<dyn Fn() -> J + Send + Sync>);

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
            _ => Err(ApiError::new(
                "unsupported",
                "the Linux hub does not update the radio's firmware yet: use the vendor's flasher, then restart the hub",
            )),
        }
    }
}
