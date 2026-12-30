//! Green Power (spec 13): identity, commissioning, the generic GP tier,
//! GP definitions and GP bindings (D23). The NCP runs the sink; the hub
//! turns `EVT_GP_*` into devices, entity updates, events and bindings.
//!
//! Feature `green-power`: an image whose backends have no sink (EZSP and
//! Z-Stack alone) is built without it. Its devices of another radio's time
//! stay listed, without generic entities; the stored bindings stay stored.

#[cfg(feature = "green-power")]
pub mod bindings;
#[cfg(feature = "green-power")]
mod engine;
#[cfg(feature = "green-power")]
pub mod generic;
#[cfg(not(feature = "green-power"))]
mod off;
#[cfg(all(test, feature = "green-power"))]
mod reader_tests;
#[cfg(feature = "green-power")]
pub mod stored;

#[cfg(feature = "green-power")]
pub use engine::*;
#[cfg(not(feature = "green-power"))]
pub use off::*;

/// Owned mirrors of the ZRHP 7.11 GP records, events and requests; they
/// live in the coordinator boundary crate ([`hub_coord::gp`]).
pub mod types {
    pub use hub_coord::gp::*;
}

/// The Green Power endpoint.
pub const GP_ENDPOINT: u8 = 242;
/// Bindings a hub holds.
pub const MAX_BINDINGS: usize = 64;
/// Store key prefix of the GP bindings.
pub const GP_BIND_KEY: &str = "gpb/";
/// The bindings' mark (see `stored`): kept by every image.
pub const GP_MARK_KEY: &str = "bnd/gp";
/// The sink settings of `gp/config`, once written through the API.
pub const GP_CONFIG_KEY: &str = "gpb/config";
