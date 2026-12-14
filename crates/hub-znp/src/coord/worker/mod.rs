//! [`ZnpCoordinator`] and the `znp-worker` thread that owns the NCP link
//! (module docs of [`super`]): the loop, events and the session here,
//! requests in [`requests`], admin jobs in [`jobs`], backup and restore in
//! [`backup`].

mod backup;
mod jobs;
mod requests;

use std::collections::VecDeque;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use hub_coord::install_code::PendingCodes;
use hub_coord::watchdog::{Health, Stuck, Verdict, Watchdog, WatchdogReport};
use hub_coord::{
    ApsDst, ApsIndication, ApsRequest, BackendConfig, Capabilities, ChannelChange, Child, Code,
    CoordError, CoordEvent, CoordStatus, Coordinator, DiagCounter, Diagnostics, EndpointConfig,
    EnergyChannel, EventQueue, FormParams, Inventory, InventoryDevice, JoinKind, Kind, NcpInfo,
    NcpStatus, Neighbor, NetChange, NetState, NetworkIdentity, NetworkOwnership, NetworkParams,
    Progress, Reply, Request as CoordRequest, RequestId, Route, SessionEvent, SessionState,
    TablesRead, Terminal,
};
use log::{debug, info, warn};

use super::admin::{Answer, Job, Op, Slot};
use super::convert::{capabilities, confirm_terminal, host_error, is_link_error, znp_error};
use super::{LinkReport, SessionTimes, ZnpOptions};
use crate::command::{Callback, Incoming, Request, Response, id};
use crate::host::{Clock, HostError, NcpHello, Transport, ZnpHost};
use crate::types::*;

/// Requests queued for the worker at most; more are refused with
/// [`CoordError::Busy`] (design §3.5, as the other backends).
pub const COMMAND_CAP: usize = 2048;

/// Events the worker holds for the application before it stops taking
/// indications (the application is behind).
const OUT_LIMIT: usize = 16;
/// IEEE → short address entries kept for IEEE-addressed requests.
const NWK_CACHE: usize = 256;
/// A request that timed out keeps its AF transaction ID this long for its
/// late `AF_DATA_CONFIRM`.
const EXPIRED_GRACE_MS: u64 = 120_000;
/// Slots the queue keeps once drained.
const QUEUE_KEEP: usize = 64;
/// A Device_annce seen on one MT path is not passed on again from the
/// other within this time.
const ANNCE_DEDUP_MS: u64 = 3_000;
/// The second copy of a ZDO answer ([`Twin`]) is expected this long.
const TWIN_MS: u64 = 1_000;
/// A device the trust center admitted at the end of a joining window is
/// reported a moment later (the key transport first): its join is still
/// counted an association this long after the window closed (as the
/// app's `JOIN_GRACE_MS`).
const JOIN_GRACE_MS: u64 = 10_000;
/// How long Z-Stack boots after a reset before it answers: a CC2652P
/// stick reports `SYS_RESET_IND` 3.6 to 4.4 s after its reset line
/// (HIL). A new session after the watchdog's reset waits this long.
const ZSTACK_BOOT_MS: u64 = 5_000;
/// The hub's endpoint profile when a frame names none it registered.
const HA_PROFILE: u16 = 0x0104;
/// ZDO clusters (Zigbee spec 2.4.3).
const ZDO_DEVICE_ANNCE: u16 = 0x0013;
/// Clamps a permit-join duration: 0xFF ("for ever") is no longer allowed
/// (Zigbee R21+), 254 s is the longest.
const MAX_PERMIT_S: u8 = 254;
/// Formation channels of a restore's temporary network (zigpy-znp).
/// Table entries read at most.
const TABLE_MAX: u16 = 512;

/// A request as the worker runs it.
pub(crate) enum Cmd {
    Aps {
        req: ApsRequest,
        timeout: Duration,
    },
    Group {
        endpoint: u8,
        group: u16,
        add: bool,
    },
    Remove {
        ieee: u64,
        nwk: Option<u16>,
    },
    PermitJoin {
        secs: u8,
        target: Option<u16>,
        only: bool,
    },
    Inventory,
}

/// The worker's input, in order.
pub(crate) enum Msg {
    Cmd(RequestId, Box<Cmd>),
    Admin(Job),
    Stop,
}

/// The worker's input queue (as the EZSP backend's).
#[derive(Default)]
pub(crate) struct Inbox {
    q: Mutex<(VecDeque<Msg>, bool)>,
}

impl Inbox {
    pub(crate) fn send(&self, m: Msg) -> Result<(), Msg> {
        let mut q = self.q.lock().unwrap();
        if q.1 {
            return Err(m);
        }
        q.0.push_back(m);
        Ok(())
    }

    fn take(&self) -> VecDeque<Msg> {
        std::mem::take(&mut self.q.lock().unwrap().0)
    }

    fn close(&self) -> VecDeque<Msg> {
        let mut q = self.q.lock().unwrap();
        q.1 = true;
        std::mem::take(&mut q.0)
    }
}

/// Requests cancelled before the worker took them.
#[derive(Default)]
struct Cancels {
    taken: u32,
    ids: Vec<u32>,
}

/// State shared by the coordinator, the admin handle and the worker.
pub(crate) struct Shared {
    pub(crate) inbox: Inbox,
    queued: AtomicUsize,
    high_water: AtomicUsize,
    cancels: Mutex<Cancels>,
    pub(crate) status: Mutex<CoordStatus>,
    pub(crate) tx_power: Mutex<Option<i8>>,
    pub(crate) stopped: AtomicBool,
    /// The watchdog's last report (refreshed once a second).
    pub(crate) watchdog: Mutex<Option<WatchdogReport>>,
}

fn initial_status() -> CoordStatus {
    CoordStatus {
        session: SessionState::Down,
        epoch: None,
        ncp: None,
        caps: None,
        network_state: NetState::None,
        network: None,
        ownership: NetworkOwnership::Unknown,
        permit_join_s: 0,
    }
}

/// The ZNP coordinator backend. Dropping it stops the worker.
pub struct ZnpCoordinator {
    shared: Arc<Shared>,
    events: Arc<EventQueue>,
    next_id: u32,
    confirm_timeout: Duration,
    max_asdu: u16,
    hold_controls: bool,
    worker: Option<JoinHandle<()>>,
}

impl ZnpCoordinator {
    /// Starts the worker on `transport`; its events go to `events`. The
    /// worker finds the NCP and starts a session at once.
    pub fn start<T, C>(
        transport: T,
        clock: C,
        opts: ZnpOptions,
        cfg: BackendConfig,
        events: Arc<EventQueue>,
    ) -> std::io::Result<(ZnpCoordinator, super::ZnpAdmin)>
    where
        T: Transport + 'static,
        C: Clock + 'static,
    {
        let host = ZnpHost::new(transport, clock, opts.host.clone());
        let shared = Arc::new(Shared {
            inbox: Inbox::default(),
            queued: AtomicUsize::new(0),
            high_water: AtomicUsize::new(0),
            cancels: Mutex::default(),
            status: Mutex::new(initial_status()),
            tx_power: Mutex::new(opts.tx_power),
            stopped: AtomicBool::new(false),
            watchdog: Mutex::new(None),
        });
        let stack = opts.worker_stack;
        let confirm_timeout = opts.confirm_timeout;
        let max_asdu = opts.max_asdu;
        let hold_controls = opts.traffic.is_some() && !opts.traffic_hold.is_zero();
        // On the heap: the worker is moved into the thread once.
        let worker = Box::new(Worker::new(
            host,
            opts,
            cfg.endpoints,
            shared.clone(),
            events.clone(),
        ));
        let handle = hub_coord::thread::spawn("znp-worker", stack, move || {
            let mut worker = worker;
            worker.run()
        })?;
        let admin = super::ZnpAdmin {
            shared: shared.clone(),
        };
        Ok((
            ZnpCoordinator {
                shared,
                events,
                next_id: 0,
                confirm_timeout,
                max_asdu,
                hold_controls,
                worker: Some(handle),
            },
            admin,
        ))
    }

    /// Requests queued for the worker now, and the most at once.
    pub fn queued(&self) -> (usize, usize) {
        (
            self.shared.queued.load(Ordering::Relaxed),
            self.shared.high_water.load(Ordering::Relaxed),
        )
    }

    /// Stops the worker and waits for it.
    pub fn shutdown(mut self) {
        self.stop();
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }

    fn stop(&mut self) {
        let _ = self.shared.inbox.send(Msg::Stop);
        self.events.close();
    }

