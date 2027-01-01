//! The ZiGate coordinator backend: `hub-coord`'s [`Coordinator`] and
//! [`NetworkAdmin`] over the host of this crate, for a ZiGate (NXP JN5169)
//! running the Hub NCP ABI image (`HUB_NCP=1`) of
//! faronov/zigate-jn5169-firmware. The radio keeps the network in its own
//! persistent memory ([`OwnershipModel::NcpNv`]), as Z-Stack and EmberZNet
//! do: the hub compares the network the radio reports with its ownership
//! tag. Choices and gaps: `docs/zigate-backend.md`.
//!
//! # Threading
//!
//! One worker thread (`zigate-worker`) owns the [`ZigateHost`] and so the
//! UART. [`ZigateCoordinator`]'s `submit` checks the session and the
//! request, queues it and returns its [`RequestId`]; it never waits.
//! Events go to the application's bounded [`EventQueue`]; while the
//! application is behind the worker stops taking the radio's events (the
//! host queues them). [`ZigateAdmin`] hands its jobs to the worker.
//!
//! # Session
//!
//! A session starts with `HUB_INFO` (`0x0D30`); a radio that does not
//! answer is reset (`0x0011`) once and asked again. A stock ZiGate image
//! answers it `UNHANDLED`: its version (`0x0010`) is logged and the
//! session is [`SessionEvent::Incompatible`]: the stock firmware answers
//! ZCL itself (default responses, the OTA server) and deduplicates raw
//! frames, which a hub that owns ZCL cannot work with. A hub ABI other
//! than 1.x, or one without passthrough, APS send, broadcast classes and
//! table pages, is incompatible too. Then `HUB_SET_MODE` turns ZCL and ZDO
//! passthrough on (volatile: every reset clears it), `HUB_NET_STATE`
//! reports the stored network (a network still starting is waited for),
//! and with a network up the key export (`0x0D20`…`0x0D22`) reads the
//! network key once for its key ID. [`CoordEvent::Ownership`],
//! [`SessionEvent::Up`] and, with a network up, [`NetChange::Up`] follow,
//! then the events that came meanwhile.
//!
//! A restart frame (`0x8006`, `0x8007`, or `0x8D3F` with another boot
//! nonce) or a UART failure ends the session: [`SessionEvent::Down`], every
//! request on the radio ends `Unknown(DeliveryUnknown)`, and a new session
//! starts at once, then with a growing delay.
//!
//! # Requests
//!
//! | Request | ZiGate |
//! |---|---|
//! | APS unicast, group, broadcast (`0xFFFF`/`0xFFFD`/`0xFFFC`), ZDO (source endpoint 0) | `HUB_APS_SEND` (`0x0D32`); the APS counter of its response correlates `0x8012`/`0x8702` (confirm) and `0x8011` (APS ACK) |
//! | group membership | `0x0D12` (the local APS group table) |
//! | permit join | `0x0049` (target `0xFFFC` or one router); the remaining time is the host's |
//! | device removal | `HUB_LINK_KEY` remove; the engine sends Mgmt_Leave_req itself |
//! | device inventory | `HUB_TABLE_PAGE` address map and MAC table, the neighbour pages |
//! | manufacturer code | `0x0D16` |
//! | Green Power | refused (the firmware's own GP proxy stays) |
//!
//! Terminals: an acknowledged unicast ends on `0x8011` (status 0
//! `Delivered`, else `NotDelivered`) or `0x8702`; anything else on `0x8012`
//! (`Sent`) or `0x8702`; a deadline ([`ZigateOptions::confirm_timeout`] by
//! default) ends it `Unknown(Timeout)`; a `0x8702` with `0xD4` (buffered for
//! a route discovery) is not a terminal. Requests waiting for a terminal are
//! limited to [`ZigateOptions::max_in_flight`] (ZPS takes 3 acknowledged
//! APSDE requests at once). A request ZPS refuses for want of a resource
//! (`0x9999` extended status `0x80`-`0x8B`) or `NO_BUFFER` is sent again,
//! before any other, until its timeout. Every request except APS data is a
//! barrier.
//!
//! [`Coordinator`]: hub_coord::Coordinator
//! [`NetworkAdmin`]: hub_coord::NetworkAdmin
//! [`OwnershipModel::NcpNv`]: hub_coord::OwnershipModel::NcpNv
//! [`ZigateHost`]: crate::host::ZigateHost
//! [`RequestId`]: hub_coord::RequestId
//! [`EventQueue`]: hub_coord::EventQueue
//! [`SessionEvent::Incompatible`]: hub_coord::SessionEvent::Incompatible
//! [`SessionEvent::Up`]: hub_coord::SessionEvent::Up
//! [`SessionEvent::Down`]: hub_coord::SessionEvent::Down
//! [`CoordEvent::Ownership`]: hub_coord::CoordEvent::Ownership
//! [`NetChange::Up`]: hub_coord::NetChange::Up

