//! The device manager and entity runtime (spec 2, 3, 4.5–4.7, 5.3):
//! registry, interview, resolution and materialization, frame dispatch,
//! state updates, events, availability, the sleepy send queue.
//!
//! Sans-IO: inputs are method calls with the current time; outputs go to
//! the [`ZigbeeTransport`] and to the event outbox ([`HubEvent`]), which
//! the WebSocket layer ([`crate::api`]) turns into messages.
//!
//! This module holds the engine's types, its registry and accessors; the
//! engine's work is split by concern: sending and the sleepy queue
//! (`tx`), join and interview (`interview`), resolution and entities
//! (`materialize`), indications (`rx`), self-descriptions (`schema`),
//! frame dispatch (`dispatch`), timeouts and timers (`tick`),
//! availability (`availability`) and command tickets (`tickets`).

use std::sync::{Arc, Weak};

use crate::json;
use serde_json::{Map, Value as J};

use crate::device::*;
use crate::expr::{ExprCtx, ExprEnv, Value};
use crate::fingerprint::EndpointFp;
use crate::generic::{GenericInput, generic_entities};
#[cfg(feature = "green-power")]
use crate::gp::types::GpdId;
use crate::intern::Sym;
use crate::know::{Ep, Knowledge};
use crate::model::*;
use crate::reporting::value_report;
use crate::resolve::{Catalog, FpEnv, HUB_FEATURES, MemoryCatalog, ResolveInput, resolve};
use crate::transport::{
    ApsDst, ApsIndication, ApsRequest, CoordError, Request, RequestId, Terminal, TxOptions,
    ZigbeeTransport,
};
use crate::values;
use crate::zcl::frame::{self as zf, global};
use crate::zcl::{
    Direction, FrameType, Status, TypedValue, ZclFrame, ZclHeader, ZclType, ZclValue, cluster as cl,
};
use crate::zdo::{self, ZdoMessage};

#[cfg(not(feature = "no-ias-ace"))]
pub mod ace;
mod availability;
pub(crate) mod control;
mod dispatch;
pub(crate) mod ikea;
pub mod import;
mod interview;
mod leave;
mod load;
pub(crate) mod lumi;
mod materialize;
pub mod netlog;
mod remove;
mod rx;
mod schema;
pub(crate) mod startup;
mod tick;
mod tickets;
mod tx;
pub mod zgroups;

pub use control::{network_not_up, why};
use dispatch::is_structural;
pub use dispatch::{Dispatch, Hit};
pub(crate) use dispatch::{eval_trigger, set_value, value_of};
pub use interview::{STUB_DEVICE_ID, interview_endpoints, is_stub};
use interview::{gp_step, next_asked};
pub use rx::time_attr;
#[cfg(test)]
pub(crate) use schema::decode_schema;
use schema::schema_endpoint;
pub(crate) use tickets::{Ticket, tuya_awaited};
use tx::{max_tries, not_delivered, not_sent, readdress, runs_once};

/// Hub configuration.
#[derive(Debug, Clone)]
pub struct HubConfig {
    /// Coordinator IEEE (bind destination, IAS CIE address).
    pub coordinator_ieee: u64,
    /// The hub's application endpoint.
    pub hub_endpoint: u8,
    /// Local time offset for Tuya time sync, s.
    pub tz_offset_s: i64,
    /// GP pre-commissioned group (13.1).
    pub gp_group: u16,
    /// The hub's clock for the Time cluster server (the app keeps it current).
    pub clock: Clock,
    /// Groups the hub endpoint can be a member of: the coordinator's group
    /// (multicast) table, from the backend's capabilities (`None`: not
    /// known, no limit).
    pub hub_groups_max: Option<u16>,
    /// Requests of the groups and bindings on their way to devices, at most
    /// (`None`: all at once). Each takes about 250 B until it has ended.
    pub group_requests: Option<usize>,
    /// A new device's interview waits this long after its join for the
    /// trust center's `DeviceAuthorized` (the backend reports it: ZRHP),
    /// unless it announces itself first; `None`: it starts at the join
    /// (EZSP).
    pub authorize_wait_ms: Option<Millis>,
    /// Whether the coordinator hears Green Power devices in its own range
    /// (`false`: Z-Stack, and EmberZNet versions whose frames are not
    /// known); `None`: no Green Power, or not known yet.
    pub gp_direct: Option<bool>,
    /// The Green Power sink is the hub's own, not the radio's.
    pub gp_own_sink: bool,
    /// Frames kept per device for `devices/diagnostics` (each takes 12 B
    /// and its payload).
    pub diag_frames: usize,
    /// Bytes all devices' kept frames take together at most (`None`: no
    /// such budget). Beyond it the device holding the most frames loses its
    /// oldest one: a hub without PSRAM spends a fixed amount on frames, not
    /// an amount per device.
    pub diag_frames_bytes: Option<usize>,
    /// Devices the engine holds at most (`None`: no limit). A hub without
    /// PSRAM keeps every device in its internal RAM: at the limit joining
    /// is refused, a new device that joins anyway (through a router still
    /// open) is not added, and restored records beyond it are not loaded.
    pub max_devices: Option<usize>,
    /// Devices whose [`Knowledge`] stays in RAM once their stored record
    /// holds it, the most recently used ones (`None`: every device's; with
    /// [`Hub::set_device_records`] only, `crate::know`; feature
    /// `cold-data`).
    #[cfg(feature = "cold-data")]
    pub cold_cache: Option<usize>,
    /// A device that shows an attribute it was not known to have is
    /// resolved again by [`Hub::resolve_next`], when the caller has the
    /// memory, not where its frame is handled.
    pub resolve_later: bool,
}

/// What the Time cluster (0x000A) server on the hub endpoint reports.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Clock {
    /// The hub knows UTC (SNTP or a clock kept over a restart).
    pub synced: bool,
    /// Standard time offset, s (TimeZone).
    pub tz_s: i32,
    /// This year's daylight saving time, ZCL time (s since 2000-01-01 UTC):
    /// `(start, end, shift s)`.
    pub dst: Option<(u32, u32, i32)>,
    /// Last synchronisation, ZCL time.
    pub last_set: Option<u32>,
}

/// Unix time of the ZCL epoch (2000-01-01 00:00 UTC).
pub const ZCL_EPOCH_UNIX: i64 = 946_684_800;

impl Default for HubConfig {
    fn default() -> Self {
        Self {
            coordinator_ieee: 0x00124b0000000001,
            hub_endpoint: 1,
            tz_offset_s: 0,
            gp_group: 0x0B84,
            clock: Clock::default(),
            hub_groups_max: None,
            group_requests: None,
            authorize_wait_ms: None,
            gp_direct: None,
            gp_own_sink: false,
            diag_frames: crate::device::DIAG_FRAMES,
            diag_frames_bytes: None,
            max_devices: None,
            #[cfg(feature = "cold-data")]
            cold_cache: None,
            resolve_later: false,
        }
    }
}

/// An API error (14.1). Serialized by hand: an error the engine names a
/// reason for ([`why::of`]) carries `reason` and `hint` next to `code`
/// (API 1.15), without another field to build, move and drop everywhere.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct ApiError {
    /// `not_found`, `invalid_value`, `unsupported`, `timeout`, `zcl_status` …
    pub code: String,
    /// Human-readable message.
    pub message: String,
    /// ZCL status name for `zcl_status`.
    #[serde(default)]
    pub zcl_status: Option<String>,
}

