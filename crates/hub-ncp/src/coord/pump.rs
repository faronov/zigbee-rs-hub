//! [`ZrhpCoordinator`]: the host core behind [`Coordinator`]
//! (`docs/coordinator-boundary.md` §3, §4).
//!
//! [`Coordinator::submit`] checks the session, encodes the request and
//! queues it for the pump; it never waits. The pump runs on the
//! lifecycle's thread (`hub-lifecycle`), between the driver's events
//! ([`Hub::host_pump`]), and never waits there either. It takes, from one
//! queue and in order, the application's commands and the NCP's events (a
//! [`Hub::subscribe_into`] subscriber):
//!
//! - **APS data** goes out with [`Client::start`](crate::Client::start)
//!   and the same call options as before (the driver holds requests across
//!   an NCP resume), at most `max_aps_inflight` (the NCP's capacity, of
//!   the last session that reported it) not yet answered at once: the NCP
//!   frees its slot when it hands a request to its stack, not at the
//!   confirm. To a device, one request at a time until its outcome (its
//!   confirm, or a refusal, timeout or link reset), so the NCP gets them in
//!   submission order, retries included, and a sleepy child's parent holds
//!   one frame of the hub's for it; to a group or a broadcast, one not yet
//!   answered. The others wait in the pump, in order, and one the NCP
//!   refuses with `BUSY` goes back to its place among them and again after
//!   [`BUSY_RETRY`]. Its outcome
//!   is emitted at the position of its `EVT_APS_DATA_CONFIRM` among the
//!   events (the driver completes the request before it passes the event
//!   on), so it never precedes an indication the NCP sent before it.
//!   Outcomes a response alone decides (refusals, driver errors, timeouts)
//!   are emitted before the next event.
//! - **Control requests** (GP, group membership, removal, permit join, the
//!   device inventory, the hub endpoints' registration) are tickets the
//!   pump polls, each step sent with
//!   [`Client::start_rung`](crate::Client::start_rung) (an APS request
//!   waiting for a slot does not hold them): later commands and events
//!   wait in the queue until the request's outcome. That makes them
//!   barriers, as when the application thread made them.
//! - **Events** go to the application with
//!   [`EventQueue::try_push`]: when its queue is full they are parked, in
//!   order, and the pump takes no new message until they are out (it must
//!   not hold the lifecycle's thread, which commits the NCP's events and
//!   answers its requests).
//! - **Hub endpoints** ([`BackendConfig`]): added once per process unless
//!   the store has them (the lifecycle replays them on every resume), then
//!   [`SessionEvent::Up`] follows; a failure is retried a second later.
//!
//! Events go to the application's bounded [`EventQueue`]; the pump waits
//! while it is full.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hub_coord::{
    ApsDst, Heard, PRESS_MAX_AGE, BackendConfig, BackendKind, Code, CoordError, CoordEvent, CoordStatus, Coordinator,
    EndpointConfig, EventQueue, Inventory, InventoryDevice, Kind, Progress, RadioControl, Reply,
    Request, RequestId, SessionEvent, Terminal,
};
use log::{debug, info, warn};
use zigbee_zrhp::msg::ids;
use zigbee_zrhp::msg::system::{capacity, caps};
use zigbee_zrhp::types::{Ieee, Status};

use super::convert;
use super::error::{
    control_outcome, coord_error, engine_error, legacy_zb_status, zrhp_not_delivered,
};
use super::status::{self, Facts};
use crate::Hub;
use crate::driver::{CallOpts, Confirm, Error, Message, Outcome, SessionState, Ticket};
use crate::install_key::INSTALL_KEYS;
use crate::store::EndpointRecord;

/// Requests queued for the pump at most (those waiting for an APS slot
/// included); more are refused with [`CoordError::Busy`] (design §3.5).
pub const COMMAND_CAP: usize = 2048;

/// How long an accepted APS request waits for its confirm. The NCP holds a
/// sleepy child's frame until its next expected poll; past this the
/// outcome is unknown (the engine's response timeout decides) and the
/// next request to the device goes.
pub const CONFIRM_TIMEOUT: Duration = Duration::from_secs(60);

/// The lifecycle's thread drives the pump at least this often (its
/// requests' timeouts, a parked event's retry).
pub(crate) const POLL: Duration = Duration::from_millis(100);

/// Messages the pump takes in one [`Pump::drive`]: the lifecycle's thread
/// takes the driver's next event in between.
const DRIVE_BATCH: usize = 16;

/// A completed request waits this long for its `EVT_APS_DATA_CONFIRM` to
/// come through the lifecycle before its outcome is emitted anyway (once
/// the pump has read every message the lifecycle passed on).
const CONFIRM_SLACK: Duration = Duration::from_secs(2);

/// Delay before an endpoint registration that failed is tried again.
const ENDPOINT_RETRY: Duration = Duration::from_secs(1);

/// An APS request the NCP refused with `BUSY` (its queue full) goes again
/// after this, at most [`BUSY_TRIES`] times; then its outcome is the
/// refusal.
const BUSY_RETRY: Duration = Duration::from_millis(100);
const BUSY_TRIES: u8 = 20;

enum Cmd {
    Aps {
        payload: Vec<u8>,
        timeout: Duration,
        /// Refused with `BUSY` this many times.
        busy: u8,
        dst: ApsDst,
        /// [`TxOptions::heard`](hub_coord::TxOptions::heard).
        heard: Option<Heard>,
    },
    Gp {
        msg_id: u16,
        payload: Vec<u8>,
        remote: bool,
        opts: CallOpts,
    },
    Group {
        op: u8,
        group: u16,
        endpoint: u8,
    },
    Remove {
        nwk: u16,
        ieee: [u8; 8],
    },
    PermitJoin {
        secs: u8,
        target: Option<u16>,
        /// Open to install codes only.
        only: bool,
    },
    Inventory,
    ManufacturerCode(u16),
}

enum PumpMsg {
    Cmd(RequestId, Cmd),
    /// And when it came.
    Ncp(Message, Heard),
    Stop,
}

/// What a [`Pump::drive`] left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Drive {
    /// Nothing to do now: drive again when woken or after [`POLL`].
    Idle,
    /// More messages are queued: drive again at once (after the driver's
    /// next event).
    More,
    /// The pump stopped (its coordinator went).
    Stopped,
}

enum Step {
    Progress,
    Idle,
    Stop,
}

/// Requests cancelled before the pump took them.
#[derive(Default)]
struct Cancels {
    /// Last request the pump took.
    taken: u32,
    ids: Vec<u32>,
}

/// Slots the pump's queue keeps once drained.
const INBOX_KEEP: usize = 64;

/// The pump's messages, in order: a queue under a mutex rather than a
/// channel (a channel type costs ~5 KB of firmware). Closed, as a
/// channel's receiver is dropped, when the pump stops.
///
/// A burst (the pump blocked in a control call or on a full event queue:
/// up to [`COMMAND_CAP`] commands plus the NCP's events) must not hold
/// RAM for good, which boards without PSRAM cannot spare: messages are
/// boxed, so the queue's own buffer is a pointer per message (no large
/// contiguous block, nor a large copy under the lock when it grows), and
/// it shrinks back to [`INBOX_KEEP`] slots once drained.
#[derive(Default)]
struct Inbox {
    q: Mutex<Queue>,
    /// The lifecycle's driver, to wake its thread ([`Client::wake`]).
    waker: std::sync::OnceLock<crate::driver::Client>,
    /// A wake is on its way and the pump has not run since.
    woken: AtomicBool,
}

#[derive(Default)]
struct Queue {
    msgs: VecDeque<Box<PumpMsg>>,
    closed: bool,
}

// `send` and `ring` are reached through trait objects (the lifecycle's
// subscriber, a ticket's bell, the application queue's room bell): out of
// line, `tools/zrhp-stacks.sh` adds them as those callers' calls.
impl Inbox {
    /// `false` once the pump has stopped.
    #[inline(never)]
    fn send(&self, m: PumpMsg) -> bool {
        {
            let mut q = self.q.lock().unwrap();
            if q.closed {
                return false;
            }
            q.msgs.push_back(Box::new(m));
        }
        self.ring();
        true
    }

    /// The next message, if any.
    fn try_recv(&self) -> Option<PumpMsg> {
        let mut q = self.q.lock().unwrap();
        let m = q.msgs.pop_front();
        if q.msgs.is_empty() && q.msgs.capacity() > INBOX_KEEP {
            q.msgs.shrink_to(INBOX_KEEP);
        }
        m.map(|m| *m)
    }

    /// Wakes the lifecycle's thread to drive the pump (a message, or a
    /// control request's ticket the driver completed, room in the
    /// application's queue), once until it ran.
    #[inline(never)]
    fn ring(&self) {
        if !self.woken.swap(true, Ordering::SeqCst)
            && let Some(c) = self.waker.get()
        {
            c.wake();
        }
    }

    /// The pump stopped: what is queued is dropped (the buffer too), later
    /// sends fail.
    fn close(&self) {
        let mut q = self.q.lock().unwrap();
        q.closed = true;
        q.msgs = VecDeque::new();
    }
}

#[derive(Default)]
struct Shared {
    queued: AtomicUsize,
    high_water: AtomicUsize,
    cancels: Mutex<Cancels>,
    facts: Facts,
    inbox: Inbox,
    /// APS requests the pump's lists hold without allocating, after its
    /// last step.
    #[cfg(test)]
    room: AtomicUsize,
}

/// APS requests the pump's lists (in flight, held) keep room for once
/// empty: a burst (a network's interviews) grew them to the most at once
/// for good, ~200 B a request in flight on the ESP32.
const APS_KEEP: usize = 4;

/// The ZRHP coordinator backend. Dropping it stops the pump.
pub struct ZrhpCoordinator {
    hub: Hub,
    events: Arc<EventQueue>,
    shared: Arc<Shared>,
    next_id: u32,
}

/// The NCP's device inventory (`DeviceInventory`), out of line: its frame
/// stays off the paths of the pump's other commands.
#[inline(never)]
fn inventory_outcome(hub: &Hub, r: Result<crate::inventory::Inventory, Error>) -> Terminal {
    match r {
        Ok(inv) => Terminal::Done(Reply::Inventory(Box::new(inventory(hub.inventory_finish(inv))))),
        Err(e @ Error::Status(_)) => Terminal::Refused(coord_error(e)),
        Err(e) => Terminal::Unknown(coord_error(e)),
    }
}

/// A response's status as [`Client::call_raw`](crate::driver::Client::call_raw)
/// takes it: other than `SUCCESS`, an error.
fn success(r: Result<Outcome, Error>) -> Result<Outcome, Error> {
    match r {
        Ok(o) if o.reply.status() != Status::Success => Err(Error::Status(o.reply.status())),
        r => r,
    }
}

/// A control request (or the hub endpoints' registration, `id` `None`) the
/// NCP has not answered yet: the pump takes no later message until it ends
/// (its later commands and the NCP's events wait, a barrier, as when it
/// blocked in the call), and polls its ticket, woken by the driver once
/// the outcome is there.
struct Control {
    id: Option<RequestId>,
    op: Op,
    ticket: Ticket,
}

enum Op {
    Gp { remote: bool },
    Group,
    ManufacturerCode,
    PermitJoin { secs: u8, target: Option<u16>, only: bool },
    /// `NWK_REMOVE_DEVICE`, then (`invalidate`) `TBL_INVALIDATE`.
    Remove { ieee: [u8; 8], invalidate: Option<Vec<u8>> },
    Inventory(Box<crate::inventory::Reader>),
    /// One hub endpoint; the others to register after it.
    Endpoint { ep: EndpointRecord, rest: Vec<EndpointRecord> },
}

fn endpoint_record(e: EndpointConfig) -> EndpointRecord {
    EndpointRecord {
        ep: e.ep,
        profile: e.profile,
        device_id: e.device_id,
        version: e.version,
        in_clusters: e.in_clusters,
        out_clusters: e.out_clusters,
    }
}

impl ZrhpCoordinator {
    /// Starts the pump on `hub`; its events go to `events`.
    pub fn start(hub: Hub, cfg: BackendConfig, events: Arc<EventQueue>) -> Self {
        let shared = Arc::new(Shared::default());
        let sub = shared.clone();
        hub.subscribe_into(Box::new(move |m, heard| sub.inbox.send(PumpMsg::Ncp(m.clone(), heard))));
        let pump = Pump {
            hub: hub.clone(),
            events: events.clone(),
            shared: shared.clone(),
            endpoints: cfg.endpoints.into_iter().map(endpoint_record).collect(),
            endpoint_retry: None,
            up: None,
            up_link: None,
            inflight: Vec::new(),
            held: Vec::new(),
            aps_slots: None,
            busy_until: None,
            control: None,
            stashed: None,
            endpoints_failed: Vec::new(),
            parked: VecDeque::new(),
        };
        let _ = shared.inbox.waker.set(hub.client().clone());
        // Events parked while the application's queue was full go as soon
        // as it takes one, not at the next poll.
        let room = shared.clone();
        events.set_room_bell(Box::new(move || room.inbox.ring()));
        hub.host_pump(Box::new(pump));
        Self {
            hub,
            events,
            shared,
            next_id: 0,
        }
    }