    fn command(&self, req: CoordRequest, deadline: Option<Duration>) -> Result<Cmd, CoordError> {
        let state = self.shared.status.lock().unwrap().session;
        if let CoordRequest::Aps(req) = req {
            if matches!(state, SessionState::Stopped | SessionState::Incompatible) {
                return Err(CoordError::LinkDown);
            }
            let max = usize::from(self.max_asdu.max(1));
            if req.payload.len() > max {
                return Err(CoordError::described(
                    CoordError::Backend {
                        code: Code {
                            backend: hub_coord::BackendKind::Znp,
                            value: u16::from(Status::MAC_FRAME_TOO_LONG.0),
                            text: None,
                        },
                        kind: Kind::TooLarge,
                    },
                    format!(
                        "APS payload of {} bytes exceeds the {max} the backend sends",
                        req.payload.len()
                    ),
                ));
            }
            let timeout = deadline.unwrap_or(self.confirm_timeout);
            return Ok(Cmd::Aps { req, timeout });
        }
        if let CoordRequest::Gp(_) = req {
            return Err(CoordError::described(
                CoordError::Unsupported,
                "Green Power is not supported by the ZNP backend",
            ));
        }
        if let CoordRequest::ManufacturerCode { .. } = req {
            return Err(CoordError::described(
                CoordError::Unsupported,
                "Z-Stack's node descriptor is compiled into the coordinator firmware: \
                 its manufacturer code cannot be set at run time",
            ));
        }
        let starting = matches!(
            state,
            SessionState::Down | SessionState::Negotiating | SessionState::Resuming
        );
        if state != SessionState::Ready && !(self.hold_controls && starting) {
            return Err(CoordError::LinkDown);
        }
        Ok(match req {
            CoordRequest::Group {
                endpoint,
                group,
                add,
            } => Cmd::Group {
                endpoint,
                group,
                add,
            },
            CoordRequest::RemoveDevice { ieee, nwk } => Cmd::Remove { ieee, nwk },
            CoordRequest::PermitJoin {
                duration_s,
                target,
                install_codes_only,
            } => Cmd::PermitJoin {
                secs: duration_s,
                target,
                only: install_codes_only,
            },
            CoordRequest::DeviceInventory => Cmd::Inventory,
            CoordRequest::Aps(_) | CoordRequest::Gp(_) | CoordRequest::ManufacturerCode { .. } => {
                unreachable!("handled above")
            }
        })
    }
}

impl Coordinator for ZnpCoordinator {
    fn submit(
        &mut self,
        req: CoordRequest,
        deadline: Option<Duration>,
    ) -> Result<RequestId, CoordError> {
        if self.shared.queued.load(Ordering::Relaxed) >= COMMAND_CAP {
            return Err(CoordError::Busy);
        }
        let cmd = self.command(req, deadline)?;
        self.next_id = self.next_id.wrapping_add(1);
        let id = RequestId(self.next_id);
        let n = self.shared.queued.fetch_add(1, Ordering::Relaxed) + 1;
        if n > self.shared.high_water.load(Ordering::Relaxed) {
            self.shared.high_water.store(n, Ordering::Relaxed);
        }
        if self.shared.inbox.send(Msg::Cmd(id, Box::new(cmd))).is_err() {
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
        self.shared.status.lock().unwrap().clone()
    }

    fn permit_join_s(&self) -> u32 {
        self.shared.status.lock().unwrap().permit_join_s
    }
}

impl Drop for ZnpCoordinator {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Who waits for an AF transaction ID's `AF_DATA_CONFIRM`.
#[derive(Debug)]
enum Owner {
    /// A request of the application.
    Request(RequestId),
    /// Nobody: a group frame (its confirm is swallowed).
    Internal,
    /// A request that timed out, since then (ms).
    Expired(u64),
}

/// A data request on the NCP.
#[derive(Debug)]
struct Inflight {
    /// AF transaction ID; 0 with [`Owner::Request`]: parked until the
    /// session ends.
    tsn: u8,
    ep: u8,
    owner: Owner,
    deadline: u64,
    unicast: bool,
    acked: bool,
    /// Its destination, for a route discovery after a failure.
    dst: Option<u16>,
}

/// An admin ZDO request waiting for its response.
struct ZdoWait {
    nwk: u16,
    cluster: u16,
    tsn: u8,
    deadline: u64,
    slot: Arc<Slot>,
}

/// A wait of a job for a ZDO answer to an MT ZDO command (as
/// `ZDO_MGMT_*_RSP` / `ZDO_MGMT_NWK_UPDATE_NOTIFY`, or raw through
/// `ZDO_MSG_CB_INCOMING`, whichever comes first).
struct LocalWait {
    /// MT AREQ ID of the response.
    rsp_id: u8,
    /// Its ZDO cluster.
    cluster: u16,
    src: u16,
    /// A table page: only the answer for this start index.
    start: Option<u8>,
    /// The ZDO payload after the sequence number.
    got: Option<Vec<u8>>,
}

impl LocalWait {
    /// `payload` answers this wait. A failure status carries no start
    /// index (and ends the paging).
    fn takes(&self, payload: &[u8]) -> bool {
        self.got.is_none()
            && self
                .start
                .is_none_or(|s| jobs::page_start(payload).is_none_or(|at| at == s))
    }
}

/// The MT path of a ZDO answer: its own AREQ or the raw frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ZdoPath {
    Areq,
    Raw,
}

/// The other copy of a ZDO answer a [`LocalWait`] took: Z-Stack reports
/// every ZDO response twice (`zd_profile.c` `ZDP_IncomingData`: the raw
/// frame posted to the MT task, `MT_ZdoDirectCB`'s AREQ sent at once, so
/// the raw one follows about 7 ms later). It is dropped once, so that it
/// does not answer the next wait (the next table page, scan or permit).
struct Twin {
    path: ZdoPath,
    rsp_id: u8,
    cluster: u16,
    src: u16,
    until: u64,
}

/// What a job waits for across an NCP reset (the session restarts).
pub(crate) enum Pending {
    /// `network/form` after the NV was cleared.
    Form(FormParams, Arc<Slot>),
    /// `network/reset`.
    Leave(Arc<Slot>),
    /// A restore whose NV is written: the network must come up.
    Restore(Box<backup::Restored>, Arc<Slot>),
}

#[derive(Debug, Default)]
struct Stats {
    gp_frames: u32,
    devices_left: u32,
    route_records: u32,
    host_dropped: u32,
    sessions: u32,
    ext_messages: u32,
    loopbacks: u32,
    route_discoveries: u32,
}

struct Worker<T: Transport, C: Clock> {
    host: ZnpHost<T, C>,
    opts: ZnpOptions,
    shared: Arc<Shared>,
    events: Arc<EventQueue>,
    endpoints: Vec<EndpointConfig>,
    // Session.
    up: bool,
    lost: bool,
    state: SessionState,
    epoch: u32,
    retry_at: u64,
    hold_until: u64,
    backoff_ms: u64,
    hello: Option<NcpHello>,
    info: Option<Arc<NcpInfo>>,
    caps: Option<Arc<Capabilities>>,
    ieee: [u8; 8],
    net: NetState,
    network: Option<NetworkParams>,
    ownership: NetworkOwnership,
    key_readable: Option<bool>,
    /// Indications of a session not announced yet.
    held: VecDeque<Callback>,
    // Requests.
    fifo: VecDeque<(RequestId, Box<Cmd>)>,
    jobs: VecDeque<Job>,
    inflight: Vec<Inflight>,
    next_tsn: u8,
    permit_until: Option<u64>,
    permit_published: u32,
    /// Install-code keys the trust center holds for devices that have not
    /// joined yet (`docs/install-codes.md`).
    codes: PendingCodes,
    /// `bdbJoinUsesInstallCodeKey` is set (joining open to install codes
    /// only), until `codes_only_until` (ms).
    codes_only: bool,
    codes_only_until: u64,
    /// The end (ms) of the coordinator's last joining window, also once
    /// it closed ([`Self::join_kind`]).
    coord_open_until: Option<u64>,
    /// Joining windows of routers the backend opened (target, end ms;
    /// 0xFFFC: every router).
    router_windows: Vec<(u16, u64)>,
    zdo: Vec<ZdoWait>,
    local: Option<LocalWait>,
    twin: Option<Twin>,
    bdb: Option<u8>,
    nwk_cache: VecDeque<(u64, u16)>,
    parents: VecDeque<(u64, u16)>,
    lqi: VecDeque<(u16, u8)>,
    annce: VecDeque<(u64, u64)>,
    zdo_tsn: u8,
    out: VecDeque<CoordEvent>,
    tx_power: Option<i8>,
    refresh_pending: bool,
    /// The hub endpoints and the ZDO callbacks are registered in this
    /// session (after the network is up).
    registered: bool,
    pending: Option<Pending>,
    /// The NWK frame counter of the network [`Self::leave_reset`] left,
    /// until a network is formed or restored.
    left_fc: Option<u32>,
    stats: Stats,
    times: SessionTimes,
    start: Option<SessionTimes>,
    failed_starts: u32,
    report_at: u64,
    // NCP health watchdog.
    wd: Option<Watchdog>,
    /// The host's (SREQs answered, SREQ timeouts) it last saw.
    wd_seen: (u32, u32),
    wd_at: u64,
    /// A job that holds it ran since its last second.
    wd_hold: Option<&'static str>,
    /// The transport's reset line reset the NCP (a session start's or the
    /// watchdog's).
    transport_line: bool,
    /// No new session before this: the NCP boots after the watchdog's
    /// reset.
    boot_until: u64,
    /// The remote radio link's connections when the session last checked
    /// the NCP ([`ZnpOptions::remote`]), and when to check again after the
    /// NCP did not answer.
    link_seen: u32,
    link_check_at: u64,
}

impl<T: Transport, C: Clock> Worker<T, C> {
    fn new(
        host: ZnpHost<T, C>,
        opts: ZnpOptions,
        endpoints: Vec<EndpointConfig>,
        shared: Arc<Shared>,
        events: Arc<EventQueue>,
    ) -> Self {
        let backoff_ms = opts.retry_min.as_millis() as u64;
        let tx_power = opts.tx_power;
        // The backoff of an earlier run goes on.
        let wd = opts.watchdog.clone().map(|c| {
            let kept = opts.watchdog_store.as_ref().and_then(|s| s.load());
            Watchdog::start(c, host.now_ms(), kept.as_ref())
        });
        Self {
            host,
            opts,
            shared,
            events,
            endpoints,
            up: false,
            lost: false,
            state: SessionState::Down,
            epoch: 0,
            retry_at: 0,
            hold_until: 0,
            backoff_ms,
            hello: None,
            info: None,
            caps: None,
            ieee: [0; 8],
            net: NetState::None,
            network: None,
            ownership: NetworkOwnership::Unknown,
            key_readable: None,
            held: VecDeque::new(),
            fifo: VecDeque::new(),
            jobs: VecDeque::new(),
            inflight: Vec::new(),
            next_tsn: 0,
            permit_until: None,
            permit_published: 0,
            codes: PendingCodes::default(),
            codes_only: false,
            codes_only_until: 0,
            coord_open_until: None,
            router_windows: Vec::new(),
            zdo: Vec::new(),
            local: None,
            twin: None,
            bdb: None,
            nwk_cache: VecDeque::new(),
            parents: VecDeque::new(),
            lqi: VecDeque::new(),
            annce: VecDeque::new(),
            zdo_tsn: 0,
            out: VecDeque::new(),
            tx_power,
            refresh_pending: false,
            registered: false,
            pending: None,
            left_fc: None,
            stats: Stats::default(),
            times: SessionTimes::default(),
            start: None,
            failed_starts: 0,
            report_at: 0,
            wd,
            wd_seen: (0, 0),
            wd_at: 0,
            wd_hold: None,
            transport_line: false,
            boot_until: 0,
            link_seen: 0,
            link_check_at: 0,
        }
    }