impl serde::Serialize for ApiError {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let why = why::of(&self.code, &self.message);
        let n = 2 + usize::from(self.zcl_status.is_some()) + 2 * usize::from(why.is_some());
        let mut st = s.serialize_struct("ApiError", n)?;
        st.serialize_field("code", &self.code)?;
        st.serialize_field("message", &self.message)?;
        if let Some(z) = &self.zcl_status {
            st.serialize_field("zcl_status", z)?;
        }
        if let Some(w) = why {
            st.serialize_field("reason", w.reason)?;
            st.serialize_field("hint", w.hint)?;
        }
        st.end()
    }
}

/// Why an [`ApiError`] happened and what to do about it (API 1.15): the
/// statics of [`why`].
#[derive(Debug, PartialEq, Eq)]
pub struct ErrorWhy {
    /// Why, as a word (`network_not_up`: `no_network`, `lost`, `mismatch`,
    /// `held`, `starting`, `not_up`).
    pub reason: &'static str,
    /// What the operator can do about it, for people.
    pub hint: &'static str,
}

impl ApiError {
    /// A new error.
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            zcl_status: None,
        }
    }
    /// Its reason (API 1.15).
    pub fn reason(&self) -> Option<&'static str> {
        why::of(&self.code, &self.message).map(|w| w.reason)
    }
    /// Its hint (API 1.15).
    pub fn hint(&self) -> Option<&'static str> {
        why::of(&self.code, &self.message).map(|w| w.hint)
    }
    /// `no_space`: the hub's heap has no block for a result.
    pub fn out_of_memory() -> Self {
        Self::new(
            "no_space",
            "not enough free memory on the hub for this result",
        )
    }
    /// A ZCL status error.
    pub fn zcl(st: Status) -> Self {
        Self {
            code: "zcl_status".into(),
            message: format!("device answered {}", st.name()),
            zcl_status: Some(st.name().into()),
        }
    }
}

/// Outbox entries (topics of 14.2, 14.3, 13.7).
#[derive(Debug, Clone, PartialEq)]
pub enum HubEvent {
    /// `device_added`.
    DeviceAdded(String),
    /// `device_updated`.
    DeviceUpdated(String),
    /// `device_removed`; why, when it was not asked for: `left` (it left
    /// the network by itself, API 1.17).
    DeviceRemoved(String, Option<&'static str>),
    /// `interview_progress`.
    InterviewProgress {
        /// Device.
        device: String,
        /// Step name.
        step: String,
    },
    /// `resolution_changed`.
    ResolutionChanged {
        /// Device.
        device: String,
        /// New uids.
        added: Vec<String>,
        /// Orphaned uids (gone after a fingerprint change).
        orphaned: Vec<String>,
        /// Removed uids (gone after a definition change).
        removed: Vec<String>,
    },
    /// `entity_added`.
    EntityAdded(String),
    /// `entity_updated`.
    EntityUpdated(String),
    /// `entity_removed`.
    EntityRemoved(String),
    /// `entity_state` (the state message, 4.5; `seen: true` as
    /// [`Self::EntityEvent`]'s).
    EntityState(J),
    /// `entity_reporting`: a sleeping device answered a queued readback
    /// (the `entities/reporting` body with `device` and `uid`).
    EntityReporting(J),
    /// `entity_event`.
    EntityEvent {
        /// Entity.
        uid: String,
        /// Event type.
        event_type: String,
        /// Attributes.
        attributes: Map<String, J>,
        /// Time, s.
        time: f64,
        /// Automations have it ([`Hub::live_events`]).
        seen: bool,
    },
    /// Deferred result of `entities/command`.
    CommandResult {
        /// Ticket.
        ticket: u64,
        /// `Ok("ok")` or the error.
        result: Result<String, ApiError>,
    },
    /// Deferred result of a request that a control request decided
    /// (permit join, groups, GP sink): the result as it would have been
    /// answered at once.
    Answer {
        /// Ticket.
        ticket: u64,
        /// The result or the error.
        result: Result<J, ApiError>,
    },
    /// Deferred result of a ZCL console request (14.7): the decoded answer.
    #[cfg(feature = "advanced")]
    ConsoleResult {
        /// Ticket.
        ticket: u64,
        /// The answer or the error.
        result: Result<J, ApiError>,
    },
    /// A frame to or from a device (topic `frames`, only while subscribed).
    #[cfg(feature = "advanced")]
    Frame(J),
    /// Network topic events (`permit_join` …), from the host core.
    Network(J),
    /// Group `id` changed (`group_updated`): its record is made when it is
    /// told, as a device's. One of 12 members took 8 KB as a tree, and a
    /// device that wakes up changes every group it is to join.
    GroupUpdated(u16),
    /// The on/off entity of a group changed with a member: its state
    /// message ([`GroupState::message`](zgroups::GroupState::message)) is
    /// made when it is told. As a tree it takes 1.5 KB, and one report of a
    /// lamp changes every group it is in.
    GroupState(Box<zgroups::GroupState>),
    /// The ZDO bindings of this device changed (`bindings_updated`): as
    /// [`GroupUpdated`](Self::GroupUpdated).
    BindingsUpdated(String),
    /// The other groups topic events (14.9): `group_removed`,
    /// `group_membership`, `group_view`, `scene_view`, `group_error`.
    Groups {
        /// Event name.
        kind: String,
        /// Body.
        body: J,
    },
    /// Events of a service outside the engine (the OTA server: topic
    /// `ota`).
    App {
        /// Topic.
        topic: &'static str,
        /// Body (with its own `topic` field naming the event).
        body: J,
    },
    /// [`HubEvent::App`] with the body as JSON text (no `Value` tree).
    AppText {
        /// Topic.
        topic: &'static str,
        /// Body: a JSON object with its own `topic` field.
        text: String,
    },
    /// Green Power binding `id` changed (`gp/binding`): as
    /// [`GroupUpdated`](Self::GroupUpdated).
    GpBinding(u32),
    /// GP topic events (13.7).
    Gp {
        /// `gp/commissioning`, `gp/pending`, `gp/commissioned`, `gp/failed`,
        /// `gp/binding` (removed).
        kind: String,
        /// Body.
        body: J,
    },
}

/// What an outstanding request is for.
#[derive(Debug, Clone, PartialEq)]
pub enum Purpose {
    /// An interview step.
    Interview(InterviewStep),
    /// A configure op by key.
    Configure(String),
    /// An entity command.
    Command(u64),
    /// Active availability check.
    Check,
    /// `entities/refresh` or a poll.
    Refresh,
    /// A read of a state unknown since the start ([`startup`]).
    Startup,
    /// A GP target capability probe.
    GpProbe(u16),
    /// A ZCL console request; `cluster_answer`: a cluster-specific frame
    /// with its TSN answers it too.
    #[cfg(feature = "advanced")]
    Console {
        /// Ticket.
        ticket: u64,
        /// Cluster-specific command sent.
        cluster_answer: bool,
    },
    /// A groups, scenes or bindings request (14.9).
    Group(zgroups::ZgOp),
    /// The Mgmt_Leave_req of a removal ([`remove`]).
    Remove,
    /// Basic DateCode and SWBuildID read again ([`Hub::refresh_identity`]).
    Identity,
    /// A frame of the application ([`Hub::send_app_zcl`]): no answer
    /// tracked, its outcome goes to [`Hub::take_app_outcomes`].
    App,
    /// Read Reporting Configuration of `entities/reporting`.
    Reporting {
        /// The readback it belongs to.
        read: u64,
        /// Device endpoint.
        ep: u8,
        /// Cluster.
        cluster: u16,
        /// Attributes asked.
        attrs: Vec<u16>,
    },
    /// Whether the device still holds its configuration
    /// ([`Hub::recheck_configure`]).
    Recheck,
    /// No answer expected/tracked.
    None,
}

/// A configure op ready to run.
#[derive(Debug, Clone, PartialEq)]
pub struct OpRun {
    /// Idempotence key.
    pub key: String,
    /// What to do.
    pub kind: OpKind,
}

/// Configure op kinds.
#[derive(Debug, Clone, PartialEq)]
pub enum OpKind {
    /// An op that cannot be sent (its payload expression failed): recorded
    /// as failed with the reason, retried with the configure backoff.
    Invalid {
        /// Why.
        reason: String,
    },
    /// Bind_req to the hub endpoint, or to a group.
    Bind {
        /// Endpoint.
        ep: u8,
        /// Cluster.
        cluster: u16,
        /// Group destination.
        group: Option<u16>,
    },
    /// Configure Reporting (≤ 3 records).
    Report {
        /// Endpoint.
        ep: u8,
        /// Cluster.
        cluster: u16,
        /// Manufacturer code.
        mfr: Option<u16>,
        /// Records.
        records: Vec<zf::ReportingConfig>,
    },
    /// Read (≤ 5 attributes; the Tuya magic packet has 6).
    Read {
        /// Endpoint.
        ep: u8,
        /// Cluster.
        cluster: u16,
        /// Manufacturer code.
        mfr: Option<u16>,
        /// Attributes.
        attrs: Vec<u16>,
    },
    /// Write one attribute.
    Write {
        /// Endpoint.
        ep: u8,
        /// Cluster.
        cluster: u16,
        /// Manufacturer code.
        mfr: Option<u16>,
        /// Attribute.
        attr: u16,
        /// Value.
        value: TypedValue,
    },
    /// Cluster command.
    Cmd {
        /// Endpoint.
        ep: u8,
        /// Cluster.
        cluster: u16,
        /// Manufacturer code.
        mfr: Option<u16>,
        /// Command.
        id: u8,
        /// Payload.
        payload: Vec<u8>,
        /// Fire and forget (no Default Response requested).
        no_rsp: bool,
    },
    /// Hub group membership.
    Group {
        /// Hub endpoint.
        ep: u8,
        /// Group.
        group: u16,
    },
    /// IAS Zone auto-enroll: an unsolicited Zone Enroll Response (success,
    /// the device's zone ID) once the IAS_CIE_Address write succeeded.
    Enroll {
        /// The IAS Zone endpoint.
        ep: u8,
    },
}

#[derive(Debug, Clone)]
pub(crate) struct Pending {
    pub(crate) device: String,
    pub(crate) purpose: Purpose,
    sent_at: Millis,
    /// Times it was sent before this transmission (a sleepy device's
    /// request keeps the count while parked, [`Queued::tries`]).
    retries: u8,
    req: ApsRequest,
    /// The request in flight (a retry has its own).
    rid: RequestId,
    /// [`Hub::rx_n`] when it was sent: the frame the hub got then came
    /// before it and is no answer.
    rx: u32,
}

/// Dispatch key (2, rule 2: table-driven frame dispatch).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DKey {
    /// A ZCL attribute (also struct attributes).
    Attr(u8, u16, u16, Option<u16>),
    /// A Tuya DP.
    Tuya(u8),
    /// A GP report attribute.
    GpAttr(u16, u16, Option<u16>),
    /// A GP command value binding.
    GpCmd(u8),
}

