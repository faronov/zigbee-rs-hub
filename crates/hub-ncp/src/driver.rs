//! The link driver: one thread that owns the ZRHP [`Link`], the transmit
//! half of the transport and every outstanding request.
//!
//! ```text
//!  port's bell ── ring ────────┐            ┌── PortRx::read (zero timeout)
//!  Client::call ── Call ───────┤ inbox ──> driver thread ──> Link ──> PortTx
//!  Client::respond, resume_done┘            │
//!                                           └──> DriverEvent (sessions, NCP events,
//!                                                NCP requests) to the lifecycle
//! ```
//!
//! A port that rings a bell when bytes arrive ([`PortRx::set_bell`]: the
//! gateways' UART from its event task, the in-memory pipe) is read by the
//! driver thread itself; another one (a remote radio's TCP link, the S3's
//! UART, a desktop serial port) gets a `zrhp-rx` reader thread that blocks
//! in its reads and queues the bytes (`Input::Rx`).
//!
//! Session handling (spec 5.5, 5.11, 6.5, 12.1):
//!
//! - after every `ESTABLISHED` the driver waits for `EVT_NCP_READY`, sends
//!   `SYS_NEGOTIATE` and `SYS_GET_INFO` itself, then reports
//!   [`DriverEvent::SessionUp`];
//! - requests are **gated**: until the lifecycle calls
//!   [`Client::resume_done`] only requests marked
//!   [`CallOpts::during_resume`] go out; everything else waits (bounded by
//!   the resume budget), which hides NCP reboots from callers;
//! - when a session drops, requests already transmitted are "in doubt":
//!   if the new session has the same NCP cookie (`PEER_RESYNC`) they are
//!   re-sent with the same TID and the `RETRY` flag (the NCP's retry cache
//!   answers them without executing twice); if the NCP restarted they fail
//!   with [`Error::LinkReset`] (delivery unknown);
//! - while no session comes up, the driver cycles through
//!   [`DriverConfig::lines`] (921 600 with RTS/CTS, then the 460 800
//!   fallback), with [`DriverConfig::boost`] tried second; a line that had
//!   a session and went silent starts the cycle over at the first line
//!   (the NCP restarted at its default); the link paces itself by the
//!   line's rate when the transport has one ([`PortTx::line_rate`], spec
//!   5.6);
//! - with [`DriverConfig::boost`] set, a session coming up on another line
//!   with RTS/CTS on the NCP's side is switched to it with `SYS_SET_UART`
//!   (spec 7.1) before it is published: the host follows `apply_delay_ms`
//!   after the answer and reopens the link at the new rate; without a
//!   session there within [`BOOST_CONFIRM`] it goes back (the NCP reverts
//!   by itself 3 s after its switch) and does not try that NCP instance
//!   again;
//! - host capabilities the NCP must advertise first
//!   ([`host_caps_for`]: `CHILD_POLL_EVENTS`, `ROUTE_RECORD_EVENTS`) are
//!   set by a second
//!   `SYS_NEGOTIATE` in the same session once its answer shows them.

use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use hub_coord::Heard;
use log::{debug, info, trace, warn};
use zigbee_zrhp::codec::{Bytes8, Reader, Wire};
use zigbee_zrhp::frame::{ResetReason, TX_BUFFER_LEN};
use zigbee_zrhp::link::{
    Arena, Link, LinkConfig, LinkCounters, LinkEvent, LinkState, PeerChange, SessionInfo, TxFailure,
};
use zigbee_zrhp::msg::system::{
    EvtNcpReady, SysGetInfoRsp, SysNegotiateReq, SysNegotiateRsp, SysSetUart, caps, host_caps,
};
use zigbee_zrhp::msg::{self, Batch, BatchWriter, Kind, MessageDef, TidAllocator, ids};
use zigbee_zrhp::queue::TxSource;
use zigbee_zrhp::types::{Endpoint, Status};

use crate::transport::{Bell, Line, PortRx, PortTx};

/// `SYS_SET_UART.apply_delay_ms` of a boost: the answer and its
/// acknowledgement cross the line at the old rate first.
pub const BOOST_APPLY_DELAY_MS: u16 = 50;
/// No session this long after the host switched: back to the old line
/// (spec 7.1: a host without `RESET_ACK` within 2 s reverts).
pub const BOOST_CONFIRM: Duration = Duration::from_secs(2);
/// Failed boosts after which the driver stops trying (until restarted or
/// [`Client::set_boost`]).
pub const BOOST_MAX_FAILURES: u32 = 3;

/// Embedded-host link: 8 TX and 8 RX slots (spec 3.3/3.4). The payloads
/// share byte arenas instead of a 640-byte region per slot: 2 560 B for
/// the hub's requests kept until acknowledged (four full frames; most are
/// a few dozen bytes), 1 280 B for frames from the NCP that arrive ahead
/// of a lost one (frames in order are lent straight from the COBS buffer).
/// 5 472 B on 32-bit instead of 11 872 B with a region per slot.
#[cfg(not(feature = "minimal-link"))]
pub type HostLink = Link<8, 8, Arena<2560>, Arena<1280>>;
/// The minimal host's link (feature `minimal-link`, the images without
/// PSRAM): 4 TX and 4 RX slots, the least spec 3.3 allows any host, with
/// 1 280 B (two full frames) and 640 B arenas: 3 360 B on 32-bit
/// (6 560 B with a region per slot).
#[cfg(feature = "minimal-link")]
pub type HostLink = Link<4, 4, Arena<1280>, Arena<640>>;

/// The link parameters of [`HostLink`] ([`DriverConfig::link`] by
/// default): the embedded host's (spec 3.3), with the receive window its
/// slots hold (8, or 4 with `minimal-link`).
pub const HOST_LINK: LinkConfig = {
    let mut c = LinkConfig::embedded_host();
    if cfg!(feature = "minimal-link") {
        c.rx_window = 4;
    }
    c
};

/// LOG endpoint credit (frames) the hub grants the NCP once a session is
/// up ([`DriverConfig::log_credits`]). The embedded profile grants none at
/// the handshake (spec 3.3), and an NCP keeps its log, boot records
/// included, until a host grants some; then they arrive and go into the
/// hub's log (`lifecycle`, NCP log). Returned as each record is taken
/// (`auto_credit`).
pub const LOG_CREDITS: u8 = 2;

/// Compile-time image of a fresh [`HOST_LINK`] link (cookie 1; the driver
/// gives it its real cookie with `reopen`).
static TEMPLATE: HostLink = HostLink::new(HOST_LINK, 1);

/// A heap-allocated link. `Link::new` builds the link by value (5.5 KB,
/// 3.4 KB with `minimal-link`; it needs far more stack in unoptimised
/// builds), so the default profile is copied from a static straight into
/// the allocation instead. Any other profile is built out of line
/// ([`built_link`]) so that no caller reserves its frame.
pub fn boxed_link(cfg: LinkConfig, cookie: u32) -> Box<HostLink> {
    if cfg != HOST_LINK {
        return built_link(cfg, cookie);
    }
    let mut slot = Box::<HostLink>::new_uninit();
    // SAFETY: `Link` is plain data (no heap, no `Drop`: the crate is
    // `no_std` without `alloc`), so a bitwise copy of the never-used
    // template is a valid fresh value, and the copy initialises the slot.
    unsafe {
        core::ptr::copy_nonoverlapping(&TEMPLATE, slot.as_mut_ptr(), 1);
        slot.assume_init()
    }
}

/// A link of another profile than the embedded host's (desktop tools, a
/// remote radio's longer timeouts: `hub-link`): `Link::new`, kept out of
/// the callers. Optimised, the link is built in its allocation: a frame of
/// 1 344 B on the ESP32 (1 088 B with `minimal-link`; 16 608 B when the
/// link held a 640-byte region per slot). The images without a remote
/// radio never build one (`tools/check-gateway-stacks.sh` leaves it out
/// of their `zrhp-link`).
#[cold]
#[inline(never)]
fn built_link(cfg: LinkConfig, cookie: u32) -> Box<HostLink> {
    Box::new(HostLink::new(cfg, cookie))
}

/// Stack of the driver thread ([`DriverConfig::stack_size`]), as the S3
/// hub has always run it. Measured on the classic ESP32 (`-Z
/// emit-stack-sizes`, zrh-donglem): the thread's entry 720 B, `run`
/// 1 328 B, `drain_link` 848 B (the link's handling inlined), besides the
/// channel and logging frames; before [`built_link`] was out of line the
/// entry alone took 16 240 B. Callers keep this size (the NCP probe
/// overflowed a 16 KiB stack).
pub const DRIVER_STACK: usize = 32 * 1024;

/// The least stack of a driver thread whose link is of another profile
/// than [`HOST_LINK`] (a remote radio's, [`built_link`]). With the link's
/// payload arenas its frame is 1 344 B on the ESP32 and the thread's
/// deepest path does not pass through it (5 072 B, through a request's
/// failure: `tools/check-gateway-stacks.sh` on zrh-slzb06 with
/// `remote-radio`), so it is the no-PSRAM images' driver stack, 1 KiB kept
/// besides (20 KiB before the arenas: a 16.6 KB frame).
/// `tools/zrhp-stacks.sh` checks an image with a remote radio at the
/// larger of this and its `zrhp_driver_stack`.
pub const BUILT_LINK_STACK: usize = 7 * 1024;

/// Stack of the `zrhp-rx` reader thread: its deepest path 1.6 KB on the
/// ESP32 (a channel send), the port's read 0.8 KB, 1 KiB for the interrupt
/// frame and the canary (`tools/zrhp-stacks.sh`; high water measured on
/// the lite proxy: 1.8 KB of 4 KiB).
pub const READER_STACK: usize = 3 * 1024;

/// Driver settings.
#[derive(Debug, Clone)]
pub struct DriverConfig {
    /// Link parameters (default: [`HOST_LINK`]).
    pub link: LinkConfig,
    /// Host name sent in `SYS_NEGOTIATE`.
    pub host_name: String,
    /// `host_caps` of `SYS_NEGOTIATE` (spec 8.8); the opt-in bits are only
    /// sent to an NCP that advertises them ([`host_caps_for`]).
    pub host_caps: u64,
    /// Host line settings tried in order while no session comes up.
    pub lines: Vec<Line>,
    /// Switched to with `SYS_SET_UART` once a session is up elsewhere and
    /// the NCP reports RTS/CTS on (the ZBBridge-PR2's 2 Mbaud); also tried
    /// second while hunting (an NCP still on it after the host restarted).
    pub boost: Option<Line>,
    /// Time on one line without a session before trying the next.
    pub hunt_after: Duration,
    /// Wait this long for `EVT_NCP_READY` after `ESTABLISHED`, then
    /// negotiate anyway.
    pub ready_timeout: Duration,
    /// Requests waiting for a session/resume fail after this long.
    pub resume_budget: Duration,
    /// Open the request gate right after negotiation (no lifecycle).
    pub auto_ready: bool,
    /// Driver thread stack (the link itself is on the heap).
    pub stack_size: usize,
    /// LOG endpoint credit granted in every session (default
    /// [`LOG_CREDITS`]; 0: the NCP keeps its log, as for a probe that
    /// must leave the boot records to the hub).
    pub log_credits: u8,
}