    fn now(&self) -> u64 {
        self.host.now_ms()
    }

    // ------------------------------------------------------------ loop

    fn run(&mut self) {
        self.hold_requests();
        loop {
            if !self.take_inbox() || self.events.is_closed() {
                break;
            }
            self.watchdog_tick();
            if self.up && !self.lost {
                self.check_reconnect();
            }
            if self.lost {
                self.lose_session();
                continue;
            }
            if !self.up {
                self.while_down();
                continue;
            }
            // The application is behind: indications wait in the host.
            if !self.flush() {
                self.keep_link();
                continue;
            }
            self.dispatch(false);
            if self.host.queued() == 0 {
                self.expire();
            }
            if self.refresh_pending {
                self.refresh_network();
                continue;
            }
            if let Some(p) = self.pending.take() {
                self.resume(p);
                continue;
            }
            if let Some(job) = self.jobs.pop_front() {
                self.admin(job);
                continue;
            }
            if self.step_queue() {
                continue;
            }
            self.service();
        }
        self.stopped();
    }

    fn take_inbox(&mut self) -> bool {
        for m in self.shared.inbox.take() {
            match m {
                Msg::Cmd(id, cmd) => self.fifo.push_back((id, cmd)),
                Msg::Admin(job) => self.jobs.push_back(job),
                Msg::Stop => return false,
            }
        }
        if self.fifo.is_empty() && self.fifo.capacity() > QUEUE_KEEP {
            self.fifo.shrink_to(QUEUE_KEEP);
        }
        true
    }

    /// The NCP health watchdog's second ([`hub_coord::watchdog`]): the
    /// host's SREQ counters, the session and network, the holds; then a
    /// keepalive (`UTIL_GET_DEVICE_INFO`) or a reset when it says so.
    /// Only from the loop, never inside a job.
    fn watchdog_tick(&mut self) {
        let now = self.now();
        if self.wd.is_none() || now < self.wd_at {
            return;
        }
        self.wd_at = now + 1000;
        let c = self.host.counters();
        let (a0, t0) = std::mem::replace(&mut self.wd_seen, (c.sreq_answers, c.sreq_timeouts));
        let health = match self.state {
            SessionState::Ready if self.net == NetState::FormedDown => Health::NotReady,
            SessionState::Ready => Health::Ready,
            SessionState::Incompatible | SessionState::Stopped => Health::Exempt,
            SessionState::Down | SessionState::Negotiating | SessionState::Resuming => {
                Health::NotReady
            }
        };
        // A job across its NCP reset holds it until the job ends.
        let pending = self.pending.as_ref().map(|p| match p {
            Pending::Form(..) => "form",
            Pending::Leave(_) => "network reset",
            Pending::Restore(..) => "restore",
        });
        let held = self
            .wd_hold
            .take()
            .or(pending)
            .or_else(|| self.opts.remote.as_ref().and_then(|r| r.down()))
            .or_else(|| self.opts.line.as_ref().and_then(|l| l.busy()));
        let up = self.up;
        let Some(wd) = self.wd.as_mut() else { return };
        // Any answer in this second: the NCP's stack runs. Timeouts count
        // with the session up only (a start pings a Z-Stack that boots).
        if c.sreq_answers != a0 {
            wd.answered(now);
        } else if up {
            for _ in 0..c.sreq_timeouts.wrapping_sub(t0).min(64) {
                wd.timed_out(now);
            }
        }
        wd.observe(now, health);
        match wd.poll(now, held) {
            Verdict::Ok => {}
            Verdict::Probe => {
                let timeout = wd.config().probe_timeout;
                let answered = match self.host.call_with(&Request::GetDeviceInfo, timeout) {
                    Ok(_) => true,
                    Err(e) if is_link_error(&e) => {
                        self.link_error(&e);
                        return self.watchdog_publish();
                    }
                    Err(HostError::Timeout { .. }) => false,
                    Err(_) => true,
                };
                let now = self.now();
                if let Some(wd) = self.wd.as_mut() {
                    wd.probed(now, answered);
                }
            }
            Verdict::Reset(why) => {
                let ok = self.watchdog_reset(why);
                let now = self.now();
                if let Some(wd) = self.wd.as_mut() {
                    wd.reset_done(now, why, ok);
                }
            }
        }
        self.watchdog_publish();
    }

    /// A remote radio's link connected again since the session last
    /// looked: the NCP may have restarted meanwhile (the bridge's board
    /// lost power) and its `SYS_RESET_IND` gone nowhere, the endpoints and
    /// the ZDO callback registration (RAM) with it; or another host
    /// (Zigbee2MQTT, ZHA on the same bridge) formed or restored another
    /// network on it and registered its own endpoint 1. A started
    /// coordinator stays `DEV_ZB_COORD` (one the session had not started
    /// was not started meanwhile), its network in NV is the session's
    /// (extended PAN ID, PAN ID, channel, key sequence and key ID; none
    /// when the session had none), and an endpoint it kept is registered
    /// again with `APS_DUPLICATE_ENTRY`; another radio behind the bridge
    /// has another IEEE. Otherwise the session starts again and reports
    /// the NCP's network for the ownership checks (another network's
    /// records stay closed).
    fn check_reconnect(&mut self) {
        let Some(n) = self.opts.remote.as_ref().map(|r| r.connections()) else {
            return;
        };
        if n == self.link_seen
            || self.now() < self.link_check_at
            || self
                .opts
                .remote
                .as_ref()
                .is_some_and(|r| r.down().is_some())
        {
            return;
        }
        match self.ncp_kept_session() {
            Ok(None) => {
                debug!("znp: the radio link connected again; the NCP kept its session");
                self.link_seen = n;
            }
            Ok(Some(why)) => {
                warn!("znp: the NCP changed while the radio link was down ({why}): a new session");
                self.link_seen = n;
                self.lost = true;
            }
            // Asked again a little later (the watchdog sees the timeouts).
            Err(HostError::Timeout { .. }) => self.link_check_at = self.now() + 5_000,
            Err(e) if is_link_error(&e) => self.link_error(&e),
            Err(e) => {
                debug!("znp: after the reconnect: {e}");
                self.link_seen = n;
            }
        }
    }