    /// Requests queued for the pump now, and the most at once.
    pub fn queued(&self) -> (usize, usize) {
        (
            self.shared.queued.load(Ordering::Relaxed),
            self.shared.high_water.load(Ordering::Relaxed),
        )
    }

    fn command(&self, req: Request, deadline: Option<Duration>) -> Result<Cmd, CoordError> {
        let state = self.hub.client().state();
        if let Request::Aps(r) = &req {
            // Held by the driver until the session is back.
            if matches!(state, SessionState::Stopped | SessionState::Incompatible) {
                return Err(CoordError::LinkDown);
            }
            // A press waits for no session.
            if r.options.heard.is_some() && state != SessionState::Ready {
                return Err(CoordError::LinkDown);
            }
            // The NCP would refuse it (`TOO_LARGE`).
            let s = self.hub.client().session();
            let n = s.as_ref().map(|s| &s.negotiated).filter(|n| !n.has(caps::APS_FRAGMENTATION));
            let max = n.and_then(|n| n.capacity(capacity::MAX_ASDU));
            if let Some(max) = max.map(|m| m as usize).filter(|m| r.payload.len() > *m) {
                let code = Code {
                    backend: BackendKind::Zrhp,
                    value: u16::from(Status::TooLarge.to_u8()),
                    text: Some("NCP status TooLarge"),
                };
                return Err(CoordError::too_long(code, r.payload.len(), max));
            }
            let payload = convert::aps_request(r).map_err(engine_error)?;
            return Ok(Cmd::Aps {
                payload,
                timeout: deadline.unwrap_or(CONFIRM_TIMEOUT),
                busy: 0,
                dst: r.dst,
                heard: r.options.heard,
            });
        }
        if state != SessionState::Ready {
            return Err(CoordError::LinkDown);
        }
        Ok(match req {
            Request::Gp(r) => {
                let (msg_id, payload) = convert::gp_request(&r).map_err(engine_error)?;
                let opts = deadline.map_or_else(CallOpts::default, CallOpts::timeout);
                Cmd::Gp {
                    msg_id,
                    payload,
                    remote: r.is_remote(),
                    opts,
                }
            }
            Request::Group {
                endpoint,
                group,
                add,
            } => Cmd::Group {
                op: if add { 1 } else { 2 },
                group,
                endpoint,
            },
            Request::RemoveDevice { ieee, nwk } => Cmd::Remove {
                nwk: nwk.unwrap_or(0xFFFF),
                ieee: Ieee::from_u64(ieee).0,
            },
            Request::PermitJoin {
                duration_s,
                target,
                install_codes_only,
            } => {
                let only = install_codes_only && duration_s > 0;
                if only {
                    self.codes_only_check()?;
                }
                Cmd::PermitJoin {
                    secs: duration_s,
                    target,
                    only,
                }
            }
            Request::DeviceInventory => Cmd::Inventory,
            Request::ManufacturerCode { code } => Cmd::ManufacturerCode(code),
            Request::Aps(_) => unreachable!(),
            // The NCP answers GPDs itself.
            Request::Gpdf(_) => return Err(CoordError::Unsupported),
        })
    }

    /// Joining may open to install codes only (`docs/install-codes.md`):
    /// the NCP has capability bit 27 (an older one ignores the flag: it
    /// would open to every device) and a code waits for its device.
    fn codes_only_check(&self) -> Result<(), CoordError> {
        if !self.hub.ncp_has(INSTALL_KEYS) {
            return Err(CoordError::described(
                CoordError::Unsupported,
                "this zigbee-rs NCP takes no install codes (capability bit 27): joining cannot be limited to them",
            ));
        }
        if self.hub.install_codes().is_empty() {
            return Err(CoordError::described(
                CoordError::Backend {
                    code: Code {
                        backend: BackendKind::Zrhp,
                        value: 0,
                        text: None,
                    },
                    kind: Kind::InvalidState,
                },
                "no install code waits for its device: add one before opening joining to install codes only",
            ));
        }
        Ok(())
    }
}

impl Coordinator for ZrhpCoordinator {
    fn submit(
        &mut self,
        req: Request,
        deadline: Option<Duration>,
    ) -> Result<RequestId, CoordError> {
        if self.shared.queued.load(Ordering::Relaxed) >= COMMAND_CAP {
            return Err(CoordError::Busy);
        }
        let cmd = self.command(req, deadline)?;
        self.next_id = self.next_id.wrapping_add(1);
        let id = RequestId(self.next_id);
        let n = self.shared.queued.fetch_add(1, Ordering::Relaxed) + 1;
        // Only `submit` raises the mark. Not `fetch_max`: the Xtensa LLVM
        // backend of Rust 1.90 miscompiles it ("Undefined temporary symbol").
        if n > self.shared.high_water.load(Ordering::Relaxed) {
            self.shared.high_water.store(n, Ordering::Relaxed);
        }
        if !self.shared.inbox.send(PumpMsg::Cmd(id, cmd)) {
            self.shared.queued.fetch_sub(1, Ordering::Relaxed);
            return Err(CoordError::LinkDown);
        }
        Ok(id)
    }

    fn cancel(&mut self, id: RequestId) {
        let mut c = self.shared.cancels.lock().unwrap();
        if id.0 > c.taken && !c.ids.contains(&id.0) {
            c.ids.push(id.0);
        }
    }

    fn status(&self) -> CoordStatus {
        status::status(&self.hub, &self.shared.facts)
    }

    fn permit_join_s(&self) -> u32 {
        self.hub.permit_join_remaining()
    }
}

impl Drop for ZrhpCoordinator {
    fn drop(&mut self) {
        self.shared.inbox.send(PumpMsg::Stop);
        // A pump waiting for room in the queue returns.
        self.events.close();
    }
}

/// [`RadioControl`] of the host core: PTA coexistence, re-applied by the
/// lifecycle in every resume. Thread-safe; the firmware calls it from its
/// Wi-Fi callbacks.
#[derive(Clone)]
pub struct ZrhpRadio(pub Hub);

impl RadioControl for ZrhpRadio {
    fn set_coex(&self, on: bool) -> Result<(), CoordError> {
        self.0.set_coex(on).map_err(coord_error)
    }
}

/// `EVT_APS_DATA_CONFIRM.flags` bit0: the NCP received the APS ACK (ZRHP
/// 7.3: the confirm of a unicast with `tx_options` bit0 waits for it).
const CONFIRM_ACK_RECEIVED: u8 = 0x01;
/// Offset of `flags` in `EVT_APS_DATA_CONFIRM` (`req_tid`, `status`,
/// `zb_status`, `aps_counter`, `dst_nwk`, `flags`, `elapsed_ms`).
const CONFIRM_FLAGS: usize = 7;

/// The outcome of an `APS_DATA_REQUEST` (design §4), as the EZSP and ZNP
/// backends map theirs: confirm status 0 → `Delivered` when the NCP
/// received the APS ACK (flags bit0), else `Sent` (a broadcast, a
/// groupcast, a unicast without APS ACK: the MAC/NWK transmission only);
/// another confirm status → `NotDelivered` with the `zb_status` (`legacy`:
/// the numbering of NCP images up to 0.1.1); a success without a confirm →
/// `Sent`; an NCP status → `Refused`; no confirm in time →
/// `Unknown(Timeout)`; anything else → `Unknown`.
pub fn aps_terminal(r: Result<Outcome, Error>, legacy: bool) -> Terminal {
    match r {
        Ok(o) => match (
            o.reply.status(),
            o.confirm.as_ref().and_then(|c| c.payload.get(2..4)),
        ) {
            (Status::Success, Some(&[0, _])) => {
                let flags = o.confirm.as_ref().and_then(|c| c.payload.get(CONFIRM_FLAGS));
                if flags.is_some_and(|f| f & CONFIRM_ACK_RECEIVED != 0) {
                    Terminal::Delivered
                } else {
                    Terminal::Sent
                }
            }
            (Status::Success, Some(&[_, zb])) => zrhp_not_delivered(zb, legacy),
            (Status::Success, _) => Terminal::Sent,
            (s, _) => Terminal::Refused(engine_error(Error::Status(s))),
        },
        // Accepted but no confirm in time (a long-polling child).
        Err(Error::Timeout) => Terminal::Unknown(CoordError::Timeout),
        Err(e) => Terminal::Unknown(coord_error(e)),
    }
}

fn inventory(inv: crate::inventory::Inventory) -> Inventory {
    Inventory {
        devices: inv
            .devices
            .into_iter()
            .map(|d| InventoryDevice {
                ieee: u64::from_le_bytes(d.ieee),
                nwk: (d.nwk != 0xFFFF).then_some(d.nwk),
                capability: d.capability,
                device_type: d.device_type,
            })
            .collect(),
        unsupported: inv.unsupported,
    }
}

/// An APS request on the wire.
struct Inflight {
    id: RequestId,
    ticket: Ticket,
    dst: ApsDst,
    /// Completed with a confirm: its event has not come through yet.
    done: Option<(Result<Outcome, Error>, Instant)>,
    /// Until the NCP took it: the request, to send again after a `BUSY`.
    again: Option<Cmd>,
}

pub(crate) struct Pump {
    hub: Hub,
    events: Arc<EventQueue>,
    shared: Arc<Shared>,
    /// Hub endpoints still to register.
    endpoints: Vec<EndpointRecord>,
    endpoint_retry: Option<Instant>,
    /// Epoch of the session announced up.
    up: Option<u32>,
    /// The link session it is (its generation).
    up_link: Option<u32>,
    inflight: Vec<Inflight>,
    /// APS requests waiting, in order, for a slot of the NCP.
    held: Vec<(RequestId, Cmd)>,
    /// `max_aps_inflight` of the last session that reported it.
    aps_slots: Option<usize>,
    /// After a `BUSY`: no APS request goes out before this.
    busy_until: Option<Instant>,
    /// The control request on the wire, if any.
    control: Option<Control>,
    /// A message taken just before a control operation started (the
    /// endpoints' registration at a new session): handled after it.
    stashed: Option<PumpMsg>,
    /// Hub endpoints that failed this round, registered again after
    /// [`ENDPOINT_RETRY`].
    endpoints_failed: Vec<EndpointRecord>,
    /// Events the application's full queue did not take yet, in order.
    parked: VecDeque<(CoordEvent, Heard)>,
}

/// Like a channel receiver going: queued messages are dropped and later
/// sends fail (the NCP subscriber unsubscribes, `submit` says `LinkDown`).
impl Drop for Pump {
    fn drop(&mut self) {
        self.shared.inbox.close();
    }
}

impl Pump {
    /// Runs the pump until it has nothing to do now (or after
    /// [`DRIVE_BATCH`] messages: [`Drive::More`]). Called by the
    /// lifecycle's thread between the driver's events, when woken and at
    /// least every [`POLL`]; it never waits. Out of line: its frame is not
    /// on the lifecycle's own paths.
    #[inline(never)]
    pub(crate) fn drive(&mut self) -> Drive {
        self.shared.inbox.woken.store(false, Ordering::SeqCst);
        for _ in 0..DRIVE_BATCH {
            let step = self.step();
            if self.inflight.is_empty() {
                self.inflight.shrink_to(APS_KEEP);
            }
            if self.held.is_empty() {
                self.held.shrink_to(APS_KEEP);
            }
            #[cfg(test)]
            self.shared.room.store(
                self.inflight.capacity() + self.held.capacity(),
                Ordering::SeqCst,
            );
            match step {
                Step::Progress => {}
                Step::Idle => return Drive::Idle,
                Step::Stop => {
                    debug!("zrhp: pump stopped");
                    return Drive::Stopped;
                }
            }
        }
        Drive::More
    }

