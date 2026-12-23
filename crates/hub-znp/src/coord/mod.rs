//! The ZNP coordinator backend: `hub-coord`'s [`Coordinator`] and
//! [`NetworkAdmin`] over the MT host of this crate, for a Z-Stack 3.x.0
//! coordinator that keeps the network in its own NV
//! ([`OwnershipModel::NcpNv`]). Design: `docs/coordinator-boundary.md`
//! §2, §3 and §5; choices and gaps: `docs/znp-backend.md`.
//!
//! # Threading (design §3)
//!
//! One worker thread (`znp-worker`) owns the [`ZnpHost`] and therefore the
//! UART. [`ZnpCoordinator`]'s `submit` checks the session and the request,
//! queues it and returns its [`RequestId`]; it never waits. Events go to
//! the application's bounded [`EventQueue`] with [`EventQueue::try_push`]:
//! while the application is behind, the worker stops taking the host's
//! indications (MT has no flow control: the host's queue holds them, and
//! drops and counts the oldest when it is full). [`ZnpAdmin`] (job
//! threads) hands its work to the worker and waits for the result.
//!
//! # Session
//!
//! Each session starts with finding the NCP (`SYS_PING`, else a hardware
//! reset where the transport has a reset line, else the bootloader skip
//! byte), `SYS_VERSION` (Z-Stack 3.x.0 only: Z-Stack Home 1.2 and 3.0.x,
//! and a firmware without a build revision, a vendor's own, are reported
//! [`SessionEvent::Incompatible`]), the struct alignment
//! (`UTIL_ASSOC_FIND_DEVICE`: 32-bit ARM builds only), the stack settings
//! in NV (concentrator, ZDO callbacks, broadcast delivery time, child
//! aging: written only when they differ), then a soft reset
//! (`SYS_RESET_REQ`, `SYS_RESET_IND`): Z-Stack keeps AF endpoints and the
//! ZDO callback registration in RAM. A network stored in NV (NIB with a
//! channel and the network key, `bdbNodeIsOnANetwork`) is resumed with
//! `ZDO_STARTUP_FROM_APP` and `ZDO_STATE_CHANGE_IND` (started as
//! coordinator); without one nothing is started (`ZDO_STARTUP_FROM_APP`
//! would form a network from whatever NV holds): [`NetworkOwnership::NoNetwork`].
//! With a network, `AF_REGISTER` for each hub endpoint and
//! `ZDO_MSG_CB_REGISTER(0xFFFF)` (every ZDO frame reaches the host raw);
//! without one they wait until a formation brought the network up (an
//! endpoint registered before a BDB formation delayed it by 57 to 93 s
//! on a CC2652P stick). With a network up its NIB, network key and NWK
//! frame counter are read and the operator's TX power applied. [`CoordEvent::Ownership`] (the NCP's [`NetworkIdentity`]),
//! [`SessionEvent::Up`] with a new epoch and, with a network up,
//! [`NetChange::Up`] follow, then the indications that came meanwhile.
//!
//! An unprompted `SYS_RESET_IND` or a UART failure ends the session:
//! [`SessionEvent::Down`], then every request on the NCP ends
//! `Unknown(DeliveryUnknown)`. A new session starts at once, then with a
//! growing delay ([`ZnpOptions::retry_min`] to [`ZnpOptions::retry_max`]).
//!
//! # Requests (design §5)
//!
//! | Request | MT |
//! |---|---|
//! | APS unicast | `AF_DATA_REQUEST_EXT` (NWK address mode; an IEEE destination from joins, announcements or `UTIL_ADDRMGR_EXT_ADDR_LOOKUP`, else the IEEE mode); `AF_DATA_CONFIRM` is the outcome |
//! | APS broadcast (0xFFFC/D/F) | `AF_DATA_REQUEST_EXT`, broadcast mode: no confirm, `Sent` |
//! | APS group | `AF_DATA_REQUEST_EXT`, group mode: `Sent` at once; its late confirm is swallowed |
//! | ZDO (source endpoint 0) | `AF_DATA_REQUEST_EXT` to endpoint 0 with the engine's own sequence number (zigpy-znp's raw ZDO path): Z-Stack gives ZDO no confirm, `Sent` |
//! | group membership | `ZDO_EXT_ADD_GROUP` / `ZDO_EXT_REMOVE_GROUP` (the APS group table, in NV) |
//! | permit join | `ZDO_MGMT_PERMIT_JOIN_REQ` (broadcast 0xFFFC, or one router; the coordinator itself too on builds before 20210708) |
//! | device removal | the address is forgotten; `ZDO_EXT_SEC_APS_REMOVE_REQ` through its parent when a router parented it, `ZDO_REMOVE_LINK_KEY`; the engine sends Mgmt_Leave_req itself |
//! | device inventory | the address manager (extended NV `ADDRMGR`) |
//! | Green Power | refused ([`CoordError::Unsupported`]) |
//!
//! The AF transaction ID of each data request maps to its [`RequestId`].
//! The SRSP is [`Progress::Accepted`] or the terminal `Refused` (memory
//! and buffer statuses: `Refused(Busy)`); `AF_DATA_CONFIRM` is the
//! terminal: `Delivered` for a unicast that asked for an APS ACK, `Sent`
//! otherwise, `NotDelivered` on failure (after `NWK_NO_ROUTE` and
//! `MAC_NO_ACK` the worker also asks for a route discovery,
//! `ZDO_EXT_ROUTE_DISC`, for the engine's retry). Unicasts waiting for a
//! confirm are limited to [`ZnpOptions::max_in_flight`] (16, as
//! zigpy-znp and zigbee-herdsman for Z-Stack 3.x.0); more wait in the
//! queue, in order. Every request except APS data is a barrier.
//!
//! # NCP health watchdog
//!
//! Once a second the worker's loop (never a job) feeds
//! [`hub_coord::watchdog`] the SREQs the NCP answered and those that timed
//! out (with the session up only: not the pings of a start, while
//! Z-Stack boots for about 4 s after a reset), the session and network
//! state and its holds: a formation, a network reset, an energy scan, a
//! channel change, a backup or a restore (also across the NCP reset of
//! the job), the board's NCP line busy ([`ZnpOptions::line`]). It asks
//! for a keepalive (`UTIL_GET_DEVICE_INFO`, which the stack answers) or a
//! reset: through [`ZnpOptions::line`], else the transport's reset line,
//! else `SYS_RESET_REQ`; the new session waits until the NCP booted, so
//! its first ping does not reset it again. The backoff survives hub
//! restarts through [`ZnpOptions::watchdog_store`].
//!
//! # Remote radio
//!
//! Over a serial-over-TCP bridge (`hub-link`, [`ZnpOptions::remote`]) MT
//! has no link layer of its own: a dropped connection is a silent NCP
//! (SREQs time out after the usual 6 s or 40 s, requests end by their
//! deadlines or `Unknown(DeliveryUnknown)`), and the watchdog holds while
//! the link is down. There is no reset line: its reset is `SYS_RESET_REQ`.
//! After each new connection the session checks that the NCP kept it
//! (the same IEEE, the coordinator still started, the same network in NV:
//! extended PAN ID, PAN ID, channel, key sequence and key ID; then the hub
//! endpoint still registered); an NCP that restarted while the link was
//! down (its `SYS_RESET_IND` went nowhere), one on which another host
//! (Zigbee2MQTT, ZHA) formed or restored another network meanwhile, or
//! another radio gets a new session, whose ownership report keeps another
//! network's records closed. A
//! late SRSP (the bridge's buffers, a stalled connection) cannot answer a
//! later request: after a timeout the host pings first
//! ([`ZnpHost::call_with`](crate::host::ZnpHost::call_with)).
//!
//! # Backup and restore
//!
//! The export reads the NV (NIB, active key, NWK frame counter of the
//! network's security material, TCLK seed, address manager, hashed TCLK
//! table and the unhashed APS link keys); the restore writes it as
//! zigpy-znp's `write_network_info` does (`docs/znp-backend.md`).
//!
//! [`Coordinator`]: hub_coord::Coordinator
//! [`NetworkAdmin`]: hub_coord::NetworkAdmin
//! [`OwnershipModel::NcpNv`]: hub_coord::OwnershipModel::NcpNv
//! [`ZnpHost`]: crate::host::ZnpHost
//! [`RequestId`]: hub_coord::RequestId
//! [`EventQueue`]: hub_coord::EventQueue
//! [`EventQueue::try_push`]: hub_coord::EventQueue::try_push
//! [`SessionEvent::Incompatible`]: hub_coord::SessionEvent::Incompatible
//! [`SessionEvent::Up`]: hub_coord::SessionEvent::Up
//! [`SessionEvent::Down`]: hub_coord::SessionEvent::Down
//! [`NetworkOwnership::NoNetwork`]: hub_coord::NetworkOwnership::NoNetwork
//! [`CoordEvent::Ownership`]: hub_coord::CoordEvent::Ownership
//! [`NetworkIdentity`]: hub_coord::NetworkIdentity
//! [`NetChange::Up`]: hub_coord::NetChange::Up
//! [`CoordError::Unsupported`]: hub_coord::CoordError::Unsupported
//! [`Progress::Accepted`]: hub_coord::Progress::Accepted