mod admin;
mod convert;
mod jobs;
#[cfg(test)]
mod tests;
mod worker;

use std::sync::atomic::AtomicU32;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::host::{HostConfig, HostCounters};

pub use admin::ZigateAdmin;
pub use convert::{capabilities, energy_to_rssi, host_error, hub_error, zps_error};
pub use worker::{COMMAND_CAP, ZigateCoordinator};

/// The [`ZigateOptions::traffic`] value of session `epoch`, closed; `| 1`
/// opens it.
pub use hub_coord::worker::traffic_closed;

/// The link as the worker last reported it ([`ZigateOptions::link`]).
#[derive(Debug, Clone, Default)]
pub struct LinkReport {
    /// Sessions announced.
    pub sessions: u32,
    /// Session starts that failed.
    pub failed_starts: u32,
    /// The session is up.
    pub up: bool,
    /// The firmware of the last session.
    pub fw: String,
    /// Why the radio is incompatible (a stock image), when it is.
    pub incompatible: Option<String>,
    /// Host and UART counters (since the worker started).
    pub counters: HostCounters,
}

/// Parameters of the ZiGate backend.
#[derive(Debug, Clone)]
pub struct ZigateOptions {
    /// Host parameters (timeouts, event queue).
    pub host: HostConfig,
    /// UART bit rate, for [`NcpInfo::baud`](hub_coord::NcpInfo::baud)
    /// (the radio's own when 0).
    pub baud: u32,
    /// RTS/CTS on the UART.
    pub flow_control: bool,
    /// Requests waiting for their terminal at most (ZPS: 3 acknowledged
    /// APSDE requests).
    pub max_in_flight: u16,
    /// Radius of data requests (0: the stack's default).
    pub radius: u8,
    /// Longest wait for one slice of UART input.
    pub poll: Duration,
    /// How long a request on the radio waits for its terminal
    /// (`deadline: None` of `Coordinator::submit`; the ABI's 60 s).
    pub confirm_timeout: Duration,
    /// How long a stored network may take to come up at a session start.
    pub network_up_timeout: Duration,
    /// How long forming may take.
    pub formation_timeout: Duration,
    /// First delay before a new session after a failed start.
    pub retry_min: Duration,
    /// Longest delay between session attempts.
    pub retry_max: Duration,
    /// Stack of the worker thread.
    pub worker_stack: usize,
    /// See `hub_ezsp::coord::EzspOptions::traffic`: `(epoch << 1) | open`,
    /// device traffic only for the session the application verified.
    pub traffic: Option<Arc<AtomicU32>>,
    /// See `hub_ezsp::coord::EzspOptions::traffic_hold`.
    pub traffic_hold: Duration,
    /// Where the worker reports the link ([`LinkReport`]).
    pub link: Option<Arc<Mutex<LinkReport>>>,
    /// The NCP health watchdog ([`hub_coord::watchdog`]; on by default): a
    /// radio that stops answering is reset with `0x0011`, and a new session
    /// follows.
    pub watchdog: Option<hub_coord::watchdog::WatchdogConfig>,
    /// Where the watchdog keeps its backoff across hub restarts.
    pub watchdog_store: Option<Arc<dyn hub_coord::watchdog::WatchdogStore>>,
    /// A remote radio's link (`hub-link`), or a serial port opened again
    /// after it was lost: the watchdog holds while it is down, and after
    /// each new connection the session checks the radio's boot nonce (a
    /// restart meanwhile went nowhere).
    pub remote: Option<Arc<dyn hub_coord::watchdog::RemoteLink>>,
    /// Maximum time to hold requests across unverified reconnects.
    pub reconnect_check_limit: Duration,
}

impl Default for ZigateOptions {
    fn default() -> Self {
        Self {
            host: HostConfig::default(),
            baud: 115_200,
            flow_control: false,
            max_in_flight: 3,
            radius: 0,
            poll: Duration::from_millis(10),
            confirm_timeout: Duration::from_secs(60),
            network_up_timeout: Duration::from_secs(30),
            formation_timeout: Duration::from_secs(60),
            retry_min: Duration::from_secs(1),
            retry_max: Duration::from_secs(30),
            worker_stack: 64 * 1024,
            traffic: None,
            traffic_hold: Duration::ZERO,
            link: None,
            watchdog: Some(hub_coord::watchdog::WatchdogConfig::default()),
            watchdog_store: None,
            remote: None,
            reconnect_check_limit: Duration::from_secs(30),
        }
    }
}
