//! The coordinator: request submission, events and status (design §2.2),
//! backend configuration and radio control.

use std::sync::Arc;
use std::time::Duration;

use crate::gp::DirectGpdf;
use crate::{
    ApsIndication, Capabilities, CoordError, GpEvent, Heard, NetworkOwnership, Progress, Request,
    RequestId, Terminal,
};

/// Something the backend reports. Large variants are boxed: the event
/// queue has bounded, preallocated slots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoordEvent {
    /// NCP session change.
    Session(Box<SessionEvent>),
    /// Network ownership change.
    Ownership(Box<NetworkOwnership>),
    /// The NCP's network changed state.
    NetworkState(NetChange),
    /// Joining opened or closed.
    PermitJoin {
        /// Seconds left (0 closed).
        remaining_s: u32,
    },
    /// APS data received.
    Indication(ApsIndication),
    /// A device joined or rejoined.
    DeviceJoined {
        /// IEEE.
        ieee: u64,
        /// Short address.
        nwk: u16,
        /// How.
        kind: JoinKind,
    },
    /// The trust center saw the device use the network key it was given
    /// (ZRHP `EVT_DEVICE_AUTHORIZED`; the zigbee-rs NCP since 0.1.5 at its
    /// first authenticated Device_annce, also of a device that never
    /// exchanges a link key) or verified its unique link key.
    DeviceAuthorized {
        /// IEEE.
        ieee: u64,
        /// Short address.
        nwk: u16,
        /// 0 the network key in use, 1 the unique link key verified, 2 its
        /// verification failed.
        result: u8,
    },
    /// The trust center refused a device's join or rejoin.
    JoinDenied {
        /// IEEE.
        ieee: u64,
        /// Short address it was given or asked for.
        nwk: u16,
        /// How it tried.
        kind: JoinKind,
    },
    /// A device left the network (the trust center or the NCP reported
    /// it).
    DeviceLeft {
        /// IEEE.
        ieee: u64,
        /// Short address it had (0xFFFF when unknown).
        nwk: u16,
        /// Whether it announced a rejoin: `Some(false)` only when its own
        /// Leave was heard and said that it does not (the hub removes such
        /// a device); `None` when the backend does not know (EZSP's trust
        /// center reports a leave without it; a ZRHP parent's report).
        rejoin: Option<bool>,
        /// The NCP only dropped it from its child table after a timeout
        /// (ZRHP reason 4: an end device missed its End Device Timeout, a
        /// router child stopped sending Link Status): it need not have
        /// left the network.
        aged_out: bool,
    },
    /// A child of the NCP polled it (ZRHP `EVT_CHILD_POLL`): it is awake
    /// now. A hint only: the NCP rate-limits the reports and drops some.
    ChildPoll {
        /// IEEE, when the NCP knows it.
        ieee: Option<u64>,
        /// Short address.
        nwk: u16,
        /// The ACK to the poll carried Frame Pending: the NCP is delivering
        /// a frame it holds for the child.
        frame_pending: bool,
    },
    /// A Route Record reached the coordinator (a concentrator): the relays
    /// `src`'s frames take to it (EZSP `incomingRouteRecordHandler`, Z-Stack
    /// `ZDO_SRC_RTG_IND`, ZRHP `EVT_ROUTE_RECORD`).
    RouteRecord {
        /// The device the path is of.
        src: u16,
        /// In Route Record order: the first nearest `src`, the last the
        /// coordinator's neighbour; empty when `src` is one.
        relays: Vec<u16>,
    },
    /// Green Power event.
    /// And when its frame came.
    Gp(Box<GpEvent>, Heard),
    /// A GPDF the NCP's radio heard, for the sink on the hub
    /// ([`GpSupport::direct`](crate::GpSupport::direct)).
    Gpdf(Box<DirectGpdf>, Heard),
    /// A Green Power frame a proxy sent, for the same sink.
    GpAps(Box<ApsIndication>, Heard),
    /// [`Progress`] of a request.
    Progress {
        /// The request.
        id: RequestId,
        /// What happened.
        p: Progress,
    },
    /// [`Terminal`] outcome of a request.
    Done {
        /// The request.
        id: RequestId,
        /// The outcome.
        t: Terminal,
    },
    /// Energy scan progress.
    ScanProgress {
        /// Scan pass.
        scan: u8,
        /// Channels done.
        done: u8,
        /// Channels in the scan.
        total: u8,
    },
    /// Events lost since the last delivered one (full queue).
    Dropped {
        /// How many.
        events: u32,
    },
}