impl Default for DriverConfig {
    fn default() -> Self {
        Self {
            link: HOST_LINK,
            host_name: "zigbee-rs-hub".into(),
            host_caps: host_caps::FC_CHECKPOINTS
                | host_caps::RETRY_CACHE
                | host_caps::CHILD_POLL_EVENTS
                | HOST_ROUTE_RECORD_EVENTS,
            lines: vec![Line::BR_DEFAULT, Line::BR_FALLBACK],
            boost: None,
            hunt_after: Duration::from_secs(4),
            ready_timeout: Duration::from_secs(2),
            resume_budget: Duration::from_secs(20),
            auto_ready: false,
            stack_size: DRIVER_STACK,
            log_credits: LOG_CREDITS,
        }
    }
}

/// Request failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The NCP answered with a non-success status.
    Status(Status),
    /// The session reset before the response arrived and the NCP restarted:
    /// the outcome is unknown (spec 6.5).
    LinkReset,
    /// The carrying frame was REJECTed (raw reason).
    Rejected(u8),
    /// No response (or confirmation) in time.
    Timeout,
    /// The payload could not be encoded or the response not decoded.
    Codec,
    /// The driver stopped.
    Closed,
    /// The call was bound to a session ([`CallOpts::session`]) that is not
    /// the current one: nothing was sent.
    SessionChanged,
    /// The call was bound to a network revision ([`CallOpts::network`])
    /// that is not the current one when it was to go out: nothing was sent.
    NetworkChanged,
    /// Anything else.
    Other(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            // The code in full whatever the build's derived Debug (zrh-gw03's
            // `-Zfmt-debug=shallow` prints a variant's name alone).
            Self::Status(Status::Other(b)) => write!(f, "NCP status Other({b})"),
            Self::Status(s) => write!(f, "NCP status {s:?}"),
            Self::LinkReset => f.write_str("link reset, outcome unknown"),
            Self::Rejected(r) => write!(f, "frame rejected (reason {r})"),
            Self::Timeout => f.write_str("timeout"),
            Self::Codec => f.write_str("encode/decode error"),
            Self::Closed => f.write_str("driver stopped"),
            Self::SessionChanged => f.write_str("the NCP session changed since the request was checked: nothing was sent"),
            Self::NetworkChanged => f.write_str("the NCP's network changed since the request was checked: nothing was sent"),
            Self::Other(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for Error {}

/// An owned message (response, event or NCP request).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// Kind.
    pub kind: Kind,
    /// Message ID.
    pub msg_id: u16,
    /// TID (event: event sequence).
    pub tid: u16,
    /// Payload (responses: starting with the status byte).
    pub payload: Vec<u8>,
}

impl Message {
    /// Decode a request or event body.
    pub fn decode<'a, T: Wire<'a>>(&'a self) -> Result<T, Error> {
        T::read(&mut Reader::new(&self.payload)).map_err(|_| Error::Codec)
    }

    /// Response status.
    pub fn status(&self) -> Status {
        Status::from_u8(self.payload.first().copied().unwrap_or(0xFF))
    }

    /// Decode the fields after a response's status.
    pub fn body<'a, T: Wire<'a>>(&'a self) -> Result<T, Error> {
        T::read(&mut Reader::new(self.payload.get(1..).unwrap_or(&[]))).map_err(|_| Error::Codec)
    }
}

/// Response, plus the event that completed a two-phase command.
#[derive(Debug, Clone)]
pub struct Outcome {
    /// The response.
    pub reply: Message,
    /// The completion event ([`CallOpts::confirm`]).
    pub confirm: Option<Message>,
    /// The session generation it was answered in ([`Client::generation`]).
    pub session: u32,
}

/// Completion event of a two-phase command (spec 6.2): `event_id`
/// carrying the request TID as a little-endian `u16` at `tid_offset`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Confirm {
    /// Event ID.
    pub event_id: u16,
    /// Offset of `req_tid` in the event payload.
    pub tid_offset: usize,
    /// Time allowed after the response.
    pub timeout: Duration,
}

impl Confirm {
    /// `EVT_APS_DATA_CONFIRM` (`req_tid` first).
    pub const fn aps(timeout: Duration) -> Self {
        Self {
            event_id: ids::EVT_APS_DATA_CONFIRM,
            tid_offset: 0,
            timeout,
        }
    }
    /// `EVT_NETWORK_STATE` (`req_tid` at offset 3).
    pub const fn network_state(timeout: Duration) -> Self {
        Self {
            event_id: ids::EVT_NETWORK_STATE,
            tid_offset: 3,
            timeout,
        }
    }
}

/// Per-call options.
#[derive(Debug, Clone, Copy)]
pub struct CallOpts {
    /// Response timeout after transmission.
    pub timeout: Duration,
    /// Allowed while the lifecycle resumes the NCP (lifecycle only).
    pub during_resume: bool,
    /// Wait for a completion event after a `SUCCESS` response.
    pub confirm: Option<Confirm>,
    /// Send only in this session generation ([`Client::generation`]);
    /// another one fails the call with [`Error::SessionChanged`] before it
    /// is sent.
    pub session: Option<u32>,
    /// Once sent, not lost with its session when the next one is with the
    /// same NCP instance: it is sent again there (`RETRY`), whatever
    /// [`Self::session`] and [`Self::network`] say. For a command of a
    /// transaction the NCP holds in RAM and runs once, which can stop it
    /// longer than the link waits.
    pub resync: bool,
    /// Send only while the network revision is this one
    /// ([`Client::network_revision`]), compared when the driver takes the
    /// call for the wire: another one fails it with
    /// [`Error::NetworkChanged`], nothing sent.
    pub network: Option<u32>,
}

impl Default for CallOpts {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(10),
            during_resume: false,
            confirm: None,
            session: None,
            resync: false,
            network: None,
        }
    }
}

impl CallOpts {
    /// Default options with another timeout.
    pub fn timeout(timeout: Duration) -> Self {
        Self {
            timeout,
            ..Self::default()
        }
    }
}

/// `SYS_NEGOTIATE` result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Negotiated {
    /// Major version.
    pub major: u8,
    /// Minor version.
    pub minor: u8,
    /// NCP capability bits ([`msg::system::caps`]).
    pub ncp_caps: u64,
    /// Capacities `(id, value)` ([`msg::system::capacity`]).
    pub capacities: Vec<(u8, u32)>,
    /// NCP firmware version string.
    pub fw: String,
    /// Build ID.
    pub build_id: [u8; 8],
    /// Chip ID (1 = ESP32-H2).
    pub chip: u8,
    /// `host_caps` this session negotiated ([`host_caps_for`]).
    pub host_caps: u64,
    /// `NWK_SET_TX_POWER` range `(min, max)` in dBm (capacities 20 and 21);
    /// `None` when the NCP reports none (before zigbee-rs NCP 0.1.4).
    pub tx_power_range: Option<(i8, i8)>,
}

/// `host_caps` bit5 `ROUTE_RECORD_EVENTS` (zigbee-rs spec 8.8): the host
/// consumes `EVT_ROUTE_RECORD`, which a zigbee-rs NCP with capability bit
/// 26 ([`NCP_ROUTE_RECORD_EVENTS`]) then sends for the Route Records it
/// accepts as a concentrator (`coord::convert` turns them into
/// `CoordEvent::RouteRecord` for the passive map). The pinned
/// `zigbee-zrhp` predates both bits: switch to `host_caps::` /
/// `caps::ROUTE_RECORD_EVENTS` with its next revision.
pub const HOST_ROUTE_RECORD_EVENTS: u64 = 1 << 5;
/// Capability bit 26 `ROUTE_RECORD_EVENTS` (zigbee-rs spec 7.2). It says
/// that the image *can* report Route Records: they flow only while its
/// concentrator runs ([`CONFIG_CONCENTRATOR`] mode ≠ 0).
pub const NCP_ROUTE_RECORD_EVENTS: u64 = 1 << 26;
/// Config `0x000D` `concentrator` (zigbee-rs spec 7.1): `u8 mode (0 off,
/// 1 low-RAM, 2 high-RAM), u16 min_s, u16 max_s, u8 radius`. Read with
/// every session of an NCP that can report Route Records
/// ([`NcpSession::concentrator_mode`]); the hub never changes it (no
/// `NWK_CONCENTRATOR`), so the image's default holds: on for the
/// full-capacity images, off on the `compact` tier.
pub const CONFIG_CONCENTRATOR: u16 = 0x000D;

/// `(host_caps bit, ncp_caps bit)`: host capabilities sent only to an NCP
/// that advertises the matching capability.
const OPT_IN: [(u64, u64); 2] = [
    (host_caps::CHILD_POLL_EVENTS, caps::CHILD_POLL_EVENTS),
    (HOST_ROUTE_RECORD_EVENTS, NCP_ROUTE_RECORD_EVENTS),
];

/// The `host_caps` to negotiate with an NCP of `ncp_caps`: `wanted`
/// without the opt-in bits it does not advertise (`EVT_CHILD_POLL` only
/// from an NCP with capability bit 25, `EVT_ROUTE_RECORD` only from one
/// with bit 26; spec 7.2).
pub fn host_caps_for(wanted: u64, ncp_caps: u64) -> u64 {
    OPT_IN.iter().fold(
        wanted,
        |c, &(host, ncp)| if ncp_caps & ncp == 0 { c & !host } else { c },
    )
}

impl Negotiated {
    /// Whether every bit of `caps` is set.
    pub fn has(&self, caps: u64) -> bool {
        self.ncp_caps & caps == caps
    }
    /// One capacity.
    pub fn capacity(&self, id: u8) -> Option<u32> {
        self.capacities
            .iter()
            .find(|(i, _)| *i == id)
            .map(|(_, v)| *v)
    }
}