    /// Why the NCP no longer holds this session's state (`None`: it does).
    fn ncp_kept_session(&mut self) -> Result<Option<&'static str>, HostError> {
        if let Response::ExtAddr { ieee } = self.host.call(&Request::GetExtAddr)?
            && ieee != self.ieee
        {
            return Ok(Some("another radio answers"));
        }
        if self.net == NetState::Up
            && let Response::DeviceInfo(i) = self.host.call(&Request::GetDeviceInfo)?
            && i.state != dev_state::ZB_COORD
        {
            return Ok(Some("the coordinator is no longer started"));
        }
        // Before the endpoint is registered again: nothing goes to a
        // network that is not the session's.
        let net = self.net;
        if net == NetState::FormedDown
            && let Response::DeviceInfo(i) = self.host.call(&Request::GetDeviceInfo)?
            && i.state == dev_state::ZB_COORD
        {
            return Ok(Some("a network was started"));
        }
        let was = match &self.ownership {
            NetworkOwnership::Observed(i) => Some(*i),
            _ => None,
        };
        match (net, was) {
            (NetState::Up | NetState::FormedDown, Some(was)) => match self.nv_identity() {
                Ok((_, now)) if now == was => {}
                Ok(_) => return Ok(Some("the network changed")),
                Err(HostError::Status { .. } | HostError::Malformed { .. }) => {
                    return Ok(Some("the network is gone"));
                }
                Err(e) => return Err(e),
            },
            (NetState::Up, None) => return Ok(Some("the session's network is unknown")),
            (NetState::None, _) if self.stored_network()?.is_some() => {
                return Ok(Some("a network was formed"));
            }
            _ => {}
        }
        if self.registered
            && let Some(e) = self.endpoints.first().cloned()
        {
            let req = Request::AfRegister {
                ep: e.ep,
                profile: e.profile,
                device_id: e.device_id,
                version: e.version,
                latency: 0,
                in_clusters: e.in_clusters,
                out_clusters: e.out_clusters,
            };
            if self
                .host
                .call(&req)?
                .status()
                .is_some_and(|s| s.is_success())
            {
                return Ok(Some("its endpoints were gone"));
            }
        }
        Ok(None)
    }

    /// The watchdog's reset: the board's line, else the transport's, else
    /// `SYS_RESET_REQ`; a new session once Z-Stack booted
    /// ([`ZSTACK_BOOT_MS`]). `true` when the reset went out.
    fn watchdog_reset(&mut self, why: Stuck) -> bool {
        let ok = if let Some(line) = &self.opts.line {
            warn!("znp: NCP watchdog: {why}; resetting the NCP through its reset line");
            line.reset()
                .inspect_err(|e| warn!("znp: NCP watchdog: reset line: {e}"))
                .is_ok()
        } else {
            match self.host.transport_mut().reset_radio() {
                Ok(true) => {
                    warn!("znp: NCP watchdog: {why}; reset the NCP through its reset line");
                    self.transport_line = true;
                    true
                }
                r => {
                    if let Err(e) = r {
                        warn!("znp: NCP watchdog: reset line: {e}");
                    }
                    warn!("znp: NCP watchdog: {why}; resetting the NCP with SYS_RESET_REQ");
                    self.host
                        .send(&Request::ResetReq { soft: true })
                        .inspect_err(|e| warn!("znp: NCP watchdog: SYS_RESET_REQ: {e}"))
                        .is_ok()
                }
            }
        };
        let now = self.now();
        self.boot_until = now + ZSTACK_BOOT_MS;
        if self.up {
            self.lost = true;
        } else {
            self.retry_at = now;
        }
        ok
    }

    /// The report for the admin, and the memory kept when it changed (a
    /// write per reset, and once when a stable NCP ends the streak).
    fn watchdog_publish(&mut self) {
        let now = self.now();
        let line = self.opts.line.is_some() || self.transport_line;
        let Some(wd) = self.wd.as_mut() else { return };
        if let Some(m) = wd.take_changed()
            && let Some(store) = &self.opts.watchdog_store
        {
            store.save(&m);
        }
        let mut r = wd.report(now);
        r.reset_line = line;
        *self.shared.watchdog.lock().unwrap() = Some(r);
    }

    fn stopped(&mut self) {
        self.shared.stopped.store(true, Ordering::SeqCst);
        for m in self.shared.inbox.close() {
            if let Msg::Admin(job) = m {
                job.fail(CoordError::LinkDown);
            }
        }
        for job in self.jobs.drain(..) {
            job.fail(CoordError::LinkDown);
        }
        for w in self.zdo.drain(..) {
            w.slot.answer(Answer::Zdo(Err(CoordError::LinkDown)));
        }
        self.pending_lost();
        self.state = SessionState::Stopped;
        self.publish();
        debug!("znp: worker stopped");
    }

    /// Without a session: admin jobs fail at once (except behind a job's
    /// NCP reset), a new session starts when due.
    fn while_down(&mut self) {
        self.report(false);
        if self.pending.is_none() {
            for job in self.jobs.drain(..) {
                job.fail(CoordError::LinkDown);
            }
        }
        if !self.holding() {
            self.drop_held_requests();
        }
        if self.now() >= self.retry_at.max(self.boot_until) {
            self.start_session();
            if !self.up {
                self.pending_lost();
            }
        } else {
            if self.host.pump(self.opts.poll).is_err() {
                thread::sleep(self.opts.poll);
            }
            while self.host.poll().is_some() {}
        }
    }

    /// A job's pending part cannot go on: no session.
    fn pending_lost(&mut self) {
        let e = || CoordError::described(CoordError::LinkDown, "no NCP session after the reset");
        match self.pending.take() {
            Some(Pending::Form(_, slot)) => slot.answer(Answer::Form(Err(e()))),
            Some(Pending::Leave(slot)) => slot.answer(Answer::Unit(Err(e()))),
            Some(Pending::Restore(_, slot)) => slot.answer(Answer::Restore(Err(e()))),
            None => {}
        }
    }

    /// One slice of link service, then the indications that came.
    fn service(&mut self) {
        self.report(false);
        if let Err(e) = self.host.pump(self.opts.poll) {
            self.link_error(&e);
        }
        self.dispatch(false);
    }

    /// Reads the UART only (the application is behind).
    fn keep_link(&mut self) {
        self.report(false);
        if let Err(e) = self.host.pump(self.opts.poll) {
            self.link_error(&e);
        }
    }

    fn link_error(&mut self, e: &HostError) {
        if is_link_error(e) {
            if !self.lost {
                warn!("znp: link lost: {e}");
            }
            self.lost = true;
        }
    }

    /// Hands the host's indications to the handlers (to the held buffer
    /// before the session is announced). `all`: even beyond [`OUT_LIMIT`].
    fn dispatch(&mut self, all: bool) {
        while all || self.out.len() < OUT_LIMIT {
            let Some(cb) = self.host.poll() else { break };
            if self.up {
                self.on_callback(cb);
            } else {
                self.held.push_back(cb);
            }
        }
        let dropped = self.host.counters().dropped_callbacks;
        if dropped > self.stats.host_dropped {
            let n = dropped - self.stats.host_dropped;
            self.stats.host_dropped = dropped;
            self.emit(CoordEvent::Dropped { events: n });
        }
        self.flush();
    }

    // ------------------------------------------------------------ events

    fn emit(&mut self, ev: CoordEvent) {
        self.out.push_back(ev);
        self.flush();
    }

    fn flush(&mut self) -> bool {
        while let Some(ev) = self.out.pop_front() {
            if let Err(ev) = self.events.try_push(ev) {
                self.out.push_front(ev);
                return false;
            }
        }
        true
    }

    fn done(&mut self, id: RequestId, t: Terminal) {
        if let Terminal::NotDelivered(e) | Terminal::Refused(e) | Terminal::Unknown(e) = &t {
            debug!("znp: request {}: {e}", id.0);
        }
        self.emit(CoordEvent::Done { id, t });
    }

    #[inline(never)]
    fn report(&mut self, force: bool) {
        let Some(link) = &self.opts.link else { return };
        let now = self.host.now_ms();
        if !force && now < self.report_at {
            return;
        }
        self.report_at = now + 1000;
        let r = LinkReport {
            sessions: self.stats.sessions,
            failed_starts: self.failed_starts,
            up: self.up,
            start: self.start,
            fw: self.info.as_ref().map(|i| i.fw.clone()).unwrap_or_default(),
            counters: self.host.counters(),
        };
        *link.lock().unwrap_or_else(|p| p.into_inner()) = r;
    }

