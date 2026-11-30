//! Host-side TI Z-Stack Monitor and Test (MT) protocol core for Z-Stack
//! 3.x.0 coordinator firmware ("ZNP": CC2652P/P7/R/RB, CC1352P/P7,
//! CC2674P10 running Koenkk's Z-Stack builds), and the ZNP coordinator
//! backend of the hub (`coord`, feature `coord`, default). Design:
//! `docs/coordinator-boundary.md`; choices and gaps: `docs/znp-backend.md`.
//!
//! # Layering
//!
//! | Layer | Module | Shape |
//! |---|---|---|
//! | UART frames | [`frame`] | `SOF, LEN, CMD0, CMD1, DATA, FCS`; deframer with resynchronization |
//! | Fields | [`wire`], [`types`] | little-endian fields, statuses, NV IDs, the aligned Z-Stack 3.x.0 NV structures |
//! | Commands | [`command`] | typed SREQ/AREQ requests, SRSP responses, AREQ callbacks, both directions |
//! | Host | [`host`] ([`ZnpHost`]), [`nv`] | blocking, one SREQ outstanding, AREQ queue, NCP discovery and reset, NV access |
//! | Security | [`security`] | Z-Stack's hashed Trust Center link keys (seed and shift) |
//! | Simulator | `sim` (feature `sim`) | a Z-Stack 3.x.0 coordinator model over an in-memory UART on a virtual clock |
//! | Coordinator backend | `coord` (feature `coord`) | `hub-coord`'s `Coordinator` and `NetworkAdmin` on a worker thread that owns the host |
//!
//! Without the `coord` feature the crate depends on nothing but `std`;
//! `coord` adds `hub-coord` and `log`. It never depends on `hub-ncp`,
//! `hub-ezsp` or the ZRHP crates.
//!
//! # Sources
//!
//! - TI "Z-Stack Monitor and Test API" (SWRA198) and the Z-Stack 3.x.0
//!   ZNP of the SimpleLink CC13xx/CC26xx SDK: frame format, subsystems,
//!   SREQ/SRSP/AREQ, the NV and BDB commands.
//! - Numeric facts and observed behaviour only (command IDs, field order,
//!   NV item IDs, struct layouts, startup and NV write sequences) from
//!   zigpy-znp (GPL-3.0, `commands/*.py`, `types/*.py`, `api.py`,
//!   `znp/security.py`, `zigbee/application.py`) and zigbee-herdsman's
//!   z-stack adapter (MIT); no code was taken from either.
//!
//! # Protocol rules implemented
//!
//! - One SREQ outstanding at a time; its SRSP is matched by subsystem and
//!   command ID. An `RPC_ERROR` SRSP naming the request means the NCP does
//!   not know it ([`HostError::NotRecognized`]); it is how Z-Stack 3.0.x
//!   is told from 3.x.0 (no extended NV commands).
//! - AREQs (indications) are queued in order while an SREQ waits.
//! - The deframer drops bytes before an SOF and frames with a wrong FCS,
//!   and searches again from the byte after the broken frame's SOF.
//! - A `SYS_RESET_IND` the host did not ask for means the NCP restarted:
//!   endpoints and callback registrations (RAM) are gone.
//!
//! [`HostError::NotRecognized`]: host::HostError::NotRecognized
//! [`ZnpHost`]: host::ZnpHost

pub mod command;
#[cfg(feature = "coord")]
pub mod coord;
pub mod frame;
pub mod host;
pub mod nv;
pub mod security;
#[cfg(any(test, feature = "sim"))]
pub mod sim;
pub mod types;
pub mod wire;

pub use command::{Callback, Request, Response};
pub use frame::{Deframer, Frame, FrameType};
pub use host::{
    Clock, HostConfig, HostCounters, HostError, LineErrors, NcpHello, SystemClock, Transport,
    ZnpHost,
};
pub use types::Status;