/// `SYS_GET_INFO` result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NcpInfo {
    /// Factory IEEE.
    pub ieee_factory: [u8; 8],
    /// Active IEEE.
    pub ieee_active: [u8; 8],
    /// 0 factory, 1 override.
    pub ieee_source: u8,
    /// Chip revision.
    pub chip_rev: u16,
    /// NCP flash size in bytes (decision N4).
    pub flash_size: u32,
    /// 1 USJ, 2 UART.
    pub transport: u8,
    /// UART rate (0 for USJ).
    pub uart_baud: u32,
    /// 0 none, 1 RTS/CTS.
    pub uart_flow: u8,
    /// Board name.
    pub board: String,
    /// Product name.
    pub product: String,
}

/// One established, negotiated session.
#[derive(Debug, Clone)]
pub struct NcpSession {
    /// Link parameters (epoch, cookies, windows).
    pub link: SessionInfo,
    /// `EVT_NCP_READY` (absent if the NCP never sent it).
    pub ready: Option<EvtNcpReady>,
    /// Negotiation result.
    pub negotiated: Negotiated,
    /// `SYS_GET_INFO` (absent if it failed).
    pub info: Option<NcpInfo>,
    /// Host line in use.
    pub line: Line,
    /// Same NCP cookie as the previous session (`PEER_RESYNC`).
    pub resync: bool,
    /// Mode of the NCP's many-to-one concentrator ([`CONFIG_CONCENTRATOR`]:
    /// 0 off, 1 low-RAM, 2 high-RAM), read when the session negotiated
    /// Route Record events; `None` otherwise or when the NCP did not answer.
    pub concentrator_mode: Option<u8>,
}

impl NcpSession {
    /// Route Records reach the hub in this session: the NCP can report
    /// them, the hub opted in, and the NCP's concentrator runs.
    pub fn route_records(&self) -> bool {
        let n = &self.negotiated;
        n.has(NCP_ROUTE_RECORD_EVENTS)
            && n.host_caps & HOST_ROUTE_RECORD_EVENTS != 0
            && self.concentrator_mode.is_some_and(|mode| mode != 0)
    }
}

/// Public session state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    /// No link session.
    Down,
    /// Link up, negotiating.
    Negotiating,
    /// Negotiated; the lifecycle resumes the NCP.
    Resuming,
    /// Requests flow.
    Ready,
    /// No common protocol version (or negotiation refused).
    Incompatible,
    /// Driver stopped.
    Stopped,
}

/// What the driver reports.
#[derive(Debug, Clone)]
pub enum DriverEvent {
    /// The link established a session (before negotiation).
    LinkUp(SessionInfo),
    /// The peer reset the link (`PEER_RESTARTED` / `PEER_RESYNC`).
    PeerReset {
        /// Peer cookie.
        cookie: u32,
        /// Relation to the previous cookie.
        change: PeerChange,
    },
    /// No valid frame for `link_timeout_ms`, or ARQ gave up.
    LinkLost {
        /// `true` for `LINK_FAILED` (retries exhausted).
        failed: bool,
    },
    /// Negotiated session; run the resume, then [`Client::resume_done`].
    SessionUp(Arc<NcpSession>),
    /// Negotiation failed.
    Incompatible(String),
    /// An NCP event.
    Event(Message),
    /// A Green Power frame (`EVT_GP_FRAME`), and when it came in which
    /// session: a press is not acted on later. Boxed: the channel's blocks
    /// hold 31 events each.
    GpFrame(Box<(Message, Heard)>),
    /// An NCP → host request (`TBL_LOOKUP`, `TBL_WRITEBACK`); answer it with
    /// [`Client::respond`].
    Request(Message),
    /// About once a second ([`TICK`]), session or not: the lifecycle's
    /// periodic work (the NCP health watchdog).
    Tick,
    /// Not from the driver: [`Client::wake`] (work for the coordinator's
    /// pump, which runs on the events' reader, the lifecycle's thread).
    Wake,
    /// The driver stopped.
    Stopped,
}

/// The period of [`DriverEvent::Tick`].
pub const TICK: Duration = Duration::from_secs(1);

enum Input {
    Rx(Vec<u8>),
    RxError(String),
    /// Boxed: the channel's blocks hold 31 inputs each, sized by the
    /// largest (a call is ~90 B on the ESP32, the others ~20 B).
    Call(Box<Call>),
    Respond {
        msg_id: u16,
        tid: u16,
        payload: Vec<u8>,
    },
    ResumeDone,
    SetLine(Line),
    SetBoost(Option<Line>),
    Reopen,
    Shutdown,
}

/// Where a call's result goes, and whom to wake once it is there.
struct Reply {
    tx: SyncSender<Result<Outcome, Error>>,
    bell: Option<Bell>,
}

impl Reply {
    // Out of line: the stack check adds the bell (a trait object) as its
    // call (`tools/zrhp-stacks.sh`).
    #[inline(never)]
    fn send(self, r: Result<Outcome, Error>) {
        let _ = self.tx.send(r);
        if let Some(ring) = self.bell {
            ring();
        }
    }
}

struct Call {
    msg_id: u16,
    payload: Vec<u8>,
    opts: CallOpts,
    reply: Reply,
    tid: SyncSender<u16>,
    accepted: Arc<AtomicBool>,
}

/// Inputs the driver keeps room for once drained.
const INBOX_KEEP: usize = 8;

/// The driver's inputs, in order, and the port's bell: a queue under a
/// mutex rather than a channel, so the bell (rung from the port's event
/// task) wakes the same wait ([`PortRx::set_bell`]). Closed, as a
/// channel's receiver is dropped, when the driver stops.
#[derive(Default)]
struct Inbox {
    q: Mutex<InboxState>,
    ready: Condvar,
}

#[derive(Default)]
struct InboxState {
    inputs: VecDeque<Input>,
    /// The port rang: bytes to read.
    port: bool,
    closed: bool,
}

/// What woke the driver.
enum Next {
    Input(Input),
    Port,
    Timeout,
}

impl Inbox {
    /// `Err` once the driver has stopped.
    fn send(&self, i: Input) -> Result<(), ()> {
        let mut q = self.q.lock().unwrap();
        if q.closed {
            return Err(());
        }
        q.inputs.push_back(i);
        self.ready.notify_one();
        Ok(())
    }

    /// The port has bytes ([`bell`]; out of line: `tools/zrhp-stacks.sh`
    /// adds it to the port's event task).
    #[inline(never)]
    fn ring(&self) {
        let mut q = self.q.lock().unwrap();
        if !q.port {
            q.port = true;
            self.ready.notify_one();
        }
    }

    /// The next input or ring, waiting up to `wait` (none: without).
    fn next(&self, wait: Option<Duration>) -> Next {
        let mut q = self.q.lock().unwrap();
        if let Some(wait) = wait {
            q = self.ready.wait_timeout_while(q, wait, |q| !q.port && q.inputs.is_empty()).unwrap().0;
        }
        if std::mem::take(&mut q.port) {
            return Next::Port;
        }
        let i = q.inputs.pop_front();
        if q.inputs.is_empty() && q.inputs.capacity() > INBOX_KEEP {
            q.inputs.shrink_to(INBOX_KEEP);
        }
        i.map_or(Next::Timeout, Next::Input)
    }

    /// The driver stopped: what is queued is dropped, later sends fail.
    fn close(&self) {
        let mut q = self.q.lock().unwrap();
        q.closed = true;
        q.inputs = VecDeque::new();
    }
}

/// The bell a port rings for `inbox`.
fn bell(inbox: Arc<Inbox>) -> Bell {
    Arc::new(move || inbox.ring())
}

struct Shared {
    session: Mutex<Option<Arc<NcpSession>>>,
    counters: Mutex<LinkCounters>,
    latency: Mutex<CallLatency>,
    state: Mutex<SessionState>,
    cv: Condvar,
    stop: AtomicBool,
    /// The reader thread has returned (it no longer reads the port).
    reader_done: AtomicBool,
    /// Responses received (any request's), and requests sent that got
    /// none in time: the NCP health watchdog's signals.
    responses: AtomicU32,
    timeouts: AtomicU32,
    /// The host's session generation: a new one with every link session
    /// (a resync and a reboot that keeps the NCP's cookie included); 0
    /// before the first. Destructive calls bind to it ([`CallOpts::session`]).
    generation: AtomicU32,
    /// The network revision: every `EVT_NETWORK_STATE` the driver received,
    /// counted as it receives it, and every change the host made itself
    /// ([`Client::raise_network_revision`]; [`CallOpts::network`]).
    net_rev: Arc<AtomicU32>,
    /// Requests the driver's table holds without allocating, after its
    /// last pass.
    #[cfg(test)]
    pending_room: std::sync::atomic::AtomicUsize,
    /// A `zrhp-rx` reader thread was started (the port has no bell).
    #[cfg(test)]
    reader: AtomicBool,
}

/// Handle to a running driver. Cheap to clone; every method is thread-safe.
#[derive(Clone)]
pub struct Client {
    input: Arc<Inbox>,
    shared: Arc<Shared>,
    /// The events channel, to wake its reader ([`Client::wake`]).
    events: mpsc::Sender<DriverEvent>,
}

/// An outstanding request started with [`Client::start`].
pub struct Ticket {
    /// TID allocated for the request.
    pub tid: u16,
    rx: Receiver<Result<Outcome, Error>>,
    accepted: Arc<AtomicBool>,
}

impl Ticket {
    /// The NCP answered `SUCCESS` and the completion event is awaited
    /// ([`CallOpts::confirm`]): an `APS_DATA_REQUEST` the NCP took.
    pub fn accepted(&self) -> bool {
        self.accepted.load(Ordering::Relaxed)
    }

    /// Block until the response (and confirmation, if requested).
    pub fn wait(self) -> Result<Outcome, Error> {
        self.rx.recv().unwrap_or(Err(Error::Closed))
    }

    /// The outcome if it is there already.
    pub fn try_wait(&self) -> Option<Result<Outcome, Error>> {
        match self.rx.try_recv() {
            Ok(r) => Some(r),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(Error::Closed)),
        }
    }
}

impl Client {
    /// Requests the driver's table holds without allocating, after its
    /// last pass.
    #[cfg(test)]
    pub(crate) fn pending_room(&self) -> usize {
        self.shared.pending_room.load(Ordering::SeqCst)
    }

    /// A `zrhp-rx` reader thread reads the port (it has no bell).
    #[cfg(test)]
    pub(crate) fn has_reader(&self) -> bool {
        self.shared.reader.load(Ordering::SeqCst)
    }