    /// One message, a control request's outcome or the pump's timers.
    fn step(&mut self) -> Step {
        match self.flush_parked() {
            None => return Step::Stop,
            // Nothing passes an event the application has not taken.
            Some(false) => return Step::Idle,
            Some(true) => {}
        }
        if self.control.is_some() {
            // Nothing passes a control request: its outcome first, or a
            // stop when the coordinator went (its outcome has no one to
            // go to).
            if self.events.is_closed() || !self.poll_control() {
                return Step::Stop;
            }
            return if self.control.is_some() { Step::Idle } else { Step::Progress };
        }
        let msg = match self.stashed.take() {
            Some(m) => Some(m),
            None => self.shared.inbox.try_recv(),
        };
        // The session as it is now: `Up` goes before whatever the NCP sent
        // in the new session.
        if !self.session() {
            return Step::Stop;
        }
        if self.control.is_some() {
            // The endpoints' registration started: the message waits.
            self.stashed = msg;
            return Step::Progress;
        }
        // `ZrhpCoordinator` sends `Stop` when it goes: no sender is ever
        // gone without one.
        let Some(msg) = msg else {
            return if self.replies(true) && self.release() { Step::Idle } else { Step::Stop };
        };
        // Nothing more reaches the NCP once the coordinator is gone.
        if self.events.is_closed() {
            return Step::Stop;
        }
        // Outcomes the driver had before this message came.
        if !self.replies(false) {
            return Step::Stop;
        }
        if self.message(msg) { Step::Progress } else { Step::Stop }
    }

    /// One message taken from the queue; `false` stops the pump.
    fn message(&mut self, msg: PumpMsg) -> bool {
        match msg {
            PumpMsg::Stop => false,
            PumpMsg::Ncp(m, at) => self.event(&m, at) && self.release(),
            PumpMsg::Cmd(id, cmd) => {
                if !self.take(id) {
                    self.shared.queued.fetch_sub(1, Ordering::Relaxed);
                    return self.done(id, Terminal::Cancelled);
                }
                if matches!(cmd, Cmd::Aps { .. }) {
                    self.held.push((id, cmd));
                    return self.release();
                }
                // Control requests wait for no APS slot.
                self.shared.queued.fetch_sub(1, Ordering::Relaxed);
                self.command(id, cmd)
            }
        }
    }

    /// Sends the held APS requests, in order, while the NCP has a slot: to
    /// a destination [`Self::occupied`], none (they wait behind it, in
    /// order); to the others, on.
    fn release(&mut self) -> bool {
        if self.busy_until.is_some_and(|t| Instant::now() < t) {
            return true;
        }
        let mut waiting = Vec::new();
        let mut i = 0;
        while i < self.held.len() && self.aps_slot() {
            if let Cmd::Aps { dst, .. } = self.held[i].1 {
                let behind = waiting.contains(&dst);
                if behind || self.occupied(dst) {
                    if !behind {
                        waiting.push(dst);
                    }
                    i += 1;
                    continue;
                }
            }
            let (id, cmd) = self.held.remove(i);
            self.shared.queued.fetch_sub(1, Ordering::Relaxed);
            if !self.command(id, cmd) {
                return false;
            }
        }
        if self.held.is_empty() && self.held.capacity() > INBOX_KEEP {
            self.held.shrink_to(INBOX_KEEP);
        }
        true
    }

    /// A request to `dst` holds the later ones. To a device: until its
    /// outcome (the confirm, a refusal, the confirm timeout, a link reset,
    /// the driver gone), so the NCP has one at a time for it (one frame in
    /// a sleepy child's indirect queue) and retries keep their order. To a
    /// group or a broadcast (no APS ACK): until the NCP answered it.
    fn occupied(&self, dst: ApsDst) -> bool {
        let unicast = match dst {
            ApsDst::Nwk(nwk) => nwk < 0xFFF8,
            ApsDst::Ieee(_) => true,
            ApsDst::Group(_) => false,
        };
        self.inflight
            .iter()
            .any(|f| f.dst == dst && f.done.is_none() && (unicast || !f.ticket.accepted()))
    }

    /// Whether the NCP takes one more APS request: fewer not yet answered
    /// than its `max_aps_inflight` (none known: no limit).
    fn aps_slot(&self) -> bool {
        self.aps_slots.is_none_or(|n| {
            self.inflight
                .iter()
                .filter(|f| f.done.is_none() && !f.ticket.accepted())
                .count()
                < n
        })
    }

    /// Hands `ev` to the application, or parks it while its queue is full
    /// (behind any parked already); `false` once the queue is closed.
    fn emit(&mut self, ev: CoordEvent) -> bool {
        self.emit_heard(ev, Heard::now(0))
    }

    /// [`Self::emit`] of an event received at `heard`.
    fn emit_heard(&mut self, ev: CoordEvent, heard: Heard) -> bool {
        if !self.parked.is_empty() {
            self.parked.push_back((ev, heard));
            return true;
        }
        match self.events.try_push_heard(ev, heard) {
            Ok(()) => true,
            Err(_) if self.events.is_closed() => false,
            Err(ev) => {
                self.parked.push_back((ev, heard));
                true
            }
        }
    }

    /// The parked events, in order: `Some(true)` once all are out,
    /// `Some(false)` while the queue is still full, `None` once closed.
    fn flush_parked(&mut self) -> Option<bool> {
        while let Some((ev, heard)) = self.parked.pop_front() {
            if let Err(ev) = self.events.try_push_heard(ev, heard) {
                if self.events.is_closed() {
                    return None;
                }
                self.parked.push_front((ev, heard));
                return Some(false);
            }
        }
        if self.parked.capacity() > APS_KEEP {
            self.parked.shrink_to(APS_KEEP);
        }
        Some(true)
    }

    fn done(&mut self, id: RequestId, t: Terminal) -> bool {
        self.emit(CoordEvent::Done { id, t })
    }

    /// `false` when request `id` was cancelled.
    fn take(&self, id: RequestId) -> bool {
        let mut c = self.shared.cancels.lock().unwrap();
        c.taken = id.0;
        let before = c.ids.len();
        c.ids.retain(|x| *x != id.0);
        c.ids.len() == before
    }

    /// Session changes: the hub endpoints, then `Up`; `Down` when the
    /// session is gone.
    fn session(&mut self) -> bool {
        let c = self.hub.client();
        let link = c.generation();
        let current = c.session();
        if let Some(s) = &current {
            self.aps_slots = s
                .negotiated
                .capacity(capacity::MAX_APS_INFLIGHT)
                .map(|n| n.max(1) as usize);
        }
        let session = current.filter(|_| c.state() == SessionState::Ready);
        let epoch = session.as_ref().map(|s| s.link.peer_cookie);
        if self.up.is_some() && self.up != epoch {
            (self.up, self.up_link) = (None, None);
            if !self.emit(CoordEvent::Session(Box::new(SessionEvent::Down))) {
                return false;
            }
        }
        let (Some(s), Some(epoch)) = (session, epoch) else {
            return true;
        };
        if self.up.is_some() {
            // The link was lost and is back before the pump saw it.
            self.up_link = Some(link);
            return true;
        }
        if !self.register() {
            return true;
        }
        self.up = Some(epoch);
        self.up_link = Some(link);
        let (info, caps) = self.shared.facts.of(&s);
        self.emit(CoordEvent::Session(Box::new(SessionEvent::Up {
            epoch,
            info,
            caps,
        })))
    }

    /// The hub endpoints the store lacks are added (once per process):
    /// `true` once all are, else their registration runs (a control
    /// operation) or waits for its retry.
    fn register(&mut self) -> bool {
        if self.endpoints.is_empty() {
            return true;
        }
        if self.endpoint_retry.is_some_and(|t| Instant::now() < t) {
            return false;
        }
        let rest = std::mem::take(&mut self.endpoints);
        self.next_endpoint(rest);
        self.endpoints.is_empty() && self.control.is_none()
    }

    /// Registers the first of `rest` the store lacks (those it has are
    /// done), as a control operation; with none left, the failed ones wait
    /// for their retry.
    #[inline(never)]
    fn next_endpoint(&mut self, mut rest: Vec<EndpointRecord>) {
        let known = self.hub.store_state().endpoints;
        while !rest.is_empty() {
            let ep = rest.remove(0);
            let stored = known.get(&ep.ep);
            if stored == Some(&ep) {
                info!("zrhp: hub endpoint {} registered", ep.ep);
                continue;
            }
            // Another image's descriptor (e.g. with OTA Upgrade): the NCP
            // replaces an endpoint with the same number.
            if stored.is_some() {
                info!("zrhp: hub endpoint {} differs from the stored one: registered again", ep.ep);
            }
            let started = crate::lifecycle::endpoint_request(&ep).and_then(|payload| {
                self.start(ids::NWK_ADD_ENDPOINT, payload, crate::lifecycle::endpoint_opts())
            });
            match started {
                Ok(ticket) => {
                    self.control = Some(Control { id: None, op: Op::Endpoint { ep, rest }, ticket });
                    return;
                }
                Err(e) => {
                    warn!("zrhp: NWK_ADD_ENDPOINT {}: {e}", ep.ep);
                    self.endpoints_failed.push(ep);
                }
            }
        }
        self.endpoints = std::mem::take(&mut self.endpoints_failed);
        self.endpoint_retry = (!self.endpoints.is_empty()).then(|| Instant::now() + ENDPOINT_RETRY);
    }

    /// Sends a control request, its ticket ringing the pump's inbox.
    fn start(&self, msg_id: u16, payload: Vec<u8>, opts: CallOpts) -> Result<Ticket, Error> {
        let shared = self.shared.clone();
        let bell: crate::transport::Bell = Arc::new(move || shared.inbox.ring());
        self.hub.client().start_rung(msg_id, payload, opts, bell)
    }

    /// The pending control request, if its outcome is there: its next step
    /// goes out, or its outcome is emitted. `false` stops the pump.
    #[inline(never)]
    fn poll_control(&mut self) -> bool {
        let Some(c) = self.control.as_ref() else { return true };
        let Some(r) = c.ticket.try_wait() else { return true };
        let Control { id, op, .. } = self.control.take().unwrap();
        let t = match op {
            Op::Gp { remote } => match success(r) {
                Ok(out) => {
                    // The ZCL TSN the NCP used, which its EVT_GP_REMOTE_* carries.
                    let p = Progress::Accepted {
                        zcl_tsn: out.reply.payload.get(1).copied(),
                    };
                    if remote && let Some(id) = id && !self.emit(CoordEvent::Progress { id, p }) {
                        return false;
                    }
                    Terminal::Done(Reply::None)
                }
                Err(e) => control_outcome(Err(e)),
            },
            Op::Group | Op::ManufacturerCode => control_outcome(success(r).map(|_| ())),
            Op::PermitJoin { secs, target, only } => {
                let r = success(r).map(|_| ());
                if r.is_ok() {
                    self.hub.permit_join_applied(secs, target, only);
                }
                control_outcome(r)
            }
            Op::Remove { ieee, invalidate } => {
                let msg_id = if invalidate.is_some() { ids::NWK_REMOVE_DEVICE } else { ids::TBL_INVALIDATE };
                match crate::lifecycle::purge_tolerated(msg_id, &ieee, success(r).map(|_| ())) {
                    Ok(()) => match invalidate {
                        // It joined between the two requests: not that one.
                        Some(_) if self.hub.joined_again(ieee, None) => control_outcome(Ok(())),
                        Some(payload) => match self.start(ids::TBL_INVALIDATE, payload, CallOpts::default()) {
                            Ok(ticket) => {
                                self.control = Some(Control { id, op: Op::Remove { ieee, invalidate: None }, ticket });
                                return true;
                            }
                            Err(e) => control_outcome(Err(e)),
                        },
                        None => control_outcome(Ok(())),
                    },
                    Err(e) => control_outcome(Err(e)),
                }
            }
            Op::Inventory(mut reader) => {
                let r = reader.answer(success(r).map(|o| o.reply)).map(|()| reader.request());
                match r {
                    Ok(Some((msg_id, payload))) => {
                        match self.start(msg_id, payload, crate::inventory::inventory_opts()) {
                            Ok(ticket) => {
                                self.control = Some(Control { id, op: Op::Inventory(reader), ticket });
                                return true;
                            }
                            Err(e) => inventory_outcome(&self.hub, Err(e)),
                        }
                    }
                    Ok(None) => inventory_outcome(&self.hub, Ok(reader.finish())),
                    Err(e) => inventory_outcome(&self.hub, Err(e)),
                }
            }
            Op::Endpoint { ep, rest } => {
                match success(r) {
                    Ok(_) => {
                        info!("zrhp: hub endpoint {} registered", ep.ep);
                        self.hub.endpoint_added(ep);
                    }
                    Err(e) => {
                        warn!("zrhp: NWK_ADD_ENDPOINT {}: {e}", ep.ep);
                        self.endpoints_failed.push(ep);
                    }
                }
                self.next_endpoint(rest);
                return true;
            }
        };
        match id {
            Some(id) => self.done(id, t),
            None => true,
        }
    }

