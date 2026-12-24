//! Host-side ZiGate (NXP JN5169) serial protocol core for the Hub NCP ABI
//! image (`HUB_NCP=1`) of faronov/zigate-jn5169-firmware, and the ZiGate
//! coordinator backend of the hub (`coord`, feature `coord`, default).
//! Design: `docs/coordinator-boundary.md`; choices and gaps:
//! `docs/zigate-backend.md`; the radio's side: the firmware's
//! `docs/HUB_NCP_ABI.md` and `docs/HUB_COORDINATOR_AUDIT.md`.
//!
//! # Layering
//!
//! | Layer | Module | Shape |
//! |---|---|---|
//! | UART frames | [`frame`] | `0x01`, type, length, XOR checksum, payload, `0x03`; `0x02` escaping; the firmware's trailing LQI byte; deframer with resynchronisation |
//! | Fields | [`wire`] | big-endian fields |
//! | Messages | [`msg`] | message types, statuses, the hub ABI's requests and responses, the stock events and diagnostics the backend uses |
//! | Host | [`host`] ([`ZigateHost`]) | blocking, one command at a time, `0x8000` by type, typed responses by token, events queued |
//! | Simulator | `sim` (feature `sim`) | the hub image over an in-memory UART |
//! | Coordinator backend | `coord` (feature `coord`) | `hub-coord`'s `Coordinator` and `NetworkAdmin` on a worker thread that owns the host |
//!
//! Without the `coord` feature the crate depends on nothing but `std`.
//!
//! # Sources
//!
//! The firmware's own sources and documents (`SerialLink.c`, `hub_ncp.c`,
//! `custom_diag.c`, `ocb_experimental.c`, `HUB_NCP_ABI.md`,
//! `OCB_UART_ABI.md`); the framing as zigbee-rs-hub's Go predecessor and
//! zigpy-zigate describe it. No code was taken from either.
//!
//! [`ZigateHost`]: host::ZigateHost

#[cfg(feature = "coord")]
pub mod coord;
pub mod frame;
pub mod host;
pub mod msg;
#[cfg(any(test, feature = "sim"))]
pub mod sim;
pub mod wire;

pub use frame::{Deframer, Frame};
pub use host::{
    Clock, DynTransport, HostConfig, HostCounters, HostError, LineErrors, SystemClock, Transport,
    ZigateHost,
};