    /// Start a request; returns at once. `payload` is the encoded body.
    pub fn start(&self, msg_id: u16, payload: Vec<u8>, opts: CallOpts) -> Result<Ticket, Error> {
        self.start_with(msg_id, payload, opts, None)
    }

    /// [`start`](Self::start), ringing `bell` once the outcome is there
    /// (on the driver's thread): a loop that polls its tickets
    /// ([`Ticket::try_wait`]) sleeps until then instead of polling.
    pub fn start_rung(&self, msg_id: u16, payload: Vec<u8>, opts: CallOpts, bell: Bell) -> Result<Ticket, Error> {
        self.start_with(msg_id, payload, opts, Some(bell))
    }

    fn start_with(&self, msg_id: u16, payload: Vec<u8>, opts: CallOpts, bell: Option<Bell>) -> Result<Ticket, Error> {
        let (tx, rx) = mpsc::sync_channel(1);
        let (tid_tx, tid_rx) = mpsc::sync_channel(1);
        let accepted = Arc::new(AtomicBool::new(false));
        self.input
            .send(Input::Call(Box::new(Call {
                msg_id,
                payload,
                opts,
                reply: Reply { tx, bell },
                tid: tid_tx,
                accepted: accepted.clone(),
            })))
            .map_err(|_| Error::Closed)?;
        let tid = tid_rx.recv().map_err(|_| Error::Closed)?;
        Ok(Ticket { tid, rx, accepted })
    }

    /// Request with a raw payload; non-success statuses are errors.
    pub fn call_raw(&self, msg_id: u16, payload: &[u8], opts: CallOpts) -> Result<Outcome, Error> {
        let outcome = self.start(msg_id, payload.to_vec(), opts)?.wait()?;
        match outcome.reply.status() {
            Status::Success => Ok(outcome),
            status => Err(Error::Status(status)),
        }
    }

    /// Typed request; returns the response message (status `SUCCESS`).
    pub fn call<'a, T: Wire<'a> + MessageDef>(
        &self,
        body: &T,
        opts: CallOpts,
    ) -> Result<Message, Error> {
        let payload = encode_body(body)?;
        Ok(self.call_raw(T::ID, &payload, opts)?.reply)
    }

    /// Request without a payload.
    pub fn call_empty(&self, msg_id: u16, opts: CallOpts) -> Result<Message, Error> {
        Ok(self.call_raw(msg_id, &[], opts)?.reply)
    }

    /// Answer an NCP → host request. `payload` starts with the status.
    pub fn respond(&self, msg_id: u16, tid: u16, payload: Vec<u8>) {
        let _ = self.input.send(Input::Respond {
            msg_id,
            tid,
            payload,
        });
    }

    /// Wakes the reader of the driver's events ([`DriverEvent::Wake`]).
    pub fn wake(&self) {
        let _ = self.events.send(DriverEvent::Wake);
    }

    /// The lifecycle finished resuming: open the request gate.
    pub fn resume_done(&self) {
        let _ = self.input.send(Input::ResumeDone);
    }

    /// Switch the host side of the line.
    pub fn set_line(&self, line: Line) {
        let _ = self.input.send(Input::SetLine(line));
    }

    /// Change [`DriverConfig::boost`] (`None`: stay on the line the session
    /// came up on) and set the line up again now: the next session moves
    /// to it with `SYS_SET_UART` (a console's rate trial; earlier failures
    /// forgotten).
    pub fn set_boost(&self, line: Option<Line>) {
        let _ = self.input.send(Input::SetBoost(line));
    }

    /// Start a fresh handshake (same cookie).
    pub fn reopen(&self) {
        let _ = self.input.send(Input::Reopen);
    }

    /// Stop the driver and the reader thread.
    pub fn shutdown(&self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        let _ = self.input.send(Input::Shutdown);
    }

    /// [`shutdown`](Self::shutdown), then wait until neither thread uses
    /// the port any more: the driver stopped (no more writes) and the
    /// reader returned (no more reads; it checks between reads of at most
    /// 100 ms). Whether both ended within `timeout`; for a caller that
    /// hands the port to someone else next (a probe before the backend).
    pub fn shutdown_and_wait(&self, timeout: Duration) -> bool {
        self.shutdown();
        let deadline = Instant::now() + timeout;
        let stopped = self.wait_state(timeout, |s| s == SessionState::Stopped).is_some();
        while !self.shared.reader_done.load(Ordering::SeqCst) {
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(5));
        }
        stopped
    }

    /// The current session generation (0 before the first session): a
    /// new one with every link session, unlike the NCP's cookie, which a
    /// resync and a reboot that keeps it share.
    pub fn generation(&self) -> u32 {
        self.shared.generation.load(Ordering::SeqCst)
    }

    /// The network revision: raised by every `EVT_NETWORK_STATE` as the
    /// driver receives it ([`CallOpts::network`]).
    pub fn network_revision(&self) -> u32 {
        self.shared.net_rev.load(Ordering::SeqCst)
    }

    /// Raises the network revision: a change of the network the host made
    /// (a formation, a channel change, a restore's commit), which the NCP
    /// reports with no `EVT_NETWORK_STATE`. A call bound to the revision
    /// before it is not sent after it.
    pub fn raise_network_revision(&self) {
        self.shared.net_rev.fetch_add(1, Ordering::SeqCst);
    }

    /// Current negotiated session.
    pub fn session(&self) -> Option<Arc<NcpSession>> {
        self.shared.session.lock().unwrap().clone()
    }

    /// Current state.
    pub fn state(&self) -> SessionState {
        *self.shared.state.lock().unwrap()
    }

    /// Wait until the state satisfies `pred`.
    pub fn wait_state(
        &self,
        timeout: Duration,
        pred: impl Fn(SessionState) -> bool,
    ) -> Option<SessionState> {
        let deadline = Instant::now() + timeout;
        let mut g = self.shared.state.lock().unwrap();
        loop {
            if pred(*g) {
                return Some(*g);
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            g = self.shared.cv.wait_timeout(g, deadline - now).unwrap().0;
        }
    }

    /// Host link counters (spec 5.12).
    pub fn counters(&self) -> LinkCounters {
        *self.shared.counters.lock().unwrap()
    }

    /// Responses the NCP sent (to any request) and requests it did not
    /// answer in time (sent, then no response by their timeout; neither
    /// held nor waiting for a confirm), since the start: what the NCP
    /// health watchdog watches.
    pub fn health(&self) -> (u32, u32) {
        (self.shared.responses.load(Ordering::Relaxed), self.shared.timeouts.load(Ordering::Relaxed))
    }

    /// Where answered requests spent their time (since the start or the
    /// last [`Client::take_latency`]).
    pub fn take_latency(&self) -> CallLatency {
        std::mem::take(&mut *self.shared.latency.lock().unwrap())
    }
}

/// Time of answered requests, split by stage (µs sums; divide by `calls`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CallLatency {
    pub calls: u32,
    /// Submitted → written to the port (credits, window, driver wake-up).
    pub queued_us: u64,
    /// Written → response decoded (port, NCP, port back, reader thread).
    pub wire_us: u64,
    /// Longest `wire_us` of one request.
    pub wire_max_us: u64,
    /// Driver loop passes and the time they took (µs): handling inputs,
    /// timers, and building and writing frames.
    pub passes: u32,
    pub handle_us: u64,
    pub timers_us: u64,
    pub transmit_us: u64,
    pub pass_max_us: u64,
}

impl std::fmt::Display for CallLatency {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let n = u64::from(self.calls.max(1));
        write!(
            f,
            "{} answered: queued {} us, on the wire {} us (max {} us) on average",
            self.calls,
            self.queued_us / n,
            self.wire_us / n,
            self.wire_max_us
        )?;
        let p = u64::from(self.passes.max(1));
        write!(
            f,
            "; driver {} passes: handle {} us, timers {} us, transmit {} us (longest pass {} us) on average",
            self.passes,
            self.handle_us / p,
            self.timers_us / p,
            self.transmit_us / p,
            self.pass_max_us
        )
    }
}

/// Encode a typed body.
pub fn encode_body<'a, T: Wire<'a>>(body: &T) -> Result<Vec<u8>, Error> {
    let mut buf = vec![0u8; msg::MAX_MESSAGE_PAYLOAD];
    let n = zigbee_zrhp::codec::encode_into(body, &mut buf).map_err(|_| Error::Codec)?;
    buf.truncate(n);
    Ok(buf)
}

/// Start the reader and driver threads. `cookie` must be random, non-zero
/// and new for every start (spec 5.5).
///
/// # Panics
///
/// When a thread cannot be started ([`try_start`] says so instead).
pub fn start<R, T>(cfg: DriverConfig, rx: R, tx: T, cookie: u32) -> (Client, Receiver<DriverEvent>)
where
    R: PortRx + 'static,
    T: PortTx + 'static,
{
    try_start(cfg, rx, tx, cookie).expect("zrhp driver threads")
}

/// [`start`], or the error of a thread that could not be started (no
/// memory for its stack): a probe made while the hub runs gives up
/// instead of ending the hub.
pub fn try_start<R, T>(cfg: DriverConfig, rx: R, tx: T, cookie: u32) -> std::io::Result<(Client, Receiver<DriverEvent>)>
where
    R: PortRx + 'static,
    T: PortTx + 'static,
{
    let inbox = Arc::new(Inbox::default());
    let (events_tx, events) = mpsc::channel();
    let shared = Arc::new(Shared {
        session: Mutex::new(None),
        counters: Mutex::new(LinkCounters::default()),
        latency: Mutex::default(),
        state: Mutex::new(SessionState::Down),
        cv: Condvar::new(),
        stop: AtomicBool::new(false),
        reader_done: AtomicBool::new(false),
        responses: AtomicU32::new(0),
        timeouts: AtomicU32::new(0),
        generation: AtomicU32::new(0),
        net_rev: Arc::new(AtomicU32::new(0)),
        #[cfg(test)]
        pending_room: std::sync::atomic::AtomicUsize::new(0),
        #[cfg(test)]
        reader: AtomicBool::new(false),
    });
    let client = Client {
        input: inbox.clone(),
        shared: shared.clone(),
        events: events_tx.clone(),
    };

    // A port that rings when bytes arrive is read by the driver itself;
    // another one gets a reader thread.
    let mut rx = rx;
    let port = if rx.set_bell(Some(bell(inbox.clone()))) {
        Some(rx)
    } else {
        #[cfg(test)]
        shared.reader.store(true, Ordering::SeqCst);
        let (reader_inbox, reader_shared) = (inbox.clone(), shared.clone());
        hub_coord::thread::spawn("zrhp-rx", READER_STACK, move || reader_thread(rx, reader_inbox, reader_shared))?;
        None
    };

    // Another link profile than the core's own is built by value.
    let stack = if cfg.link == HOST_LINK { cfg.stack_size } else { cfg.stack_size.max(BUILT_LINK_STACK) };
    let stop = shared.clone();
    let spawned = hub_coord::thread::spawn("zrhp-link", stack, move || link_thread(cfg, tx, port, cookie, events_tx, shared, inbox));
    if let Err(e) = spawned {
        // The reader ends at its next read (with a bell, the port went
        // with the closure, ringing an inbox nobody reads).
        stop.stop.store(true, Ordering::SeqCst);
        stop.reader_done.store(true, Ordering::SeqCst);
        return Err(e);
    }
    Ok((client, events))
}