mod admin;
mod backup;
mod convert;
#[cfg(test)]
mod tests;
mod worker;

use std::sync::atomic::AtomicU32;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::host::{HostConfig, HostCounters};

pub use admin::ZnpAdmin;
pub use backup::BlobEncoder;
pub use convert::{capabilities, energy_to_rssi, host_error, znp_error};
pub use worker::{COMMAND_CAP, ZnpCoordinator};

/// Whether a restore blob passes the restore's decoding and checks (the
/// fuzz targets, `fuzz/`; built with `--cfg fuzzing` only).
#[cfg(fuzzing)]
pub fn fuzz_restore_plan(blob: &[u8]) -> bool {
    backup::Plan::decode(blob).is_ok()
}

/// The oldest Koenkk Z-Stack 3.x.0 build this backend is verified with;
/// older 3.x.0 builds run with a warning.
pub const VERIFIED_BUILD: u32 = 20240710;
/// Builds before this one distribute the network key on a router's permit
/// join only while the coordinator permits joining too (zigpy-znp, Koenkk
/// Z-Stack-firmware efac5ee).
pub const ROUTER_PERMIT_BUILD: u32 = 20210708;
/// Builds from this one age children out and spare Xiaomi devices
/// (zigpy-znp `CHILD_AGING_MIN_BUILD_ID`).
pub const CHILD_AGING_BUILD: u32 = 20230507;