    fn publish(&self) {
        let now = self.now();
        let permit_join_s = self
            .permit_until
            .map_or(0, |t| t.saturating_sub(now).div_ceil(1000) as u32);
        let up = self.state == SessionState::Ready;
        *self.shared.status.lock().unwrap() = CoordStatus {
            session: self.state,
            epoch: up.then_some(self.epoch),
            ncp: self.info.clone().filter(|_| up),
            caps: self.caps.clone().filter(|_| up),
            network_state: if up { self.net } else { NetState::None },
            network: self.network.filter(|_| up),
            ownership: if up {
                self.ownership.clone()
            } else {
                NetworkOwnership::Unknown
            },
            permit_join_s,
        };
    }

    /// The profile of hub endpoint `ep`.
    fn profile_of(&self, ep: u8) -> u16 {
        self.endpoints
            .iter()
            .find(|e| e.ep == ep)
            .or_else(|| self.endpoints.first())
            .map_or(HA_PROFILE, |e| e.profile)
    }

    fn on_callback(&mut self, cb: Callback) {
        match cb {
            Callback::DataConfirm { status, ep, tsn } => self.on_confirm(status, ep, tsn),
            Callback::Incoming(m) => self.on_incoming(*m),
            Callback::ZdoMsg {
                src,
                was_broadcast,
                cluster,
                security_use: _,
                tsn,
                mac_dst: _,
                data,
            } => self.on_zdo(src, cluster, tsn, data, was_broadcast),
            Callback::ZdoRsp { id, src, payload } => {
                self.local_answer(ZdoPath::Areq, src, |r, _| r == id, &payload);
            }
            Callback::EndDeviceAnnce {
                nwk,
                ieee,
                capabilities,
                ..
            } => {
                let ieee = u64::from_le_bytes(ieee);
                self.learn(ieee, nwk);
                self.code_used(ieee);
                // The ZDO callback path brings the frame itself; this one
                // only when it did not (dedup both ways).
                if self.annce_seen(ieee) {
                    return;
                }
                let mut payload = vec![0u8];
                payload.extend_from_slice(&nwk.to_le_bytes());
                payload.extend_from_slice(&ieee.to_le_bytes());
                payload.push(capabilities);
                let lqi = self.lqi_of(nwk);
                self.emit(CoordEvent::Indication(ApsIndication {
                    src_nwk: nwk,
                    src_ieee: Some(ieee),
                    src_ep: 0,
                    dst_ep: 0,
                    group: None,
                    profile: 0,
                    cluster: ZDO_DEVICE_ANNCE,
                    payload,
                    lqi,
                    rssi: ApsIndication::RSSI_UNKNOWN,
                    last_hop: None,
                    broadcast: true,
                }));
            }
            Callback::TcDevice { nwk, ieee, parent } => {
                let ieee = u64::from_le_bytes(ieee);
                let kind = self.join_kind(parent);
                debug!("znp: {ieee:016X} admitted as 0x{nwk:04X} via 0x{parent:04X}: {kind:?}");
                // Admitted with its install code: the code stays until its
                // Device_annce (a failed key transport is tried again with
                // it), and its trust center entry is never erased now (it
                // may be the device's link key).
                if self.codes.admitted(ieee) {
                    info!("znp: {ieee:016X} admitted with its install code");
                }
                self.learn(ieee, nwk);
                self.parents.retain(|(i, _)| *i != ieee);
                if self.parents.len() >= NWK_CACHE {
                    self.parents.pop_front();
                }
                self.parents.push_back((ieee, parent));
                self.emit(CoordEvent::DeviceJoined { ieee, nwk, kind });
            }
            Callback::Leave {
                nwk,
                ieee,
                request,
                rejoin,
                ..
            } => {
                if ieee == self.ieee || request {
                    debug!("znp: leave indication of the coordinator ignored");
                    return;
                }
                let ieee = u64::from_le_bytes(ieee);
                self.stats.devices_left += 1;
                self.nwk_cache.retain(|(i, _)| *i != ieee);
                info!("znp: {ieee:016X} left (0x{nwk:04X}), rejoin {rejoin}");
                self.emit(CoordEvent::DeviceLeft {
                    ieee,
                    nwk,
                    rejoin: Some(rejoin),
                    aged_out: false,
                });
            }
            Callback::StateChange { state } => self.on_state(state),
            Callback::PermitJoin { duration } => {
                let now = self.now();
                self.permit_until = (duration > 0).then(|| now + u64::from(duration) * 1000);
                if duration == 0 {
                    self.joining_closed();
                }
                self.coord_window(duration);
                self.publish();
            }
            Callback::SrcRtg { dst, relays } => {
                self.stats.route_records += 1;
                debug!("znp: source route to 0x{dst:04X} via {relays:04X?}");
                self.emit(CoordEvent::RouteRecord { src: dst, relays });
            }
            Callback::Concentrator { nwk, .. } => debug!("znp: concentrator 0x{nwk:04X}"),
            Callback::BdbCommissioning {
                status, remaining, ..
            } => {
                debug!("znp: BDB commissioning status {status}, remaining modes {remaining}");
                if remaining == 0 {
                    self.bdb = Some(status);
                }
            }
            Callback::ResetInd { reason, .. } => {
                warn!("znp: the NCP restarted (reason {reason})");
                self.lost = true;
            }
            Callback::Unknown { subsystem, id, .. } => {
                if subsystem == crate::frame::subsystem::ZGP {
                    if self.stats.gp_frames == 0 {
                        info!("znp: Green Power indication ignored (not supported)");
                    }
                    self.stats.gp_frames += 1;
                } else {
                    debug!("znp: indication {subsystem:02X}:{id:02X} ignored");
                }
            }
        }
    }

    fn on_state(&mut self, state: u8) {
        match state {
            dev_state::ZB_COORD => {
                if self.net != NetState::Up {
                    self.net = NetState::Up;
                    self.refresh_pending = true;
                    self.emit(CoordEvent::NetworkState(NetChange::Up));
                }
            }
            dev_state::COORD_STARTING => {
                if self.net != NetState::Up {
                    self.emit(CoordEvent::NetworkState(NetChange::Forming));
                }
            }
            dev_state::HOLD | dev_state::INIT => {
                if self.net == NetState::Up {
                    self.net = NetState::FormedDown;
                    self.emit(CoordEvent::NetworkState(NetChange::Down));
                }
            }
            s => debug!("znp: device state {s}"),
        }
        self.publish();
    }

    /// `ieee` announced itself: its install code did its work (its trust
    /// center entry is the device's link key now).
    fn code_used(&mut self, ieee: u64) {
        if self.codes.used(ieee).is_some() {
            info!("znp: {ieee:016X} joined with its install code");
        }
    }

    /// A Device_annce of `ieee` was passed on within [`ANNCE_DEDUP_MS`];
    /// notes this one otherwise.
    fn annce_seen(&mut self, ieee: u64) -> bool {
        let now = self.now();
        self.annce
            .retain(|(_, t)| now.saturating_sub(*t) < ANNCE_DEDUP_MS);
        if self.annce.iter().any(|(i, _)| *i == ieee) {
            return true;
        }
        self.annce.push_back((ieee, now));
        false
    }

    /// The coordinator's joining window: open for `secs` from now, or
    /// closed now (0).
    pub(super) fn coord_window(&mut self, secs: u8) {
        let now = self.now();
        self.coord_open_until = if secs > 0 {
            Some(now + u64::from(secs) * 1000)
        } else {
            self.coord_open_until.map(|t| t.min(now))
        };
    }

    /// A joining window the backend opened on router `target` (0xFFFC:
    /// every router) for `secs`, or closed now (0).
    pub(super) fn router_window(&mut self, target: u16, secs: u8) {
        let now = self.now();
        self.router_windows
            .retain(|(_, t)| now < t.saturating_add(JOIN_GRACE_MS));
        if secs == 0 {
            for (r, t) in &mut self.router_windows {
                if target >= 0xFFF8 || *r == target {
                    *t = (*t).min(now);
                }
            }
            return;
        }
        let until = now + u64::from(secs) * 1000;
        match self.router_windows.iter_mut().find(|(r, _)| *r == target) {
            Some((_, t)) => *t = until,
            None => self.router_windows.push((target, until)),
        }
    }

    /// How a device the trust center admitted joined. `ZDO_TC_DEV_IND`
    /// does not say (nor does the Device_annce): Z-Stack sends it for an
    /// association and also for a secured or trust center rejoin (a
    /// router's Update-Device, a child's secure rejoin). An association
    /// needs a joining window: the coordinator's for its own child
    /// (`parent` 0x0000), a router's the backend opened for a router's
    /// child (either for an unknown parent), within [`JOIN_GRACE_MS`]
    /// after it closed. Otherwise it is a rejoin, which the application
    /// takes for a pairing only while joining is open.
    fn join_kind(&self, parent: u16) -> JoinKind {
        let now = self.now();
        let open = |until: u64| now < until.saturating_add(JOIN_GRACE_MS);
        let coordinator = self.coord_open_until.is_some_and(open);
        let router = self.router_windows.iter().any(|(_, t)| open(*t));
        let association = match parent {
            0x0000 => coordinator,
            p if p < 0xFFF8 => router,
            _ => coordinator || router,
        };
        if association {
            JoinKind::Association
        } else {
            JoinKind::SecuredRejoin
        }
    }