/// Requests the driver's table keeps room for once none is outstanding
/// (a request is ~180 B on the ESP32; a burst grew it to the most at once
/// for good).
const PENDING_KEEP: usize = 4;

/// The `zrhp-rx` thread's body, for a port without a bell
/// ([`PortRx::set_bell`]): the port's bytes to the driver (out of line:
/// `tools/stack-check.py` takes it as the thread's root).
#[inline(never)]
fn reader_thread<R: PortRx>(mut rx: R, input: Arc<Inbox>, shared: Arc<Shared>) {
    let _ = rx.clear_input();
    let mut buf = vec![0u8; 1024];
    while !shared.stop.load(Ordering::SeqCst) {
        match rx.read(&mut buf, Duration::from_millis(100)) {
            Ok(0) => {}
            Ok(n) => {
                if input.send(Input::Rx(buf[..n].to_vec())).is_err() {
                    break;
                }
            }
            Err(e) => {
                if input.send(Input::RxError(e.to_string())).is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(200));
            }
        }
    }
    shared.reader_done.store(true, Ordering::SeqCst);
}

/// The `zrhp-link` thread's body (out of line: `tools/stack-check.py` takes
/// it as the thread's root; the driver it builds is in its frame). `port`:
/// the receive half when it rings a bell, read here.
#[inline(never)]
fn link_thread<T: PortTx, R: PortRx>(
    cfg: DriverConfig,
    tx: T,
    port: Option<R>,
    cookie: u32,
    events: Sender<DriverEvent>,
    shared: Arc<Shared>,
    inbox: Arc<Inbox>,
) {
    Driver::new(cfg, tx, cookie, events, shared).run(&inbox, port);
}