    /// Emits the outcomes of APS requests a response (or the driver)
    /// decided; parks those a confirm decided until their event comes.
    /// `idle`: the queue is empty, so a confirm parked for long is not
    /// coming (the time the pump spent blocked does not count otherwise).
    fn replies(&mut self, idle: bool) -> bool {
        let mut i = 0;
        while i < self.inflight.len() {
            let f = &mut self.inflight[i];
            if f.again.is_some() && f.ticket.accepted() {
                f.again = None;
            }
            if f.done.is_none()
                && let Some(r) = f.ticket.try_wait()
            {
                if matches!(&r, Ok(o) if o.confirm.is_some()) {
                    f.done = Some((r, Instant::now()));
                } else {
                    let f = self.inflight.remove(i);
                    // The NCP's queue was full: back to its place (held is
                    // in submission order), again shortly.
                    if let (
                        Ok(o),
                        Some(Cmd::Aps {
                            payload,
                            timeout,
                            busy,
                            dst,
                            heard,
                        }),
                    ) = (&r, f.again)
                        && o.reply.status() == Status::Busy
                        && busy < BUSY_TRIES
                    {
                        self.shared.queued.fetch_add(1, Ordering::Relaxed);
                        let at = self.held.partition_point(|(id, _)| id.0 < f.id.0);
                        let busy = busy + 1;
                        self.held.insert(
                            at,
                            (
                                f.id,
                                Cmd::Aps {
                                    payload,
                                    timeout,
                                    busy,
                                    dst,
                                    heard,
                                },
                            ),
                        );
                        self.busy_until = Some(Instant::now() + BUSY_RETRY);
                        continue;
                    }
                    if !self.finish(f.id, f.ticket.tid, r) {
                        return false;
                    }
                    continue;
                }
            }
            // The event should have come by now.
            if idle
                && f.done
                    .as_ref()
                    .is_some_and(|(_, at)| at.elapsed() >= CONFIRM_SLACK)
            {
                let f = self.inflight.remove(i);
                if let Some((r, _)) = f.done
                    && !self.finish(f.id, f.ticket.tid, r)
                {
                    return false;
                }
                continue;
            }
            i += 1;
        }
        true
    }

    fn finish(&mut self, id: RequestId, tid: u16, r: Result<Outcome, Error>) -> bool {
        // zigbee-rs NCP images up to 0.1.1 number APS statuses off by one.
        let legacy = self
            .hub
            .client()
            .session()
            .is_some_and(|s| legacy_zb_status(&s.negotiated.fw));
        let t = aps_terminal(r, legacy);
        if let Terminal::NotDelivered(e) | Terminal::Refused(e) | Terminal::Unknown(e) = &t {
            debug!("APS_DATA_REQUEST tid {tid}: {e}");
        }
        self.done(id, t)
    }

    /// Out of line: the decoding of an NCP event (`convert::coord_event`)
    /// stays off the frame of the pump's loop, under its requests' paths.
    #[inline(never)]
    fn event(&mut self, m: &Message, at: Heard) -> bool {
        if m.msg_id == ids::EVT_APS_DATA_CONFIRM {
            let i = self
                .inflight
                .iter()
                .position(|f| matches!(&f.done, Some((Ok(o), _)) if o.confirm.as_ref() == Some(m)));
            return match i.map(|i| self.inflight.remove(i)) {
                Some(Inflight {
                    id,
                    ticket,
                    done: Some((r, _)),
                    ..
                }) => self.finish(id, ticket.tid, r),
                _ => true,
            };
        }
        match convert::coord_event(m, at) {
            Some(ev) => self.emit_heard(ev, at),
            None => true,
        }
    }

    /// The session a press received at `heard` may go out in: the present
    /// one, if the press came in it and is not old.
    fn press_session(&self, heard: Heard) -> Option<u32> {
        self.up_link.filter(|s| *s == heard.session() && heard.age() <= PRESS_MAX_AGE)
    }