/// Decodes `(self-description) CBOR → fragment`; implemented by the `zdef`
/// adapter (decoder + verifier, 12.3 step 5).
pub trait SchemaDecoder {
    /// Decodes and verifies a fragment.
    fn decode(&self, cbor: &[u8]) -> Result<Definition, String>;
}

/// Timeouts.
const TX_TIMEOUT_MS: Millis = 8_000;
/// A frame of the application without an outcome this long is reported
/// [`Terminal::Unknown`] (backends report every request within a few
/// minutes; EZSP waits up to 150 s for a sleepy device's).
const APP_OUTCOME_MS: Millis = 10 * 60_000;
const TX_TIMEOUT_SLEEPY_MS: Millis = 20_000;
const AWAKE_AFTER_RX_MS: Millis = 5_000;
const AWAKE_AFTER_JOIN_MS: Millis = 30_000;
/// A rejoin reads Basic DateCode and SWBuildID again at most this often.
const IDENTITY_REREAD_MS: Millis = 3_600_000;
/// A partial interview resumes when the device rejoins or announces itself
/// (the moment a sleepy one is awake): at most this many times per device
/// and hub run (the count is not stored, a restart allows as many again),
/// so a device that keeps failing a step is not interviewed at every
/// announcement ...
const INTERVIEW_RESUMES: u8 = 5;
/// ... the first at once, the next ones at least this long after the
/// previous one, doubling (10, 20, 40, 80 min), however often it
/// announces.
const INTERVIEW_RESUME_MS: Millis = 10 * 60_000;
const MAINS_SILENCE_MS: Millis = 10 * 60_000;
/// The interview's Basic reads of the identity (ModelIdentifier,
/// ManufacturerName) come first; a failure of a later one does not make
/// the interview partial.
const BASIC_IDENTITY: usize = 2;
const DEDUP_MS: Millis = 2_000;
/// Default Responses to one device on their way at most; a frame that asks
/// for one more gets none. They go out one at a time, each until the
/// device's APS ACK: to a device that reports faster than that, they would
/// wait ever longer, long after it stopped waiting for them (#558).
const DEFAULT_RSPS: usize = 4;
const HOUR_S: u64 = 3600;
/// On demand (5.3, 9.3), the configure of an interview waits at most this
/// long for the catalog definition of a device whose index keys are in
/// shards not checked yet: fetched by then, the device is configured by
/// its definition; else generically, and again by the definition once it
/// comes.
pub const DEFINITION_WAIT_MS: Millis = 60_000;
/// A sleepy device's wait for its definition ends this long before it is
/// taken to sleep (5 s after its last message): the time left for its
/// configure to go out while it is awake.
pub const AWAKE_CONFIGURE_MS: Millis = 2_000;
/// The configure of an interview ends the interview by this long after it
/// started at the latest (ops a device never answers, a sleepy device that
/// stays silent): the interview is done, and the ops left go on in the
/// background (`configure_failed` while some failed).
pub const CONFIGURE_DEADLINE_MS: Millis = 15 * 60_000;