    fn lqi_of(&self, nwk: u16) -> u8 {
        self.lqi
            .iter()
            .rev()
            .find(|(n, _)| *n == nwk)
            .map_or(0, |(_, l)| *l)
    }

    fn note_lqi(&mut self, nwk: u16, lqi: u8) {
        self.lqi.retain(|(n, _)| *n != nwk);
        if self.lqi.len() >= NWK_CACHE {
            self.lqi.pop_front();
        }
        self.lqi.push_back((nwk, lqi));
    }

    fn on_incoming(&mut self, m: Incoming) {
        if m.src == 0x0000 && m.src_ieee.is_none() {
            // The coordinator's own broadcast or group frame.
            self.stats.loopbacks += 1;
            return;
        }
        if m.ext {
            self.stats.ext_messages += 1;
        }
        self.note_lqi(m.src, m.lqi);
        let src_ieee = m.src_ieee.map(u64::from_le_bytes);
        let ind = ApsIndication {
            src_nwk: m.src,
            src_ieee,
            src_ep: m.src_ep,
            dst_ep: m.dst_ep,
            group: (m.group != 0).then_some(m.group),
            profile: self.profile_of(m.dst_ep),
            cluster: m.cluster,
            payload: m.data,
            lqi: m.lqi,
            rssi: ApsIndication::RSSI_UNKNOWN,
            last_hop: (!m.was_broadcast && m.group == 0 && m.mac_src < 0xFFF8).then_some(m.mac_src),
            broadcast: m.was_broadcast && m.group == 0,
        };
        self.emit(CoordEvent::Indication(ind));
    }

    /// A ZDO answer from `src` on `path` (`same`: it is the AREQ / raw
    /// cluster of a wait's `(rsp_id, cluster)`): the twin of one a wait
    /// took is dropped once; else it answers the [`LocalWait`] it fits,
    /// whose other copy becomes the twin.
    fn local_answer(
        &mut self,
        path: ZdoPath,
        src: u16,
        same: impl Fn(u8, u16) -> bool,
        payload: &[u8],
    ) {
        let now = self.now();
        if let Some(t) = self
            .twin
            .take_if(|t| t.path == path && t.src == src && same(t.rsp_id, t.cluster))
            && now <= t.until
        {
            return;
        }
        if let Some(w) = &mut self.local
            && w.src == src
            && same(w.rsp_id, w.cluster)
            && w.takes(payload)
        {
            w.got = Some(payload.to_vec());
            self.twin = Some(Twin {
                path: match path {
                    ZdoPath::Areq => ZdoPath::Raw,
                    ZdoPath::Raw => ZdoPath::Areq,
                },
                rsp_id: w.rsp_id,
                cluster: w.cluster,
                src,
                until: now + TWIN_MS,
            });
        }
    }

    fn on_zdo(&mut self, src: u16, cluster: u16, tsn: u8, data: Vec<u8>, broadcast: bool) {
        self.local_answer(ZdoPath::Raw, src, |_, c| c == cluster, &data);
        if let Some(i) = self
            .zdo
            .iter()
            .position(|w| w.nwk == src && cluster == w.cluster | 0x8000 && w.tsn == tsn)
        {
            let w = self.zdo.remove(i);
            w.slot.answer(Answer::Zdo(Ok(data.clone())));
        }
        if src == 0x0000 {
            // Answers to the host's MT ZDO commands and loopbacks of the
            // coordinator's own requests.
            self.stats.loopbacks += 1;
            return;
        }
        let mut src_ieee = None;
        if cluster == ZDO_DEVICE_ANNCE && data.len() >= 10 {
            let nwk = u16::from_le_bytes([data[0], data[1]]);
            let ieee = u64::from_le_bytes(data[2..10].try_into().unwrap());
            self.learn(ieee, nwk);
            self.code_used(ieee);
            if self.annce_seen(ieee) {
                return;
            }
            src_ieee = Some(ieee);
        }
        let mut payload = Vec::with_capacity(data.len() + 1);
        payload.push(tsn);
        payload.extend_from_slice(&data);
        let lqi = self.lqi_of(src);
        self.emit(CoordEvent::Indication(ApsIndication {
            src_nwk: src,
            src_ieee,
            src_ep: 0,
            dst_ep: 0,
            group: None,
            profile: 0,
            cluster,
            payload,
            lqi,
            rssi: ApsIndication::RSSI_UNKNOWN,
            last_hop: None,
            broadcast,
        }));
    }

    /// Remembers the short address of `ieee` (joins, announcements).
    fn learn(&mut self, ieee: u64, nwk: u16) {
        self.nwk_cache.retain(|(i, _)| *i != ieee);
        if self.nwk_cache.len() >= NWK_CACHE {
            self.nwk_cache.pop_front();
        }
        self.nwk_cache.push_back((ieee, nwk));
    }

    // ------------------------------------------------------------ session

    fn start_session(&mut self) {
        if self.state != SessionState::Incompatible {
            self.state = SessionState::Negotiating;
            self.publish();
        }
        self.held.clear();
        self.lost = false;
        self.net = NetState::None;
        self.times = SessionTimes::default();
        let t0 = self.now();
        match self.configure() {
            Ok(true) if !self.lost => {
                self.times.total_ms = self.now().saturating_sub(t0) as u32;
                self.start = Some(self.times);
                self.announce();
            }
            Ok(true) => self.retry_later(),
            Ok(false) => {}
            Err(e) => {
                warn!("znp: no session: {e}");
                self.retry_later();
            }
        }
    }

    fn retry_later(&mut self) {
        self.failed_starts += 1;
        if self.state != SessionState::Incompatible {
            self.state = SessionState::Down;
        }
        self.lost = false;
        self.retry_at = self.now() + self.backoff_ms;
        let max = self.opts.retry_max.as_millis() as u64;
        self.backoff_ms = (self.backoff_ms * 2).clamp(1, max.max(1));
        self.publish();
        self.report(true);
    }

    /// The NCP runs no supported Z-Stack: queued requests can never go
    /// out. Tried again slowly (the NCP may be flashed).
    fn incompatible(&mut self, why: &str) {
        warn!("znp: {why}");
        if self.state != SessionState::Incompatible {
            self.emit(CoordEvent::Session(Box::new(SessionEvent::Incompatible)));
        }
        self.state = SessionState::Incompatible;
        for (id, _) in std::mem::take(&mut self.fifo) {
            let e = CoordError::described(CoordError::LinkDown, why.to_string());
            self.end_queued(id, Terminal::Unknown(e));
        }
        self.retry_at = self.now() + self.opts.retry_max.as_millis() as u64;
        self.publish();
    }