/// How long a session's start took, phase by phase (ms).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SessionTimes {
    /// Ping (and recovery), version, alignment.
    pub connect_ms: u32,
    /// Stack settings read and written.
    pub settings_ms: u32,
    /// The soft reset.
    pub reset_ms: u32,
    /// The network resumed.
    pub network_ms: u32,
    /// Endpoints, callbacks, network read, TX power.
    pub rest_ms: u32,
    /// From the start to the session's announcement.
    pub total_ms: u32,
}

impl std::fmt::Display for SessionTimes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} ms (connect {}, settings {}, reset {}, network {}, rest {})",
            self.total_ms,
            self.connect_ms,
            self.settings_ms,
            self.reset_ms,
            self.network_ms,
            self.rest_ms
        )
    }
}

/// The link as the worker last reported it ([`ZnpOptions::link`]).
#[derive(Debug, Clone, Default)]
pub struct LinkReport {
    /// Sessions announced.
    pub sessions: u32,
    /// Session starts that failed.
    pub failed_starts: u32,
    /// The session is up.
    pub up: bool,
    /// The last announced session's start.
    pub start: Option<SessionTimes>,
    /// The firmware of the last session.
    pub fw: String,
    /// MT host and UART counters (since the worker started).
    pub counters: HostCounters,
}

/// The [`ZnpOptions::traffic`] value of session `epoch`, closed; `| 1`
/// opens it.
pub use hub_coord::worker::traffic_closed;