/// The engine.
pub struct Hub<T: ZigbeeTransport> {
    /// Transport to the NCP.
    pub transport: T,
    /// Configuration.
    pub cfg: HubConfig,
    pub(crate) catalog: Box<dyn Catalog>,
    pub(crate) user: MemoryCatalog,
    /// Source texts of user definitions by id: `(format, text)`; the hub
    /// never parses them (D15), it keeps them for the editor.
    pub user_sources: crate::vecmap::VecMap<String, (String, String)>,
    pub(crate) devices: crate::device::DeviceMap,
    /// New devices not added or restored at [`HubConfig::max_devices`].
    pub(crate) full_refused: u64,
    /// The entity definitions the devices' entities share.
    pub(crate) defs: crate::intern::DefTable,
    /// Zigbee devices' IEEE addresses by short address.
    nwk_index: crate::vecmap::VecMap<u16, u64>,
    zcl_tsn: u8,
    zdo_tsn: u8,
    pub(crate) pending: crate::vecmap::VecMap<(bool, u8), Pending>,
    pub(crate) tickets: crate::vecmap::VecMap<u64, Ticket>,
    /// APS indications handled (wrapping): tells a request sent while one
    /// is handled (a sleepy device's queue, flushed by its uplink) from
    /// the frame that released it.
    pub(crate) rx_n: u32,
    /// How long the frame handed to [`Self::on_aps_indication`] waited
    /// since the hub received it, ms (0: not at all). The application sets
    /// it with each event; a trigger's `x-mute` counts from there.
    pub rx_waited: Millis,
    /// Control requests in flight.
    pub(crate) controls: crate::vecmap::VecMap<RequestId, control::Control>,
    /// Answer tickets issued.
    answers: u64,
    /// Times the events were drained.
    drains: u64,
    /// The answer ticket of the request being handled, when its result
    /// follows later.
    pub(crate) deferred: Option<u64>,
    /// `Some` while the end of a request is handled, with the ends that
    /// came meanwhile ([`Self::end_request`]).
    pub(crate) ending: Option<std::collections::VecDeque<control::Ended>>,
    /// The ends of requests the transport refused, for
    /// [`Self::end_refused`] ([`ZigbeeTransport::DEFER_REFUSALS`]).
    pub(crate) refused: std::collections::VecDeque<control::Ended>,
    /// Emit [`HubEvent::Frame`] for every frame (set while the API has
    /// `frames` subscribers).
    #[cfg(feature = "advanced")]
    pub frame_tap: bool,
    pub(crate) next_ticket: u64,
    pub(crate) events: Vec<HubEvent>,
    /// [`Self::set_quiet`].
    quiet: bool,
    /// Loads begun and not ended ([`Self::begin_load`]).
    loading: u8,
    load: Option<Box<load::Load>>,
    /// [`Self::take_touched`].
    touched: crate::vecmap::VecSet<String>,
    /// [`Self::live_events`].
    live: Vec<HubEvent>,
    /// To be resolved again ([`HubConfig::resolve_later`]), the first first.
    unresolved: std::collections::VecDeque<String>,
    /// The most events queued at once.
    #[cfg(any(test, feature = "sim"))]
    events_peak: usize,
    schema_decoder: Option<Box<dyn SchemaDecoder>>,
    /// Decoded self-descriptions by schema hash, shared by the devices
    /// announcing it ([`Self::live_schema`]): the devices own them, an
    /// entry outlives its last device only until the next purge
    /// ([`Self::purge_schemas`]). A few entries: searched in order.
    pub(crate) schema_cache: Vec<(Vec<u8>, Weak<Definition>)>,
    #[cfg(feature = "green-power")]
    pub(crate) gp: crate::gp::GpHubState,
    /// The GP frame being processed (for event `bindings` attributes).
    #[cfg(feature = "green-power")]
    pub(crate) gp_last_frame: Option<(GpdId, u8, Vec<u8>)>,
    /// Features advertised and accepted (8.5).
    pub features: Vec<&'static str>,
    /// On demand with a manifest (set by the application): its version
    /// (`date << 16 | serial`). A device that resolves generic only and has
    /// index keys in shards not checked yet for it under this version may
    /// get a definition: its configure waits for it
    /// ([`DEFINITION_WAIT_MS`]; a published manifest lists every shard).
    /// `None` with a bank (full mode) or without a manifest.
    pub catalog_on_demand: Option<u64>,
    /// Groups, scenes and bindings (14.9).
    pub zg: zgroups::ZgState,
    /// Global reporting defaults (5.2).
    pub(crate) report_defaults: crate::reporting::ReportDefaults,
    /// The alarm panel keypads talk to ([`ace`]).
    #[cfg(not(feature = "no-ias-ace"))]
    pub(crate) ace: ace::AcePanel,
    /// Reporting readbacks in progress.
    pub(crate) reporting_reads: crate::vecmap::VecMap<u64, crate::reporting::ReportingRead>,
    /// Last readback number.
    pub(crate) reporting_seq: u64,
    /// Cluster commands devices send to the hub's server side of these
    /// clusters go to the application ([`Hub::take_app_frames`]) instead
    /// of the engine: no default response, no events. The OTA server
    /// (0x0019) lives in the application.
    pub app_clusters: Vec<u16>,
    app_frames: Vec<AppFrame>,
    /// Frames of the application in flight: their outcomes go to
    /// [`Hub::take_app_outcomes`].
    app_sent: Vec<AppSent>,
    /// Default Responses sent, with their device's IEEE address; the
    /// finished ones go when the next one is asked for.
    default_rsps: Vec<(RequestId, u64)>,
    app_outcomes: Vec<AppOutcome>,
    /// The dataQueries of the startup reads without an outcome yet, with
    /// their devices ([`startup`]).
    startup_queries: Vec<(RequestId, String)>,
    /// When a mains device's startup reads were last sent.
    startup_mains_at: Option<Millis>,
    /// Snapshots of the topics of services outside the engine, sent on
    /// `subscribe` (kept current by the application).
    pub app_snapshots: crate::vecmap::VecMap<&'static str, String>,
    /// Imported devices, heard from, waiting to be configured again
    /// ([`import`]).
    pub(crate) import_queue: std::collections::VecDeque<String>,
    /// Last probe of an imported mains device.
    pub(crate) import_probe_last: Option<Millis>,
    /// IEEE addresses of the Zigbee devices `devices/remove` removed, for
    /// the application ([`Hub::take_removed`]).
    removed: Vec<u64>,
    /// What is kept of a device that left by itself, asked when a device
    /// is made (joined, imported): it has it from the start.
    pub kept: Option<leave::KeptSettings>,
    /// The Zigbee devices made ([`Hub::take_made`]).
    made: Vec<u64>,
    /// Devices whose interview the lumi quirk completed ([`lumi`]) this
    /// run: their diagnostics' `interview_quirk` (a few devices: not a
    /// field of every [`Device`]).
    pub(crate) interview_quirks: Vec<String>,
    /// When the devices' last values were put back.
    pub(crate) kept_from: crate::device::Stamp,
    /// The coordinator's group table refused the hub endpoint a group
    /// (`TableFull`): configure's group joins wait until the hub endpoint
    /// leaves a group or a new NCP session starts.
    pub(crate) group_table_full: bool,
    /// The network log ([`netlog`]).
    pub(crate) netlog: std::collections::VecDeque<netlog::NetEntry>,
    /// Interview and availability details of devices ([`netlog::DevNote`]).
    pub(crate) notes: crate::vecmap::VecMap<String, netlog::DevNote>,
    /// Removals waiting for their device, or failed ([`remove`]).
    pub(crate) removals: crate::vecmap::VecMap<String, remove::Removal>,
    /// New devices whose interview waits for the trust center's
    /// authorization, until when ([`HubConfig::authorize_wait_ms`]).
    pub(crate) awaiting_auth: Vec<(String, Millis)>,
    /// Devices' knowledge dropped from RAM ([`crate::know`]).
    #[cfg(feature = "cold-data")]
    pub(crate) cold_evictions: u64,
}

/// A cluster command for the application (see [`Hub::app_clusters`]).
#[derive(Debug, Clone)]
pub struct AppFrame {
    /// Device.
    pub device: String,
    /// Source endpoint.
    pub ep: u8,
    /// Cluster.
    pub cluster: u16,
    /// ZCL header with Default Response also disabled for groups and broadcasts.
    pub header: ZclHeader,
    /// Payload after the header.
    pub payload: Vec<u8>,
}

/// A frame of the application in flight.
#[derive(Debug, Clone)]
struct AppSent {
    id: RequestId,
    device: String,
    cluster: u16,
    at: Millis,
}

/// The final outcome of a frame of the application ([`Hub::send_app_zcl`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppOutcome {
    /// Device.
    pub device: String,
    /// Cluster.
    pub cluster: u16,
    /// The request; `None`: a frame queued for a sleepy device that the
    /// transport refused when the device woke up (nothing was sent).
    pub id: Option<RequestId>,
    /// What happened to it.
    pub terminal: Terminal,
}

