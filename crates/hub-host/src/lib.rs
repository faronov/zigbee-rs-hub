//! zigbee-rs-hub on a general-purpose OS: what `hubctl serve` and the Linux
//! daemon `zigbee-rs-hub` (`firmware/linux`) share.
//!
//! - [`server`]: the HTTP server (web UI, WebSocket JSON API on `/api`,
//!   web tools), the paths the firmware serves.
//! - [`serial`]: the NCP on a local serial port (ZRHP and EZSP), with
//!   flow control and DTR/RTS reset lines.
//! - [`tcp`]: a remote radio behind a serial-over-TCP bridge; [`mdns`]:
//!   its `….local` name by multicast DNS.
//! - `simdev`, `simdev_z2m`, `simota` (feature `sim`): simulated devices
//!   behind the simulated NCPs, for trying the hub and testing its clients
//!   without radios.

pub mod mdns;
pub mod serial;
pub mod server;
#[cfg(feature = "sim")]
pub mod simdev;
#[cfg(feature = "sim")]
pub mod simdev_z2m;
#[cfg(feature = "sim")]
pub mod simota;
pub mod tcp;