    /// Finds the NCP, checks it, writes the stack settings, resets it,
    /// resumes a stored network, registers the endpoints and the ZDO
    /// callbacks. `Ok(false)`: an incompatible NCP (reported).
    fn configure(&mut self) -> Result<bool, HostError> {
        self.info = None;
        self.caps = None;
        self.key_readable = None;
        let mut t = self.now();
        let mut lap = |w: &Self| {
            let now = w.now();
            let d = now.saturating_sub(t) as u32;
            t = now;
            d
        };
        let hello = self.host.connect()?;
        self.transport_line |= hello.attempt == 1;
        if hello.attempt > 0 {
            info!(
                "znp: the NCP answered after {}",
                if hello.attempt == 1 {
                    "a hardware reset"
                } else {
                    "the bootloader skip byte"
                }
            );
        }
        let v = hello.version;
        // No build revision (none in SYS_VERSION, or 0): no published Z-Stack
        // coordinator build, but a vendor's own radio firmware (SONOFF's on
        // the Zigbee Bridge Pro: MT 2.7.11, revision 0) or TI's unmodified
        // sample, whose settings and behaviour nobody has checked. The
        // CC253x stacks (Home 1.2 on MT 2.6, 3.0.x) send none either: they
        // get their product's message below.
        if unrevised(&v) {
            self.incompatible(&format!(
                "the NCP's Z-Stack reports no build revision (product {}, MT {}.{}.{}): a vendor's own radio firmware, not a \
                 Z-Stack 3.x.0 coordinator build; flash one, e.g. Koenkk's {} (on the SONOFF Zigbee Bridge Pro the builds made \
                 for its DIO_8 bootloader pin, Tasmota's SonoffZBPro_coord_20240710 or _20230507)",
                v.product,
                v.major,
                v.minor,
                v.maint,
                super::VERIFIED_BUILD
            ));
            return Ok(false);
        }
        if v.product != product::ZSTACK_3X0 || !hello.zstack3() {
            let what = match v.product {
                product::ZSTACK_12 => "Z-Stack Home 1.2",
                product::ZSTACK_30X => "Z-Stack 3.0.x",
                _ => "an unknown Z-Stack",
            };
            self.incompatible(&format!(
                "the NCP runs {what} (product {}, MT {}.{}.{}): only Z-Stack 3.x.0 coordinator firmware is supported",
                v.product, v.major, v.minor, v.maint
            ));
            return Ok(false);
        }
        let build = v.code_revision.unwrap_or(0);
        if build < super::VERIFIED_BUILD {
            if !self.opts.accept_old_builds {
                self.incompatible(&format!(
                    "Z-Stack 3.x.0 build {build} is older than {}: refused",
                    super::VERIFIED_BUILD
                ));
                return Ok(false);
            }
            warn!(
                "znp: Z-Stack 3.x.0 build {build} is older than {} (not verified)",
                super::VERIFIED_BUILD
            );
        }
        match self.host.call(&Request::AssocFindDevice { index: 0 })? {
            Response::AssocDevice { data } if data.len() == AssocDevice::SIZE => {}
            Response::AssocDevice { data } => {
                self.incompatible(&format!(
                    "{}-byte association entries: not a 32-bit Z-Stack 3.x.0 build",
                    data.len()
                ));
                return Ok(false);
            }
            other => {
                return Err(HostError::Unexpected {
                    subsystem: 0x07,
                    id: id::UTIL_ASSOC_FIND_DEVICE,
                    got: format!("{other:?}"),
                });
            }
        }
        self.hello = Some(hello);
        self.times.connect_ms = lap(self);
        self.write_settings(build)?;
        self.times.settings_ms = lap(self);
        self.host.reset()?;
        self.times.reset_ms = lap(self);
        self.resume_network()?;
        self.times.network_ms = lap(self);
        // Without a network, after the forming (an application endpoint
        // registered before a BDB formation delays it by 76 to 93 s on a
        // CC2652P, HIL; zigpy-znp and zigbee-herdsman register after it).
        self.registered = false;
        if self.net != NetState::None {
            self.register()?;
        }
        self.ieee = match self.host.call(&Request::GetExtAddr)? {
            Response::ExtAddr { ieee } => ieee,
            other => {
                return Err(HostError::Unexpected {
                    subsystem: 0x01,
                    id: id::SYS_GET_EXT_ADDR,
                    got: format!("{other:?}"),
                });
            }
        };
        if self.net == NetState::Up {
            self.after_network_up()?;
        }
        self.info = Some(Arc::new(NcpInfo {
            // SYS_VERSION whole: product, build, MT version, transport.
            fw: v.describe(),
            protocol: (v.major, v.minor),
            build_id: {
                let mut b = [0u8; 8];
                b[..4].copy_from_slice(&build.to_le_bytes());
                b
            },
            chip: 0,
            ieee: Some(self.ieee),
            flash_size: 0,
            board: String::new(),
            product: "Z-Stack ZNP".into(),
            baud: self.opts.baud,
            flow_control: self.opts.flow_control,
        }));
        self.caps = Some(Arc::new(capabilities(
            self.opts.max_in_flight,
            self.opts.max_asdu,
        )));
        self.times.rest_ms = lap(self);
        Ok(true)
    }