impl CoordEvent {
    /// A frame the worker of a backend without a sink of its own received
    /// now.
    pub fn received(i: ApsIndication) -> Self {
        if i.profile == crate::GP_PROFILE && i.cluster == crate::GP_CLUSTER {
            return Self::GpAps(Box::new(i), Heard::now());
        }
        Self::Indication(i)
    }
}

/// How a device joined (ZRHP `EVT_DEVICE_JOINED.join_type`, EZSP's trust
/// center join status).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinKind {
    /// MAC association (a new join).
    Association,
    /// Secured rejoin (it had the network key).
    SecuredRejoin,
    /// Unsecured rejoin, through the trust center.
    TcRejoin,
    /// Direct join (the NCP added it).
    Direct,
}

/// NCP session change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEvent {
    /// A session is ready for requests, and the backend has registered
    /// the hub's endpoints ([`BackendConfig`]).
    Up {
        /// Session epoch: changes with every NCP restart (ZRHP: the peer
        /// cookie).
        epoch: u32,
        /// The NCP.
        info: Arc<NcpInfo>,
        /// What it can do.
        caps: Arc<Capabilities>,
    },
    /// The session ended. Requests in flight still get one terminal each:
    /// backends that lose them across an NCP reset end them with
    /// `Terminal::Unknown(CoordError::DeliveryUnknown)`; ZRHP holds them
    /// and reports their real terminal after the next `Up`.
    Down,
    /// The NCP speaks no supported protocol version.
    Incompatible,
}

/// Facts about the NCP of one session (`network/info.ncp`, backups).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NcpInfo {
    /// Firmware version string.
    pub fw: String,
    /// Protocol version `(major, minor)`.
    pub protocol: (u8, u8),
    /// Firmware build ID.
    pub build_id: [u8; 8],
    /// Backend chip ID (ZRHP: 1 = ESP32-H2).
    pub chip: u8,
    /// IEEE address in use (wire order), if the NCP reported it.
    pub ieee: Option<[u8; 8]>,
    /// NCP flash size in bytes (0 unknown).
    pub flash_size: u32,
    /// Board name.
    pub board: String,
    /// Product name.
    pub product: String,
    /// Host line bit rate (0 for USB).
    pub baud: u32,
    /// RTS/CTS flow control on the host line.
    pub flow_control: bool,
}

/// A change of the NCP's network, as the NCP reports it (the API's
/// `network_state` event). [`NetState`] is the state in a snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetChange {
    /// The network went down.
    Down,
    /// Forming or joining.
    Forming,
    /// The network is up.
    Up,
    /// Leaving the network.
    Leaving,
}

/// The NCP's network state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetState {
    /// No network.
    None,
    /// Formed, not up.
    FormedDown,
    /// Up.
    Up,
}

/// Link session state. Variant names mirror `hub_ncp::SessionState`, whose
/// lower-case names are the `network/info` `session` strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    /// No link session.
    Down,
    /// Link up, negotiating.
    Negotiating,
    /// Negotiated; the backend resumes the NCP.
    Resuming,
    /// Requests flow.
    Ready,
    /// No common protocol version.
    Incompatible,
    /// Backend stopped.
    Stopped,
}