/// The ExprEnv of one device.
pub(crate) struct DevEnv<'a> {
    pub dev: &'a Device,
    pub now: Millis,
    pub tz: i64,
}

impl ExprEnv for DevEnv<'_> {
    fn state(&self, k: &str) -> Value {
        self.dev.state_value(k)
    }
    fn opt(&self, k: &str) -> Value {
        if let Some(v) = self.dev.cold.options.get(k) {
            return v.clone();
        }
        self.dev
            .entities
            .iter()
            .find_map(|e| match (&e.r.def.value.binding, e.r.def.key == k) {
                (Binding::Hub { default }, true) => Some(default.clone()),
                _ => None,
            })
            .unwrap_or_default()
    }
    fn gpd(&self, f: &str) -> Value {
        crate::resolve::gpd_field(self.dev.ident().gp(), f)
    }
    #[cfg(not(feature = "cold-data"))]
    fn fp(&self, f: &str) -> Value {
        FpEnv(&self.dev.k().fp).fp(f)
    }
    #[cfg(feature = "cold-data")]
    fn fp(&self, f: &str) -> Value {
        let i = self.dev.ident();
        match f {
            "hw_version" => i
                .hw_version()
                .map_or(Value::Null, |v| Value::Int(i64::from(v))),
            "sw_build" => i
                .sw_build_id()
                .map_or(Value::Null, |s| Value::Str(s.to_string())),
            "manufacturer" => crate::resolve::name_field(i.manufacturer_name()),
            "model" => crate::resolve::name_field(i.model_id()),
            // In the stored record (rarely asked for).
            _ => FpEnv(&self.dev.k().fp).fp(f),
        }
    }
    fn battery_percent(&self, mv: f64) -> Value {
        let curve = self
            .dev
            .resolution
            .device
            .battery
            .clone()
            .unwrap_or(BatteryCurve::Linear(2100.0, 3000.0));
        Value::Float(curve.percent(mv))
    }
    fn now(&self) -> i64 {
        (self.now / 1000) as i64
    }
    fn tz_offset(&self) -> i64 {
        self.tz
    }
}

/// `zb:<ieee>`.
pub fn zigbee_id(ieee: u64) -> String {
    format!("zb:{ieee:016x}")
}

/// [`zigbee_id`] written into `b` (no allocation).
pub(crate) fn zigbee_id_in(ieee: u64, b: &mut [u8; 19]) -> &str {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    b[..3].copy_from_slice(b"zb:");
    for (i, c) in b[3..].iter_mut().enumerate() {
        *c = HEX[(ieee >> (60 - 4 * i) & 0xF) as usize];
    }
    std::str::from_utf8(b).unwrap_or_default()
}

impl<T: ZigbeeTransport> Hub<T> {
    /// A new engine.
    pub fn new(transport: T, cfg: HubConfig, catalog: Box<dyn Catalog>) -> Self {
        #[allow(unused_mut)]
        let mut hub = Self {
            transport,
            cfg,
            catalog,
            user: MemoryCatalog::default(),
            user_sources: crate::vecmap::VecMap::new(),
            devices: Default::default(),
            full_refused: 0,
            defs: Default::default(),
            nwk_index: crate::vecmap::VecMap::new(),
            zcl_tsn: 0,
            zdo_tsn: 0,
            pending: crate::vecmap::VecMap::new(),
            tickets: crate::vecmap::VecMap::new(),
            rx_n: 0,
            rx_waited: 0,
            controls: crate::vecmap::VecMap::new(),
            answers: 0,
            drains: 0,
            deferred: None,
            ending: None,
            refused: std::collections::VecDeque::new(),
            #[cfg(feature = "advanced")]
            frame_tap: false,
            next_ticket: 1,
            events: Vec::new(),
            quiet: false,
            loading: 0,
            load: None,
            touched: Default::default(),
            live: Vec::new(),
            unresolved: Default::default(),
            #[cfg(any(test, feature = "sim"))]
            events_peak: 0,
            schema_decoder: None,
            schema_cache: Vec::new(),
            #[cfg(feature = "green-power")]
            gp: Default::default(),
            #[cfg(feature = "green-power")]
            gp_last_frame: None,
            features: HUB_FEATURES.to_vec(),
            catalog_on_demand: None,
            zg: Default::default(),
            report_defaults: Default::default(),
            #[cfg(not(feature = "no-ias-ace"))]
            ace: Default::default(),
            reporting_reads: Default::default(),
            reporting_seq: 0,
            app_clusters: Vec::new(),
            app_frames: Vec::new(),
            app_sent: Vec::new(),
            default_rsps: Vec::new(),
            app_outcomes: Vec::new(),
            startup_queries: Vec::new(),
            startup_mains_at: None,
            app_snapshots: crate::vecmap::VecMap::new(),
            import_queue: std::collections::VecDeque::new(),
            import_probe_last: None,
            removed: Vec::new(),
            kept: None,
            made: Vec::new(),
            interview_quirks: Vec::new(),
            kept_from: crate::device::Stamp::NONE,
            group_table_full: false,
            netlog: std::collections::VecDeque::new(),
            notes: crate::vecmap::VecMap::new(),
            removals: crate::vecmap::VecMap::new(),
            awaiting_auth: Vec::new(),
            #[cfg(feature = "cold-data")]
            cold_evictions: 0,
        };
        // `HUB_COLD_STRESS=1 cargo test --features cold-data`: every test
        // with each device's knowledge out of RAM after every step
        // (`crate::know`).
        #[cfg(all(test, feature = "cold-data"))]
        if std::env::var_os("HUB_COLD_STRESS").is_some() && hub.cfg.cold_cache.is_none() {
            hub.cfg.cold_cache = Some(0);
            hub.set_device_records(Box::new(Arc::new(crate::know::MemRecords::default())));
        }
        hub
    }

    /// Drops the oldest frame of the device holding the most (of those
    /// with as many, the oldest frame) until every device's kept frames
    /// fit in `budget` bytes ([`HubConfig::diag_frames_bytes`]).
    fn frames_budget(&mut self, budget: usize) {
        loop {
            let mut total = 0;
            let mut pick: Option<(usize, Millis, usize)> = None;
            for (i, d) in self.devices.values().enumerate() {
                let f = &d.diag.frames;
                total += f.bytes();
                if let Some(t) = f.oldest()
                    && pick.is_none_or(|(n, at, _)| f.len() > n || (f.len() == n && t < at))
                {
                    pick = Some((f.len(), t, i));
                }
            }
            let (true, Some((_, _, i))) = (total > budget, pick) else {
                return;
            };
            if let Some(d) = self.devices.values_mut().nth(i) {
                d.diag.frames.pop_oldest();
            }
        }
    }