/// Parameters of the ZNP backend.
#[derive(Debug, Clone)]
pub struct ZnpOptions {
    /// MT host parameters (timeouts, queue).
    pub host: HostConfig,
    /// UART bit rate, for [`NcpInfo::baud`](hub_coord::NcpInfo::baud).
    pub baud: u32,
    /// RTS/CTS on the UART.
    pub flow_control: bool,
    /// Unicasts waiting for `AF_DATA_CONFIRM` at most.
    pub max_in_flight: u16,
    /// Largest APS payload sent (unfragmented).
    pub max_asdu: u16,
    /// Radius of data requests (zigbee-herdsman: 30).
    pub radius: u8,
    /// Longest wait for one slice of UART input: bounds how late a
    /// submitted request is noticed.
    pub poll: Duration,
    /// How long a request on the NCP waits for its `AF_DATA_CONFIRM`
    /// (`deadline: None` of `Coordinator::submit`).
    pub confirm_timeout: Duration,
    /// How long resuming a network may take to report the coordinator
    /// started.
    pub network_up_timeout: Duration,
    /// How long a BDB formation may take (zigbee-herdsman waits 100 s):
    /// on a CC2652P stick it took 3.5 to 11 s on a quiet channel, 56 s and
    /// more on one Wi-Fi shares (HIL, `docs/znp-backend.md`).
    pub formation_timeout: Duration,
    /// First delay before a new session after a failed start.
    pub retry_min: Duration,
    /// Longest delay between session attempts.
    pub retry_max: Duration,
    /// Stack of the worker thread.
    pub worker_stack: usize,
    /// The TX power the operator set in an earlier run, applied in every
    /// session until it is changed.
    pub tx_power: Option<i8>,
    /// Accept Z-Stack 3.x.0 builds older than [`VERIFIED_BUILD`] (they
    /// run with a warning either way; `false` refuses them).
    pub accept_old_builds: bool,
    /// See `hub_ezsp::coord::EzspOptions::traffic`: `(epoch << 1) | open`,
    /// device traffic only for the session the application verified.
    pub traffic: Option<Arc<AtomicU32>>,
    /// See `hub_ezsp::coord::EzspOptions::traffic_hold`.
    pub traffic_hold: Duration,
    /// Where the worker reports the link ([`LinkReport`]).
    pub link: Option<Arc<Mutex<LinkReport>>>,
    /// The NCP health watchdog ([`hub_coord::watchdog`]; on by default):
    /// a Z-Stack that stops answering is reset through
    /// [`line`](Self::line), else the transport's reset line
    /// ([`Transport::reset_radio`]), else with `SYS_RESET_REQ`; a new
    /// session follows once it booted.
    ///
    /// [`Transport::reset_radio`]: crate::host::Transport::reset_radio
    pub watchdog: Option<hub_coord::watchdog::WatchdogConfig>,
    /// The board's reset line to the NCP, for the watchdog; its `busy`
    /// holds the watchdog while an NCP updater has the UART.
    pub line: Option<Arc<dyn hub_coord::watchdog::NcpLine>>,
    /// Where the watchdog keeps its backoff across hub restarts (the
    /// hub's records, `znp/watchdog`); `None`: every start begins a new
    /// one.
    pub watchdog_store: Option<Arc<dyn hub_coord::watchdog::WatchdogStore>>,
    /// A remote radio's link (`hub-link`): the watchdog holds while it is
    /// down, and after each new connection the session checks that the
    /// NCP did not restart meanwhile (its `SYS_RESET_IND` went nowhere).
    pub remote: Option<Arc<dyn hub_coord::watchdog::RemoteLink>>,
    /// How long the check after a new connection may stay unanswered (or
    /// the link stay down) before the session starts again: admin jobs
    /// held for it end then.
    pub reconnect_check_limit: Duration,
}

impl Default for ZnpOptions {
    fn default() -> Self {
        Self {
            host: HostConfig::default(),
            baud: 115_200,
            flow_control: false,
            max_in_flight: 16,
            max_asdu: 82,
            radius: 30,
            poll: Duration::from_millis(10),
            confirm_timeout: Duration::from_secs(60),
            network_up_timeout: Duration::from_secs(60),
            formation_timeout: Duration::from_secs(120),
            retry_min: Duration::from_secs(1),
            retry_max: Duration::from_secs(30),
            worker_stack: 20 * 1024,
            tx_power: None,
            accept_old_builds: true,
            traffic: None,
            traffic_hold: Duration::ZERO,
            link: None,
            watchdog: Some(hub_coord::watchdog::WatchdogConfig::default()),
            line: None,
            watchdog_store: None,
            remote: None,
            reconnect_check_limit: Duration::from_secs(30),
        }
    }
}
