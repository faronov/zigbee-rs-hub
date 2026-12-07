//! zigbee-rs-hub Matter bridge (`docs/matter-bridge.md`): the hub's
//! devices as bridged endpoints of a Matter Aggregator, over the hub's
//! Wi-Fi, on [rs-matter](https://github.com/project-chip/rs-matter).
//!
//! | Module | Contents |
//! |---|---|
//! | [`convert`] | hub entity values (HA units) ⇄ Matter attribute encodings |
//! | [`map`] | entities → Matter functions (device types, clusters) → endpoints |
//! | [`epmap`] | endpoint IDs kept across restarts |
//! | [`bridge`] | the state machine: hub API frames in, endpoints, changes and hub commands out |
//! | [`dm`] | the rs-matter data model: dynamic node, aggregator, bridged clusters |
//! | [`pairing`] | the setup code, discriminator, QR payload and its SVG |
//! | [`service`] | the API session, the `matter/*` requests, the stack's settings |
//!
//! Like the MQTT bridge (`hub-mqtt`), the bridge is a client of the hub's
//! own WebSocket JSON API (a trusted in-process session): it sees what the
//! web UI and Home Assistant see, and commands go through the same checks.

pub mod bridge;
pub mod convert;
pub mod dm;
pub mod epmap;
pub mod map;
pub mod pairing;
pub mod service;

pub use rs_matter;
pub use rs_matter_stack;