    /// The IEEE addresses of the Zigbee devices `devices/remove` removed
    /// since the last call (the application remembers them, so that the
    /// coordinator's tables do not bring them back).
    pub fn take_removed(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.removed)
    }

    /// The IEEE addresses of the Zigbee devices that joined or were
    /// imported new since the last call: at once, whatever clients are told
    /// and when.
    pub fn take_made(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.made)
    }

    /// Takes the frames of [`Hub::app_clusters`].
    pub fn take_app_frames(&mut self) -> Vec<AppFrame> {
        std::mem::take(&mut self.app_frames)
    }

    /// Sends a ZCL frame of the application to a device endpoint from the
    /// hub's endpoint; no response is tracked. `Ok(Some(id))`: submitted,
    /// its final outcome follows in [`Self::take_app_outcomes`];
    /// `Ok(None)`: queued for a sleepy device until it is awake (submitted
    /// then, its outcome carries the ID it got); `Err`: refused, nothing
    /// was sent.
    pub fn send_app_zcl(
        &mut self,
        dev_id: &str,
        ep: u8,
        cluster: u16,
        frame: ZclFrame,
        now: Millis,
    ) -> Result<Option<RequestId>, CoordError> {
        let Some(dev) = self.devices.get(dev_id) else {
            return Err(CoordError::Other("unknown device".into()));
        };
        let req = self.zcl_request(dev, ep, cluster, &frame);
        let tsn = frame.header.tsn;
        self.send_or_queue(dev_id, req, Purpose::App, tsn, false, now)
    }

    /// The final outcomes of the application's frames since the last call,
    /// in the order they arrived.
    pub fn take_app_outcomes(&mut self) -> Vec<AppOutcome> {
        std::mem::take(&mut self.app_outcomes)
    }

    /// A ZCL transaction sequence number from the engine's counter.
    pub fn new_tsn(&mut self) -> u8 {
        self.next_zcl_tsn()
    }

    /// An event of a service outside the engine on `topic`.
    pub fn app_event(&mut self, topic: &'static str, body: J) {
        self.emit(HubEvent::App { topic, body });
    }

    /// [`Self::app_event`] with the body as JSON text.
    pub fn app_event_text(&mut self, topic: &'static str, text: String) {
        self.emit(HubEvent::AppText { topic, text });
    }

    /// Installs the self-description decoder (zdef).
    pub fn set_schema_decoder(&mut self, d: Box<dyn SchemaDecoder>) {
        self.schema_decoder = Some(d);
    }

    /// Quiet: events are dropped instead of queued. For the restore at the
    /// start, whose events nobody hears: queued to its end, every device's
    /// (a state message an entity) took more memory than the devices
    /// themselves, and a hub without PSRAM did not boot with 20 of them.
    pub fn set_quiet(&mut self, quiet: bool) {
        self.quiet = quiet;
    }

    /// Takes the outbox.
    pub fn drain_events(&mut self) -> Vec<HubEvent> {
        self.drains += 1;
        #[cfg(feature = "cold-data")]
        self.trim_if_loaded();
        std::mem::take(&mut self.events)
    }

    /// All devices.
    pub fn devices(&self) -> impl Iterator<Item = &Device> {
        self.devices.values()
    }

    /// A device.
    pub fn device(&self, id: &str) -> Option<&Device> {
        self.devices.get(id)
    }

    /// The device that uses short address `nwk` now.
    pub fn device_by_nwk(&self, nwk: u16) -> Option<&Device> {
        let ieee = *self.nwk_index.get(&nwk)?;
        self.devices.get(zigbee_id_in(ieee, &mut [0; 19]))
    }

    /// The ID of the device that uses short address `nwk` now.
    fn id_by_nwk(&self, nwk: u16) -> Option<String> {
        self.nwk_index.get(&nwk).map(|&ieee| zigbee_id(ieee))
    }

    /// Whether short address `nwk` finds device `id`.
    fn nwk_finds(&self, nwk: u16, id: &str) -> bool {
        self.nwk_index
            .get(&nwk)
            .is_some_and(|&ieee| zigbee_id_in(ieee, &mut [0; 19]) == id)
    }

    /// The engine holds [`HubConfig::max_devices`] devices.
    pub fn full(&self) -> bool {
        self.cfg
            .max_devices
            .is_some_and(|m| self.devices.len() >= m)
    }

    /// New devices not added (joined) or not loaded (restored) because the
    /// engine was [`full`](Self::full).
    pub fn full_refused(&self) -> u64 {
        self.full_refused
    }

    /// Mutable device (tests, API updates).
    pub fn device_mut(&mut self, id: &str) -> Option<&mut Device> {
        self.devices.get_mut(id)
    }

    /// Sets or clears the warning `code` of a device (`device_updated`
    /// when it changes); whether it changed.
    pub fn set_warning(&mut self, id: &str, code: &str, on: bool) -> bool {
        let Some(d) = self.devices.get_mut(id) else {
            return false;
        };
        let has = d.cold.warnings.iter().any(|w| w == code);
        if has == on {
            return false;
        }
        if on {
            d.cold.warnings.push(code.into());
        } else if let Some(c) = d.cold.if_set() {
            c.warnings.retain(|w| w != code);
        }
        self.emit(HubEvent::DeviceUpdated(id.to_string()));
        true
    }

    /// Entity by uid.
    pub fn entity(&self, uid: &str) -> Option<(&Device, &Entity)> {
        let dev = self.devices.get(device_of_uid(uid))?;
        dev.entities
            .iter()
            .find(|e| e.is(&dev.id, uid))
            .map(|e| (dev, e))
    }

    /// User definitions.
    pub fn user_definitions(&self) -> &MemoryCatalog {
        &self.user
    }

    /// Catalog.
    pub fn catalog(&self) -> &dyn Catalog {
        self.catalog.as_ref()
    }

    /// The catalog's join workarounds (`x-join-workarounds` of its record
    /// [`zdef::joinrule::WORKAROUNDS_ID`], looked up by the record's match
    /// clause: one index lookup); empty without one.
    pub fn catalog_join_workarounds(&self) -> Vec<zdef::joinrule::JoinRule> {
        use zdef::joinrule::{WORKAROUNDS_ID, WORKAROUNDS_MANUFACTURER, WORKAROUNDS_MODEL};
        let fp = crate::fingerprint::Fingerprint {
            manufacturer_name: Some(WORKAROUNDS_MANUFACTURER.into()),
            model_id: Some(WORKAROUNDS_MODEL.into()),
            ..Default::default()
        };
        self.catalog
            .candidates(&fp)
            .iter()
            .find(|d| d.id == WORKAROUNDS_ID)
            .map(|d| d.join_workarounds())
            .unwrap_or_default()
    }

    /// Mutable catalog (the store adds fetched definitions; downcast with
    /// [`Catalog::as_any_mut`]). Call [`Hub::reresolve`] after a change.
    pub fn catalog_mut(&mut self) -> &mut dyn Catalog {
        self.catalog.as_mut()
    }

    /// Replaces the catalog (an installed bank) and re-resolves every
    /// device (3.4); returns what changed per device.
    pub fn set_catalog(&mut self, c: Box<dyn Catalog>, now: Millis) -> Vec<serde_json::Value> {
        self.catalog = c;
        self.reresolve(None, now)
    }

    pub(crate) fn next_zcl_tsn(&mut self) -> u8 {
        self.zcl_tsn = self.free_tsn(false, self.zcl_tsn);
        self.zcl_tsn
    }

    pub(crate) fn next_zdo_tsn(&mut self) -> u8 {
        self.zdo_tsn = self.free_tsn(true, self.zdo_tsn);
        self.zdo_tsn
    }

    /// The next one after `last` that no request waits for an answer with:
    /// they wrap, and a request can wait for long. With all in use it is
    /// one of them, and [`Self::transmit`] refuses the request.
    fn free_tsn(&self, zdo: bool, last: u8) -> u8 {
        let mut all = (1..=u8::MAX).chain([0]).map(|n| last.wrapping_add(n));
        all.find(|t| !self.pending.contains_key(&(zdo, *t)))
            .unwrap_or(last)
    }

    /// Maps a NWK address to a Zigbee device (restore).
    pub(crate) fn index_nwk(&mut self, nwk: u16, ieee: u64) {
        self.nwk_index.insert(nwk, ieee);
    }

    /// A Zigbee device's NWK address (a join, its Device_annce, a frame
    /// with its IEEE): what waits for it is sent to the new address
    /// ([`readdress`]), the old one no longer finds it.
    fn renumber(&mut self, id: &str, nwk: u16) {
        let Some(DeviceKind::Zigbee { nwk: n, ieee }) =
            self.devices.get_mut(id).map(|d| &mut d.kind)
        else {
            return;
        };
        let ieee = *ieee;
        let old = std::mem::replace(n, nwk);
        if old != nwk && self.nwk_finds(old, id) {
            self.nwk_index.remove(&old);
        }
        self.nwk_index.insert(nwk, ieee);
    }

    /// A Zigbee device's NWK address after the coordinator's network was
    /// replaced by another. `None`: not known there, nothing is sent to it
    /// until it joins, announces itself or sends a frame with its IEEE.
    /// What was sent to the old address has no answer to wait for.
    pub fn set_address(&mut self, ieee: u64, nwk: Option<u16>, now: Millis) {
        let id = zigbee_id(ieee);
        let Some(old) = self
            .devices
            .get(&id)
            .map(Device::nwk)
            .filter(|old| *old != nwk)
        else {
            return;
        };
        if let Some(nwk) = nwk {
            self.renumber(&id, nwk);
        } else {
            if let Some(old) = old.filter(|old| self.nwk_finds(*old, &id)) {
                self.nwk_index.remove(&old);
            }
            if let Some(d) = self.devices.get_mut(&id) {
                d.kind = DeviceKind::Zigbee { ieee, nwk: 0xFFFE };
            }
        }
        let sent: Vec<(bool, u8)> = self
            .pending
            .iter()
            .filter(|(_, p)| p.device == id)
            .map(|(k, _)| *k)
            .collect();
        for k in sent {
            if let Some(p) = self.pending.remove(&k) {
                self.refused(control::Ended::Failed {
                    device: p.device,
                    purpose: p.purpose,
                    err: ApiError::new("not_delivered", "the network was replaced"),
                    now,
                });
            }
        }
        self.emit(HubEvent::DeviceUpdated(id));
    }

    /// A `network` topic event from the host core, e.g.
    /// `{"topic": "permit_join", "remaining_s": 180}`.
    pub fn network_event(&mut self, body: J) {
        self.emit(HubEvent::Network(body));
    }

    pub(crate) fn emit(&mut self, mut e: HubEvent) {
        if self.quiet {
            return;
        }
        if self.load.is_some() {
            match self.during_load(e) {
                Some(rest) => e = rest,
                None => return,
            }
        }
        self.events.push(e);
        self.peak(0);
    }

    /// `more`: events taken out for a batch.
    fn peak(&mut self, more: usize) {
        #[cfg(any(test, feature = "sim"))]
        {
            self.events_peak = self.events_peak.max(self.events.len() + more);
        }
        #[cfg(not(any(test, feature = "sim")))]
        let _ = more;
    }

    /// The most events ever queued at once (tests).
    #[cfg(any(test, feature = "sim"))]
    pub fn events_peak(&self) -> usize {
        self.events_peak
    }

    // ------------------------------------------------------------------
    // Registry operations used by the API.

    /// Removes a device (`devices/remove` without waiting for its outcome,
    /// [`Self::remove_request`]): a Zigbee device is asked to leave and
    /// removed once it confirms ([`remove`]), or at once with `force`.
    pub fn remove_device(&mut self, id: &str, force: bool, now: Millis) -> Result<(), ApiError> {
        self.remove_request(id, force, Some(false), false, now)
            .map(drop)
    }

    /// ZDO Mgmt_Leave_req (rejoin false, children kept) to `nwk`, sent
    /// now and not tracked, whether the engine knows the device or not,
    /// also to a sleepy one (its parent holds the request until its next
    /// poll; a device's own queue goes with a removed device): a forced
    /// removal, a removed device heard again. `extended`, the APS extended
    /// timeout of a sleepy or unknown device.
    pub fn send_mgmt_leave(&mut self, ieee: u64, nwk: u16, extended: bool) {
        let tsn = self.next_zdo_tsn();
        let req = ApsRequest {
            dst: ApsDst::Nwk(nwk),
            dst_ep: 0,
            src_ep: 0,
            profile: 0,
            cluster: zdo::cluster::MGMT_LEAVE_REQ,
            payload: zdo::mgmt_leave_req(tsn, ieee),
            options: TxOptions {
                ack: true,
                extended_timeout: extended,
                ..TxOptions::default()
            },
        };
        let _ = self.transport.submit(Request::Aps(req));
    }

    /// A device unknown to the engine (removed) is asked to leave
    /// ([`Self::send_mgmt_leave`]) and the coordinator removes it
    /// ([`Request::RemoveDevice`]: the Trust Center's removal through its
    /// parent where the backend has one, and its record and key dropped).
    pub fn ask_to_leave(&mut self, ieee: u64, nwk: u16, now: Millis) {
        self.send_mgmt_leave(ieee, nwk, true);
        let req = Request::RemoveDevice {
            ieee,
            nwk: Some(nwk),
        };
        self.control(req, control::Then::Nothing, None, now);
    }

    /// Drops a device, its entities and what waits for it, without network
    /// traffic (a removed device; the hub's records of a network cleared).
    pub fn forget_device(&mut self, id: &str) {
        self.forget_because(id, None);
    }

    /// [`Self::forget_device`] with the event's reason.
    pub(crate) fn forget_because(&mut self, id: &str, reason: Option<&'static str>) {
        self.touch(id);
        self.removal_gone(id);
        self.awaiting_auth.retain(|(x, _)| x != id);
        let mut dropped = Vec::new();
        if let Some(mut d) = self.devices.remove(id) {
            for e in &d.entities {
                self.emit(HubEvent::EntityRemoved(e.uid(&d.id)));
            }
            if let Some(w) = d.wait.if_set() {
                dropped.extend(w.queue.drain(..).map(|q| q.purpose));
            }
            if let DeviceKind::Gp { gpd_id } = d.kind {
                self.gp_gone(gpd_id);
            }
        }
        self.pending.retain(|_, p| {
            let gone = p.device == id;
            if gone {
                dropped.push(std::mem::replace(&mut p.purpose, Purpose::None));
            }
            !gone
        });
        self.requests_gone(id, dropped);
        self.interview_quirks.retain(|x| x != id);
        self.notes.remove(id);
        self.gp_target_forgotten(id);
        self.defs.purge();
        self.purge_schemas();
        self.emit(HubEvent::DeviceRemoved(id.to_string(), reason));
        // A load forgets many: the next tick drops what is left of them.
        if self.loading == 0 {
            self.zg_drop_gone();
        }
    }

    /// Distinct entity definitions the devices' entities share.
    pub fn entity_defs(&self) -> usize {
        self.defs.len()
    }

    /// Uploads (or replaces) a user definition; affected devices
    /// re-resolve. Returns the IDs of devices it matches.
    pub fn upload_user_definition(
        &mut self,
        mut def: Definition,
        now: Millis,
    ) -> Result<Vec<String>, ApiError> {
        let missing = crate::resolve::missing_features(&def, &self.features);
        if !missing.is_empty() {
            return Err(ApiError::new(
                "unsupported",
                format!("requires {}", missing.join(", ")),
            ));
        }
        def.source = LayerSource::User;
        let matching: Vec<String> = self
            .devices
            .values()
            .filter(|d| crate::resolve::score(&def, &d.k().fp).is_some())
            .map(|d| d.id.clone())
            .collect();
        // A user definition of the same model under another ID is replaced.
        for old in self.user.insert(def) {
            self.user_sources.remove(&old);
        }
        for id in &matching {
            self.resolve_device(id, now);
            self.redo_configure(id, now);
        }
        Ok(matching)
    }

    /// Deletes a user definition.
    pub fn delete_user_definition(&mut self, id: &str, now: Millis) -> Result<(), ApiError> {
        self.user_sources.remove(id);
        if !self.user.remove(id) {
            return Err(ApiError::new(
                "not_found",
                format!("no user definition {id}"),
            ));
        }
        let ids: Vec<String> = self.devices.keys().cloned().collect();
        for d in ids {
            self.resolve_device(&d, now);
        }
        Ok(())
    }

    /// Pins a definition (`devices/pin_definition`).
    pub fn pin_definition(
        &mut self,
        id: &str,
        def: Option<String>,
        now: Millis,
    ) -> Result<(), ApiError> {
        if let Some(x) = &def {
            if self.user.get(x).is_none() && self.catalog.get(x).is_none() {
                return Err(ApiError::new("not_found", format!("no definition {x}")));
            }
        }
        let d = self
            .devices
            .get_mut(id)
            .ok_or_else(|| ApiError::new("not_found", format!("no device {id}")))?;
        d.cold.pinned = def;
        self.resolve_device(id, now);
        self.redo_configure(id, now);
        Ok(())
    }

    /// Deletes an orphaned entity (`entities/delete`).
    pub fn delete_entity(&mut self, uid: &str) -> Result<(), ApiError> {
        let d = self
            .devices
            .get_mut(device_of_uid(uid))
            .ok_or_else(|| ApiError::new("not_found", uid.to_string()))?;
        let i = d
            .entity_index(uid)
            .ok_or_else(|| ApiError::new("not_found", uid.to_string()))?;
        if !d.entities[i].orphaned {
            return Err(ApiError::new(
                "invalid_value",
                "only orphaned entities can be deleted",
            ));
        }
        d.entities.remove(i);
        self.set_dispatch(device_of_uid(uid));
        self.emit(HubEvent::EntityRemoved(uid.to_string()));
        Ok(())
    }
}