    /// Network-independent settings in NV, written only when they differ
    /// (zigpy-znp `_write_stack_settings`): coordinator logical type,
    /// many-to-one source routing, every ZDO frame to the host, broadcast
    /// delivery time 3 s, child aging from the builds that spare Xiaomi
    /// devices. A reset follows anyway.
    fn write_settings(&mut self, build: u32) -> Result<(), HostError> {
        let settings: [(u16, u8); 8] = [
            (nv::LOGICAL_TYPE, LOGICAL_TYPE_COORDINATOR),
            (nv::CONCENTRATOR_ENABLE, 1),
            (nv::CONCENTRATOR_DISCOVERY, 120),
            (nv::CONCENTRATOR_RC, 1),
            (nv::SRC_RTG_EXPIRY_TIME, 255),
            (
                nv::NWK_CHILD_AGE_ENABLE,
                u8::from(build >= super::CHILD_AGING_BUILD),
            ),
            (nv::BCAST_DELIVERY_TIME, 30),
            (nv::ZDO_DIRECT_CB, 1),
        ];
        for (id, value) in settings {
            let current = match self.host.osal_read(id) {
                Ok(v) => v,
                Err(HostError::Status { .. }) => None,
                Err(e) => return Err(e),
            };
            if current.as_deref() != Some(&[value][..]) {
                debug!("znp: NV 0x{id:04X} = {value} (was {current:?})");
                match self.host.osal_write(id, &[value], true) {
                    Ok(()) => {}
                    Err(e @ HostError::Status { .. }) => warn!("znp: NV 0x{id:04X}: {e}"),
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(())
    }

    /// The NIB and the BDB flag say whether NV holds a network.
    fn stored_network(&mut self) -> Result<Option<Nib>, HostError> {
        let Some(nib) = self.host.osal_read(nv::NIB)? else {
            return Ok(None);
        };
        let nib = match Nib::decode(&nib) {
            Ok(n) => n,
            Err(e) => {
                warn!("znp: NIB: {e}");
                return Ok(None);
            }
        };
        let on = self.host.osal_read(nv::BDBNODEISONANETWORK)?;
        Ok((nib.formed() && on.as_deref() == Some(&[1][..])).then_some(nib))
    }

    /// Resumes the network NV holds (`ZDO_STARTUP_FROM_APP`, then
    /// `ZDO_STATE_CHANGE_IND` started as coordinator); without one nothing
    /// is started.
    fn resume_network(&mut self) -> Result<(), HostError> {
        self.network = None;
        if self.stored_network()?.is_none() {
            self.net = NetState::None;
            self.ownership = NetworkOwnership::NoNetwork;
            return Ok(());
        }
        self.net = NetState::FormedDown;
        self.ownership = NetworkOwnership::Unknown;
        let r = self.host.call(&Request::StartupFromApp { delay: 100 })?;
        debug!("znp: startup: {r:?}");
        let up = self.host.wait_for(
            self.opts.network_up_timeout,
            |c| matches!(c, Callback::StateChange { state } if *state == dev_state::ZB_COORD),
        )?;
        if up.is_some() {
            self.net = NetState::Up;
            self.settle_nib()?;
        } else {
            warn!("znp: the stored network did not come up; it is unknown");
        }
        Ok(())
    }

    /// Waits until the NIB shows the running network (zigpy-znp: the
    /// state takes a moment after the coordinator reports itself started).
    fn settle_nib(&mut self) -> Result<Option<Nib>, HostError> {
        for _ in 0..10 {
            if let Some(nib) = self.host.osal_read(nv::NIB)?
                && let Ok(nib) = Nib::decode(&nib)
                && nib.channel() != 0
                && nib.pan_id() != 0xFFFE
            {
                return Ok(Some(nib));
            }
            self.host.pump(Duration::from_millis(1000))?;
        }
        Ok(None)
    }

    /// The hub endpoints and every ZDO frame to the host (RAM: after every
    /// reset).
    pub(super) fn register(&mut self) -> Result<(), HostError> {
        for e in self.endpoints.clone() {
            let req = Request::AfRegister {
                ep: e.ep,
                profile: e.profile,
                device_id: e.device_id,
                version: e.version,
                latency: 0,
                in_clusters: e.in_clusters,
                out_clusters: e.out_clusters,
            };
            match self.host.call(&req)?.status() {
                Some(s) if s.is_success() || s == Status::APS_DUPLICATE_ENTRY => {}
                s => warn!("znp: AF_REGISTER {} refused: {s:?}", e.ep),
            }
        }
        match self
            .host
            .call(&Request::MsgCallbackRegister { cluster: 0xFFFF })?
            .status()
        {
            Some(s) if s.is_success() => {}
            s => warn!("znp: ZDO_MSG_CB_REGISTER: {s:?}"),
        }
        self.registered = true;
        Ok(())
    }

    /// The network as NV holds it and the operator's TX power.
    fn after_network_up(&mut self) -> Result<(), HostError> {
        self.read_network()?;
        if let Some(dbm) = self.tx_power {
            match self.host.call(&Request::SetTxPower { dbm })? {
                Response::TxPower { value: 0 } => {
                    if let Some(n) = &mut self.network {
                        n.tx_power = Some(dbm);
                    }
                }
                r => warn!("znp: TX power {dbm} dBm not applied: {r:?}"),
            }
        }
        Ok(())
    }

    /// NIB, network key and key ID: the NCP's [`NetworkIdentity`]. A key
    /// the build does not let the host read gives no key ID (EPID-only
    /// matching, design §8.5).
    fn read_network(&mut self) -> Result<(), HostError> {
        let (nib, identity) = self.nv_identity()?;
        self.key_readable = Some(identity.key_id.is_some());
        let tx_power = self.tx_power.or(self.network.and_then(|n| n.tx_power));
        self.network = Some(NetworkParams {
            pan_id: nib.pan_id(),
            ext_pan_id: nib.ext_pan_id(),
            channel: nib.channel(),
            nwk_update_id: nib.update_id(),
            key_seq: identity.key_seq,
            tx_power,
        });
        self.ownership = NetworkOwnership::Observed(identity);
        Ok(())
    }

    /// The network NV holds now (NIB, the active key's sequence number
    /// and ID) as its [`NetworkIdentity`], and the NIB.
    fn nv_identity(&mut self) -> Result<(Nib, NetworkIdentity), HostError> {
        let Some(nib) = self.host.osal_read(nv::NIB)? else {
            return Err(HostError::Status {
                subsystem: 0x01,
                id: id::SYS_OSAL_NV_READ_EXT,
                status: Status::NV_ITEM_UNINIT,
            });
        };
        let nib = Nib::decode(&nib).map_err(|e| HostError::Malformed {
            subsystem: 0x01,
            id: id::SYS_OSAL_NV_READ_EXT,
            why: e.to_string(),
        })?;
        let key = match self.host.osal_read(nv::NWK_ACTIVE_KEY_INFO) {
            Ok(Some(k)) => NwkKeyDesc::decode(&k).ok(),
            Ok(None) | Err(HostError::Status { .. }) => None,
            Err(e) => return Err(e),
        };
        let key_id = key
            .filter(|k| k.key != [0; 16])
            .map(|k| NetworkIdentity::key_id_for(&k.key));
        let key_seq = key.map_or(0, |k| k.seq);
        let identity = NetworkIdentity {
            ext_pan_id: nib.ext_pan_id(),
            key_id,
            pan_id: nib.pan_id(),
            channel: nib.channel(),
            key_seq,
            coordinator_ieee: self.ieee,
        };
        Ok((nib, identity))
    }

    /// The network came up or changed in the session: read again, the
    /// ownership reported.
    fn refresh_network(&mut self) {
        self.refresh_pending = false;
        if self.net != NetState::Up {
            return;
        }
        // A formation that finished after its request gave up.
        if !self.registered
            && let Err(e) = self.register()
        {
            self.link_error(&e);
            return;
        }
        match self.after_network_up() {
            Ok(()) => {
                self.publish();
                let o = self.ownership.clone();
                self.emit(CoordEvent::Ownership(Box::new(o)));
            }
            Err(e) => {
                warn!("znp: reading the network: {e}");
                self.link_error(&e);
            }
        }
    }

    /// The session is ready: ownership, `Up`, the network state, then the
    /// indications that came meanwhile.
    fn announce(&mut self) {
        // The session's own start checked the NCP on this connection.
        self.link_seen = self.opts.remote.as_ref().map_or(0, |r| r.connections());
        self.epoch = self.epoch.wrapping_add(1).max(1);
        if let Some(t) = &self.opts.traffic {
            t.store(super::traffic_closed(self.epoch), Ordering::SeqCst);
        }
        self.up = true;
        self.state = SessionState::Ready;
        self.stats.sessions += 1;
        self.backoff_ms = self.opts.retry_min.as_millis() as u64;
        self.publish();
        self.report(true);
        let (Some(info), Some(caps)) = (self.info.clone(), self.caps.clone()) else {
            unreachable!("configure sets both");
        };
        info!(
            "znp: session {} up ({}, network {:?}) in {}",
            self.epoch, info.fw, self.net, self.times
        );
        let o = self.ownership.clone();
        self.emit(CoordEvent::Ownership(Box::new(o)));
        self.emit(CoordEvent::Session(Box::new(SessionEvent::Up {
            epoch: self.epoch,
            info,
            caps,
        })));
        if self.net == NetState::Up {
            self.emit(CoordEvent::NetworkState(NetChange::Up));
        }
        for cb in std::mem::take(&mut self.held) {
            // The start's own indications are no news.
            if matches!(
                cb,
                Callback::StateChange { .. } | Callback::BdbCommissioning { .. }
            ) {
                continue;
            }
            self.on_callback(cb);
        }
    }

    /// Ends the session for an NCP reset a job does itself: `Down`, the
    /// requests on the NCP end; the job goes on.
    fn end_session(&mut self) {
        self.close_traffic();
        let was_up = self.up;
        if was_up {
            while let Some(cb) = self.host.poll() {
                self.on_callback(cb);
            }
        }
        self.up = false;
        self.state = SessionState::Resuming;
        self.net = NetState::None;
        if was_up {
            self.emit(CoordEvent::Session(Box::new(SessionEvent::Down)));
        }
        let lost = || CoordError::described(CoordError::DeliveryUnknown, "NCP reset or link lost");
        for f in std::mem::take(&mut self.inflight) {
            if let Owner::Request(id) = f.owner {
                self.done(id, Terminal::Unknown(lost()));
            }
        }
        for w in std::mem::take(&mut self.zdo) {
            w.slot.answer(Answer::Zdo(Err(lost())));
        }
        if self.permit_until.take().is_some() && was_up {
            self.emit(CoordEvent::PermitJoin { remaining_s: 0 });
        }
        // The NCP's reset closes its own window (no join under way
        // survives it) and clears bdbJoinUsesInstallCodeKey.
        self.coord_open_until = None;
        self.codes_only = false;
        self.local = None;
        self.twin = None;
        self.refresh_pending = false;
        self.publish();
    }

    /// The session ended (NCP reset, link failure, a job's reset).
    fn lose_session(&mut self) {
        self.lost = false;
        self.end_session();
        self.state = SessionState::Down;
        self.retry_at = self.now();
        self.drop_held_requests();
        self.hold_requests();
        self.publish();
        self.report(true);
    }

    fn hold_requests(&mut self) {
        self.hold_until = self
            .now()
            .saturating_add(self.opts.traffic_hold.as_millis() as u64);
    }

    pub(super) fn holding(&self) -> bool {
        self.now() < self.hold_until
    }

    fn close_traffic(&self) {
        if let Some(t) = &self.opts.traffic {
            t.store(0, Ordering::SeqCst);
        }
    }

    pub(super) fn traffic_open(&self) -> bool {
        self.opts.traffic.as_ref().is_none_or(|t| {
            self.up && t.load(Ordering::SeqCst) == super::traffic_closed(self.epoch) | 1
        })
    }

    pub(super) fn drop_held_requests(&mut self) {
        if self.traffic_open() {
            return;
        }
        for (id, _) in std::mem::take(&mut self.fifo) {
            let e = CoordError::described(
                CoordError::LinkDown,
                "not sent: the NCP's network is not verified as the application's",
            );
            self.end_queued(id, Terminal::Refused(e));
        }
    }

    /// Runs the link until `cond` holds, the deadline passes or the link
    /// is lost; indications are handled meanwhile.
    fn wait(&mut self, deadline: u64, cond: impl Fn(&Self) -> bool) -> bool {
        loop {
            if cond(self) {
                return true;
            }
            if self.lost || self.now() >= deadline {
                return false;
            }
            if self.flush() {
                self.service();
            } else {
                self.keep_link();
            }
            if self.up && self.host.queued() == 0 {
                self.expire();
            }
        }
    }

    /// 16 random bytes: the host's (SipHash keyed by the OS) XOR the
    /// NCP's `SYS_RANDOM`, so that either source alone suffices.
    pub(super) fn random16(&mut self) -> Result<[u8; 16], HostError> {
        let mut out = [0u8; 16];
        for (i, chunk) in out.chunks_mut(8).enumerate() {
            let mut h = std::collections::hash_map::RandomState::new().build_hasher();
            h.write_usize(i);
            h.write_u64(self.now());
            h.write_u128(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_nanos()),
            );
            chunk.copy_from_slice(&h.finish().to_le_bytes());
        }
        for pair in out.chunks_mut(2) {
            if let Response::Random { value } = self.host.call(&Request::Random)? {
                pair[0] ^= value as u8;
                pair[1] ^= (value >> 8) as u8;
            }
        }
        Ok(out)
    }
}

/// A Z-Stack that reports no build revision (none, or 0) and is not one of
/// the CC253x stacks (Z-Stack Home 1.2 on MT 2.6, Z-Stack 3.0.x), which are
/// refused with their product's own message.
pub(crate) fn unrevised(v: &crate::command::Version) -> bool {
    v.code_revision.unwrap_or(0) == 0
        && v.product != product::ZSTACK_30X
        && !(v.product == product::ZSTACK_12 && v.major == 2 && v.minor == 6)
}