/// Parameters of the running network (`NWK_GET_INFO`, the result of
/// forming one). Mirrors `hub_ncp::lifecycle::NetworkInfo`; the ZRHP
/// adapter maps it (PR E/G).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetworkParams {
    /// PAN ID.
    pub pan_id: u16,
    /// Extended PAN ID (wire order).
    pub ext_pan_id: [u8; 8],
    /// Channel.
    pub channel: u8,
    /// NWK update ID.
    pub nwk_update_id: u8,
    /// Network key sequence number.
    pub key_seq: u8,
    /// TX power (dBm), if known.
    pub tx_power: Option<i8>,
}

/// Why the NCP runs no Zigbee stack at all, whatever is asked of it: only
/// other firmware fixes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NcpFault {
    /// The firmware's partition layout ends beyond the radio's flash (a
    /// 4 MB image on a 2 MB ESP32-H2): the zigbee-rs NCP keeps its stack
    /// off and refuses `NWK_INIT` and `NWK_FORM` (ZRHP `EVT_FATAL` kind 1).
    LayoutMismatch {
        /// The radio's flash in bytes (0: unknown).
        flash_size: u32,
    },
}

/// Snapshot of the coordinator, taken without I/O.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoordStatus {
    /// Link session.
    pub session: SessionState,
    /// Epoch of the current session.
    pub epoch: Option<u32>,
    /// The NCP of the current session.
    pub ncp: Option<Arc<NcpInfo>>,
    /// Its capabilities.
    pub caps: Option<Arc<Capabilities>>,
    /// The NCP's network state.
    pub network_state: NetState,
    /// The running network.
    pub network: Option<NetworkParams>,
    /// Ownership.
    pub ownership: NetworkOwnership,
    /// Permit-join seconds left.
    pub permit_join_s: u32,
    /// The NCP of this session runs no Zigbee stack.
    pub fault: Option<NcpFault>,
    /// The network revision: raised by every network-state indication the
    /// backend receives (up, down, left, formed, restored), as it receives
    /// it. With the session, the coordinator's IEEE and the network it is
    /// part of the network token ([`crate::Expected`]): a destructive call
    /// is sent only while it is the one the caller decided on.
    pub revision: u32,
}

/// The coordinator as the application thread uses it.
pub trait Coordinator: Send {
    /// Queues a request. Never waits on I/O or a worker; refusals are
    /// immediate. `deadline: None` is the backend's default for the request.
    fn submit(&mut self, req: Request, deadline: Option<Duration>)
    -> Result<RequestId, CoordError>;

    /// Cancels a request that has not reached the NCP yet; it ends with
    /// [`Terminal::Cancelled`].
    fn cancel(&mut self, id: RequestId);

    /// Snapshot behind a short lock, no I/O.
    fn status(&self) -> CoordStatus;

    /// Permit-join seconds left ([`CoordStatus::permit_join_s`]) without
    /// the whole snapshot: the application looks after every input.
    fn permit_join_s(&self) -> u32 {
        self.status().permit_join_s
    }
}

/// Radio control owned by the firmware, called from Wi-Fi callbacks rather
/// than the application thread.
pub trait RadioControl: Send + Sync {
    /// Enables or disables Wi-Fi coexistence (PTA) on the NCP.
    fn set_coex(&self, on: bool) -> Result<(), CoordError>;
}

/// Configuration given to a backend when it is built.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BackendConfig {
    /// The hub's endpoints; the backend registers them as its NCP
    /// requires (ZRHP: once, then replayed on every resume). One with the
    /// GP endpoint (242) says that the hub runs the GP sink (EZSP, ZNP).
    pub endpoints: Vec<EndpointConfig>,
}

/// One hub endpoint. Mirrors `hub_ncp::store::EndpointRecord`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndpointConfig {
    /// Endpoint (1..=240, or 242 for Green Power).
    pub ep: u8,
    /// Profile.
    pub profile: u16,
    /// Device ID.
    pub device_id: u16,
    /// Device version.
    pub version: u8,
    /// Input clusters.
    pub in_clusters: Vec<u16>,
    /// Output clusters.
    pub out_clusters: Vec<u16>,
}
