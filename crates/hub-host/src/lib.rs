//! zigbee-rs-hub on a general-purpose OS: what `hubctl serve` and the Linux
//! daemon `zigbee-rs-hub` (`firmware/linux`) share.
//!
//! - [`server`]: the HTTP server (web UI, WebSocket JSON API on `/api`,
//!   web tools), the paths the firmware serves.
//! - [`serial`]: the NCP on a local serial port (ZRHP, EZSP and ZNP), with
//!   flow control and DTR/RTS reset lines, opened again after it fails.
//! - [`mdns`]: a remote radio's `….local` name by multicast DNS (the
//!   resolver of its `hub_link::TcpLink`).
//! - [`probe`]: `auto`'s probes on a serial port or a remote radio, and
//!   what answered as JSON (`--probe`, `hubctl probe`).
//! - `https` (feature `https`): HTTPS with the pinned roots for the hub's
//!   own catalog download.
//! - `simdev`, `simdev_z2m`, `simdev_demo`, `simota` (feature `sim`):
//!   simulated devices behind the simulated NCPs, for trying the hub and
//!   testing its clients without radios.

#[cfg(feature = "https")]
pub mod https;
pub mod mdns;
pub mod probe;
pub mod serial;
pub mod server;
#[cfg(feature = "sim")]
pub mod simdev;
#[cfg(feature = "sim")]
pub mod simdev_demo;
#[cfg(feature = "sim")]
pub mod simdev_z2m;
#[cfg(feature = "sim")]
pub mod simota;