/// The device ID part of a uid.
pub fn device_of_uid(uid: &str) -> &str {
    // zb:<16 hex>:<ep>:<key> / gp:<8 hex>:<ep>:<key> / gp:<ieee>:<ep>:<ep>:<key>
    let mut it = uid.match_indices(':').map(|(i, _)| i);
    let first = it.next();
    let second = it.next();
    match (uid.get(..3), first, second) {
        (Some("gp:"), Some(_), Some(s)) if uid[3..s].len() == 16 => {
            let third = it.next().unwrap_or(uid.len());
            &uid[..third]
        }
        (_, Some(_), Some(s)) => &uid[..s],
        _ => uid,
    }
}

impl<T: ZigbeeTransport> Hub<T> {
    /// Records what the catalog service found for device `id` in its
    /// shard `shard` of catalog `version` (9.3): the definitions it matches
    /// that this firmware cannot run. They replace what that shard found
    /// before; the other shards' findings stay. `checked`: the shard counts
    /// as checked under `version` (not when storing a definition for the
    /// device failed). Once all of `device_shards` are checked, findings of
    /// other shards (no longer the device's) are dropped. A change emits
    /// `device_updated` (the record's `definition_approximate`; the
    /// registry keeps it).
    pub fn note_refused(
        &mut self,
        id: &str,
        version: u64,
        shard: u8,
        device_shards: &[u8],
        checked: bool,
        found: Vec<crate::device::Refused>,
    ) {
        let Some(d) = self.devices.get_mut(id) else {
            return;
        };
        let old = (
            d.cold.refused.clone(),
            d.refused_version,
            d.refused_checked.clone(),
            d.cold.refused_recheck,
        );
        if d.refused_version != version {
            d.refused_version = version;
            d.refused_checked.clear();
        }
        d.cold.refused.retain(|r| r.shard != shard);
        for mut r in found {
            r.shard = shard;
            d.cold.refused.push(r);
        }
        if checked && !d.refused_checked.contains(&shard) {
            d.refused_checked.push(shard);
        }
        if device_shards.iter().all(|n| d.refused_checked.contains(n)) {
            d.cold.refused.retain(|r| device_shards.contains(&r.shard));
            d.cold.refused_recheck = false;
            // Every shard checked: a configure that waits for a definition
            // waits no longer (the next tick ends it).
            if d.configure.held {
                d.configure.started = None;
            }
        }
        let now = (
            &d.cold.refused,
            d.refused_version,
            &d.refused_checked,
            d.cold.refused_recheck,
        );
        if now != (&old.0, old.1, &old.2, old.3) {
            self.emit(HubEvent::DeviceUpdated(id.to_string()));
        }
    }