    fn command(&mut self, id: RequestId, cmd: Cmd) -> bool {
        let hub = &self.hub;
        let t = match cmd {
            Cmd::Aps {
                payload,
                timeout,
                busy,
                dst,
                heard,
            } => {
                let session = heard.map(|at| self.press_session(at));
                if session == Some(None) {
                    warn!("zrhp: a press is dropped: it is old or of an earlier session");
                    return self.done(id, Terminal::Refused(CoordError::LinkDown));
                }
                let opts = CallOpts {
                    confirm: Some(Confirm::aps(timeout)),
                    session: session.flatten(),
                    ..CallOpts::default()
                };
                return match hub
                    .client()
                    .start(ids::APS_DATA_REQUEST, payload.clone(), opts)
                {
                    Ok(ticket) => {
                        self.inflight.push(Inflight {
                            id,
                            ticket,
                            dst,
                            done: None,
                            // A press goes once.
                            again: heard.is_none().then_some(Cmd::Aps {
                                payload,
                                timeout,
                                busy,
                                dst,
                                heard,
                            }),
                        });
                        true
                    }
                    Err(e) => self.done(id, Terminal::Unknown(coord_error(e))),
                };
            }
            Cmd::Gp {
                msg_id,
                payload,
                remote,
                opts,
            } => self.start(msg_id, payload, opts).map(|t| (Op::Gp { remote }, t)),
            Cmd::Group {
                op,
                group,
                endpoint,
            } => crate::driver::encode_body(&zigbee_zrhp::msg::network::NwkGroupMembership { op, group, ep: endpoint })
                .and_then(|p| self.start(ids::NWK_GROUP_MEMBERSHIP, p, CallOpts::default()))
                .map(|t| (Op::Group, t)),
            Cmd::ManufacturerCode(code) => {
                crate::driver::encode_body(&zigbee_zrhp::msg::network::NwkSetManufacturerCode { code })
                    .and_then(|p| self.start(ids::NWK_SET_MANUFACTURER_CODE, p, CallOpts::default()))
                    .map(|t| (Op::ManufacturerCode, t))
            }
            // Behind its new join under another address: not that one.
            Cmd::Remove { nwk, ieee } if hub.joined_again(ieee, Some(nwk)) => return self.done(id, control_outcome(Ok(()))),
            Cmd::Remove { nwk, ieee } => hub.purge_requests(nwk, ieee).and_then(|[(id, remove), (_, invalidate)]| {
                self.start(id, remove, CallOpts::default())
                    .map(|t| (Op::Remove { ieee, invalidate: Some(invalidate) }, t))
            }),
            Cmd::PermitJoin { secs, target, only } => hub
                .permit_join_request(secs, target, only)
                .and_then(|(p, only)| {
                    self.start(ids::NWK_PERMIT_JOIN, p, CallOpts::default())
                        .map(|t| (Op::PermitJoin { secs, target, only }, t))
                }),
            Cmd::Inventory => {
                let reader = Box::<crate::inventory::Reader>::default();
                let started = match reader.request() {
                    Some((msg_id, p)) => self.start(msg_id, p, crate::inventory::inventory_opts()),
                    None => return self.done(id, inventory_outcome(hub, Ok(reader.finish()))),
                };
                match started {
                    Ok(t) => Ok((Op::Inventory(reader), t)),
                    Err(e) => return self.done(id, inventory_outcome(hub, Err(e))),
                }
            }
        };
        match t {
            Ok((op, ticket)) => {
                self.control = Some(Control { id: Some(id), op, ticket });
                true
            }
            Err(e) => self.done(id, control_outcome(Err(e))),
        }
    }

}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use crate::lifecycle::FormRequest;
    use crate::store::Store;
    use crate::tests::{T, start};
    use hub_coord::{ApsDst, ApsRequest, GpRequest, TxOptions};
    use zigbee_zrhp::codec::Bytes16;
    use zigbee_zrhp::msg::data::EvtApsDataIndication;

    fn rig() -> (Hub, crate::sim::SimNcp, ZrhpCoordinator, Arc<EventQueue>) {
        let (hub, sim) = start(Store::volatile());
        assert!(hub.wait_ready(T));
        hub.form(FormRequest::default()).unwrap();
        sim.with(|s| s.trace = Some(Vec::new()));
        let q = Arc::new(EventQueue::new(hub_coord::EVENT_SLOTS, Box::new(|| {})));
        let coord = ZrhpCoordinator::start(hub.clone(), BackendConfig::default(), q.clone());
        (hub, sim, coord, q)
    }

    /// Events until `stop` holds for one of them.
    fn events_until(q: &EventQueue, stop: impl Fn(&CoordEvent) -> bool) -> Vec<CoordEvent> {
        let mut got = Vec::new();
        let t = Instant::now();
        while !got.iter().any(&stop) {
            assert!(t.elapsed() < T, "{got:?}");
            q.drain(usize::MAX, |e| got.push(e));
            thread::sleep(Duration::from_millis(5));
        }
        got
    }

    fn sent(sim: &crate::sim::SimNcp, id: u16) -> usize {
        sim.with(|s| {
            s.trace
                .as_ref()
                .unwrap()
                .iter()
                .filter(|(m, _)| *m == id)
                .count()
        })
    }

    fn aps() -> Request {
        Request::Aps(ApsRequest {
            dst: ApsDst::Nwk(0x1234),
            dst_ep: 1,
            src_ep: 1,
            profile: 0x0104,
            cluster: 6,
            payload: vec![0x01, 0x07, 0x01],
            options: TxOptions {
                ack: true,
                ..TxOptions::default()
            },
        })
    }

    fn gp_config() -> Request {
        Request::Gp(GpRequest::SinkConfig {
            mode: 1,
            communication_mode: 2,
            group: 0x0B84,
            exit_mode: 2,
            window_s: 180,
            security_level: 0,
            groupcast_radius: 0,
        })
    }

    fn done(ev: &CoordEvent, want: RequestId) -> bool {
        matches!(ev, CoordEvent::Done { id, .. } if *id == want)
    }

    #[test]
    fn the_inbox_keeps_order_and_closes_like_a_dropped_receiver() {
        let inbox = Inbox::default();
        assert!(inbox.try_recv().is_none());
        assert!(inbox.send(PumpMsg::Stop));
        assert!(inbox.send(PumpMsg::Cmd(RequestId(1), Cmd::Inventory)));
        assert!(matches!(inbox.try_recv(), Some(PumpMsg::Stop)));
        // Closing drops what is queued; later sends fail.
        inbox.close();
        assert!(inbox.try_recv().is_none());
        assert!(!inbox.send(PumpMsg::Stop));
    }

    #[test]
    fn a_drained_inbox_gives_back_the_buffer_of_a_burst() {
        let inbox = Inbox::default();
        for i in 0..COMMAND_CAP as u32 {
            assert!(inbox.send(PumpMsg::Cmd(RequestId(i), Cmd::Inventory)));
        }
        assert!(inbox.q.lock().unwrap().msgs.capacity() >= COMMAND_CAP);
        for i in 0..COMMAND_CAP as u32 {
            let m = inbox.try_recv();
            assert!(matches!(m, Some(PumpMsg::Cmd(RequestId(id), _)) if id == i));
        }
        assert!(inbox.try_recv().is_none());
        assert!(inbox.q.lock().unwrap().msgs.capacity() <= INBOX_KEEP);
        // Still usable.
        assert!(inbox.send(PumpMsg::Stop));
        assert!(matches!(inbox.try_recv(), Some(PumpMsg::Stop)));
    }

    /// A removal purges the device from the NCP's `DEVICE` table
    /// (`TBL_INVALIDATE`) and the host store's records even when the NCP
    /// does not implement `NWK_REMOVE_DEVICE` (the zigbee-rs NCP): the
    /// inventory no longer lists it; a child entry the NCP keeps does.
    #[test]
    fn a_removal_purges_the_ncps_table_and_the_store_record() {
        use zigbee_zrhp::msg::network::EvtDeviceJoined;
        let (hub, sim, mut coord, q) = rig();
        events_until(
            &q,
            |e| matches!(e, CoordEvent::Session(s) if matches!(**s, SessionEvent::Up { .. })),
        );
        let (gone, child) = (0x00158d0001a2b3c4u64, 0x00158d0001a2b3c5u64);
        for (ieee, nwk) in [(gone, 0x1234), (child, 0x2345)] {
            let ev = EvtDeviceJoined {
                nwk,
                ieee: Ieee::from_u64(ieee),
                parent_nwk: 0,
                join_type: 0,
                capability: 0x80,
                decision: 0,
            };
            sim.inject_event(
                ids::EVT_DEVICE_JOINED,
                crate::driver::encode_body(&ev).unwrap(),
            );
        }
        let t = Instant::now();
        while hub.store_state().devices.len() < 2 {
            assert!(t.elapsed() < T);
            thread::sleep(Duration::from_millis(5));
        }
        sim.with(|s| {
            s.table_devices = vec![
                (gone.to_le_bytes(), 0x1234, None),
                (child.to_le_bytes(), 0x2345, Some(0x80)),
            ];
            s.children = Some(vec![(child.to_le_bytes(), 0x2345, 0x80)]);
            s.unsupported.push(ids::NWK_REMOVE_DEVICE);
        });
        let ieees = |coord: &mut ZrhpCoordinator, q: &EventQueue| {
            let id = coord.submit(Request::DeviceInventory, None).unwrap();
            let evs = events_until(q, |e| done(e, id));
            match evs.into_iter().find(|e| done(e, id)) {
                Some(CoordEvent::Done {
                    t: Terminal::Done(Reply::Inventory(inv)),
                    ..
                }) => inv.devices.iter().map(|d| d.ieee).collect::<Vec<_>>(),
                e => panic!("{e:?}"),
            }
        };
        assert_eq!(ieees(&mut coord, &q), [gone, child]);
        for (ieee, nwk) in [(gone, 0x1234), (child, 0x2345)] {
            let id = coord
                .submit(
                    Request::RemoveDevice {
                        ieee,
                        nwk: Some(nwk),
                    },
                    None,
                )
                .unwrap();
            let evs = events_until(&q, |e| done(e, id));
            assert!(
                evs.iter().any(|e| matches!(e, CoordEvent::Done { id: i, t: Terminal::Done(Reply::None) } if *i == id)),
                "{evs:?}"
            );
        }
        assert_eq!(sent(&sim, ids::NWK_REMOVE_DEVICE), 2);
        assert_eq!(sent(&sim, ids::TBL_INVALIDATE), 2);
        assert!(hub.store_state().devices.is_empty());
        assert_eq!(
            sim.state().table_devices,
            [(child.to_le_bytes(), 0x2345, Some(0x80))],
            "the child entry stays"
        );
        assert_eq!(ieees(&mut coord, &q), [child]);
        drop(coord);
        hub.shutdown();
        sim.stop();
    }

    /// A purge of the association before, behind the device's new join
    /// under another address, touches nothing.
    #[test]
    fn a_purge_behind_a_new_join_is_dropped() {
        use zigbee_zrhp::msg::network::EvtDeviceJoined;
        let (hub, sim, mut coord, q) = rig();
        events_until(
            &q,
            |e| matches!(e, CoordEvent::Session(s) if matches!(**s, SessionEvent::Up { .. })),
        );
        let ieee = 0x00158d0001a2b3c9u64;
        for nwk in [0x5678, 0x5679] {
            let ev = EvtDeviceJoined {
                nwk,
                ieee: Ieee::from_u64(ieee),
                parent_nwk: 0,
                join_type: 0,
                capability: 0x8E,
                decision: 0,
            };
            sim.inject_event(ids::EVT_DEVICE_JOINED, crate::driver::encode_body(&ev).unwrap());
        }
        events_until(&q, |e| matches!(e, CoordEvent::DeviceJoined { nwk: 0x5679, .. }));
        for (nwk, purges) in [(0x5678, 0), (0x5679, 1)] {
            let req = Request::RemoveDevice { ieee, nwk: Some(nwk) };
            let id = coord.submit(req, None).unwrap();
            events_until(&q, |e| done(e, id));
            assert_eq!(sent(&sim, ids::NWK_REMOVE_DEVICE), purges, "0x{nwk:04X}");
            assert_eq!(sent(&sim, ids::TBL_INVALIDATE), purges);
            assert_eq!(hub.store_state().devices.len(), 1 - purges);
        }
        drop(coord);
        hub.shutdown();
        sim.stop();
    }

    /// A child the NCP dropped after a timeout (`EVT_DEVICE_LEFT` reason
    /// 4, flags 0) keeps its host store record and reaches the engine as
    /// `aged_out`; a leave without the rejoin flag drops the record, unless
    /// it names an address the device left for another (it rejoined before
    /// the leave of its old one was reported).
    #[test]
    fn an_aged_out_child_keeps_its_store_record() {
        use zigbee_zrhp::msg::network::{EvtDeviceJoined, EvtDeviceLeft};
        let (hub, sim, coord, q) = rig();
        events_until(
            &q,
            |e| matches!(e, CoordEvent::Session(s) if matches!(**s, SessionEvent::Up { .. })),
        );
        let (router, gone, moved) = (
            0x00158d0001a2b3c6u64,
            0x00158d0001a2b3c7u64,
            0x00158d0001a2b3c8u64,
        );
        for (ieee, nwk, join_type) in [
            (router, 0x3456, 0),
            (gone, 0x4567, 0),
            (moved, 0x5678, 0),
            (moved, 0x5679, 1),
        ] {
            let ev = EvtDeviceJoined {
                nwk,
                ieee: Ieee::from_u64(ieee),
                parent_nwk: 0,
                join_type,
                capability: 0x8E,
                decision: 0,
            };
            sim.inject_event(
                ids::EVT_DEVICE_JOINED,
                crate::driver::encode_body(&ev).unwrap(),
            );
        }
        let t = Instant::now();
        while hub
            .store_state()
            .devices
            .get(&moved.to_le_bytes())
            .is_none_or(|d| d.nwk != 0x5679)
        {
            assert!(t.elapsed() < T);
            thread::sleep(Duration::from_millis(5));
        }
        for (ieee, nwk, flags, reason) in [
            (router, 0x3456, 0, 4),
            (moved, 0x5678, 4, 2),
            (gone, 0x4567, 0, 1),
        ] {
            let ev = EvtDeviceLeft {
                nwk,
                ieee: Ieee::from_u64(ieee),
                flags,
                reason,
            };
            sim.inject_event(
                ids::EVT_DEVICE_LEFT,
                crate::driver::encode_body(&ev).unwrap(),
            );
        }
        let evs = events_until(
            &q,
            |e| matches!(e, CoordEvent::DeviceLeft { ieee, .. } if *ieee == gone),
        );
        let left: Vec<_> = evs
            .iter()
            .filter_map(|e| match e {
                CoordEvent::DeviceLeft { ieee, aged_out, .. } => Some((*ieee, *aged_out)),
                _ => None,
            })
            .collect();
        assert_eq!(left, [(router, true), (moved, false), (gone, false)]);
        let t = Instant::now();
        while hub.store_state().devices.len() > 2 {
            assert!(t.elapsed() < T);
            thread::sleep(Duration::from_millis(5));
        }
        let mut kept: Vec<_> = hub.store_state().devices.keys().copied().collect();
        kept.sort();
        assert_eq!(kept, [router.to_le_bytes(), moved.to_le_bytes()]);
        drop(coord);
        hub.shutdown();
        sim.stop();
    }

    #[test]
    fn submit_never_waits_and_control_requests_are_barriers() {
        let (hub, sim, mut coord, q) = rig();
        events_until(
            &q,
            |e| matches!(e, CoordEvent::Session(s) if matches!(**s, SessionEvent::Up { .. })),
        );
        sim.with(|s| s.stall = Some(ids::GP_SINK_CONFIG));
        let t = Instant::now();
        let gp = coord
            .submit(gp_config(), Some(Duration::from_millis(600)))
            .unwrap();
        let first = coord.submit(aps(), None).unwrap();
        let cancelled = coord.submit(aps(), None).unwrap();
        coord.cancel(cancelled);
        assert!(t.elapsed() < Duration::from_millis(50), "{:?}", t.elapsed());
        // Nothing passes the unanswered GP request.
        thread::sleep(Duration::from_millis(300));
        assert_eq!(sent(&sim, ids::GP_SINK_CONFIG), 1);
        assert_eq!(sent(&sim, ids::APS_DATA_REQUEST), 0);
        let evs = events_until(&q, |e| done(e, first));
        let outcomes: Vec<_> = evs
            .iter()
            .filter_map(|e| match e {
                CoordEvent::Done { id, t } => Some((*id, t.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            outcomes,
            [
                (gp, Terminal::Unknown(engine_error(Error::Timeout))),
                (cancelled, Terminal::Cancelled),
                (first, Terminal::Delivered),
            ]
        );
        assert_eq!(sent(&sim, ids::APS_DATA_REQUEST), 1);
        assert_eq!(coord.queued().0, 0);
        drop(coord);
        hub.shutdown();
        sim.stop();
    }

    #[test]
    fn aps_outcome_follows_the_indications_the_ncp_sent_before_its_confirm() {
        let (hub, sim) = start(Store::volatile());
        assert!(hub.wait_ready(T));
        hub.form(FormRequest::default()).unwrap();
        // The lifecycle passes the indication on late, after the driver
        // has completed the request with the confirm that followed it.
        hub.subscribe_into(Box::new(|m, _| {
            if m.msg_id == ids::EVT_APS_DATA_INDICATION {
                thread::sleep(Duration::from_millis(300));
            }
            true
        }));
        let q = Arc::new(EventQueue::new(hub_coord::EVENT_SLOTS, Box::new(|| {})));
        let mut coord = ZrhpCoordinator::start(hub.clone(), BackendConfig::default(), q.clone());
        let ind = EvtApsDataIndication {
            dst_mode: 2,
            dst: 0,
            dst_ep: 1,
            src_nwk: 0x1234,
            src_ieee: Ieee::from_u64(0),
            src_ep: 1,
            profile: 0x0104,
            cluster: 6,
            flags: 0,
            lqi: 200,
            rssi: -50,
            last_hop_nwk: 0x1234,
            aps_counter: 1,
            key_source: 0,
            rx_time_ms: 0,
            asdu: Bytes16(&[0x18, 0x01, 0x0B, 0x01, 0x00]),
        };
        sim.inject_event(
            ids::EVT_APS_DATA_INDICATION,
            crate::driver::encode_body(&ind).unwrap(),
        );
        let id = coord.submit(aps(), None).unwrap();
        let evs = events_until(&q, |e| done(e, id));
        let at = |f: &dyn Fn(&CoordEvent) -> bool| evs.iter().position(f).unwrap();
        assert!(
            at(&|e| matches!(e, CoordEvent::Indication(_))) < at(&|e| done(e, id)),
            "{evs:?}"
        );
        drop(coord);
        hub.shutdown();
        sim.stop();
    }

    /// Events until `stop` holds for all of them.
    fn collect(q: &EventQueue, got: &mut Vec<CoordEvent>, stop: impl Fn(&[CoordEvent]) -> bool) {
        let t = Instant::now();
        while !stop(got) {
            assert!(t.elapsed() < T, "{got:?}");
            q.drain(usize::MAX, |e| got.push(e));
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn up(ev: &CoordEvent) -> Option<u32> {
        match ev {
            CoordEvent::Session(s) => match **s {
                SessionEvent::Up { epoch, .. } => Some(epoch),
                _ => None,
            },
            _ => None,
        }
    }

    fn down(ev: &CoordEvent) -> bool {
        matches!(ev, CoordEvent::Session(s) if **s == SessionEvent::Down)
    }

    fn outcome(evs: &[CoordEvent], want: RequestId) -> (usize, &Terminal) {
        evs.iter()
            .enumerate()
            .find_map(|(i, e)| match e {
                CoordEvent::Done { id, t } if *id == want => Some((i, t)),
                _ => None,
            })
            .unwrap()
    }

    /// A request on the wire (`a`, unanswered) and one submitted while the
    /// session is down (`b`, held by the driver) across a session loss;
    /// `lose` ends the session and keeps the next one from negotiating
    /// until the pump has reported it down.
    fn across_a_session_loss(
        lose: impl FnOnce(&Hub, &crate::sim::SimNcp),
    ) -> (
        Vec<CoordEvent>,
        RequestId,
        RequestId,
        u32,
        crate::sim::SimNcp,
    ) {
        let (hub, sim, mut coord, q) = rig();
        let mut evs = Vec::new();
        collect(&q, &mut evs, |e| e.iter().any(|e| up(e).is_some()));
        let epoch = evs.iter().find_map(up).unwrap();
        sim.with(|s| s.stall = Some(ids::APS_DATA_REQUEST));
        let a = coord.submit(aps(), None).unwrap();
        while sent(&sim, ids::APS_DATA_REQUEST) == 0 {
            thread::sleep(Duration::from_millis(5));
        }
        sim.with(|s| s.stall = Some(ids::SYS_NEGOTIATE));
        lose(&hub, &sim);
        let mut evs = Vec::new();
        collect(&q, &mut evs, |e| e.iter().any(down));
        let b = coord.submit(aps(), None).unwrap();
        sim.with(|s| s.stall = None);
        collect(&q, &mut evs, |e| {
            e.iter().filter(|e| done(e, a) || done(e, b)).count() == 2
        });
        drop(coord);
        hub.shutdown();
        sim.stop();
        (evs, a, b, epoch, sim)
    }

    /// ZRHP holds requests across a resync (same NCP cookie): `Down` ends
    /// none of them; after `Up` the one on the wire is sent again (`RETRY`)
    /// and both report their real outcome.
    #[test]
    fn a_resync_holds_requests_and_their_outcomes_follow_up() {
        let (evs, a, b, epoch, sim) = across_a_session_loss(|hub, _| hub.client().reopen());
        let at_up = evs
            .iter()
            .position(|e| up(e) == Some(epoch))
            .expect("up again, same epoch");
        assert!(evs.iter().position(down).unwrap() < at_up, "{evs:?}");
        for id in [a, b] {
            let (i, t) = outcome(&evs, id);
            assert_eq!(t, &Terminal::Delivered, "{evs:?}");
            assert!(i > at_up, "{evs:?}");
        }
        assert!(
            sim.state()
                .requests
                .contains(&(ids::APS_DATA_REQUEST, true)),
            "sent again with RETRY"
        );
    }

    /// After an NCP restart the request on the wire ends unknown (its
    /// outcome is lost with the NCP); the held one is sent after `Up`.
    #[test]
    fn an_ncp_restart_ends_requests_on_the_wire_and_sends_the_others_after_up() {
        let (evs, a, b, epoch, _) = across_a_session_loss(|_, sim| sim.reboot());
        let at_up = evs
            .iter()
            .position(|e| up(e).is_some_and(|e| e != epoch))
            .expect("a new epoch");
        assert!(evs.iter().position(down).unwrap() < at_up, "{evs:?}");
        let (_, t) = outcome(&evs, a);
        assert!(
            matches!(t, Terminal::Unknown(e) if *e.meaning() == CoordError::DeliveryUnknown),
            "{t:?}"
        );
        let (i, t) = outcome(&evs, b);
        assert_eq!((t, i > at_up), (&Terminal::Delivered, true), "{evs:?}");
    }

    fn permit_join() -> Request {
        Request::PermitJoin {
            duration_s: 60,
            target: None,
            install_codes_only: false,
        }
    }

    /// `NWK_SET_MANUFACTURER_CODE` sets the node descriptor's code (the
    /// LUMI join policy of hub-app); a reboot gives the image's back, and an
    /// NCP before the command refuses it as unsupported.
    #[test]
    fn the_manufacturer_code_is_set_and_an_older_ncp_refuses_it() {
        let (hub, sim, mut coord, q) = rig();
        let epoch = events_until(&q, |e| up(e).is_some())
            .iter()
            .find_map(up)
            .unwrap();
        assert!(coord.status().caps.unwrap().manufacturer_code);
        let id = coord
            .submit(Request::ManufacturerCode { code: 0x115F }, None)
            .unwrap();
        let evs = events_until(&q, |e| done(e, id));
        assert!(
            evs.iter().any(|e| matches!(e, CoordEvent::Done { id: i, t: Terminal::Done(Reply::None) } if *i == id)),
            "{evs:?}"
        );
        assert_eq!(sim.with(|s| s.manufacturer_code), Some(0x115F));
        assert_eq!(sent(&sim, ids::NWK_SET_MANUFACTURER_CODE), 1);

        sim.with(|s| s.manufacturer_code = None);
        sim.reboot();
        events_until(&q, |e| up(e).is_some_and(|e| e != epoch));
        let id = coord
            .submit(Request::ManufacturerCode { code: 0x115F }, None)
            .unwrap();
        let evs = events_until(&q, |e| done(e, id));
        let t = evs
            .iter()
            .find_map(|e| match e {
                CoordEvent::Done { id: i, t } if *i == id => Some(t),
                _ => None,
            })
            .unwrap();
        match t {
            Terminal::Refused(e) => assert_eq!(e.meaning(), &CoordError::Unsupported, "{e:?}"),
            t => panic!("{t:?}"),
        }
        drop(coord);
        hub.shutdown();
        sim.stop();
    }

    /// Joining opens to install codes only (`docs/install-codes.md`) with
    /// a code waiting, as `NWK_PERMIT_JOIN` flags bit 1; without one the
    /// request is refused at once (`InvalidState`), and on an NCP without
    /// capability bit 27 too (`Unsupported`: it would ignore the bit), as
    /// the capabilities say. Closing never needs either.
    #[test]
    fn joining_opens_to_install_codes_only_on_an_ncp_with_them() {
        let (hub, sim, mut coord, q) = rig();
        let epoch = events_until(&q, |e| up(e).is_some())
            .iter()
            .find_map(up)
            .unwrap();
        let caps = coord.status().caps.unwrap();
        assert!(caps.install_codes.keys && caps.install_codes.only_policy);
        let only = |duration_s| Request::PermitJoin {
            duration_s,
            target: None,
            install_codes_only: true,
        };
        let e = coord.submit(only(60), None).unwrap_err();
        assert!(
            matches!(
                e.meaning(),
                CoordError::Backend {
                    kind: Kind::InvalidState,
                    ..
                }
            ),
            "{e:?}"
        );
        assert!(e.to_string().contains("no install code waits"), "{e}");
        hub.install_code_add(0x5A52_5300_0000_00C1, [0xA5; 16], Duration::from_secs(600))
            .unwrap();
        for (req, flags) in [(only(60), 0x03), (only(0), 0x01), (permit_join(), 0x01)] {
            let id = coord.submit(req, None).unwrap();
            let evs = events_until(&q, |e| done(e, id));
            assert!(
                evs.iter().any(|e| matches!(e, CoordEvent::Done { id: i, t: Terminal::Done(Reply::None) } if *i == id)),
                "{evs:?}"
            );
            let last = sim.with(|s| {
                s.trace
                    .as_ref()
                    .unwrap()
                    .iter()
                    .rev()
                    .find(|(m, _)| *m == ids::NWK_PERMIT_JOIN)
                    .map(|(_, p)| p[3])
            });
            assert_eq!(last, Some(flags));
        }
        // The NCP restarts as an image without install keys.
        sim.with(|s| s.install_codes = false);
        sim.reboot();
        events_until(&q, |e| up(e).is_some_and(|e| e != epoch));
        let caps = coord.status().caps.unwrap();
        assert!(!caps.install_codes.keys && !caps.install_codes.only_policy);
        let e = coord.submit(only(60), None).unwrap_err();
        assert_eq!(e.meaning(), &CoordError::Unsupported, "{e:?}");
        let id = coord.submit(only(0), None).unwrap();
        events_until(&q, |e| done(e, id));
        drop(coord);
        hub.shutdown();
        sim.stop();
    }

    fn outcomes(evs: &[CoordEvent]) -> Vec<(RequestId, Terminal)> {
        evs.iter()
            .filter_map(|e| match e {
                CoordEvent::Done { id, t } => Some((*id, t.clone())),
                _ => None,
            })
            .collect()
    }

    fn until_sent(sim: &crate::sim::SimNcp, n: usize) {
        let t = Instant::now();
        while sent(sim, ids::APS_DATA_REQUEST) < n {
            assert!(t.elapsed() < T);
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// An APS request to `nwk`, `tag` its second payload byte.
    fn aps_to(nwk: u16, tag: u8) -> Request {
        let Request::Aps(mut r) = aps() else {
            unreachable!()
        };
        r.dst = ApsDst::Nwk(nwk);
        r.payload[1] = tag;
        Request::Aps(r)
    }

    /// The destinations of the APS requests the NCP received.
    fn sent_to(sim: &crate::sim::SimNcp) -> Vec<u16> {
        sim.with(|s| {
            s.trace
                .as_ref()
                .unwrap()
                .iter()
                .filter(|(m, _)| *m == ids::APS_DATA_REQUEST)
                .map(|(_, p)| u16::from_le_bytes([p[1], p[2]]))
                .collect()
        })
    }

    /// At most `max_aps_inflight` APS requests the NCP has not answered,
    /// one per destination: a later one to a device waits behind it,
    /// others go on. A control request waits for none.
    #[test]
    fn unanswered_aps_requests_hold_the_others_but_no_control_request() {
        let (hub, sim, mut coord, q) = rig();
        events_until(&q, |e| up(e).is_some());
        sim.with(|s| s.stall = Some(ids::APS_DATA_REQUEST));
        for nwk in [0x1001, 0x1002, 0x1001, 0x1003, 0x1004, 0x1005] {
            coord.submit(aps_to(nwk, 0), None).unwrap();
        }
        until_sent(&sim, 4);
        thread::sleep(Duration::from_millis(200));
        assert_eq!(sent_to(&sim), [0x1001, 0x1002, 0x1003, 0x1004]);
        assert_eq!(coord.queued().0, 2);
        let pj = coord.submit(permit_join(), None).unwrap();
        let evs = events_until(&q, |e| done(e, pj));
        assert_eq!(outcomes(&evs), [(pj, Terminal::Done(Reply::None))]);
        drop(coord);
        hub.shutdown();
        sim.stop();
    }

    /// The requests the NCP took, by the tag of [`aps_to`], with the time.
    fn taken_tags(sim: &crate::sim::SimNcp) -> Arc<Mutex<Vec<(u8, Instant)>>> {
        let taken = Arc::new(Mutex::new(Vec::new()));
        let t = taken.clone();
        sim.set_aps_hook(Box::new(move |a| {
            t.lock().unwrap().push((a.asdu[1], Instant::now()));
            Vec::new()
        }));
        taken
    }

    fn tags(taken: &Mutex<Vec<(u8, Instant)>>) -> Vec<u8> {
        taken.lock().unwrap().iter().map(|(tag, _)| *tag).collect()
    }

    /// Requests to one device go one at a time, in submission order, each
    /// once the NCP confirmed the one before (the confirms come later than
    /// the pump's poll: it would see the NCP's answer before).
    #[test]
    fn requests_to_a_device_go_one_at_a_time_after_each_confirm() {
        let (hub, sim, mut coord, q) = rig();
        events_until(&q, |e| up(e).is_some());
        let delay = POLL + Duration::from_millis(50);
        sim.with(|s| s.aps_confirm_delay = delay);
        let taken = taken_tags(&sim);
        let reqs: Vec<_> = (0..30)
            .map(|tag| coord.submit(aps_to(0x1234, tag), None).unwrap())
            .collect();
        let evs = events_until(&q, |e| done(e, reqs[29]));
        assert_eq!(tags(&taken), (0..30).collect::<Vec<u8>>());
        for w in taken.lock().unwrap().windows(2) {
            assert!(w[1].1 - w[0].1 >= delay, "{:?}", w[1].1 - w[0].1);
        }
        let delivered: Vec<_> = reqs.iter().map(|id| (*id, Terminal::Delivered)).collect();
        assert_eq!(outcomes(&evs), delivered);
        drop(coord);
        hub.shutdown();
        sim.stop();
    }

    /// A burst of APS requests in flight at once (16 devices' confirms
    /// late) leaves no room behind in the pump once delivered.
    #[test]
    fn a_burst_of_aps_requests_gives_its_room_back() {
        let (hub, sim, mut coord, q) = rig();
        events_until(&q, |e| up(e).is_some());
        sim.with(|s| s.aps_confirm_delay = Duration::from_millis(500));
        let reqs: Vec<_> = (0..16)
            .map(|i| coord.submit(aps_to(0x1000 + i, 0), None).unwrap())
            .collect();
        let t = Instant::now();
        while coord.shared.room.load(Ordering::SeqCst) < 16 {
            assert!(t.elapsed() < T, "the burst in flight at once");
            thread::sleep(Duration::from_millis(1));
        }
        let mut outs = Vec::new();
        while outs.len() < reqs.len() {
            let done = |e: &CoordEvent| matches!(e, CoordEvent::Done { .. });
            outs.extend(outcomes(&events_until(&q, done)));
        }
        let delivered =
            |(id, t): &(RequestId, Terminal)| reqs.contains(id) && *t == Terminal::Delivered;
        assert!(outs.iter().all(delivered), "{outs:?}");
        let t = Instant::now();
        while coord.shared.room.load(Ordering::SeqCst) > 2 * APS_KEEP {
            assert!(t.elapsed() < T, "its room given back");
            thread::sleep(Duration::from_millis(5));
        }
        drop(coord);
        hub.shutdown();
        sim.stop();
    }

    /// Requests to one device the NCP refuses as busy are taken in the
    /// order they were submitted.
    #[test]
    fn busy_retries_keep_the_order_to_a_device() {
        let (hub, sim, mut coord, q) = rig();
        events_until(&q, |e| up(e).is_some());
        let taken = taken_tags(&sim);
        sim.with(|s| s.busy = 2);
        let reqs: Vec<_> = (0..30)
            .map(|tag| coord.submit(aps_to(0x1234, tag), None).unwrap())
            .collect();
        // Busy again halfway.
        let t = Instant::now();
        while taken.lock().unwrap().len() < 15 {
            assert!(t.elapsed() < T);
            thread::sleep(Duration::from_millis(1));
        }
        sim.with(|s| s.busy = 3);
        let evs = events_until(&q, |e| done(e, reqs[29]));
        assert_eq!(tags(&taken), (0..30).collect::<Vec<u8>>());
        assert_eq!(sent(&sim, ids::APS_DATA_REQUEST), 35);
        let delivered: Vec<_> = reqs.iter().map(|id| (*id, Terminal::Delivered)).collect();
        assert_eq!(outcomes(&evs), delivered);
        drop(coord);
        hub.shutdown();
        sim.stop();
    }

    /// The NCP frees an APS slot when it takes a request, not at its
    /// confirm: 16 requests to 16 devices waiting for their confirms
    /// (sleepy or unreachable devices) hold neither a request to another
    /// device nor a control request. A second request to one of them waits
    /// for the first one's confirm.
    #[test]
    fn unconfirmed_aps_requests_hold_only_their_device() {
        let (hub, sim, mut coord, q) = rig();
        events_until(&q, |e| up(e).is_some());
        let delay = Duration::from_secs(2);
        sim.with(|s| s.aps_confirm_delay = delay);
        let t = Instant::now();
        let mut reqs: Vec<_> = (0..16)
            .map(|i| coord.submit(aps_to(0x1000 + i, 0), None).unwrap())
            .collect();
        until_sent(&sim, 16);
        let second = coord.submit(aps_to(0x1000, 1), None).unwrap();
        let pj = coord.submit(permit_join(), None).unwrap();
        reqs.push(coord.submit(aps_to(0x2000, 0), None).unwrap());
        let evs = events_until(&q, |e| done(e, pj));
        until_sent(&sim, 17);
        assert!(t.elapsed() < delay, "before the first confirm");
        assert_eq!(outcomes(&evs), [(pj, Terminal::Done(Reply::None))]);
        assert_eq!(sent_to(&sim).last(), Some(&0x2000));
        until_sent(&sim, 18);
        assert!(t.elapsed() >= delay, "after the first confirm");
        assert_eq!(sent_to(&sim).last(), Some(&0x1000));
        let evs = events_until(&q, |e| done(e, second));
        reqs.push(second);
        let delivered: Vec<_> = reqs.iter().map(|id| (*id, Terminal::Delivered)).collect();
        assert_eq!(outcomes(&evs), delivered);
        drop(coord);
        hub.shutdown();
        sim.stop();
    }

    /// A confirm that does not come holds the device's next request only
    /// until the confirm timeout: the first one's outcome is unknown, the
    /// next one goes.
    #[test]
    fn a_confirm_timeout_releases_the_device() {
        let (hub, sim, mut coord, q) = rig();
        events_until(&q, |e| up(e).is_some());
        let late = Duration::from_secs(3);
        sim.with(|s| s.aps_confirm_delay = late);
        let t = Instant::now();
        let lost = coord
            .submit(aps(), Some(Duration::from_millis(600)))
            .unwrap();
        let next = coord.submit(aps(), None).unwrap();
        thread::sleep(2 * POLL);
        assert_eq!(sent(&sim, ids::APS_DATA_REQUEST), 1);
        let evs = events_until(&q, |e| done(e, lost));
        assert_eq!(
            outcomes(&evs),
            [(lost, Terminal::Unknown(CoordError::Timeout))]
        );
        until_sent(&sim, 2);
        assert!(t.elapsed() < late, "before the late confirm");
        let evs = events_until(&q, |e| done(e, next));
        assert_eq!(outcomes(&evs), [(next, Terminal::Delivered)]);
        drop(coord);
        hub.shutdown();
        sim.stop();
    }

    /// An NCP restart ends the requests waiting for their confirms
    /// (outcome unknown) and with them the hold on their devices: those
    /// behind them go after `Up`, one at a time per device, in order.
    #[test]
    fn a_link_reset_releases_every_device() {
        let (hub, sim, mut coord, q) = rig();
        let mut evs = Vec::new();
        collect(&q, &mut evs, |e| e.iter().any(|e| up(e).is_some()));
        let epoch = evs.iter().find_map(up).unwrap();
        sim.with(|s| s.aps_confirm_delay = Duration::from_secs(30));
        let first = [0x1001, 0x1002].map(|nwk| coord.submit(aps_to(nwk, 0), None).unwrap());
        let behind = [(0x1001, 1), (0x1002, 2), (0x1001, 3)]
            .map(|(nwk, tag)| coord.submit(aps_to(nwk, tag), None).unwrap());
        until_sent(&sim, 2);
        thread::sleep(Duration::from_millis(200));
        assert_eq!(sent(&sim, ids::APS_DATA_REQUEST), 2);
        let taken = taken_tags(&sim);
        sim.with(|s| s.aps_confirm_delay = Duration::from_millis(10));
        sim.reboot();
        let mut evs = Vec::new();
        collect(&q, &mut evs, |e| {
            first
                .iter()
                .chain(&behind)
                .all(|id| e.iter().any(|e| done(e, *id)))
        });
        let at_up = evs
            .iter()
            .position(|e| up(e).is_some_and(|e| e != epoch))
            .expect("a new epoch");
        for id in first {
            let (_, t) = outcome(&evs, id);
            assert!(
                matches!(t, Terminal::Unknown(e) if *e.meaning() == CoordError::DeliveryUnknown),
                "{t:?}"
            );
        }
        for id in behind {
            let (i, t) = outcome(&evs, id);
            assert_eq!((t, i > at_up), (&Terminal::Delivered, true), "{evs:?}");
        }
        assert_eq!(tags(&taken), [1, 2, 3]);
        assert_eq!(sent_to(&sim)[2..], [0x1001, 0x1002, 0x1001]);
        drop(coord);
        hub.shutdown();
        sim.stop();
    }

    /// An APS request the NCP refuses with `BUSY` (its queue full) goes
    /// again shortly instead of failing.
    /// `EVT_DEVICE_JOINED` of `ieee` from the NCP.
    fn joined(sim: &crate::sim::SimNcp, ieee: u64, nwk: u16) {
        use zigbee_zrhp::msg::network::EvtDeviceJoined;
        let ev = EvtDeviceJoined {
            nwk,
            ieee: Ieee::from_u64(ieee),
            parent_nwk: 0,
            join_type: 0,
            capability: 0x80,
            decision: 0,
        };
        sim.inject_event(
            ids::EVT_DEVICE_JOINED,
            crate::driver::encode_body(&ev).unwrap(),
        );
    }

    fn has_joined(ev: &CoordEvent, want: u64) -> bool {
        matches!(ev, CoordEvent::DeviceJoined { ieee, .. } if *ieee == want)
    }

    // The ordering invariants (docs/coordinator-boundary.md §4, "One
    // thread"): kept from when the pump had a thread of its own.

    /// A control request the pump is making when the session drops (here
    /// a GP request on the wire, in doubt) waits for the resume, which the
    /// lifecycle runs on its own thread meanwhile: it is sent again in the
    /// resumed session (`RETRY`) and completes once the session is up. (On
    /// one thread the call would wait for a resume its own thread has to
    /// run, until the driver's resume budget fails it.)
    #[test]
    fn a_control_request_across_a_session_loss_completes_after_the_resume() {
        let (hub, sim, mut coord, q) = rig();
        let mut evs = Vec::new();
        collect(&q, &mut evs, |e| e.iter().any(|e| up(e).is_some()));
        sim.with(|s| s.stall = Some(ids::GP_SINK_CONFIG));
        let gp = coord
            .submit(gp_config(), Some(Duration::from_secs(8)))
            .unwrap();
        while sent(&sim, ids::GP_SINK_CONFIG) == 0 {
            thread::sleep(Duration::from_millis(5));
        }
        // The session drops and stays down (its negotiation unanswered).
        sim.with(|s| s.stall = Some(ids::SYS_NEGOTIATE));
        hub.client().reopen();
        // (The pump, in the call, announces the session's loss after it.)
        let t = Instant::now();
        while hub.client().state() == SessionState::Ready {
            assert!(t.elapsed() < T);
            thread::sleep(Duration::from_millis(5));
        }
        thread::sleep(Duration::from_millis(300));
        let t = Instant::now();
        sim.with(|s| s.stall = None);
        let mut evs = Vec::new();
        collect(&q, &mut evs, |e| e.iter().any(|e| done(e, gp)));
        assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
        let (_, t) = outcome(&evs, gp);
        assert_eq!(t, &Terminal::Done(Reply::None), "{evs:?}");
        assert!(
            sim.state().requests.contains(&(ids::GP_SINK_CONFIG, true)),
            "sent again with RETRY"
        );
        drop(coord);
        hub.shutdown();
        sim.stop();
    }

    /// The lifecycle commits the NCP's events to the store before the pump
    /// sees them: the application learns of a joined device once its
    /// record is stored.
    #[test]
    fn the_store_has_an_event_before_the_application() {
        let (hub, sim, coord, q) = rig();
        events_until(&q, |e| up(e).is_some());
        let ieee = 0x00158d0001a2b3d1u64;
        joined(&sim, ieee, 0x3456);
        let t = Instant::now();
        loop {
            assert!(t.elapsed() < T);
            let mut seen = false;
            q.drain(usize::MAX, |e| seen |= has_joined(&e, ieee));
            if seen {
                assert!(hub.store_state().devices.contains_key(&ieee.to_le_bytes()));
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
        drop(coord);
        hub.shutdown();
        sim.stop();
    }

    /// A control request blocks the pump (its later commands and the NCP's
    /// events wait behind it: a barrier), not the lifecycle: the NCP's
    /// events reach the store meanwhile, and the application gets them
    /// after the request's outcome.
    #[test]
    fn a_blocked_pump_holds_the_application_not_the_store() {
        let (hub, sim, mut coord, q) = rig();
        events_until(&q, |e| up(e).is_some());
        sim.with(|s| s.stall = Some(ids::GP_SINK_CONFIG));
        let gp = coord
            .submit(gp_config(), Some(Duration::from_millis(1500)))
            .unwrap();
        while sent(&sim, ids::GP_SINK_CONFIG) == 0 {
            thread::sleep(Duration::from_millis(5));
        }
        let t = Instant::now();
        let ieee = 0x00158d0001a2b3d2u64;
        joined(&sim, ieee, 0x3457);
        while !hub.store_state().devices.contains_key(&ieee.to_le_bytes()) {
            assert!(t.elapsed() < Duration::from_millis(1000), "stored while the pump waits");
            thread::sleep(Duration::from_millis(5));
        }
        let mut evs = Vec::new();
        q.drain(usize::MAX, |e| evs.push(e));
        assert!(!evs.iter().any(|e| done(e, gp) || has_joined(e, ieee)), "{evs:?}");
        collect(&q, &mut evs, |e| e.iter().any(|e| has_joined(e, ieee)));
        let (i, _) = outcome(&evs, gp);
        let j = evs.iter().position(|e| has_joined(e, ieee)).unwrap();
        assert!(i < j, "{evs:?}");
        drop(coord);
        hub.shutdown();
        sim.stop();
    }

    #[test]
    fn a_busy_ncp_gets_the_request_again() {
        let (hub, sim, mut coord, q) = rig();
        events_until(&q, |e| up(e).is_some());
        sim.with(|s| s.busy = 2);
        let id = coord.submit(aps(), None).unwrap();
        let evs = events_until(&q, |e| done(e, id));
        assert_eq!(outcomes(&evs), [(id, Terminal::Delivered)]);
        assert_eq!(sent(&sim, ids::APS_DATA_REQUEST), 3);
        assert_eq!(coord.queued().0, 0);
        drop(coord);
        hub.shutdown();
        sim.stop();
    }

    /// What a button press asks for goes out once, at once and in the
    /// session the press came in, or not at all.
    #[test]
    fn a_press_is_never_sent_later() {
        let press = |heard: Option<Heard>| {
            let Request::Aps(mut r) = aps() else { unreachable!() };
            r.options.heard = heard;
            Request::Aps(r)
        };
        let (hub, sim, mut coord, q) = rig();
        events_until(&q, |e| up(e).is_some());
        let now = || Some(Heard::now(hub.client().generation()));
        let ends = |id| {
            let evs = events_until(&q, |e| done(e, id));
            outcomes(&evs).into_iter().find(|(i, _)| *i == id).unwrap().1
        };
        let id = coord.submit(press(now()), None).unwrap();
        assert_eq!(ends(id), Terminal::Delivered);
        // However long the session lasts (the clock wraps after 49 days).
        for _ in 0..3 {
            Heard::advance_clock(Duration::from_secs(20 * 86_400));
            let id = coord.submit(press(now()), None).unwrap();
            assert_eq!(ends(id), Terminal::Delivered);
        }

        // Of an earlier session, or too old.
        let before = Heard::now(hub.client().generation() - 1);
        let id = coord.submit(press(Some(before)), None).unwrap();
        assert!(matches!(ends(id), Terminal::Refused(_)));
        let heard = now();
        thread::sleep(PRESS_MAX_AGE + Duration::from_millis(50));
        let id = coord.submit(press(heard), None).unwrap();
        assert!(matches!(ends(id), Terminal::Refused(_)));
        assert_eq!(sent(&sim, ids::APS_DATA_REQUEST), 4);

        // The NCP is busy: not again.
        sim.with(|s| s.busy = 1);
        let id = coord.submit(press(now()), None).unwrap();
        assert!(matches!(ends(id), Terminal::Refused(_)));
        assert_eq!(sent(&sim, ids::APS_DATA_REQUEST), 5);

        // On the wire when the link is lost, or asked for while it is: not
        // in the next session.
        sim.with(|s| s.stall = Some(ids::APS_DATA_REQUEST));
        let id = coord.submit(press(now()), None).unwrap();
        while sent(&sim, ids::APS_DATA_REQUEST) < 6 {
            thread::sleep(Duration::from_millis(5));
        }
        sim.with(|s| s.stall = Some(ids::SYS_NEGOTIATE));
        hub.client().reopen();
        let mut evs = events_until(&q, down);
        assert_eq!(coord.submit(press(now()), None), Err(CoordError::LinkDown));
        sim.with(|s| s.stall = None);
        while !evs.iter().any(|e| done(e, id)) || !evs.iter().any(|e| up(e).is_some()) {
            q.drain(usize::MAX, |e| evs.push(e));
            thread::sleep(Duration::from_millis(5));
        }
        assert!(matches!(outcomes(&evs)[0].1, Terminal::Unknown(_)), "{evs:?}");
        assert_eq!(sent(&sim, ids::APS_DATA_REQUEST), 6);
        drop(coord);
        hub.shutdown();
        sim.stop();
    }

    #[test]
    fn requests_beyond_the_command_cap_are_refused() {
        let (hub, sim, mut coord, q) = rig();
        events_until(&q, |e| matches!(e, CoordEvent::Session(_)));
        sim.with(|s| s.stall = Some(ids::GP_SINK_CONFIG));
        coord
            .submit(gp_config(), Some(Duration::from_secs(2)))
            .unwrap();
        // The pump has taken the GP request and waits for its answer.
        while sent(&sim, ids::GP_SINK_CONFIG) == 0 {
            thread::sleep(Duration::from_millis(5));
        }
        for _ in 0..COMMAND_CAP {
            coord.submit(aps(), None).unwrap();
        }
        assert_eq!(coord.submit(aps(), None), Err(CoordError::Busy));
        assert_eq!(coord.queued(), (COMMAND_CAP, COMMAND_CAP));
        drop(coord);
        hub.shutdown();
        sim.stop();
    }

    /// The pump never waits in a control request: its steps go out as the
    /// driver completes each ticket (it rings the pump), not at the pump's
    /// poll. An inventory of 40 table devices takes 22 requests (pages of
    /// two in the simulator, children, neighbors), 2.2 s at one a poll.
    #[test]
    fn a_control_requests_steps_go_out_as_their_answers_come() {
        let (hub, sim, mut coord, q) = rig();
        events_until(&q, |e| up(e).is_some());
        sim.with(|s| {
            s.table_devices = (0..40u64)
                .map(|i| ((0x00158d0000000100 + i).to_le_bytes(), 0x1000 + i as u16, None))
                .collect();
        });
        let t = Instant::now();
        let id = coord.submit(Request::DeviceInventory, None).unwrap();
        let evs = events_until(&q, |e| done(e, id));
        let took = t.elapsed();
        match evs.into_iter().find(|e| done(e, id)) {
            Some(CoordEvent::Done {
                t: Terminal::Done(Reply::Inventory(inv)),
                ..
            }) => assert_eq!(inv.devices.len(), 40),
            e => panic!("{e:?}"),
        }
        assert!(sent(&sim, ids::TBL_READ) >= 20);
        assert!(took < Duration::from_millis(1000), "{took:?}");
        drop(coord);
        hub.shutdown();
        sim.stop();
    }

    /// A control request out does not hold the pump past its
    /// coordinator: dropped, the pump stops at once (it no longer sits in
    /// the call until its timeout).
    #[test]
    fn a_dropped_coordinator_stops_the_pump_during_a_control_request() {
        let (hub, sim, mut coord, q) = rig();
        events_until(&q, |e| up(e).is_some());
        sim.with(|s| s.stall = Some(ids::GP_SINK_CONFIG));
        coord.submit(gp_config(), Some(Duration::from_secs(8))).unwrap();
        while sent(&sim, ids::GP_SINK_CONFIG) == 0 {
            thread::sleep(Duration::from_millis(5));
        }
        let shared = coord.shared.clone();
        let t = Instant::now();
        drop(coord);
        while !shared.inbox.q.lock().unwrap().closed {
            assert!(t.elapsed() < Duration::from_millis(500), "the pump still runs");
            thread::sleep(Duration::from_millis(5));
        }
        hub.shutdown();
        sim.stop();
    }

    /// The pump has no thread of its own: its events are handed to the
    /// application on the lifecycle's thread.
    #[test]
    fn the_pump_runs_on_the_lifecycles_thread() {
        let (hub, sim) = start(Store::volatile());
        assert!(hub.wait_ready(T));
        let threads = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen = threads.clone();
        let q = Arc::new(EventQueue::new(
            hub_coord::EVENT_SLOTS,
            Box::new(move || {
                let name = thread::current().name().unwrap_or("").to_string();
                seen.lock().unwrap().push(name);
            }),
        ));
        let coord = ZrhpCoordinator::start(hub.clone(), BackendConfig::default(), q.clone());
        events_until(&q, |e| up(e).is_some());
        let names = threads.lock().unwrap().clone();
        assert!(!names.is_empty());
        assert!(names.iter().all(|n| n == "hub-lifecycle"), "{names:?}");
        drop(coord);
        hub.shutdown();
        sim.stop();
    }

    /// A pump hosted once the lifecycle's thread has stopped is dropped,
    /// not kept in the hub it holds (a cycle: neither would be freed).
    #[test]
    fn a_pump_hosted_after_the_lifecycle_stopped_does_not_keep_the_hub() {
        let (hub, sim) = start(Store::volatile());
        assert!(hub.wait_ready(T));
        hub.shutdown();
        let t = Instant::now();
        while !hub.lifecycle_stopped() {
            assert!(t.elapsed() < T);
            thread::sleep(Duration::from_millis(5));
        }
        let q = Arc::new(EventQueue::new(hub_coord::EVENT_SLOTS, Box::new(|| {})));
        let coord = ZrhpCoordinator::start(hub.clone(), BackendConfig::default(), q);
        let alive = hub.alive_probe();
        drop(coord);
        drop(hub);
        assert!(!alive());
        sim.stop();
    }

    /// A join and report storm through an application queue far smaller
    /// than the events (the network of `zrh-lite`'s 25 devices joining,
    /// each reporting 4 times), the application slower than the NCP: every
    /// event arrives, in order, and what the pump parked while the queue
    /// was full follows as soon as the application makes room (its room
    /// bell), not at the pump's next poll (100 ms a stall: seconds here).
    #[test]
    fn a_storm_through_a_full_queue_arrives_in_order_without_polling_stalls() {
        let (hub, sim) = start(Store::volatile());
        assert!(hub.wait_ready(T));
        hub.form(FormRequest::default()).unwrap();
        let (bell_tx, bell_rx) = std::sync::mpsc::channel::<()>();
        let q = Arc::new(EventQueue::new(
            4,
            Box::new(move || {
                let _ = bell_tx.send(());
            }),
        ));
        let coord = ZrhpCoordinator::start(hub.clone(), BackendConfig::default(), q.clone());
        const DEVICES: u16 = 25;
        const REPORTS: u16 = 4;
        let consumer = {
            let q = q.clone();
            thread::spawn(move || {
                let mut got = Vec::new();
                let t = Instant::now();
                let want = |got: &[CoordEvent]| {
                    got.iter().filter(|e| matches!(e, CoordEvent::Indication(_))).count()
                        == usize::from(DEVICES * REPORTS)
                };
                while !want(&got) {
                    assert!(t.elapsed() < T, "{} events", got.len());
                    let _ = bell_rx.recv_timeout(Duration::from_millis(500));
                    // The application's own work per event.
                    q.drain(usize::MAX, |e| {
                        thread::sleep(Duration::from_millis(1));
                        got.push(e);
                    });
                }
                (got, t.elapsed())
            })
        };
        let t = Instant::now();
        for d in 0..DEVICES {
            let nwk = 0x4000 + d;
            joined(&sim, 0x00158d0001a2b400 + u64::from(d), nwk);
            for r in 0..REPORTS {
                let ind = EvtApsDataIndication {
                    dst_mode: 2,
                    dst: 0,
                    dst_ep: 1,
                    src_nwk: nwk,
                    src_ieee: Ieee::from_u64(0),
                    src_ep: 1,
                    profile: 0x0104,
                    cluster: 0x0402,
                    flags: 0,
                    lqi: 200,
                    rssi: -50,
                    last_hop_nwk: nwk,
                    aps_counter: r as u8,
                    key_source: 0,
                    rx_time_ms: 0,
                    asdu: Bytes16(&[0x18, r as u8, 0x0A, 0x00, 0x00, 0x29, 0x10, 0x09]),
                };
                sim.inject_event(
                    ids::EVT_APS_DATA_INDICATION,
                    crate::driver::encode_body(&ind).unwrap(),
                );
            }
            // Within what the simulated NCP queues for the link.
            thread::sleep(Duration::from_millis(4));
        }
        let (got, _) = consumer.join().unwrap();
        let took = t.elapsed();
        // Joins, then each device's reports, in the order the NCP sent them.
        let mut seen = Vec::new();
        for e in &got {
            match e {
                CoordEvent::DeviceJoined { nwk, .. } => seen.push((*nwk, None)),
                CoordEvent::Indication(i) => seen.push((i.src_nwk, Some(i.payload[1]))),
                _ => {}
            }
        }
        let mut want = Vec::new();
        for d in 0..DEVICES {
            want.push((0x4000 + d, None));
            for r in 0..REPORTS {
                want.push((0x4000 + d, Some(r as u8)));
            }
        }
        assert_eq!(seen, want);
        assert!(q.high_water() == 4, "the queue was full");
        // ~150 events at ~1 ms each and the NCP's pace (~0.3 s); waiting
        // for the poll after each refill took over 1 s.
        assert!(took < Duration::from_millis(800), "{took:?}");
        drop(coord);
        hub.shutdown();
        sim.stop();
    }

    /// An application behind (its event queue full) does not hold the
    /// lifecycle's thread, which the pump shares: the NCP's events are
    /// still committed to the store meanwhile; the pump parks what the
    /// application has not taken and hands it over, in order, once it has
    /// room (no event lost, none reordered).
    #[test]
    fn a_full_application_queue_does_not_hold_the_lifecycle() {
        let (hub, sim) = start(Store::volatile());
        assert!(hub.wait_ready(T));
        hub.form(FormRequest::default()).unwrap();
        let q = Arc::new(EventQueue::new(2, Box::new(|| {})));
        let coord = ZrhpCoordinator::start(hub.clone(), BackendConfig::default(), q.clone());
        let t = Instant::now();
        while q.is_empty() {
            assert!(t.elapsed() < T);
            thread::sleep(Duration::from_millis(5));
        }
        // The session's `Up` and the first join fill the queue; the
        // application takes nothing until the end.
        let ieees: Vec<u64> = (0..8).map(|i| 0x00158d0001a2b400 + i).collect();
        for (i, ieee) in ieees.iter().enumerate() {
            joined(&sim, *ieee, 0x4000 + i as u16);
        }
        let t = Instant::now();
        while !ieees.iter().all(|i| hub.store_state().devices.contains_key(&i.to_le_bytes())) {
            assert!(t.elapsed() < Duration::from_secs(2), "stored while the application is behind");
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(q.len(), 2, "the application's queue stayed full");
        // The NCP's requests are still answered on that thread meanwhile.
        assert!(hub.client().call_raw(ids::SYS_ECHO, b"x", CallOpts::default()).is_ok());
        let mut evs = Vec::new();
        collect(&q, &mut evs, |e| e.iter().filter(|e| ieees.iter().any(|i| has_joined(e, *i))).count() == ieees.len());
        let order: Vec<u64> = evs
            .iter()
            .filter_map(|e| ieees.iter().copied().find(|i| has_joined(e, *i)))
            .collect();
        assert_eq!(order, ieees);
        drop(coord);
        hub.shutdown();
        sim.stop();
    }
}