/// Bytes the driver reads from a port with a bell at once, and the reads
/// a ring gets before the other inputs have their turn.
const PORT_CHUNK: usize = 256;
const PORT_READS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gate {
    Internal,
    Resume,
    Normal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Internal {
    Negotiate,
    GetInfo,
    GetConcentrator,
    SetUart,
}

/// A `SYS_SET_UART` line switch under way.
#[derive(Debug, Clone, Copy)]
enum Switch {
    /// The NCP accepted; the host switches at `at`.
    Pending { at: Instant, line: Line, from: Option<Line> },
    /// The host switched; a session must come up by `until`.
    Trying { until: Instant, from: Option<Line> },
}

#[derive(Debug)]
enum PState {
    Held,
    Queued(Instant),
    Sent(Instant),
    AwaitConfirm(Instant),
}

struct Pending {
    seq: u64,
    msg_id: u16,
    endpoint: Endpoint,
    payload: Vec<u8>,
    gate: Gate,
    internal: Option<Internal>,
    state: PState,
    created: Instant,
    opts: CallOpts,
    in_doubt: bool,
    retry: bool,
    reply_msg: Option<Message>,
    reply: Option<Reply>,
    accepted: Option<Arc<AtomicBool>>,
}

struct Outgoing {
    tid: Option<u16>,
    bytes: Vec<u8>,
    /// [`CallOpts::network`].
    network: Option<u32>,
}

/// Per-endpoint FIFOs that record which request TIDs went into a frame,
/// and which were dropped instead: bound to another network revision than
/// `rev` when they were to go out.
#[derive(Default)]
struct OutQueues {
    q: [VecDeque<Outgoing>; 5],
    sent: Vec<u16>,
    stale: Vec<u16>,
    /// [`Shared::net_rev`].
    rev: Arc<AtomicU32>,
}

impl OutQueues {
    fn push(&mut self, ep: Endpoint, o: Outgoing) {
        self.q[(ep as usize).saturating_sub(1).min(4)].push_back(o);
    }
    fn clear(&mut self) {
        self.q.iter_mut().for_each(VecDeque::clear);
        self.sent.clear();
    }
    /// A request that ended unsent (timed out, failed) never goes out.
    fn remove(&mut self, tid: u16) {
        for q in &mut self.q {
            q.retain(|o| o.tid != Some(tid));
        }
    }
}

impl TxSource for OutQueues {
    fn ready(&self, ep: Endpoint) -> bool {
        ep != Endpoint::Link && !self.q[ep as usize - 1].is_empty()
    }
    fn fill(&mut self, ep: Endpoint, buf: &mut [u8]) -> usize {
        if ep == Endpoint::Link {
            return 0;
        }
        let q = &mut self.q[ep as usize - 1];
        let mut n = 0;
        while let Some(front) = q.front() {
            if front.network.is_some_and(|r| r != self.rev.load(Ordering::SeqCst)) {
                let o = q.pop_front().unwrap();
                self.stale.extend(o.tid);
                continue;
            }
            if n + front.bytes.len() > buf.len() {
                break;
            }
            let o = q.pop_front().unwrap();
            buf[n..n + o.bytes.len()].copy_from_slice(&o.bytes);
            n += o.bytes.len();
            if let Some(tid) = o.tid {
                self.sent.push(tid);
            }
        }
        n
    }
}

fn encode_message(
    kind: Kind,
    retry: bool,
    msg_id: u16,
    tid: u16,
    payload: &[u8],
) -> Result<Vec<u8>, Error> {
    let mut buf = vec![0u8; msg::HEADER_LEN + payload.len()];
    let mut w = BatchWriter::new(&mut buf);
    w.push_raw(kind, retry, msg_id, tid, payload)
        .map_err(|_| Error::Codec)?;
    let n = w.len();
    buf.truncate(n);
    Ok(buf)
}

enum Owned {
    PeerReset(u32, PeerChange),
    Down,
    Failed,
    Established(SessionInfo),
    Data(Vec<u8>),
    TxFailed(Vec<u8>, TxFailure),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Down,
    AwaitReady,
    Negotiating,
    Info,
    Resuming,
    Ready,
    Incompatible,
}

struct Driver<T: PortTx> {
    cfg: DriverConfig,
    link: Box<HostLink>,
    tx: T,
    out: OutQueues,
    buf: Box<[u8; TX_BUFFER_LEN]>,
    pending: hub_vecmap::VecMap<u16, Pending>,
    held: Vec<u16>,
    tids: TidAllocator,
    seq: u64,
    phase: Phase,
    clock: Instant,
    events: Sender<DriverEvent>,
    shared: Arc<Shared>,
    session: Option<SessionInfo>,
    cookie_before: Option<u32>,
    resync: bool,
    ready: Option<EvtNcpReady>,
    negotiated: Option<Negotiated>,
    /// `SYS_GET_INFO` of the session being set up, until the session is up.
    pending_info: Option<NcpInfo>,
    established_at: Instant,
    /// Position in [`Driver::candidates`] while hunting.
    line_idx: usize,
    line_since: Instant,
    /// The host is on this line because of a `SYS_SET_UART` switch (or a
    /// boost change), not a hunting position.
    switched: Option<Line>,
    /// A session came up on the current line since the last hunting step.
    line_had_session: bool,
    switch: Option<Switch>,
    /// The NCP instance (cookie) a boost failed or was refused for.
    boost_refused: Option<u32>,
    boost_failures: u32,
    cookie: u32,
    /// `host_caps` of the last `SYS_NEGOTIATE` sent.
    sent_caps: u64,
    /// This session negotiated twice already (opt-in bits).
    renegotiated: bool,
    /// The next [`DriverEvent::Tick`].
    tick_at: Instant,
}

impl<T: PortTx> Driver<T> {
    fn new(
        cfg: DriverConfig,
        tx: T,
        cookie: u32,
        events: Sender<DriverEvent>,
        shared: Arc<Shared>,
    ) -> Self {
        let now = Instant::now();
        let link = boxed_link(cfg.link, cookie);
        Self {
            cfg,
            link,
            tx,
            out: OutQueues { rev: shared.net_rev.clone(), ..OutQueues::default() },
            buf: Box::new([0; TX_BUFFER_LEN]),
            pending: hub_vecmap::VecMap::new(),
            held: Vec::new(),
            tids: TidAllocator::new(),
            seq: 0,
            phase: Phase::Down,
            clock: now,
            events,
            shared,
            session: None,
            cookie_before: None,
            resync: false,
            ready: None,
            negotiated: None,
            pending_info: None,
            established_at: now,
            line_idx: 0,
            line_since: now,
            switched: None,
            line_had_session: false,
            switch: None,
            boost_refused: None,
            boost_failures: 0,
            tick_at: now + TICK,
            cookie,
            sent_caps: 0,
            renegotiated: false,
        }
    }

    fn now_us(&self) -> u64 {
        self.clock.elapsed().as_micros() as u64
    }

    /// The lines hunted, in order: the first configured line, the boost,
    /// then the other configured lines.
    fn candidates(&self) -> Vec<Line> {
        let mut out: Vec<Line> = self.cfg.lines.iter().take(1).copied().collect();
        out.extend(self.cfg.boost.filter(|b| !self.cfg.lines.contains(b)));
        out.extend(self.cfg.lines.iter().skip(1).copied());
        out
    }

    /// The host's line now.
    fn line(&self) -> Line {
        self.switched.unwrap_or_else(|| {
            self.candidates()
                .get(self.line_idx)
                .copied()
                .unwrap_or(Line::BR_DEFAULT)
        })
    }

    /// Whether a session coming up with `info` moves to the boost line.
    fn wants_boost(&self, info: Option<&NcpInfo>) -> Option<Line> {
        let boost = self.cfg.boost?;
        let info = info?;
        let cookie = self.session.map(|s| s.peer_cookie);
        let fits = info.transport == 2 && (!boost.flow || info.uart_flow == 1) && (!boost.flow || self.line().flow);
        (fits
            && info.uart_baud != boost.baud
            && self.line() != boost
            && self.boost_refused.is_none_or(|c| Some(c) != cookie)
            && self.boost_failures < BOOST_MAX_FAILURES)
            .then_some(boost)
    }

    fn emit(&self, ev: DriverEvent) {
        let _ = self.events.send(ev);
    }

    /// The host side of `line`, and its rate for the link's pacing (0
    /// without a UART).
    fn apply_line(&mut self, line: Line) {
        if let Err(e) = self.tx.set_line(line) {
            warn!("zrhp: set_line {line:?}: {e}");
        }
        self.link.set_line_rate(self.tx.line_rate(line));
    }

    fn set_phase(&mut self, phase: Phase) {
        self.phase = phase;
        let public = match phase {
            Phase::Down => SessionState::Down,
            Phase::AwaitReady | Phase::Negotiating | Phase::Info => SessionState::Negotiating,
            Phase::Resuming => SessionState::Resuming,
            Phase::Ready => SessionState::Ready,
            Phase::Incompatible => SessionState::Incompatible,
        };
        *self.shared.state.lock().unwrap() = public;
        self.shared.cv.notify_all();
    }

    fn run<R: PortRx>(mut self, inbox: &Inbox, mut port: Option<R>) {
        if let Some(p) = port.as_mut() {
            let _ = p.clear_input();
        }
        self.apply_line(self.line());
        let now = self.now_us();
        self.link.reopen(now, self.cookie, ResetReason::HostOpen);
        let mut transmit_us = 0;
        'outer: loop {
            let t = Instant::now();
            self.transmit();
            transmit_us += t.elapsed().as_micros() as u64;
            let wait = self.next_wait();
            let mut next = inbox.next(Some(wait));
            let woke = Instant::now();
            // A ring may be missed (an event queue that overflowed): the
            // port is read at every pass too.
            if let Some(p) = port.as_mut()
                && !matches!(next, Next::Port)
                && self.read_port(p)
            {
                inbox.ring();
            }
            let mut handled = 0;
            loop {
                match next {
                    Next::Timeout => break,
                    Next::Port => {
                        if let Some(p) = port.as_mut()
                            && self.read_port(p)
                        {
                            inbox.ring();
                        }
                    }
                    Next::Input(input) => {
                        if !self.handle(input) {
                            break 'outer;
                        }
                    }
                }
                handled += 1;
                if handled >= 64 {
                    break;
                }
                next = inbox.next(None);
            }
            let handled_at = Instant::now();
            self.timers();
            // A burst's room goes back once its requests are answered.
            if self.pending.is_empty() {
                self.pending.shrink_to(PENDING_KEEP);
            }
            #[cfg(test)]
            self.shared
                .pending_room
                .store(self.pending.capacity(), Ordering::SeqCst);
            *self.shared.counters.lock().unwrap() = *self.link.counters();
            let mut l = self.shared.latency.lock().unwrap();
            let timers = handled_at.elapsed().as_micros() as u64;
            let handle = handled_at.duration_since(woke).as_micros() as u64;
            l.passes += 1;
            l.handle_us += handle;
            l.timers_us += timers;
            l.transmit_us += std::mem::take(&mut transmit_us);
            l.pass_max_us = l.pass_max_us.max(handle + timers);
        }
        inbox.close();
        let ids: Vec<u16> = self.pending.keys().copied().collect();
        for tid in ids {
            self.fail(tid, Error::Closed);
        }
        self.shared.stop.store(true, Ordering::SeqCst);
        if let Some(mut p) = port {
            p.set_bell(None);
            self.shared.reader_done.store(true, Ordering::SeqCst);
        }
        *self.shared.session.lock().unwrap() = None;
        *self.shared.state.lock().unwrap() = SessionState::Stopped;
        self.shared.cv.notify_all();
        self.emit(DriverEvent::Stopped);
    }

    fn handle(&mut self, input: Input) -> bool {
        match input {
            Input::Rx(bytes) => self.feed(&bytes),
            Input::RxError(e) => warn!("zrhp: read error: {e}"),
            Input::Call(call) => self.submit(*call),
            Input::Respond {
                msg_id,
                tid,
                payload,
            } => {
                if let (Some(ep), Ok(bytes)) = (
                    msg::home_endpoint(msg_id),
                    encode_message(Kind::Response, false, msg_id, tid, &payload),
                ) {
                    self.out.push(ep, Outgoing { tid: None, bytes, network: None });
                }
            }
            Input::ResumeDone => {
                if self.phase == Phase::Resuming {
                    self.set_phase(Phase::Ready);
                    self.release_held();
                }
            }
            Input::SetLine(line) => {
                self.apply_line(line);
                self.switched = None;
                if !self.cfg.lines.contains(&line) {
                    self.cfg.lines.insert(0, line);
                }
                self.line_idx = self.candidates().iter().position(|l| *l == line).unwrap_or(0);
            }
            Input::SetBoost(line) => {
                // The host stays where it is until the next session moves it.
                self.switched = Some(self.line());
                self.cfg.boost = line;
                self.boost_refused = None;
                self.boost_failures = 0;
                if self.phase != Phase::Down {
                    self.session_lost();
                    let now = self.now_us();
                    self.link.open(now, ResetReason::HostOpen);
                }
            }
            Input::Reopen => {
                self.session_lost();
                let now = self.now_us();
                self.link.open(now, ResetReason::HostOpen);
            }
            Input::Shutdown => return false,
        }
        true
    }

    /// Out of line: `tools/check-gateway-stacks.sh` adds the port's write
    /// (a trait object) under it.
    #[inline(never)]
    fn transmit(&mut self) {
        let now = self.now_us();
        while let Some(n) = self.link.poll_transmit(now, &mut self.out, &mut self.buf) {
            trace!("zrhp: tx {n} B");
            if let Err(e) = self.tx.write_all(&self.buf[..n]) {
                warn!("zrhp: write error: {e}");
            }
        }
        let at = Instant::now();
        for tid in std::mem::take(&mut self.out.sent) {
            if let Some(p) = self.pending.get_mut(&tid) {
                p.state = PState::Sent(at);
            }
        }
        for tid in std::mem::take(&mut self.out.stale) {
            self.fail(tid, Error::NetworkChanged);
        }
        self.drain_link();
    }

    /// Reads what the port has (a port with a bell) into the link, at
    /// most [`PORT_READS`] chunks; `true` when there may be more.
    fn read_port<R: PortRx>(&mut self, port: &mut R) -> bool {
        let mut buf = [0u8; PORT_CHUNK];
        for _ in 0..PORT_READS {
            match port.read(&mut buf, Duration::ZERO) {
                Ok(0) => return false,
                Ok(n) => self.feed(&buf[..n]),
                Err(e) => {
                    warn!("zrhp: read error: {e}");
                    return false;
                }
            }
        }
        true
    }

    fn feed(&mut self, bytes: &[u8]) {
        trace!("zrhp: rx {} B", bytes.len());
        let now = self.now_us();
        let mut off = 0;
        while off < bytes.len() {
            off += self.link.push_rx(&bytes[off..], now);
            self.drain_link();
        }
    }

    fn drain_link(&mut self) {
        let mut evs = Vec::new();
        while let Some(ev) = self.link.poll_event() {
            evs.push(match ev {
                LinkEvent::PeerReset { cookie, change } => Owned::PeerReset(cookie, change),
                LinkEvent::LinkDown => Owned::Down,
                LinkEvent::LinkFailed => Owned::Failed,
                LinkEvent::Established(info) => Owned::Established(info),
                LinkEvent::Data { payload, .. } => Owned::Data(payload.to_vec()),
                LinkEvent::TxFailed {
                    payload, reason, ..
                } => Owned::TxFailed(payload.to_vec(), reason),
            });
        }
        for ev in evs {
            self.on_link(ev);
        }
    }

    fn on_link(&mut self, ev: Owned) {
        match ev {
            Owned::PeerReset(cookie, change) => {
                warn!("zrhp: peer reset, cookie 0x{cookie:08X} ({change:?})");
                self.session_lost();
                self.emit(DriverEvent::PeerReset { cookie, change });
            }
            Owned::Down | Owned::Failed => {
                let failed = matches!(ev, Owned::Failed);
                warn!("zrhp: link {}", if failed { "failed" } else { "down" });
                self.session_lost();
                self.emit(DriverEvent::LinkLost { failed });
            }
            Owned::Established(info) => self.on_established(info),
            Owned::Data(payload) => match Batch::parse(&payload) {
                Ok(batch) => {
                    let msgs: Vec<Message> = batch
                        .iter()
                        .map(|m| Message {
                            kind: m.header.kind,
                            msg_id: m.header.msg_id,
                            tid: m.header.tid,
                            payload: m.payload.to_vec(),
                        })
                        .collect();
                    for m in msgs {
                        self.on_message(m);
                    }
                }
                Err(e) => warn!("zrhp: bad batch {e:?}"),
            },
            Owned::TxFailed(payload, TxFailure::Rejected(reason)) => {
                if let Ok(batch) = Batch::parse(&payload) {
                    let tids: Vec<u16> = batch
                        .iter()
                        .filter(|m| m.header.kind == Kind::Request)
                        .map(|m| m.header.tid)
                        .collect();
                    for tid in tids {
                        self.fail(tid, Error::Rejected(reason));
                    }
                }
            }
            Owned::TxFailed(_, TxFailure::LinkReset) => {}
        }
    }

    /// The session ended (peer reset, link down or our reopen): transmitted
    /// requests become "in doubt" until the next session shows whether the
    /// NCP restarted.
    fn session_lost(&mut self) {
        if let Some(s) = self.session.take() {
            self.cookie_before = Some(s.peer_cookie);
        }
        self.out.clear();
        self.ready = None;
        *self.shared.session.lock().unwrap() = None;
        let mut drop_internal = Vec::new();
        for (tid, p) in self.pending.iter_mut() {
            if p.internal.is_some() {
                drop_internal.push(*tid);
                continue;
            }
            match p.state {
                PState::Sent(_) => {
                    p.in_doubt = true;
                    p.state = PState::Held;
                }
                PState::Queued(_) => p.state = PState::Held,
                PState::AwaitConfirm(_) => p.in_doubt = true,
                PState::Held => {}
            }
        }
        for tid in drop_internal {
            self.pending.remove(&tid);
        }
        self.rebuild_held();
        if self.phase != Phase::Down {
            self.set_phase(Phase::Down);
        }
    }

    fn rebuild_held(&mut self) {
        let mut held: Vec<(u64, u16)> = self
            .pending
            .iter()
            .filter(|(_, p)| matches!(p.state, PState::Held))
            .map(|(t, p)| (p.seq, *t))
            .collect();
        hub_vecmap::sort::sort(&mut held);
        self.held = held.into_iter().map(|(_, t)| t).collect();
    }

    fn on_established(&mut self, info: SessionInfo) {
        let same = self.cookie_before == Some(info.peer_cookie);
        self.line_had_session = true;
        if let Some(Switch::Trying { .. }) = self.switch.take() {
            info!("zrhp: line switched to {:?}", self.line());
        }
        info!(
            "zrhp: session up, epoch {} NCP cookie 0x{:08X}{} at {:?}",
            info.epoch,
            info.peer_cookie,
            if same { " (resync)" } else { "" },
            self.line()
        );
        self.session = Some(info);
        let g = self.shared.generation.load(Ordering::SeqCst).wrapping_add(1).max(1);
        self.shared.generation.store(g, Ordering::SeqCst);
        self.resync = same;
        self.renegotiated = false;
        self.established_at = Instant::now();
        // Every session starts with the handshake's credit (none on LOG).
        if self.cfg.log_credits > 0 {
            self.link.release_credit(Endpoint::Log, self.cfg.log_credits);
        }
        let doubtful: Vec<u16> = self
            .pending
            .iter()
            .filter(|(_, p)| p.in_doubt || (p.retry && !same))
            .map(|(t, _)| *t)
            .collect();
        for tid in doubtful {
            if same {
                let p = self.pending.get_mut(&tid).unwrap();
                p.in_doubt = false;
                if matches!(p.state, PState::Held) {
                    p.retry = true;
                }
            } else {
                self.fail(tid, Error::LinkReset);
            }
        }
        self.set_phase(Phase::AwaitReady);
        self.emit(DriverEvent::LinkUp(info));
    }

    fn on_message(&mut self, m: Message) {
        match m.kind {
            Kind::Response => {
                self.shared.responses.fetch_add(1, Ordering::Relaxed);
                self.on_response(m)
            }
            Kind::Event => {
                // Counted as received: a call bound to the revision before
                // it is not sent after it, whatever the lifecycle made of
                // the event yet.
                if m.msg_id == ids::EVT_NETWORK_STATE {
                    self.shared.net_rev.fetch_add(1, Ordering::SeqCst);
                }
                if m.msg_id == ids::EVT_NCP_READY {
                    match m.decode::<EvtNcpReady>() {
                        Ok(ready) => {
                            debug!("zrhp: EVT_NCP_READY {ready:?}");
                            self.ready = Some(ready);
                            if self.phase == Phase::AwaitReady {
                                self.negotiate();
                            }
                        }
                        Err(_) => warn!("zrhp: malformed EVT_NCP_READY"),
                    }
                }
                self.match_confirm(&m);
                let ev = if m.msg_id == ids::EVT_GP_FRAME {
                    let heard = Heard::now(self.shared.generation.load(Ordering::SeqCst));
                    DriverEvent::GpFrame(Box::new((m, heard)))
                } else {
                    DriverEvent::Event(m)
                };
                self.emit(ev);
            }
            Kind::Request => self.emit(DriverEvent::Request(m)),
        }
    }

    fn on_response(&mut self, m: Message) {
        let Some(p) = self.pending.get(&m.tid) else {
            debug!(
                "zrhp: response 0x{:04X} tid {} without request",
                m.msg_id, m.tid
            );
            return;
        };
        if p.msg_id != m.msg_id || matches!(p.state, PState::AwaitConfirm(_)) {
            warn!(
                "zrhp: response 0x{:04X} tid {} does not match 0x{:04X}",
                m.msg_id, m.tid, p.msg_id
            );
            return;
        }
        if let Some(kind) = p.internal {
            self.pending.remove(&m.tid);
            self.on_internal(kind, m);
            return;
        }
        if p.opts.confirm.is_some() && m.status().is_success() {
            let p = self.pending.get_mut(&m.tid).unwrap();
            p.state = PState::AwaitConfirm(Instant::now());
            p.reply_msg = Some(m);
            if let Some(a) = &p.accepted {
                a.store(true, Ordering::Relaxed);
            }
            return;
        }
        let p = self.pending.remove(&m.tid).unwrap();
        if let PState::Sent(at) = p.state {
            let mut l = self.shared.latency.lock().unwrap();
            let wire = at.elapsed().as_micros() as u64;
            l.calls += 1;
            l.queued_us += at.saturating_duration_since(p.created).as_micros() as u64;
            l.wire_us += wire;
            l.wire_max_us = l.wire_max_us.max(wire);
        }
        if let Some(reply) = p.reply {
            reply.send(Ok(Outcome {
                reply: m,
                confirm: None,
                session: self.shared.generation.load(Ordering::SeqCst),
            }));
        }
    }

    fn match_confirm(&mut self, m: &Message) {
        let hit = self.pending.iter().find_map(|(tid, p)| {
            let c = p.opts.confirm?;
            let ok = matches!(p.state, PState::AwaitConfirm(_))
                && c.event_id == m.msg_id
                && m.payload.get(c.tid_offset..c.tid_offset + 2) == Some(&tid.to_le_bytes()[..]);
            ok.then_some(*tid)
        });
        if let Some(tid) = hit {
            let p = self.pending.remove(&tid).unwrap();
            if let (Some(reply), Some(msg)) = (p.reply, p.reply_msg) {
                reply.send(Ok(Outcome {
                    reply: msg,
                    confirm: Some(m.clone()),
                    session: self.shared.generation.load(Ordering::SeqCst),
                }));
            }
        }
    }

    fn negotiate(&mut self) {
        let name = self.cfg.host_name.clone();
        // The NCP of the previous session is likely this one.
        let known = self.negotiated.as_ref().map_or(0, |n| n.ncp_caps);
        self.sent_caps = host_caps_for(self.cfg.host_caps, known);
        let req = SysNegotiateReq {
            major_min: zigbee_zrhp::PROTOCOL_MAJOR,
            major_max: zigbee_zrhp::PROTOCOL_MAJOR,
            host_caps: self.sent_caps,
            name: Bytes8(&name.as_bytes()[..name.len().min(32)]),
        };
        match encode_body(&req) {
            Ok(payload) => {
                self.set_phase(Phase::Negotiating);
                self.internal(Internal::Negotiate, ids::SYS_NEGOTIATE, payload);
            }
            Err(e) => warn!("zrhp: negotiate encode: {e}"),
        }
    }

    fn internal(&mut self, kind: Internal, msg_id: u16, payload: Vec<u8>) {
        let tid = self.alloc_tid();
        let Ok(bytes) = encode_message(Kind::Request, false, msg_id, tid, &payload) else {
            return;
        };
        let now = Instant::now();
        self.seq += 1;
        self.pending.insert(
            tid,
            Pending {
                seq: self.seq,
                msg_id,
                endpoint: Endpoint::System,
                payload,
                gate: Gate::Internal,
                internal: Some(kind),
                state: PState::Queued(now),
                created: now,
                opts: CallOpts::timeout(Duration::from_secs(3)),
                in_doubt: false,
                retry: false,
                reply_msg: None,
                reply: None,
                accepted: None,
            },
        );
        self.out.push(
            Endpoint::System,
            Outgoing {
                tid: Some(tid),
                bytes,
                network: None,
            },
        );
    }

    fn on_internal(&mut self, kind: Internal, m: Message) {
        match kind {
            Internal::Negotiate => {
                if !m.status().is_success() {
                    let why = format!("SYS_NEGOTIATE refused: {:?}", m.status());
                    warn!("zrhp: {why}");
                    self.set_phase(Phase::Incompatible);
                    self.emit(DriverEvent::Incompatible(why));
                    return;
                }
                let Ok(rsp) = m.body::<SysNegotiateRsp>() else {
                    self.set_phase(Phase::Incompatible);
                    self.emit(DriverEvent::Incompatible(
                        "malformed SYS_NEGOTIATE response".into(),
                    ));
                    return;
                };
                let negotiated = Negotiated {
                    major: rsp.major,
                    minor: rsp.minor,
                    ncp_caps: rsp.ncp_caps,
                    capacities: rsp.capacities.iter().map(|c| (c.id, c.value)).collect(),
                    fw: String::from_utf8_lossy(rsp.fw.0).into_owned(),
                    build_id: rsp.build_id,
                    chip: rsp.chip,
                    host_caps: self.sent_caps,
                    tx_power_range: rsp.tx_power_range(),
                };
                if negotiated.major != zigbee_zrhp::PROTOCOL_MAJOR {
                    self.set_phase(Phase::Incompatible);
                    self.emit(DriverEvent::Incompatible(format!(
                        "NCP major {}",
                        negotiated.major
                    )));
                    return;
                }
                let want = host_caps_for(self.cfg.host_caps, negotiated.ncp_caps);
                self.negotiated = Some(negotiated);
                // Opt in (or out) now that the NCP's capabilities are known;
                // the NCP takes the new host_caps and nothing else changes.
                if want != self.sent_caps && !self.renegotiated {
                    self.renegotiated = true;
                    self.negotiate();
                    return;
                }
                self.set_phase(Phase::Info);
                self.internal(Internal::GetInfo, ids::SYS_GET_INFO, Vec::new());
            }
            Internal::GetInfo => {
                let info = if m.status().is_success() {
                    m.body::<SysGetInfoRsp>().ok().map(|r| NcpInfo {
                        ieee_factory: r.ieee_factory.0,
                        ieee_active: r.ieee_active.0,
                        ieee_source: r.ieee_source,
                        chip_rev: r.chip_rev,
                        flash_size: r.flash_size,
                        transport: r.transport,
                        uart_baud: r.uart_baud,
                        uart_flow: r.uart_flow,
                        board: String::from_utf8_lossy(r.board.0).into_owned(),
                        product: String::from_utf8_lossy(r.product.0).into_owned(),
                    })
                } else {
                    warn!("zrhp: SYS_GET_INFO: {:?}", m.status());
                    None
                };
                if let Some(boost) = self.wants_boost(info.as_ref()) {
                    let req = SysSetUart { baud: boost.baud, flow: u8::from(boost.flow), apply_delay_ms: BOOST_APPLY_DELAY_MS };
                    if let Ok(payload) = encode_body(&req) {
                        info!("zrhp: SYS_SET_UART {} Bd{} (from {:?})", boost.baud, if boost.flow { " RTS/CTS" } else { "" }, self.line());
                        self.internal(Internal::SetUart, ids::SYS_SET_UART, payload);
                        return;
                    }
                }
                // An NCP that can report Route Records sends them only
                // while its concentrator runs: read whether it does.
                let wants_mode = self.negotiated.as_ref().is_some_and(|n| {
                    n.has(NCP_ROUTE_RECORD_EVENTS) && n.host_caps & HOST_ROUTE_RECORD_EVENTS != 0
                });
                if wants_mode {
                    self.pending_info = info;
                    let ids = [CONFIG_CONCENTRATOR];
                    let body = zigbee_zrhp::msg::system::SysGetConfig { ids: zigbee_zrhp::codec::List::new(&ids) };
                    match encode_body(&body) {
                        Ok(payload) => {
                            self.internal(Internal::GetConcentrator, ids::SYS_GET_CONFIG, payload);
                        }
                        Err(_) => {
                            let info = self.pending_info.take();
                            self.establish(info, None);
                        }
                    }
                } else {
                    self.establish(info, None);
                }
            }
            Internal::SetUart => {
                let boost = self.cfg.boost;
                match boost.filter(|_| m.status().is_success()) {
                    Some(line) => {
                        let at = Instant::now() + Duration::from_millis(BOOST_APPLY_DELAY_MS.into());
                        self.switch = Some(Switch::Pending { at, line, from: self.switched });
                    }
                    None => {
                        warn!("zrhp: SYS_SET_UART refused: {:?}; staying on {:?}", m.status(), self.line());
                        self.boost_refused = self.session.map(|s| s.peer_cookie);
                        self.internal(Internal::GetInfo, ids::SYS_GET_INFO, Vec::new());
                    }
                }
            }
            Internal::GetConcentrator => {
                let mode = if m.status().is_success() {
                    m.body::<zigbee_zrhp::msg::system::SysGetConfigRsp>().ok().and_then(|r| {
                        r.items
                            .iter()
                            .find(|item| item.id == CONFIG_CONCENTRATOR && item.status.is_success())
                            .and_then(|item| item.value.0.first().copied())
                    })
                } else {
                    None
                };
                if mode.is_none() {
                    warn!("zrhp: concentrator mode unknown: {:?}", m.status());
                }
                let info = self.pending_info.take();
                self.establish(info, mode);
            }
        }
    }

    /// The session is up: publish it.
    fn establish(&mut self, info: Option<NcpInfo>, concentrator_mode: Option<u8>) {
        let (Some(link), Some(negotiated)) = (self.session, self.negotiated.clone()) else {
            return;
        };
        let session = Arc::new(NcpSession {
            link,
            ready: self.ready.clone(),
            negotiated,
            info,
            line: self.line(),
            resync: self.resync,
            concentrator_mode,
        });
        *self.shared.session.lock().unwrap() = Some(session.clone());
        self.set_phase(if self.cfg.auto_ready {
            Phase::Ready
        } else {
            Phase::Resuming
        });
        self.release_held();
        self.emit(DriverEvent::SessionUp(session));
    }

    fn alloc_tid(&mut self) -> u16 {
        loop {
            let t = self.tids.next_tid();
            if !self.pending.contains_key(&t) {
                return t;
            }
        }
    }

    fn submit(&mut self, call: Call) {
        let Some(endpoint) = msg::home_endpoint(call.msg_id) else {
            let _ = call.tid.send(0);
            call.reply.send(Err(Error::Status(Status::UnsupportedCommand)));
            return;
        };
        if call.payload.len() > msg::MAX_MESSAGE_PAYLOAD {
            let _ = call.tid.send(0);
            call.reply.send(Err(Error::Status(Status::TooLarge)));
            return;
        }
        let tid = self.alloc_tid();
        let _ = call.tid.send(tid);
        self.seq += 1;
        self.pending.insert(
            tid,
            Pending {
                seq: self.seq,
                msg_id: call.msg_id,
                endpoint,
                payload: call.payload,
                gate: if call.opts.during_resume {
                    Gate::Resume
                } else {
                    Gate::Normal
                },
                internal: None,
                state: PState::Held,
                created: Instant::now(),
                opts: call.opts,
                in_doubt: false,
                retry: false,
                reply_msg: None,
                reply: Some(call.reply),
                accepted: Some(call.accepted),
            },
        );
        self.held.push(tid);
        self.release_held();
    }

    fn gate_open(&self, gate: Gate) -> bool {
        match gate {
            Gate::Internal => self.phase != Phase::Down,
            Gate::Resume => matches!(self.phase, Phase::Resuming | Phase::Ready),
            Gate::Normal => self.phase == Phase::Ready,
        }
    }

    fn release_held(&mut self) {
        if self.link.state() != LinkState::Established {
            return;
        }
        let now = Instant::now();
        let held = std::mem::take(&mut self.held);
        for tid in held {
            let Some(p) = self.pending.get(&tid) else {
                continue;
            };
            if !self.gate_open(p.gate) {
                self.held.push(tid);
                continue;
            }
            let resend = p.opts.resync && p.retry;
            if !resend && p.opts.session.is_some_and(|g| self.shared.generation.load(Ordering::SeqCst) != g) {
                // Sent in an earlier session (held for its resend after a
                // resync, or still in doubt): the NCP may have done it, so
                // its outcome is unknown; only a request never sent was
                // "nothing sent".
                let e = if p.retry || p.in_doubt { Error::LinkReset } else { Error::SessionChanged };
                self.fail(tid, e);
                continue;
            }
            match encode_message(Kind::Request, p.retry, p.msg_id, tid, &p.payload) {
                Ok(bytes) => {
                    let ep = p.endpoint;
                    let network = p.opts.network.filter(|_| !resend);
                    self.out.push(
                        ep,
                        Outgoing {
                            tid: Some(tid),
                            bytes,
                            network,
                        },
                    );
                    self.pending.get_mut(&tid).unwrap().state = PState::Queued(now);
                }
                Err(e) => self.fail(tid, e),
            }
        }
    }

    fn fail(&mut self, tid: u16, error: Error) {
        if let Some(p) = self.pending.remove(&tid)
            && let Some(reply) = p.reply
        {
            reply.send(Err(error));
        }
        self.held.retain(|t| *t != tid);
        self.out.remove(tid);
    }

    fn deadline(&self, p: &Pending) -> Instant {
        match p.state {
            PState::Held => p.created + self.cfg.resume_budget.max(p.opts.timeout),
            PState::Queued(at) | PState::Sent(at) => at + p.opts.timeout,
            PState::AwaitConfirm(at) => at + p.opts.confirm.map_or(p.opts.timeout, |c| c.timeout),
        }
    }

    fn next_wait(&self) -> Duration {
        let now = Instant::now();
        let mut next = now + Duration::from_millis(200);
        if let Some(d) = self.link.next_deadline() {
            let at = self.clock + Duration::from_micros(d);
            next = next.min(at);
        }
        for p in self.pending.values() {
            next = next.min(self.deadline(p));
        }
        if self.phase == Phase::Down && (self.cfg.lines.len() > 1 || self.cfg.boost.is_some() || self.switched.is_some()) {
            next = next.min(self.line_since + self.cfg.hunt_after);
        }
        match self.switch {
            Some(Switch::Pending { at, .. }) => next = next.min(at),
            Some(Switch::Trying { until, .. }) => next = next.min(until),
            None => {}
        }
        if self.phase == Phase::AwaitReady {
            next = next.min(self.established_at + self.cfg.ready_timeout);
        }
        next.saturating_duration_since(now)
    }

    fn timers(&mut self) {
        let now = Instant::now();
        if now >= self.tick_at {
            self.tick_at = now + TICK;
            self.emit(DriverEvent::Tick);
        }
        let expired: Vec<(u16, bool, bool)> = self
            .pending
            .iter()
            .filter(|(_, p)| now >= self.deadline(p))
            .map(|(t, p)| (*t, p.internal.is_some(), matches!(p.state, PState::Sent(_))))
            .collect();
        if expired.iter().any(|(t, ..)| self.pending.get(t).is_some_and(|p| p.internal == Some(Internal::SetUart))) {
            self.boost_refused = self.session.map(|s| s.peer_cookie);
        }
        for (tid, internal, sent) in expired {
            if sent && !internal {
                self.shared.timeouts.fetch_add(1, Ordering::Relaxed);
            }
            if internal {
                warn!("zrhp: no answer to the session handshake; reopening");
                self.pending.remove(&tid);
                self.session_lost();
                let at = self.now_us();
                self.link.open(at, ResetReason::HostOpen);
            } else {
                self.fail(tid, Error::Timeout);
            }
        }
        if self.phase == Phase::AwaitReady && now >= self.established_at + self.cfg.ready_timeout {
            warn!("zrhp: no EVT_NCP_READY; negotiating anyway");
            self.negotiate();
        }
        match self.switch {
            Some(Switch::Pending { at, line, from }) if now >= at => {
                info!("zrhp: switching the host to {line:?}");
                self.session_lost();
                self.switched = Some(line);
                self.apply_line(line);
                self.switch = Some(Switch::Trying { until: now + BOOST_CONFIRM, from });
                self.line_since = now;
                self.line_had_session = false;
                let at = self.now_us();
                self.link.open(at, ResetReason::HostOpen);
                return;
            }
            Some(Switch::Trying { until, from }) if now >= until => {
                self.switch = None;
                self.boost_failures += 1;
                self.boost_refused = self.cookie_before;
                let failed = self.line();
                self.switched = from;
                let line = self.line();
                warn!("zrhp: no session at {failed:?}; back to {line:?}");
                self.apply_line(line);
                self.line_since = now;
                let at = self.now_us();
                self.link.open(at, ResetReason::HostOpen);
                return;
            }
            Some(_) => return,
            None => {}
        }
        if self.phase == Phase::Down {
            let candidates = self.candidates().len();
            if self.link.state() == LinkState::Established {
                self.line_since = now;
            } else if (candidates > 1 || self.switched.is_some()) && now >= self.line_since + self.cfg.hunt_after {
                // A line that worked and went silent: the NCP restarted at
                // its default, the first line; otherwise the next one.
                self.line_idx = if self.switched.take().is_some() || self.line_had_session {
                    0
                } else {
                    (self.line_idx + 1) % candidates
                };
                self.line_had_session = false;
                self.line_since = now;
                let line = self.line();
                info!("zrhp: no session, trying {line:?}");
                self.apply_line(line);
                let at = self.now_us();
                self.link.open(at, ResetReason::HostOpen);
            }
        } else {
            self.line_since = now;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Input;

    /// The inbox's slots are sized by the largest input: a call stays boxed
    /// (inline: 136 B an input on the host).
    #[test]
    fn inputs_stay_small() {
        let size = std::mem::size_of::<Input>();
        assert!(size <= 32, "{size}");
    }
}