    /// Helper for tests and the API: the state message of an entity.
    pub fn state_of(&self, uid: &str) -> Option<J> {
        self.entity(uid)
            .map(|(d, e)| e.state_msg(&d.id, d.available))
            .or_else(|| self.zg_state_of(uid))
    }

    /// Member `n` of a device's `devices/diagnostics` and its name; `None`:
    /// there are no more.
    #[inline(never)]
    pub(crate) fn diagnostics_member(&self, d: &Device, n: usize) -> Option<(&'static str, J)> {
        let note = self.notes.get(&d.id);
        let more = &d.diag.more;
        Some(match n {
            0 => ("fingerprint", json!(d.k().fp)),
            1 => ("fingerprint_hash", json!(d.fp_hash)),
            2 => ("layers", json!(d.resolution.layers)),
            3 => ("resolution_diagnostics", json!(d.resolution.diagnostics)),
            4 => ("catalog_refused", d.refused_better().iter().map(|r| r.message()).collect()),
            5 => ("definition_approximate", d.approximate_json().into()),
            6 => ("configure_hash", json!(d.k().configure_hash)),
            7 => ("configure", json!(d.diag.configure)),
            8 => ("unknown_attributes", more.unknown_attrs.iter().map(|((ep, c, a), v)| json!({"ep": ep, "cluster": format!("0x{c:04x}"), "attr": format!("0x{a:04x}"), "value": v})).collect()),
            9 => ("tuya_dps", more.tuya_dps.iter().map(|(dp, (t, hex, at))| json!({"dp": dp, "type": t, "data": hex, "time": ts(*at)})).collect()),
            10 => ("gp_data", json!(more.gp_data)),
            11 => ("counters", json!(d.diag.counters)),
            12 => ("expression_errors", d.entities.iter().filter(|e| e.state.cold().errors > 0).map(|e| json!({"uid": e.uid(&d.id), "errors": e.state.cold().errors})).collect()),
            13 => ("frames", d.diag.frames.iter().map(|(t, c, p, len)| {
                let mut f = json!({"time": ts(t), "cluster": format!("0x{c:04x}"), "hex": crate::expr::hex(p)});
                if let Some(len) = len {
                    f["length"] = len.into();
                }
                f
            }).collect()),
            14 => ("schema_error", json!(d.cold.schema.error)),
            15 => ("interview_partial", d.interview_partial.into()),
            16 => ("interview_resumes", json!(d.cold.interview_resumes)),
            17 => ("interview_quirk", self.interview_quirks.contains(&d.id).then_some("lumi").into()),
            18 => ("interview_step", crate::hub::netlog::step_name(d.interview).into()),
            19 => ("interview_since", note.and_then(|n| n.partial_since).filter(|_| d.interview_partial).map(ts).into()),
            20 => ("interview_failed", note.map(|n| n.failed.clone()).unwrap_or_default().into()),
            _ => return None,
        })
    }

    /// All of [`diagnostics_member`](Self::diagnostics_member).
    #[cfg(test)]
    pub fn diagnostics(&self, id: &str) -> Option<J> {
        let d = self.devices.get(id)?;
        let members = (0..).map_while(|n| self.diagnostics_member(d, n));
        Some(J::Object(members.map(|(k, v)| (k.into(), v)).collect()))
    }
}
