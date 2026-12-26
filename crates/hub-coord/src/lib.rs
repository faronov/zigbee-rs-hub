//! Coordinator backend boundary of zigbee-rs-hub (`docs/coordinator-boundary.md`
//! §2): the types and traits between the device engine and application on
//! one side and a coordinator backend (ZRHP, EZSP, ZNP) on the other. No
//! backend protocol crate is a dependency.
//!
//! - [`Coordinator`]: non-blocking request submission ([`Request`]) with
//!   one [`Terminal`] outcome per [`RequestId`], [`CoordEvent`]s (through
//!   the bounded [`EventQueue`]) and a [`CoordStatus`] snapshot;
//! - [`NetworkAdmin`]: blocking administration for job threads;
//! - [`RadioControl`]: Wi-Fi coexistence, called by the firmware;
//! - [`watchdog`]: when a backend resets an NCP that stopped answering;
//! - [`worker`]: the request and event bookkeeping of the backends whose
//!   one worker thread owns the NCP link (EZSP, ZNP);
//! - [`thread`]: threads named on the RTOS too (the firmware's namer);
//! - [`CoordError`], [`Capabilities`], [`NetworkIdentity`] and
//!   [`NetworkOwnership`];
//! - [`install_code`]: install codes, their link keys and the backends'
//!   table of codes waiting for their devices;
//! - the ownership tag of the hub's network-scoped records ([`OwnerTag`])
//!   and their [`RegistryState`];
//! - the APS and Green Power types the engine exchanges with the backend
//!   ([`ApsRequest`], [`ApsIndication`], [`gp`]), re-exported by
//!   `hub-devices` at their old paths;
//! - `testkit` (feature `testkit`, tests only): the contract suite every
//!   backend runs against its simulated NCP.

#![warn(missing_docs)]

mod admin;
mod aps;
mod caps;
mod coord;
mod error;
pub mod gp;
mod identity;
pub mod install_code;
pub mod mpsc;
mod owner;
mod queue;
mod request;
#[cfg(feature = "testkit")]
pub mod testkit;
pub mod thread;
pub mod watchdog;
pub mod worker;

pub use admin::{
    BackupChild, BackupDevice, BackupItem, BackupLinkKey, BackupSink, Beacon, ChannelChange, Child,
    DiagCounter, Diagnostics, EnergyChannel, Expected, FormParams, FrameCounters, FwImage, FwPhase,
    FwSlot, FwSource, FwTimings, KeyRoom, Made, NcpFirmware, NcpLog, NcpStatus, Neighbor,
    NetworkAdmin, RestoreBlob, RestoreEncoder, RestoreOptions, RestoreReport, RestoreStarts, Route,
    StackFailing, StackReport, TablesRead, is_network_changed, is_session_changed, network_changed,
    restore_note, session_changed,
};
pub use aps::{
    ApsDst, ApsIndication, ApsRequest, GP_CLUSTER, GP_PROFILE, Heard, PRESS_MAX_AGE, TxOptions,
};
pub use caps::{
    BackupSupport, Capabilities, FwUpdateMethod, GpSupport, InstallCodeSupport, OwnershipModel,
    RadioOps, Tables,
};
pub use coord::{
    BackendConfig, CoordEvent, CoordStatus, Coordinator, EndpointConfig, JoinKind, NcpFault,
    NcpInfo, NetChange, NetState, NetworkParams, RadioControl, SessionEvent, SessionState,
};
pub use error::{BackendKind, Code, CoordError, Described, Kind};
pub use gp::{GpEvent, GpRequest};
pub use identity::{NetworkIdentity, NetworkOwnership};
pub use owner::{OwnerTag, RegistryState};
pub use queue::{Doorbell, EVENT_SLOTS, EventQueue};
pub use request::{Inventory, InventoryDevice, Progress, Reply, Request, RequestId, Terminal};

// The backend's event queue preallocates 64 slots: keep them within 4 KiB.
// Today 56 bytes on 64-bit hosts and 48 on the ESP32-S3, set by the inline
// `ApsIndication`.
const _: () = assert!(size_of::<CoordEvent>() <= 64);
