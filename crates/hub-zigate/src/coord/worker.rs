//! [`ZigateCoordinator`] and the `zigate-worker` thread that owns the
//! radio's UART (module docs of [`super`]): the loop, the session, events
//! and requests here, admin jobs in [`super::jobs`].

use std::collections::VecDeque;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use hub_coord::watchdog::{Health, Stuck, Verdict, Watchdog};
use hub_coord::worker::{
    Front, Outbox, TrafficGate, aps_admitted, control_admitted, not_verified, session_lost,
};
use hub_coord::{
    ApsDst, ApsIndication, ApsRequest, BackendConfig, Capabilities, Code, CoordError, CoordEvent,
    CoordStatus, Coordinator, EndpointConfig, EventQueue, Inventory, InventoryDevice, JoinKind,
    Kind, NcpInfo, NetChange, NetState, NetworkIdentity, NetworkOwnership, NetworkParams, Progress,
    Reply, Request as CoordRequest, RequestId, SessionEvent, SessionState, Terminal,
};
use log::{debug, info, warn};

use super::admin::{Answer, Job, Slot};
use super::convert::{
    capabilities, host_error, hub_error, is_link_error, refused_terminal, resource_busy, zps_error,
};
use super::{LinkReport, ZigateOptions};
use crate::frame::Frame;
use crate::host::{Clock, Expect, HostError, Key, Transport, ZigateHost, is_restart};
use crate::msg::{self, *};

/// Requests queued for the worker at most; more are refused with
/// [`CoordError::Busy`] (design §3.5, as the other backends).
pub const COMMAND_CAP: usize = 2048;

/// `HUB_INFO` asked this often after a new connection before the session
/// is given up, [`RECONNECT_RETRY_MS`] apart.
const RECONNECT_TRIES: u32 = 3;
const RECONNECT_RETRY_MS: u64 = 1_000;
/// A stored network down in a ready session is asked for this often.
const DOWN_POLL_MS: u64 = 5_000;

/// IEEE → short address entries kept for IEEE-addressed requests.
const NWK_CACHE: usize = 256;
/// A request that timed out keeps its APS counter this long for its late
/// outcome.
const EXPIRED_GRACE_MS: u64 = 120_000;
/// A data request the radio refused for want of a resource is sent again
/// after this long, doubling up to [`BUSY_RETRY_MAX_MS`], until its
/// timeout.
const BUSY_RETRY_MS: u64 = 100;
const BUSY_RETRY_MAX_MS: u64 = 1_000;
/// `ZPS_NWK_ENUM_FRAME_IS_BUFFERED`: a unicast waits for its route; its
/// outcome follows.
const NWK_FRAME_BUFFERED: u8 = 0xD4;
/// Key export attempts while the radio answers `LOCKED`
/// ([`Worker::with_unlocked`]).
const OCB_TRIES: u32 = 32;
/// Clamps a permit-join duration: 0xFF ("for ever") is no longer allowed.
const MAX_PERMIT_S: u8 = 254;
/// How long a stopping hub waits for the radio to turn its passthrough off.
const RELEASE_MS: u64 = 500;
/// How long dropping the coordinator waits for its worker, which turns the
/// passthrough off before it ends (SIGTERM: the process exits right after).
pub const STOP_WAIT_MS: u64 = 1_500;
/// ZDO clusters.
pub(super) const ZDO_DEVICE_ANNCE: u16 = 0x0013;
pub(super) const ZDO_NWK_UPDATE_NOTIFY: u16 = 0x8038;
/// The Green Power endpoint: the firmware's own proxy.
const GP_ENDPOINT: u8 = 242;
/// ZLL's profile: sent as Home Automation (Zigbee 3.0), the profile of the
/// firmware's endpoint 1.
const ZLL_PROFILE: u16 = 0xC05E;
const HA_PROFILE: u16 = 0x0104;
/// How long the JN5169 boots after a reset before it answers.
const BOOT_MS: u64 = 3_000;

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
        timeout: Duration,
    },
    Remove {
        ieee: u64,
        timeout: Duration,
    },
    PermitJoin {
        secs: u8,
        target: Option<u16>,
        timeout: Duration,
    },
    Inventory,
    ManufacturerCode {
        code: u16,
        timeout: Duration,
    },
}

/// The worker's input, in order.
pub(crate) type Msg = hub_coord::worker::Msg<Cmd, Job>;

/// State shared by the coordinator, the admin handle and the worker.
pub(crate) type Shared = hub_coord::worker::Shared<Cmd, Job>;

/// The ZiGate coordinator backend. Dropping it stops the worker and waits
/// for it (bounded), which turns the radio's passthrough off first.
pub struct ZigateCoordinator {
    front: Front<Cmd, Job>,
    confirm_timeout: Duration,
    command_timeout: Duration,
    hold_controls: bool,
}

impl Drop for ZigateCoordinator {
    fn drop(&mut self) {
        if !self
            .front
            .stop_and_wait(Duration::from_millis(STOP_WAIT_MS))
        {
            warn!("zigate: the worker did not stop within {STOP_WAIT_MS} ms");
        }
    }
}

impl ZigateCoordinator {
    /// Starts the worker on `transport`; its events go to `events`. The
    /// worker starts a session at once.
    pub fn start<T, C>(
        transport: T,
        clock: C,
        opts: ZigateOptions,
        cfg: BackendConfig,
        events: Arc<EventQueue>,
    ) -> std::io::Result<(ZigateCoordinator, super::ZigateAdmin)>
    where
        T: Transport + 'static,
        C: Clock + 'static,
    {
        let host = ZigateHost::new(transport, clock, opts.host.clone());
        let shared = Arc::new(Shared::new(COMMAND_CAP, None));
        let stack = opts.worker_stack;
        let confirm_timeout = opts.confirm_timeout;
        let command_timeout = opts.host.command_timeout;
        let hold_controls = opts.traffic.is_some() && !opts.traffic_hold.is_zero();
        let worker = Box::new(Worker::new(
            host,
            opts,
            cfg.endpoints,
            shared.clone(),
            events.clone(),
        ));
        let handle = hub_coord::thread::spawn("zigate-worker", stack, move || {
            let mut worker = worker;
            worker.run()
        })?;
        let admin = super::ZigateAdmin {
            shared: shared.clone(),
        };
        Ok((
            ZigateCoordinator {
                front: Front::new(shared, events, handle),
                confirm_timeout,
                command_timeout,
                hold_controls,
            },
            admin,
        ))
    }

    /// Requests queued for the worker now, and the most at once.
    pub fn queued(&self) -> (usize, usize) {
        self.front.queued()
    }

    /// Stops the worker and waits for it (at most [`STOP_WAIT_MS`]).
    pub fn shutdown(self) {
        drop(self);
    }

    fn command(&self, req: CoordRequest, deadline: Option<Duration>) -> Result<Cmd, CoordError> {
        let state = self.front.session();
        let control = deadline
            .unwrap_or(self.command_timeout)
            .min(self.command_timeout);
        match req {
            CoordRequest::Aps(req) => {
                aps_admitted(state)?;
                if req.src_ep == GP_ENDPOINT {
                    return Err(CoordError::described(
                        CoordError::Unsupported,
                        "Green Power stays with the ZiGate firmware's own proxy",
                    ));
                }
                let max = self
                    .front
                    .shared()
                    .status
                    .lock()
                    .unwrap()
                    .caps
                    .as_ref()
                    .map_or(100, |c| usize::from(c.max_asdu.max(1)));
                if req.payload.len() > max {
                    let code = Code {
                        backend: hub_coord::BackendKind::Zigate,
                        value: 0xA0,
                        text: Some("APS: ASDU too long"),
                    };
                    return Err(CoordError::too_long(code, req.payload.len(), max));
                }
                let timeout = deadline.unwrap_or(self.confirm_timeout);
                return Ok(Cmd::Aps { req, timeout });
            }
            CoordRequest::Gp(_) | CoordRequest::Gpdf(_) => {
                return Err(CoordError::described(
                    CoordError::Unsupported,
                    "Green Power is not supported by the ZiGate backend",
                ));
            }
            CoordRequest::PermitJoin {
                install_codes_only: true,
                ..
            } => {
                return Err(CoordError::described(
                    CoordError::Unsupported,
                    "the ZiGate backend has no install-code-only joining",
                ));
            }
            _ => {}
        }
        control_admitted(state, self.hold_controls)?;
        Ok(match req {
            CoordRequest::Group {
                endpoint,
                group,
                add,
            } => Cmd::Group {
                endpoint,
                group,
                add,
                timeout: control,
            },
            CoordRequest::RemoveDevice { ieee, .. } => Cmd::Remove {
                ieee,
                timeout: control,
            },
            CoordRequest::PermitJoin {
                duration_s, target, ..
            } => Cmd::PermitJoin {
                secs: duration_s,
                target,
                timeout: control,
            },
            CoordRequest::DeviceInventory => Cmd::Inventory,
            CoordRequest::ManufacturerCode { code } => Cmd::ManufacturerCode {
                code,
                timeout: control,
            },
            CoordRequest::Aps(_) | CoordRequest::Gp(_) | CoordRequest::Gpdf(_) => {
                unreachable!("handled above")
            }
        })
    }
}

impl Coordinator for ZigateCoordinator {
    fn submit(
        &mut self,
        req: CoordRequest,
        deadline: Option<Duration>,
    ) -> Result<RequestId, CoordError> {
        self.front.admit()?;
        let cmd = self.command(req, deadline)?;
        self.front.enqueue(cmd)
    }

    fn cancel(&mut self, id: RequestId) {
        self.front.cancel(id);
    }

    fn status(&self) -> CoordStatus {
        self.front.status()
    }

    fn permit_join_s(&self) -> u32 {
        self.front.permit_join_s()
    }
}

/// Who waits for an APS counter's outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Owner {
    /// A request of the application.
    Request(RequestId),
    /// An admin ZDO request.
    Zdo,
    /// A request that timed out, since then (ms).
    Expired(u64),
}

/// A data request on the radio.
#[derive(Debug)]
pub(super) struct Inflight {
    /// Its APS counter; `None`: its send was cut by the end of the
    /// session, which decides its outcome.
    pub(super) counter: Option<u8>,
    pub(super) owner: Owner,
    pub(super) deadline: u64,
    /// An acknowledged unicast: it ends on its APS ACK.
    pub(super) acked: bool,
    /// Whom its APS ACK comes from: the destination's NWK address (when
    /// known), endpoint and cluster. An ACK with its counter from another
    /// device, endpoint or cluster is not its outcome.
    pub(super) ack_from: Option<(Option<u16>, u8, u16)>,
}

/// A data request the radio refused as busy, waiting to be sent again.
pub(super) struct BusyHold {
    id: RequestId,
    req: ApsRequest,
    timeout: Duration,
    /// When it is refused for good (its timeout from the first refusal).
    until: u64,
    at: u64,
    backoff: u64,
    error: CoordError,
}

/// An admin ZDO request waiting for its response.
pub(super) struct ZdoWait {
    pub(super) nwk: u16,
    /// The response's cluster.
    pub(super) cluster: u16,
    pub(super) tsn: u8,
    pub(super) counter: Option<u8>,
    pub(super) deadline: u64,
    pub(super) slot: Arc<Slot>,
}

/// A job's wait for a ZDO frame from the coordinator itself (the energy
/// scan's Mgmt_NWK_Update_notify).
pub(super) struct LocalWait {
    pub(super) cluster: u16,
    /// The ZDP payload (after the sequence number).
    pub(super) got: Option<Vec<u8>>,
}

#[derive(Debug, Default)]
pub(super) struct Stats {
    pub(super) indications: u32,
    pub(super) joins: u32,
    pub(super) leaves: u32,
    pub(super) host_dropped: u32,
    pub(super) late_outcomes: u32,
    pub(super) bad_events: u32,
}

pub(super) struct Worker<T: Transport, C: Clock> {
    pub(super) host: ZigateHost<T, C>,
    pub(super) opts: ZigateOptions,
    pub(super) shared: Arc<Shared>,
    endpoints: Vec<EndpointConfig>,
    // Session.
    pub(super) up: bool,
    pub(super) lost: bool,
    pub(super) state: SessionState,
    pub(super) epoch: u32,
    retry_at: u64,
    boot_until: u64,
    backoff_ms: u64,
    gate: TrafficGate,
    pub(super) info: Option<Arc<NcpInfo>>,
    pub(super) caps: Option<Arc<Capabilities>>,
    pub(super) hub: Option<HubInfo>,
    pub(super) ieee: u64,
    boot_nonce: u32,
    /// The boot (nonce) whose stored network the radio confirmed running
    /// (`0x8024` status 4 to `0x0024`).
    running_in: Option<u32>,
    pub(super) net: NetState,
    /// [`CoordStatus::revision`]: every network-state report the worker
    /// applies (`0x8024`, a `HUB_NET_STATE` read that changed it).
    pub(super) rev: u32,
    pub(super) network: Option<NetworkParams>,
    /// Channel mask and optional extended PAN ID of a formation that timed
    /// out after START_NETWORK was accepted. Never carry it across sessions.
    pub(super) late_form: Option<(u32, Option<[u8; 8]>)>,
    pub(super) ownership: NetworkOwnership,
    incompatible: Option<String>,
    failed_starts: u32,
    sessions: u32,
    // Requests.
    fifo: VecDeque<(RequestId, Box<Cmd>)>,
    jobs: VecDeque<Job>,
    pub(super) inflight: Vec<Inflight>,
    pub(super) permit_until: Option<u64>,
    permit_published: u32,
    pub(super) zdo: Vec<ZdoWait>,
    pub(super) local: Option<LocalWait>,
    nwk_cache: VecDeque<(u64, u16)>,
    pub(super) out: Outbox,
    pub(super) stats: Stats,
    // Watchdog, remote link, report.
    wd: Option<Watchdog>,
    wd_at: u64,
    wd_seen: (u32, u32),
    pub(super) wd_hold: Option<&'static str>,
    pub(super) link_seen: u32,
    relink_since: Option<u64>,
    /// The next reconnect check after one that timed out (ms).
    link_check_at: u64,
    /// Reconnect checks that timed out in a row.
    link_timeouts: u32,
    /// The next poll of a stored network that is down (ms).
    pub(super) down_poll_at: u64,
    /// The one reset of a silent radio is spent until a session comes up;
    /// further ones are the watchdog's, within its budget.
    silent_reset_spent: bool,
    /// A stock frame came that passthrough suppresses: the radio may have
    /// restarted unseen (a power cycle while the port was closed).
    mode_suspect: bool,
    /// The data request the radio refused for want of a resource, sent
    /// again before any other.
    busy: Option<BusyHold>,
    report_at: u64,
}

impl<T: Transport, C: Clock> Worker<T, C> {
    fn new(
        host: ZigateHost<T, C>,
        opts: ZigateOptions,
        endpoints: Vec<EndpointConfig>,
        shared: Arc<Shared>,
        events: Arc<EventQueue>,
    ) -> Self {
        let now = host.now_ms();
        let kept = opts.watchdog_store.as_ref().and_then(|s| s.load());
        let wd = opts
            .watchdog
            .clone()
            .map(|c| Watchdog::start(c, now, kept.as_ref()));
        let gate = TrafficGate::new(opts.traffic.clone(), opts.traffic_hold);
        Self {
            backoff_ms: opts.retry_min.as_millis() as u64,
            host,
            shared,
            endpoints,
            up: false,
            lost: false,
            state: SessionState::Down,
            epoch: 0,
            retry_at: 0,
            boot_until: 0,
            gate,
            info: None,
            caps: None,
            hub: None,
            ieee: 0,
            boot_nonce: 0,
            running_in: None,
            net: NetState::None,
            rev: 0,
            network: None,
            late_form: None,
            ownership: NetworkOwnership::Unknown,
            incompatible: None,
            failed_starts: 0,
            sessions: 0,
            fifo: VecDeque::new(),
            jobs: VecDeque::new(),
            inflight: Vec::new(),
            permit_until: None,
            permit_published: 0,
            zdo: Vec::new(),
            local: None,
            nwk_cache: VecDeque::new(),
            out: Outbox::new(events),
            stats: Stats::default(),
            wd,
            wd_at: 0,
            wd_seen: (0, 0),
            wd_hold: None,
            link_seen: 0,
            relink_since: None,
            link_check_at: 0,
            link_timeouts: 0,
            down_poll_at: 0,
            silent_reset_spent: false,
            mode_suspect: false,
            busy: None,
            report_at: 0,
            opts,
        }
    }

    pub(super) fn now(&self) -> u64 {
        self.host.now_ms()
    }

    fn run(&mut self) {
        self.gate.hold_from(self.now());
        loop {
            if !self.shared.take_inbox(&mut self.fifo, &mut self.jobs) || self.out.is_closed() {
                break;
            }
            if self.up && !self.lost && !self.check_reconnect() {
                // A new connection not verified yet: nothing goes out, no
                // admin job runs, until the radio is known to be the
                // session's (or a new session starts).
                if self.lost {
                    self.lose_session();
                } else {
                    self.expire();
                    self.out.flush();
                    self.keep_link();
                }
                continue;
            }
            self.watchdog_tick();
            if self.up && !self.lost && self.mode_suspect {
                self.check_mode();
            }
            if self.lost {
                self.lose_session();
                continue;
            }
            if !self.up {
                self.while_down();
                continue;
            }
            if !self.out.flush() {
                self.keep_link();
                continue;
            }
            self.dispatch(false);
            if self.host.queued() == 0 {
                self.expire();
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
        self.release_radio();
        self.stopped();
    }

    /// The hub stops or lets the radio go (SIGTERM, a backend or radio
    /// change): the passthrough off, so that a stock ZiGate host started
    /// next gets the stock interface. zigpy-zigate (ZHA) does not reset the
    /// radio when it starts. Bounded: a radio that does not answer at once
    /// keeps the modes until its next reset (the image also turns them off
    /// at a stock host's first command).
    fn release_radio(&mut self) {
        if !self.up || self.lost {
            return;
        }
        let tok = self.host.token();
        let r = self.host.call_with(
            ty::HUB_SET_MODE,
            &msg::set_mode_request(tok, 0),
            Some(Expect {
                ty: ty::HUB_SET_MODE_RSP,
                key: Key::Token(tok),
            }),
            Duration::from_millis(RELEASE_MS),
        );
        match r {
            Ok(_) => info!("zigate: passthrough off: the radio is left for any ZiGate host"),
            Err(e) => warn!("zigate: passthrough not turned off at stop: {e}"),
        }
    }

    // ------------------------------------------------------------ session

    /// Without a session: admin jobs fail at once, a new session starts
    /// when due.
    fn while_down(&mut self) {
        self.report(false);
        for job in self.jobs.drain(..) {
            job.fail(CoordError::LinkDown);
        }
        if !self.gate.holding(self.now()) {
            self.drop_held_requests();
        }
        if self.now() >= self.retry_at.max(self.boot_until) {
            self.start_session();
        } else {
            if self.host.pump(self.opts.poll).is_err() {
                thread::sleep(self.opts.poll);
            }
            while self.host.poll().is_some() {}
        }
    }

    fn start_failed(&mut self, why: &str) {
        self.failed_starts += 1;
        let now = self.now();
        let max = self.opts.retry_max.as_millis() as u64;
        if self.incompatible.is_some() {
            self.retry_at = now + max;
        } else {
            self.retry_at = now + self.backoff_ms;
            self.backoff_ms = (self.backoff_ms * 2).min(max.max(1));
        }
        if self.state != SessionState::Incompatible {
            self.state = SessionState::Down;
        }
        debug!("zigate: session start failed: {why}");
        self.publish();
        self.report(true);
    }

    /// `HUB_INFO`, through restart frames of a boot still under way; a
    /// radio that does not answer is reset once until a session comes up
    /// (later start attempts leave resets to the watchdog's budget).
    fn hub_info(&mut self) -> Result<HubInfo, HostError> {
        let mut restarts = 0;
        loop {
            match self.host.hub_call(ty::HUB_INFO, msg::hub_info_request) {
                Ok(d) => {
                    return HubInfo::decode(&d).map_err(|e| HostError::Malformed {
                        ty: ty::HUB_INFO,
                        why: e.to_string(),
                    });
                }
                Err(HostError::NcpReset) if restarts < 3 => restarts += 1,
                Err(HostError::Timeout { .. }) if !self.silent_reset_spent => {
                    self.silent_reset_spent = true;
                    info!("zigate: the radio does not answer: resetting it (0x0011)");
                    self.host.send(ty::RESET, &[])?;
                    let _ = self
                        .host
                        .wait_for(Duration::from_millis(BOOT_MS), |f| f.ty == ty::HUB_READY)?;
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// The firmware version (`0x0010`), when it answers.
    fn version(&mut self) -> Option<u32> {
        let a = self
            .host
            .call(
                ty::GET_VERSION,
                &[],
                Some(Expect {
                    ty: ty::VERSION,
                    key: Key::None,
                }),
            )
            .ok()?;
        let d = a.rsp?.data;
        Some(u32::from_be_bytes(d.get(..4)?.try_into().ok()?))
    }

    fn incompatible(&mut self, why: String) {
        warn!("zigate: {why}");
        let first = self.incompatible.is_none();
        self.incompatible = Some(why.clone());
        self.state = SessionState::Incompatible;
        if first {
            self.out
                .emit(CoordEvent::Session(Box::new(SessionEvent::Incompatible)));
        }
        self.start_failed(&why);
    }

    pub(super) fn start_session(&mut self) {
        if self.state != SessionState::Incompatible {
            self.state = SessionState::Negotiating;
        }
        self.publish();
        if let Err(e) = self.host.discard() {
            return self.start_failed(&e.to_string());
        }
        let hub = match self.hub_info() {
            Ok(i) => i,
            Err(HostError::Status {
                status: status::UNHANDLED_COMMAND | status::INCORRECT_PARAMETERS,
                ..
            }) => {
                let v = self.version();
                let fw = v.map_or_else(|| "unknown".into(), msg::version_string);
                return self.incompatible(format!(
                    "the radio runs a stock ZiGate firmware ({fw}) without the Hub NCP ABI: \
                     flash the HUB_NCP=1 image of zigate-jn5169-firmware (docs/zigate-backend.md)"
                ));
            }
            Err(e) => return self.start_failed(&e.to_string()),
        };
        if hub.abi.0 != HUB_ABI.0 || hub.hub_caps & hub_cap::REQUIRED != hub_cap::REQUIRED {
            return self.incompatible(format!(
                "the radio's Hub NCP ABI {}.{} (capabilities 0x{:X}) is not supported",
                hub.abi.0, hub.abi.1, hub.hub_caps
            ));
        }
        // Restart frames of the boot this answer comes from.
        let nonce = hub.boot_nonce;
        self.host.retain_events(|f| {
            !(is_restart(f.ty)
                && (f.ty != ty::HUB_READY
                    || Ready::decode(&f.data).is_ok_and(|r| r.boot_nonce == nonce)))
        });
        self.incompatible = None;
        self.state = SessionState::Resuming;
        let fw = self.version();
        match self.set_mode() {
            Ok(()) => {}
            Err(e) => return self.start_failed(&format!("HUB_SET_MODE: {e}")),
        }
        let ns = match self.net_state() {
            Ok(s) => s,
            Err(e) => return self.start_failed(&format!("HUB_NET_STATE: {e}")),
        };
        self.ieee = hub.ieee;
        self.boot_nonce = nonce;
        let ns = if ns.node_state == node_state::DOWN
            && hub.hub_caps & hub_cap::RESUMED_NETWORK_UP != 0
        {
            // This image reports a resumed network up itself: down is a
            // start still under way or a failed one, never probed.
            match self.wait_stored_network() {
                Ok(s) => s,
                Err(e) => return self.start_failed(&format!("HUB_NET_STATE: {e}")),
            }
        } else if ns.node_state == node_state::DOWN {
            match self.confirm_running(&ns) {
                Ok(true) => ns,
                Ok(false) => match self.wait_stored_network() {
                    Ok(s) => s,
                    Err(e) => return self.start_failed(&format!("HUB_NET_STATE: {e}")),
                },
                Err(e) => return self.start_failed(&format!("START_NETWORK: {e}")),
            }
        } else {
            ns
        };
        if let Err(e) = self.take_network(&ns) {
            return self.start_failed(&format!("reading the network: {e}"));
        }
        let fw = format!(
            // DIAG_FW_BUILD_ID names the feature set, not the build: the
            // images of one feature set report the same value.
            "{} hub ABI {}.{} features {:08X}",
            fw.map_or_else(|| "?".into(), msg::version_string),
            hub.abi.0,
            hub.abi.1,
            hub.build_id
        );
        let baud = if self.opts.baud == 0 {
            hub.baud
        } else {
            self.opts.baud
        };
        self.info = Some(Arc::new(NcpInfo {
            fw,
            protocol: hub.abi,
            build_id: u64::from(hub.build_id).to_be_bytes(),
            chip: 0,
            ieee: Some(hub.ieee.to_le_bytes()),
            flash_size: 512 * 1024,
            board: format!("JN5169 ({})", hub.rf_module_name()),
            product: "ZiGate".into(),
            baud,
            flow_control: self.opts.flow_control || hub.flow_control,
        }));
        self.caps = Some(Arc::new(capabilities(&hub, self.opts.max_in_flight)));
        self.check_endpoints();
        self.hub = Some(hub);
        self.announce();
    }

    /// The firmware has fixed endpoints: 1 (Home Automation) for the hub's
    /// ZCL, 242 for its own GP proxy.
    fn check_endpoints(&self) {
        for e in &self.endpoints {
            if e.ep != 1 || e.profile != HA_PROFILE {
                warn!(
                    "zigate: hub endpoint {} (profile 0x{:04X}) is not one of the firmware's: \
                     frames from it are refused",
                    e.ep, e.profile
                );
            }
        }
    }

    fn set_mode(&mut self) -> Result<(), HostError> {
        let d = self
            .host
            .hub_call(ty::HUB_SET_MODE, |t| msg::set_mode_request(t, mode::ALL))?;
        let r = SetModeRsp::decode(&d).map_err(|e| HostError::Malformed {
            ty: ty::HUB_SET_MODE,
            why: e.to_string(),
        })?;
        if r.status != hub_status::OK || r.flags != mode::ALL {
            return Err(HostError::Malformed {
                ty: ty::HUB_SET_MODE,
                why: format!(
                    "passthrough not on (status {}, flags {})",
                    r.status, r.flags
                ),
            });
        }
        Ok(())
    }

    pub(super) fn net_state(&mut self) -> Result<HubNetState, HostError> {
        let d = self.host.hub_call(ty::HUB_NET_STATE, msg::hub_request)?;
        HubNetState::decode(&d).map_err(|e| HostError::Malformed {
            ty: ty::HUB_NET_STATE,
            why: e.to_string(),
        })
    }

    /// A stored network `HUB_NET_STATE` reports not up (node state 1), on
    /// an image without [`hub_cap::RESUMED_NETWORK_UP`]: that image sets
    /// "up" only on `ZPS_EVENT_NWK_STARTED`, which a
    /// coordinator gets when it forms, never when it resumes its network
    /// from the PDM at boot (BDB reports `BDB_EVENT_INIT_SUCCESS` then). So
    /// the backend asks with `0x0024`: on a coordinator on a network the
    /// firmware forms nothing and answers `0x8024` status 4 (already on a
    /// network; `APP_vSendAlreadyOnNetworkEvent`, no PDM write). Node state
    /// 1 needs `E_RUNNING`, which sets `bbdbNodeIsOnANetwork`, so the probe
    /// cannot start a formation; it is sent only for a network with a PAN
    /// ID, an extended PAN ID and a channel. `true`: the network runs.
    fn confirm_running(&mut self, ns: &HubNetState) -> Result<bool, HostError> {
        if ns.pan_id >= 0xFFF8 || ns.ext_pan_id == 0 || !(11..=26).contains(&ns.channel) {
            return Ok(false);
        }
        let a = match self.host.call(
            ty::START_NETWORK,
            &[],
            Some(Expect {
                ty: ty::NETWORK_JOINED_FORMED,
                key: Key::None,
            }),
        ) {
            Ok(a) => a,
            Err(HostError::Timeout { .. } | HostError::Status { .. }) => return Ok(false),
            Err(e) => return Err(e),
        };
        let f = a.rsp.and_then(|f| Formed::decode(&f.data).ok());
        let running = f.is_some_and(|f| {
            matches!(f.status, formed::ON_A_NETWORK | formed::FORMED) && f.channel == ns.channel
        });
        if running {
            info!("zigate: the radio runs its stored network (0x8024 status 4)");
            self.running_in = Some(self.boot_nonce);
        } else {
            warn!("zigate: the stored network is not confirmed running: {f:?}");
        }
        Ok(running)
    }

    /// `ns`'s node state, a stored network the radio confirmed running in
    /// this boot as up ([`Self::confirm_running`]).
    pub(super) fn node_state_of(&self, ns: &HubNetState) -> u8 {
        let confirmed = self.running_in.is_some_and(|n| n == self.boot_nonce);
        match ns.node_state {
            node_state::DOWN if confirmed => node_state::UP,
            s => s,
        }
    }

    /// A stored network the stack has not reported up yet: asked again
    /// until it is, or [`ZigateOptions::network_up_timeout`].
    fn wait_stored_network(&mut self) -> Result<HubNetState, HostError> {
        let deadline = self.now() + self.opts.network_up_timeout.as_millis() as u64;
        loop {
            let _ = self.host.wait_for(Duration::from_millis(500), |f| {
                f.ty == ty::NETWORK_JOINED_FORMED
            })?;
            let s = self.net_state()?;
            if s.node_state != node_state::DOWN || self.now() >= deadline {
                return Ok(s);
            }
        }
    }

    /// Why the stored network of `ns` is not one this backend runs: a
    /// coordinator at address 0 with the radio's own IEEE and valid
    /// parameters.
    pub(super) fn unusable(&self, ns: &HubNetState) -> Option<String> {
        if ns.status != hub_status::OK {
            return Some(format!("HUB_NET_STATE status {}", ns.status));
        }
        if ns.device_type != 0 {
            return Some(format!(
                "the radio's stored node is not a coordinator (device type {})",
                ns.device_type
            ));
        }
        if ns.nwk != 0x0000 {
            return Some(format!(
                "the radio's stored node has address 0x{:04X}, not 0x0000",
                ns.nwk
            ));
        }
        if ns.ieee != self.ieee {
            return Some("the stored network's IEEE is not the radio's".into());
        }
        if ns.pan_id >= 0xFFF8
            || ns.ext_pan_id == 0
            || ns.ext_pan_id == u64::MAX
            || !(11..=26).contains(&ns.channel)
        {
            return Some(format!(
                "the stored network's parameters are invalid (PAN ID 0x{:04X}, channel {})",
                ns.pan_id, ns.channel
            ));
        }
        None
    }

    /// The network of `ns` as the session's: its parameters, identity and
    /// ownership report.
    pub(super) fn take_network(&mut self, ns: &HubNetState) -> Result<(), HostError> {
        let unusable = match ns.node_state {
            node_state::NO_NETWORK => None,
            node_state::PERSIST_REJECTED => Some(
                "the radio's stored state is another firmware's or corrupt: \
                 reset the network (network/reset erases it)"
                    .to_string(),
            ),
            node_state::DOWN | node_state::UP => self.unusable(ns),
            s => Some(format!("unknown node state {s}")),
        };
        if let Some(why) = unusable {
            warn!("zigate: {why}");
            self.net = NetState::None;
            self.network = None;
            self.ownership = NetworkOwnership::Mismatch { found: None, why };
            return Ok(());
        }
        match ns.node_state {
            node_state::NO_NETWORK => {
                self.net = NetState::None;
                self.network = None;
                self.ownership = NetworkOwnership::NoNetwork;
            }
            _ => {
                self.net = if self.node_state_of(ns) == node_state::UP {
                    NetState::Up
                } else {
                    NetState::FormedDown
                };
                self.network = Some(NetworkParams {
                    pan_id: ns.pan_id,
                    ext_pan_id: ns.ext_pan_id_wire(),
                    channel: ns.channel,
                    nwk_update_id: ns.nwk_update_id,
                    key_seq: ns.key_seq,
                    tx_power: None,
                });
                let key_id = match self.secret_core() {
                    Ok(Some(c)) if c.available & ocb_avail::NWK_KEY != 0 => {
                        Some(NetworkIdentity::key_id_for(&c.nwk_key))
                    }
                    Ok(_) => None,
                    Err(e) if is_link_error(&e) => return Err(e),
                    Err(e) => {
                        debug!("zigate: no key ID: {e}");
                        None
                    }
                };
                self.ownership = NetworkOwnership::Observed(NetworkIdentity {
                    ext_pan_id: ns.ext_pan_id_wire(),
                    key_id,
                    pan_id: ns.pan_id,
                    channel: ns.channel,
                    key_seq: ns.key_seq,
                    coordinator_ieee: ns.ieee.to_le_bytes(),
                });
            }
        }
        Ok(())
    }

    /// A fresh transaction ID of the key export.
    pub(super) fn txn(&mut self) -> u32 {
        let t = u32::from(self.host.token());
        t | (self.now() as u32) << 16 | 1
    }

    /// The key export's unlock for a new transaction.
    pub(super) fn unlock(&mut self) -> Result<Option<u32>, HostError> {
        let txn = self.txn();
        let expect = |ty| {
            Some(Expect {
                ty,
                key: Key::Txn(txn),
            })
        };
        let a = self.host.call(
            ty::OCB_CHALLENGE,
            &msg::ocb_request(txn),
            expect(ty::OCB_CHALLENGE_RSP),
        )?;
        let d = a.rsp.map(|f| f.data).unwrap_or_default();
        let malformed = |e: Malformed| HostError::Malformed {
            ty: ty::OCB_CHALLENGE,
            why: e.to_string(),
        };
        let (_, st) = msg::ocb_prefix(&d).map_err(malformed)?;
        if st != ocb_status::OK {
            return Ok(None);
        }
        let nonce = msg::ocb_challenge_nonce(&d).map_err(malformed)?;
        let a = self.host.call(
            ty::OCB_UNLOCK,
            &msg::ocb_unlock_request(txn, nonce),
            expect(ty::OCB_UNLOCK_RSP),
        )?;
        let d = a.rsp.map(|f| f.data).unwrap_or_default();
        let (_, st) = msg::ocb_prefix(&d).map_err(malformed)?;
        Ok((st == ocb_status::OK).then_some(txn))
    }

    /// The network key and counters (key export); `None` when the radio
    /// refused it (locked, no key export in the image).
    /// Runs `f` with the key export unlocked for its transaction, again
    /// while the radio answers `LOCKED`, at most [`OCB_TRIES`] times.
    ///
    /// The hub image's unlock window is measured with
    /// `u32AHI_TickTimerRead()`, but ZTIMER runs the tick timer in restart
    /// mode with a 1 ms period: the "elapsed" ticks between the challenge
    /// and the unlock (and between the unlock and each read) are wrong
    /// whenever the period wrapped in between, about every other time. The
    /// unlock and the reads are side-effect free, so they are repeated.
    /// `Ok(None)`: still locked after every try, or another status (`f`'s
    /// `Err(status)`, e.g. `NOT_FOUND`).
    pub(super) fn with_unlocked<R>(
        &mut self,
        mut f: impl FnMut(&mut Self, u32) -> Result<Result<R, u8>, HostError>,
    ) -> Result<Option<R>, HostError> {
        let mut locked = 0;
        for _ in 0..OCB_TRIES {
            let Some(txn) = self.unlock()? else {
                locked += 1;
                continue;
            };
            match f(self, txn)? {
                Ok(v) => {
                    if locked > 0 {
                        debug!("zigate: key export unlocked after {locked} refusals");
                    }
                    return Ok(Some(v));
                }
                Err(ocb_status::LOCKED) => locked += 1,
                Err(_) => return Ok(None),
            }
        }
        warn!("zigate: the key export stayed locked ({locked} tries)");
        Ok(None)
    }

    /// The network key and counters (key export); `None` when the radio
    /// refused it (locked, no key export in the image).
    pub(super) fn secret_core(&mut self) -> Result<Option<SecretCore>, HostError> {
        self.with_unlocked(|w, txn| {
            let a = w.host.call(
                ty::OCB_SECRET_CORE,
                &msg::ocb_request(txn),
                Some(Expect {
                    ty: ty::OCB_SECRET_CORE_RSP,
                    key: Key::Txn(txn),
                }),
            )?;
            let d = a.rsp.map(|f| f.data).unwrap_or_default();
            let c = SecretCore::decode(&d).map_err(|e| HostError::Malformed {
                ty: ty::OCB_SECRET_CORE,
                why: e.to_string(),
            })?;
            Ok(if c.status == ocb_status::OK {
                Ok(c)
            } else {
                Err(c.status)
            })
        })
    }

    /// The session is ready: ownership, `Up`, the network state; then the
    /// events that came meanwhile.
    fn announce(&mut self) {
        self.link_seen = self.opts.remote.as_ref().map_or(0, |r| r.connections());
        self.relink_since = None;
        self.link_check_at = 0;
        self.link_timeouts = 0;
        self.silent_reset_spent = false;
        self.epoch = self.epoch.wrapping_add(1).max(1);
        self.gate.session_up(self.epoch);
        self.up = true;
        self.state = SessionState::Ready;
        self.sessions += 1;
        self.backoff_ms = self.opts.retry_min.as_millis() as u64;
        self.publish();
        self.report(true);
        let (Some(info), Some(caps)) = (self.info.clone(), self.caps.clone()) else {
            unreachable!("start_session sets both");
        };
        info!(
            "zigate: session {} up ({}, network {:?})",
            self.epoch, info.fw, self.net
        );
        let o = self.ownership.clone();
        self.out.emit(CoordEvent::Ownership(Box::new(o)));
        self.out
            .emit(CoordEvent::Session(Box::new(SessionEvent::Up {
                epoch: self.epoch,
                info,
                caps,
            })));
        if self.net == NetState::Up {
            self.out.emit(CoordEvent::NetworkState(NetChange::Up));
        }
    }

    /// Ends the session: `Down`, the requests on the radio end.
    pub(super) fn end_session(&mut self) {
        self.gate.close();
        self.late_form = None;
        let was_up = self.up;
        self.up = false;
        self.state = SessionState::Resuming;
        self.net = NetState::None;
        if was_up {
            self.out
                .emit(CoordEvent::Session(Box::new(SessionEvent::Down)));
        }
        for f in std::mem::take(&mut self.inflight) {
            if let Owner::Request(id) = f.owner {
                self.done(id, Terminal::Unknown(session_lost()));
            }
        }
        if let Some(h) = self.busy.take() {
            self.done(h.id, Terminal::Refused(h.error));
        }
        for w in std::mem::take(&mut self.zdo) {
            w.slot.answer(Answer::Zdo(Err(session_lost())));
        }
        if self.permit_until.take().is_some() && was_up {
            self.out.emit(CoordEvent::PermitJoin { remaining_s: 0 });
        }
        self.permit_published = 0;
        self.local = None;
        self.publish();
    }

    /// The session ended (a restart, a link failure).
    fn lose_session(&mut self) {
        let unverified = self.relink_since.is_some();
        self.lost = false;
        self.end_session();
        self.state = SessionState::Down;
        self.retry_at = self.now();
        if unverified {
            // Even without an application traffic gate, do not carry a
            // request queued for the old radio over to an unverified one.
            self.refuse_queued();
        } else {
            self.drop_held_requests();
        }
        self.gate.hold_from(self.now());
        self.publish();
        self.report(true);
    }

    fn traffic_open(&self) -> bool {
        self.gate.is_open(self.up, self.epoch)
    }

    fn drop_held_requests(&mut self) {
        if self.traffic_open() {
            return;
        }
        self.refuse_queued();
    }

    fn refuse_queued(&mut self) {
        for (id, _) in std::mem::take(&mut self.fifo) {
            self.end_queued(id, Terminal::Refused(not_verified()));
        }
    }

    /// The radio's link connected again and the radio is not verified yet.
    pub(super) fn reconnect_unverified(&self) -> bool {
        self.opts
            .remote
            .as_ref()
            .is_some_and(|r| r.connections() != self.link_seen)
    }

    /// The radio's link connected again (a remote radio's, a reopened
    /// serial port): the radio's boot nonce, IEEE and mode must be the
    /// session's (its restart frames went nowhere while the link was
    /// down). `false` while the connection is not verified: the caller
    /// holds traffic and admin jobs back. A radio that does not answer
    /// [`RECONNECT_TRIES`] times, or answers otherwise, gets a new session.
    fn check_reconnect(&mut self) -> bool {
        let Some(n) = self.opts.remote.as_ref().map(|r| r.connections()) else {
            return true;
        };
        if n == self.link_seen {
            self.relink_since = None;
            return true;
        }
        // A link that drops again before HUB_INFO never spends a retry.
        // Count from the first unverified connection, not the latest one.
        let now = self.now();
        let since = *self.relink_since.get_or_insert(now);
        let limit = self.opts.reconnect_check_limit.as_millis() as u64;
        if now.saturating_sub(since) >= limit {
            warn!("zigate: reconnect verification timed out; starting a new session");
            self.lost = true;
            return false;
        }
        if now < self.link_check_at
            || self
                .opts
                .remote
                .as_ref()
                .is_some_and(|r| r.down().is_some())
        {
            return false;
        }
        // Asked once, no reset: a slow bridge is not a silent radio.
        let info = self
            .host
            .hub_call(ty::HUB_INFO, msg::hub_info_request)
            .and_then(|d| {
                HubInfo::decode(&d).map_err(|e| HostError::Malformed {
                    ty: ty::HUB_INFO,
                    why: e.to_string(),
                })
            });
        if self.now().saturating_sub(since) >= limit {
            self.lost = true;
            return false;
        }
        if self
            .opts
            .remote
            .as_ref()
            .is_some_and(|r| r.connections() != n || r.down().is_some())
        {
            return false;
        }
        match info {
            Ok(i)
                if i.boot_nonce == self.boot_nonce
                    && i.ieee == self.ieee
                    && i.mode == mode::ALL =>
            {
                debug!("zigate: the radio link connected again; the radio kept its session");
                self.link_seen = n;
                self.relink_since = None;
                self.link_timeouts = 0;
                return true;
            }
            Ok(_) => {
                warn!(
                    "zigate: the radio restarted or changed while the link was down: a new session"
                );
                self.lost = true;
            }
            Err(e) if is_link_error(&e) => self.link_error(&e),
            Err(HostError::Timeout { .. }) if self.link_timeouts + 1 < RECONNECT_TRIES => {
                self.link_timeouts += 1;
                self.link_check_at = self.now() + RECONNECT_RETRY_MS;
            }
            Err(e) => {
                warn!("zigate: the radio is not verified after the reconnect ({e}): a new session");
                self.lost = true;
            }
        }
        false
    }

    /// A stock data indication came in the session: passthrough is still
    /// on, or the radio restarted unseen (its restart frames sent while the
    /// port was closed: a USB adapter unplugged and plugged in again).
    fn check_mode(&mut self) {
        self.mode_suspect = false;
        let state = self
            .host
            .hub_call(ty::HUB_NET_STATE, msg::hub_request)
            .and_then(|d| {
                HubNetState::decode(&d).map_err(|e| HostError::Malformed {
                    ty: ty::HUB_NET_STATE_RSP,
                    why: e.to_string(),
                })
            });
        match state {
            Ok(s) if s.mode != mode::ALL => {
                warn!("zigate: passthrough is off: the radio restarted unseen");
                self.lost = true;
            }
            Ok(s) => {
                debug!("zigate: a stock data indication with passthrough on");
                self.reconcile_network(&s);
            }
            Err(e) if is_link_error(&e) => self.link_error(&e),
            // The watchdog's keepalive checks the mode too.
            Err(e) => debug!("zigate: checking the mode: {e}"),
        }
    }

    // ------------------------------------------------------------ loop

    fn stopped(&mut self) {
        self.shared
            .stop_worker(|job| job.fail(CoordError::LinkDown));
        for job in self.jobs.drain(..) {
            job.fail(CoordError::LinkDown);
        }
        for w in self.zdo.drain(..) {
            w.slot.answer(Answer::Zdo(Err(CoordError::LinkDown)));
        }
        if let Some(h) = self.busy.take() {
            self.done(h.id, Terminal::Refused(CoordError::LinkDown));
        }
        self.state = SessionState::Stopped;
        self.publish();
        debug!("zigate: worker stopped");
    }

    /// One slice of link service, then the events that came.
    pub(super) fn service(&mut self) {
        self.report(false);
        if let Err(e) = self.host.pump(self.opts.poll) {
            self.link_error(&e);
        }
        self.dispatch(false);
        self.tick_permit();
        self.poll_network_down();
    }

    /// A stored network down in a ready session is asked for every
    /// [`DOWN_POLL_MS`]: the radio raises no frame when it comes up.
    fn poll_network_down(&mut self) {
        let now = self.now();
        if (self.net != NetState::FormedDown && self.late_form.is_none())
            || now < self.down_poll_at
            || self.lost
            || self.reconnect_unverified()
        {
            return;
        }
        self.down_poll_at = now + DOWN_POLL_MS;
        match self.net_state() {
            Ok(ns) => self.reconcile_network(&ns),
            Err(e) => self.link_error(&e),
        }
    }

    /// Reads the UART only (the application is behind).
    pub(super) fn keep_link(&mut self) {
        self.report(false);
        if let Err(e) = self.host.pump(self.opts.poll) {
            self.link_error(&e);
        }
    }

    pub(super) fn link_error(&mut self, e: &HostError) {
        if is_link_error(e) {
            if !self.lost {
                warn!("zigate: session lost: {e}");
            }
            self.lost = true;
        }
    }

    /// Runs the link until `cond` holds, the deadline passes or the
    /// session is lost; events are handled meanwhile.
    pub(super) fn wait(&mut self, deadline: u64, cond: impl Fn(&Self) -> bool) -> bool {
        loop {
            if cond(self) {
                return true;
            }
            if self.lost || self.now() >= deadline {
                return false;
            }
            if self.out.flush() {
                self.service();
            } else {
                self.keep_link();
            }
            if self.up && self.host.queued() == 0 {
                self.expire();
            }
        }
    }

    /// Hands the host's events to the handlers. `all`: even beyond the
    /// outbox's room.
    pub(super) fn dispatch(&mut self, all: bool) {
        while all || self.out.has_room() {
            let Some(f) = self.host.poll() else { break };
            self.on_frame(f);
        }
        let dropped = self.host.counters().dropped_events;
        if dropped > self.stats.host_dropped {
            let n = dropped - self.stats.host_dropped;
            self.stats.host_dropped = dropped;
            self.out.emit(CoordEvent::Dropped { events: n });
        }
        self.out.flush();
    }

    pub(super) fn done(&mut self, id: RequestId, t: Terminal) {
        if let Terminal::NotDelivered(e) | Terminal::Refused(e) | Terminal::Unknown(e) = &t {
            debug!("zigate: request {}: {e}", id.0);
        }
        self.out.emit(CoordEvent::Done { id, t });
    }

    fn report(&mut self, force: bool) {
        let Some(link) = &self.opts.link else { return };
        let now = self.host.now_ms();
        if !force && now < self.report_at {
            return;
        }
        self.report_at = now + 1000;
        let r = LinkReport {
            sessions: self.sessions,
            failed_starts: self.failed_starts,
            up: self.up,
            fw: self.info.as_ref().map(|i| i.fw.clone()).unwrap_or_default(),
            incompatible: self.incompatible.clone(),
            counters: self.host.counters(),
        };
        *link.lock().unwrap_or_else(|p| p.into_inner()) = r;
    }

    pub(super) fn publish(&self) {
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
            // The JN5169 image always runs its stack.
            fault: None,
            revision: self.rev,
        };
    }

    /// The permit-join countdown: the status each second, the event when
    /// it ends.
    fn tick_permit(&mut self) {
        let Some(until) = self.permit_until else {
            return;
        };
        let now = self.now();
        let left = until.saturating_sub(now).div_ceil(1000) as u32;
        if left == 0 {
            self.permit_until = None;
            self.permit_published = 0;
            self.publish();
            self.out.emit(CoordEvent::PermitJoin { remaining_s: 0 });
        } else if left != self.permit_published {
            self.permit_published = left;
            self.publish();
        }
    }

    // ------------------------------------------------------------ watchdog

    /// The NCP health watchdog's second ([`hub_coord::watchdog`]).
    fn watchdog_tick(&mut self) {
        let now = self.now();
        if self.wd.is_none() || now < self.wd_at {
            return;
        }
        self.wd_at = now + 1000;
        let c = self.host.counters();
        let (a0, t0) = std::mem::replace(&mut self.wd_seen, (c.answers, c.timeouts));
        let health = Health::of_session(self.state, self.net);
        let held = self
            .wd_hold
            .take()
            .or_else(|| self.opts.remote.as_ref().and_then(|r| r.down()));
        let up = self.up;
        let Some(wd) = self.wd.as_mut() else { return };
        if c.answers != a0 {
            wd.answered(now);
        } else if up {
            for _ in 0..c.timeouts.wrapping_sub(t0).min(64) {
                wd.timed_out(now);
            }
        }
        wd.observe(now, health);
        match wd.poll(now, held) {
            Verdict::Ok => {}
            Verdict::Probe => {
                let timeout = wd.config().probe_timeout;
                let tok = self.host.token();
                let answered = match self.host.call_with(
                    ty::HUB_NET_STATE,
                    &msg::hub_request(tok),
                    Some(Expect {
                        ty: ty::HUB_NET_STATE_RSP,
                        key: Key::Token(tok),
                    }),
                    timeout,
                ) {
                    Ok(a) => {
                        let ns = a.rsp.and_then(|f| HubNetState::decode(&f.data).ok());
                        // Passthrough off: the radio restarted and its
                        // restart frames were lost.
                        let off = ns.as_ref().is_some_and(|s| s.mode != mode::ALL);
                        if off && self.up {
                            warn!("zigate: passthrough is off: the radio restarted unseen");
                            self.lost = true;
                        } else if let Some(ns) = ns.filter(|_| self.up) {
                            self.reconcile_network(&ns);
                        }
                        true
                    }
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

    fn watchdog_reset(&mut self, why: Stuck) -> bool {
        warn!("zigate: NCP watchdog: {why}; resetting the radio (0x0011)");
        let ok = self
            .host
            .send(ty::RESET, &[])
            .inspect_err(|e| warn!("zigate: NCP watchdog: reset: {e}"))
            .is_ok();
        let now = self.now();
        self.boot_until = now + BOOT_MS;
        if self.up {
            self.lost = true;
        } else {
            self.retry_at = now;
        }
        ok
    }

    fn watchdog_publish(&mut self) {
        let now = self.now();
        let Some(wd) = self.wd.as_mut() else { return };
        let r = wd.publish(now, self.opts.watchdog_store.as_deref(), false);
        *self.shared.watchdog.lock().unwrap() = Some(r);
    }

    // ------------------------------------------------------------ events

    pub(super) fn learn(&mut self, ieee: u64, nwk: u16) {
        if nwk >= 0xFFF8 {
            return;
        }
        if let Some(old) = self.nwk_of(ieee).filter(|old| *old != nwk) {
            self.readdress(old, nwk);
        }
        self.nwk_cache.retain(|(i, n)| *i != ieee && *n != nwk);
        if self.nwk_cache.len() >= NWK_CACHE {
            self.nwk_cache.pop_front();
        }
        self.nwk_cache.push_back((ieee, nwk));
    }

    /// A device's new short address (a rejoin, a re-pairing): its data
    /// requests not on the radio yet go to it, not to the old one (which
    /// the radio would hold for a route discovery that fails).
    fn readdress(&mut self, old: u16, new: u16) {
        let mut n = 0;
        let held = self.busy.as_mut().map(|h| &mut h.req);
        for req in self
            .fifo
            .iter_mut()
            .filter_map(|(_, c)| match &mut **c {
                Cmd::Aps { req, .. } => Some(req),
                _ => None,
            })
            .chain(held)
        {
            if req.dst == ApsDst::Nwk(old) {
                req.dst = ApsDst::Nwk(new);
                n += 1;
            }
        }
        if n > 0 {
            debug!("zigate: {n} requests to 0x{old:04X} go to 0x{new:04X}");
        }
    }

    pub(super) fn nwk_of(&self, ieee: u64) -> Option<u16> {
        self.nwk_cache
            .iter()
            .find(|(i, _)| *i == ieee)
            .map(|(_, n)| *n)
    }

    fn ieee_of(&self, nwk: u16) -> Option<u64> {
        self.nwk_cache
            .iter()
            .find(|(_, n)| *n == nwk)
            .map(|(i, _)| *i)
    }

    fn on_frame(&mut self, f: Frame) {
        match f.ty {
            ty::HUB_APS_IND => match ApsInd::decode(&f.data) {
                Ok(i) => self.on_indication(i, f.lqi),
                Err(_) => self.stats.bad_events += 1,
            },
            ty::APS_DATA_CONFIRM | ty::APS_DATA_CONFIRM_FAILED => {
                match ApsConfirm::decode(&f.data) {
                    Ok(c) => self.on_confirm(c, f.ty == ty::APS_DATA_CONFIRM_FAILED),
                    Err(_) => self.stats.bad_events += 1,
                }
            }
            ty::APS_DATA_ACK => match ApsAck::decode(&f.data) {
                Ok(a) => self.on_ack(a),
                Err(_) => self.stats.bad_events += 1,
            },
            ty::DEVICE_ANNOUNCE => match Joined::decode(&f.data) {
                Ok(j) => {
                    self.learn(j.ieee, j.nwk);
                    self.stats.joins += 1;
                    let kind = match j.rejoin {
                        Some(0) | None => JoinKind::Association,
                        Some(_) => JoinKind::SecuredRejoin,
                    };
                    debug!(
                        "zigate: {:016X} joined as 0x{:04X}: {kind:?}",
                        j.ieee, j.nwk
                    );
                    self.out.emit(CoordEvent::DeviceJoined {
                        ieee: j.ieee,
                        nwk: j.nwk,
                        kind,
                    });
                }
                Err(_) => self.stats.bad_events += 1,
            },
            ty::LEAVE_INDICATION => match Leave::decode(&f.data) {
                Ok(l) if l.ieee == self.ieee => {
                    debug!("zigate: leave indication of the coordinator ignored")
                }
                Ok(l) => {
                    self.stats.leaves += 1;
                    let nwk = self.nwk_of(l.ieee).unwrap_or(0xFFFF);
                    self.nwk_cache.retain(|(i, _)| *i != l.ieee);
                    info!("zigate: {:016X} left (rejoin {})", l.ieee, l.rejoin);
                    self.out.emit(CoordEvent::DeviceLeft {
                        ieee: l.ieee,
                        nwk,
                        rejoin: Some(l.rejoin),
                        aged_out: false,
                    });
                }
                Err(_) => self.stats.bad_events += 1,
            },
            ty::NETWORK_JOINED_FORMED => match Formed::decode(&f.data) {
                Ok(fm) => {
                    // A network-state report: another revision, published.
                    self.rev = self.rev.wrapping_add(1);
                    if fm.up() && self.net != NetState::Up {
                        self.network_came_up();
                    }
                    self.publish();
                }
                Err(_) => self.stats.bad_events += 1,
            },
            ty::MGMT_NWK_UPDATE_RSP => {
                // The stock path of the energy scan: status, total, failures,
                // mask, count, energies (big-endian, after the TSN).
                if let Some(w) = self.local.as_mut()
                    && w.cluster == ZDO_NWK_UPDATE_NOTIFY
                    && w.got.is_none()
                {
                    let mut r = crate::wire::Reader::new(&f.data);
                    let parsed = (|| {
                        let _tsn = r.u8()?;
                        let status = r.u8()?;
                        let total = r.u16()?;
                        let failures = r.u16()?;
                        let mask = r.u32()?;
                        let n = r.u8()?;
                        let e = r.bytes(usize::from(n))?;
                        let mut p = vec![status];
                        p.extend_from_slice(&mask.to_le_bytes());
                        p.extend_from_slice(&total.to_le_bytes());
                        p.extend_from_slice(&failures.to_le_bytes());
                        p.push(n);
                        p.extend_from_slice(e);
                        Ok::<_, crate::wire::Short>(p)
                    })();
                    w.got = parsed.ok();
                }
            }
            ty::HUB_READY => match Ready::decode(&f.data) {
                Ok(r) if r.boot_nonce == self.boot_nonce => {}
                _ => self.restarted(),
            },
            ty::RESTART_FACTORY_NEW | ty::RESTART_NOT_FACTORY_NEW => self.restarted(),
            // Passthrough is off (the radio restarted unseen): the frame is
            // delivered still (a response the engine waits for), and the
            // mode is checked at once.
            ty::DATA_INDICATION if self.up && !self.lost => {
                self.mode_suspect = true;
                match ApsInd::decode_stock(&f.data) {
                    Ok(i) => self.on_indication(i, f.lqi),
                    Err(_) => self.stats.bad_events += 1,
                }
            }
            _ => {}
        }
    }

    fn restarted(&mut self) {
        if self.up && !self.lost {
            warn!("zigate: the radio restarted");
            self.lost = true;
        }
    }

    /// A state read can also complete a formation whose report was lost.
    pub(super) fn reconcile_network(&mut self, ns: &HubNetState) {
        let state = self.node_state_of(ns);
        match (self.net, state) {
            (NetState::None, node_state::UP) if self.late_form.is_some() => {
                self.apply_network_up(ns);
            }
            (NetState::Up, node_state::DOWN) => {
                self.rev = self.rev.wrapping_add(1);
                warn!("zigate: the radio reports its network down");
                self.net = NetState::FormedDown;
                self.publish();
                self.out.emit(CoordEvent::NetworkState(NetChange::Down));
            }
            (NetState::FormedDown, node_state::UP) => {
                self.rev = self.rev.wrapping_add(1);
                info!("zigate: the radio reports its network up again");
                self.network_came_up();
            }
            _ => {}
        }
    }

    pub(super) fn network_came_up(&mut self) {
        match self.net_state() {
            Ok(ns) => self.apply_network_up(&ns),
            Err(e) => self.link_error(&e),
        }
    }

    fn apply_network_up(&mut self, ns: &HubNetState) {
        if let Some((mask, epid)) = self.late_form {
            if self.lost
                || self.reconnect_unverified()
                || ns.mode != mode::ALL
                || self.node_state_of(ns) != node_state::UP
                || self.unusable(ns).is_some()
                || (mask != 0 && mask & (1 << ns.channel) == 0)
                || epid.is_some_and(|id| id != ns.ext_pan_id_wire())
            {
                return;
            }
            self.late_form = None;
            self.rev = self.rev.wrapping_add(1);
        }
        match self.take_network(ns) {
            Ok(()) if self.net == NetState::Up => {
                self.publish();
                let o = self.ownership.clone();
                self.out.emit(CoordEvent::Ownership(Box::new(o)));
                self.out.emit(CoordEvent::NetworkState(NetChange::Up));
            }
            Ok(_) => {}
            Err(e) => {
                warn!("zigate: reading the network: {e}");
                self.link_error(&e);
            }
        }
    }

    fn on_indication(&mut self, i: ApsInd, lqi: u8) {
        let (src_nwk, src_ieee) = match i.src_mode {
            addr_mode::IEEE => (self.nwk_of(i.src).unwrap_or(0xFFFE), Some(i.src)),
            _ => {
                let nwk = i.src as u16;
                (nwk, self.ieee_of(nwk))
            }
        };
        // ZDO frames for an admin wait.
        if i.dst_ep == 0 && i.src_ep == 0 && i.profile == 0 {
            if i.cluster == ZDO_DEVICE_ANNCE && i.payload.len() >= 11 {
                let nwk = u16::from_le_bytes([i.payload[1], i.payload[2]]);
                let ieee = u64::from_le_bytes(i.payload[3..11].try_into().unwrap());
                self.learn(ieee, nwk);
            }
            if let Some(w) = self.local.as_mut()
                && w.cluster == i.cluster
                && w.got.is_none()
                && src_nwk == 0x0000
                && !i.payload.is_empty()
            {
                w.got = Some(i.payload[1..].to_vec());
                return;
            }
            let tsn = i.payload.first().copied();
            if let Some(k) = self
                .zdo
                .iter()
                .position(|w| w.cluster == i.cluster && w.nwk == src_nwk && Some(w.tsn) == tsn)
            {
                let w = self.zdo.remove(k);
                w.slot.answer(Answer::Zdo(Ok(i.payload[1..].to_vec())));
                return;
            }
        }
        self.stats.indications += 1;
        let group = (i.dst_mode == addr_mode::GROUP).then_some(i.dst as u16);
        self.out.emit(CoordEvent::Indication(ApsIndication {
            src_nwk,
            src_ieee,
            src_ep: i.src_ep,
            dst_ep: i.dst_ep,
            group,
            profile: i.profile,
            cluster: i.cluster,
            payload: i.payload,
            lqi,
            rssi: ApsIndication::RSSI_UNKNOWN,
            last_hop: None,
            broadcast: i.flags & ind_flag::BROADCAST != 0,
        }));
    }

    fn end_outcome(&mut self, f: Inflight, t: Terminal) {
        match f.owner {
            Owner::Request(id) => self.done(id, t),
            Owner::Zdo => {
                if let Terminal::NotDelivered(e) = t
                    && let Some(k) = self.zdo.iter().position(|w| w.counter == f.counter)
                {
                    let w = self.zdo.remove(k);
                    w.slot.answer(Answer::Zdo(Err(e)));
                }
            }
            Owner::Expired(_) => self.stats.late_outcomes += 1,
        }
    }

    fn on_confirm(&mut self, c: ApsConfirm, failed: bool) {
        let failed = failed || c.status != 0;
        let Some(k) = self.inflight.iter().position(|f| f.counter == Some(c.seq)) else {
            return;
        };
        // Held for route discovery (a device that left or moved): the
        // radio still has it, its outcome follows.
        if c.status == NWK_FRAME_BUFFERED {
            debug!(
                "zigate: APS counter {}: buffered for route discovery",
                c.seq
            );
            return;
        }
        if failed {
            let f = self.inflight.remove(k);
            self.end_outcome(f, Terminal::NotDelivered(zps_error(c.status)));
        } else if !self.inflight[k].acked {
            let f = self.inflight.remove(k);
            self.end_outcome(f, Terminal::Sent);
        }
    }

    fn on_ack(&mut self, a: ApsAck) {
        // The counter alone is ambiguous once it wrapped: the ACK must come
        // from the request's destination, endpoint and cluster.
        let mine = |f: &Inflight| {
            f.counter == Some(a.seq)
                && f.ack_from.is_none_or(|(to, ep, cluster)| {
                    ep == a.dst_ep && cluster == a.cluster && to.is_none_or(|n| n == a.dst)
                })
        };
        let Some(k) = self.inflight.iter().position(mine) else {
            if self.inflight.iter().any(|f| f.counter == Some(a.seq)) {
                debug!(
                    "zigate: APS ACK {} from 0x{:04X} ep {} cluster 0x{:04X} is not its request's: ignored",
                    a.seq, a.dst, a.dst_ep, a.cluster
                );
            }
            return;
        };
        let f = self.inflight.remove(k);
        let t = if a.status == 0 {
            Terminal::Delivered
        } else {
            Terminal::NotDelivered(zps_error(a.status))
        };
        self.end_outcome(f, t);
    }

    /// Deadlines: requests on the radio end `Unknown(Timeout)` (their
    /// counter kept for the late outcome), admin ZDO waits time out.
    pub(super) fn expire(&mut self) {
        let now = self.now();
        if self.busy.as_ref().is_some_and(|h| now >= h.until) {
            let h = self.busy.take().expect("held");
            self.done(h.id, Terminal::Refused(h.error));
        }
        let mut ended = Vec::new();
        for f in &mut self.inflight {
            match f.owner {
                Owner::Request(id) if now >= f.deadline => {
                    ended.push(id);
                    f.owner = Owner::Expired(now);
                }
                Owner::Zdo if now >= f.deadline => f.owner = Owner::Expired(now),
                _ => {}
            }
        }
        self.inflight
            .retain(|f| !matches!(f.owner, Owner::Expired(t) if now >= t + EXPIRED_GRACE_MS));
        for id in ended {
            self.done(id, Terminal::Unknown(CoordError::Timeout));
        }
        let (late, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut self.zdo)
            .into_iter()
            .partition(|w| now >= w.deadline);
        self.zdo = keep;
        for w in late {
            w.slot.answer(Answer::Zdo(Err(CoordError::Timeout)));
        }
    }

    // ------------------------------------------------------------ requests

    fn end_queued(&mut self, id: RequestId, t: Terminal) {
        let t = if self.shared.tickets.dequeue(id) {
            t
        } else {
            Terminal::Cancelled
        };
        self.done(id, t);
    }

    fn waiting(&self) -> usize {
        self.inflight
            .iter()
            .filter(|f| matches!(f.owner, Owner::Request(_) | Owner::Zdo))
            .count()
    }

    /// Runs the next queued request, if it may go now.
    fn step_queue(&mut self) -> bool {
        if let Some(h) = self.busy.as_ref() {
            let now = self.now();
            let full = self.waiting() >= usize::from(self.opts.max_in_flight.max(1));
            if (now < h.until && (now < h.at || full)) || !self.traffic_open() {
                return false;
            }
            let h = self.busy.take().expect("held");
            if now >= h.until {
                self.done(h.id, Terminal::Refused(h.error));
            } else {
                self.send_aps_after(h.id, h.req, h.timeout, Some((h.until, h.backoff)));
            }
            return true;
        }
        if self.fifo.is_empty() {
            return false;
        }
        if !self.traffic_open() {
            if self.gate.holding(self.now()) {
                return false;
            }
            self.drop_held_requests();
            return true;
        }
        let Some((_, cmd)) = self.fifo.front() else {
            return false;
        };
        if matches!(**cmd, Cmd::Aps { .. })
            && self.waiting() >= usize::from(self.opts.max_in_flight.max(1))
        {
            return false;
        }
        let (id, cmd) = self.fifo.pop_front().expect("front exists");
        if !self.shared.tickets.dequeue(id) {
            self.done(id, Terminal::Cancelled);
            return true;
        }
        // Events that came before go first.
        self.dispatch(true);
        match *cmd {
            Cmd::Aps { req, timeout } => self.send_aps(id, req, timeout),
            cmd => {
                let t = self.control(cmd);
                self.dispatch(true);
                if self.lost {
                    self.park(id);
                } else {
                    self.done(id, t);
                }
            }
        }
        true
    }

    /// A request whose outcome the end of the session decides.
    fn park(&mut self, id: RequestId) {
        self.inflight.push(Inflight {
            counter: None,
            owner: Owner::Request(id),
            deadline: u64::MAX,
            acked: false,
            ack_from: None,
        });
    }

    /// The `HUB_APS_SEND` of `req`, or the terminal that refuses it.
    pub(super) fn aps_send(&self, req: &ApsRequest) -> Result<ApsSend, CoordError> {
        let unicast_ack = req.options.ack;
        let (mode, dst, unicast) = match req.dst {
            ApsDst::Nwk(n) if n >= 0xFFF8 => {
                if !BROADCASTS.contains(&n) {
                    return Err(CoordError::described(
                        CoordError::Backend {
                            code: Code {
                                backend: hub_coord::BackendKind::Zigate,
                                value: u16::from(hub_status::INVALID_PARAMETER),
                                text: None,
                            },
                            kind: Kind::InvalidParameter,
                        },
                        format!("broadcast address 0x{n:04X}: only 0xFFFF, 0xFFFD, 0xFFFC"),
                    ));
                }
                (dst_mode::BROADCAST, u64::from(n), false)
            }
            ApsDst::Nwk(n) => (dst_mode::NWK, u64::from(n), true),
            ApsDst::Ieee(i) => match self.nwk_of(i) {
                Some(n) => (dst_mode::NWK, u64::from(n), true),
                None => (dst_mode::IEEE, i, true),
            },
            ApsDst::Group(g) => (dst_mode::GROUP, u64::from(g), false),
        };
        let profile = if req.src_ep == 0 {
            0
        } else if req.profile == ZLL_PROFILE {
            HA_PROFILE
        } else {
            req.profile
        };
        let mut flags = 0;
        if unicast && unicast_ack {
            flags |= tx_flag::ACK;
        }
        if req.options.extended_timeout {
            flags |= tx_flag::EXTENDED_TIMEOUT;
        }
        Ok(ApsSend {
            flags,
            mode,
            dst,
            dst_ep: if mode == dst_mode::GROUP {
                0xFF
            } else {
                req.dst_ep
            },
            src_ep: req.src_ep,
            profile,
            cluster: req.cluster,
            radius: self.opts.radius,
            security: security::NWK,
            payload: req.payload.clone(),
        })
    }

    /// Sends `a`: its APS counter once the radio took it.
    pub(super) fn send(&mut self, a: &ApsSend) -> Result<Result<u8, CoordError>, HostError> {
        self.host.take_extended();
        let d = self.host.hub_call(ty::HUB_APS_SEND, |t| a.encode(t))?;
        let r = ApsSendRsp::decode(&d).map_err(|e| HostError::Malformed {
            ty: ty::HUB_APS_SEND,
            why: e.to_string(),
        })?;
        let extended = self.host.take_extended();
        Ok(if r.status == hub_status::OK {
            Ok(r.aps_counter)
        } else if let Some(busy) = extended
            .filter(|_| r.status == hub_status::STACK_REFUSED)
            .and_then(resource_busy)
        {
            Err(busy)
        } else {
            Err(hub_error(r.status, r.zps_status))
        })
    }

    fn send_aps(&mut self, id: RequestId, req: ApsRequest, timeout: Duration) {
        self.send_aps_after(id, req, timeout, None);
    }

    /// `prior`: the refusal window and back-off of a request the radio
    /// refused as busy before.
    fn send_aps_after(
        &mut self,
        id: RequestId,
        req: ApsRequest,
        timeout: Duration,
        prior: Option<(u64, u64)>,
    ) {
        let a = match self.aps_send(&req) {
            Ok(a) => a,
            Err(e) => return self.done(id, Terminal::Refused(e)),
        };
        let acked = a.flags & tx_flag::ACK != 0;
        match self.send(&a) {
            Ok(Ok(counter)) => {
                self.out.emit(CoordEvent::Progress {
                    id,
                    p: Progress::Accepted { zcl_tsn: None },
                });
                // An earlier request with this counter (it wrapped) is
                // given up: the new one owns it.
                let (old, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut self.inflight)
                    .into_iter()
                    .partition(|f| f.counter == Some(counter));
                self.inflight = keep;
                for f in old {
                    let lost = CoordError::described(
                        CoordError::DeliveryUnknown,
                        "its APS counter was reused before its outcome came",
                    );
                    self.end_outcome(f, Terminal::Unknown(lost));
                }
                let deadline = self
                    .now()
                    .saturating_add(u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX));
                let to = match a.mode {
                    dst_mode::NWK => Some(a.dst as u16),
                    dst_mode::IEEE => self.nwk_of(a.dst),
                    _ => None,
                };
                self.inflight.push(Inflight {
                    counter: Some(counter),
                    owner: Owner::Request(id),
                    deadline,
                    acked,
                    ack_from: acked.then_some((to, a.dst_ep, a.cluster)),
                });
            }
            Ok(Err(e)) if *e.meaning() == CoordError::Busy => {
                let now = self.now();
                let (until, backoff) = match prior {
                    Some((until, b)) => (until, (b * 2).min(BUSY_RETRY_MAX_MS)),
                    None => (
                        now.saturating_add(u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX)),
                        BUSY_RETRY_MS,
                    ),
                };
                debug!("zigate: request {} again in {backoff} ms: {e}", id.0);
                self.busy = Some(BusyHold {
                    id,
                    req,
                    timeout,
                    until,
                    at: now + backoff,
                    backoff,
                    error: e,
                });
            }
            Ok(Err(e)) => self.done(id, refused_terminal(e)),
            Err(e) if is_link_error(&e) => {
                self.link_error(&e);
                self.park(id);
            }
            Err(e @ HostError::Timeout { .. }) => {
                self.done(id, Terminal::Unknown(host_error(&e)));
            }
            Err(e @ HostError::Status { .. }) => self.done(id, Terminal::Refused(host_error(&e))),
            Err(e) => self.done(id, Terminal::Unknown(host_error(&e))),
        }
        self.dispatch(true);
    }

    fn control(&mut self, cmd: Cmd) -> Terminal {
        let r = match cmd {
            Cmd::Aps { .. } => unreachable!("data requests are not control requests"),
            Cmd::Group {
                endpoint,
                group,
                add,
                timeout,
            } => self.group(endpoint, group, add, timeout),
            Cmd::Remove { ieee, timeout } => self.remove(ieee, timeout),
            Cmd::PermitJoin {
                secs,
                target,
                timeout,
            } => self.permit_join(secs, target, timeout),
            Cmd::Inventory => self
                .inventory()
                .map(|i| Terminal::Done(Reply::Inventory(Box::new(i)))),
            Cmd::ManufacturerCode { code, timeout } => self.manufacturer_code(code, timeout),
        };
        match r {
            Ok(t) => t,
            Err(e) => {
                self.link_error(&e);
                match e {
                    HostError::Status { .. } | HostError::Malformed { .. } => {
                        Terminal::Refused(host_error(&e))
                    }
                    _ => Terminal::Unknown(host_error(&e)),
                }
            }
        }
    }

    fn group(
        &mut self,
        endpoint: u8,
        group: u16,
        add: bool,
        timeout: Duration,
    ) -> Result<Terminal, HostError> {
        let op = if add { group_op::ADD } else { group_op::REMOVE };
        let a = self.host.call_with(
            ty::GROUP_OP,
            &msg::group_request(op, endpoint, group),
            Some(Expect {
                ty: ty::GROUP_OP_RSP,
                key: Key::None,
            }),
            timeout,
        )?;
        let r = GroupRsp::decode(&a.rsp.map(|f| f.data).unwrap_or_default()).map_err(|e| {
            HostError::Malformed {
                ty: ty::GROUP_OP,
                why: e.to_string(),
            }
        })?;
        Ok(if r.status == 0 {
            Terminal::Done(Reply::None)
        } else {
            Terminal::Refused(zps_error(r.zps_status))
        })
    }

    /// The device's link key is removed from the trust center (none is
    /// fine); the engine sends Mgmt_Leave_req itself.
    fn remove(&mut self, ieee: u64, timeout: Duration) -> Result<Terminal, HostError> {
        self.nwk_cache.retain(|(i, _)| *i != ieee);
        let tok = self.host.token();
        let a = self.host.call_with(
            ty::HUB_LINK_KEY,
            &msg::link_key_request(tok, link_key_op::REMOVE, ieee, &[0; 16]),
            Some(Expect {
                ty: ty::HUB_LINK_KEY_RSP,
                key: Key::Token(tok),
            }),
            timeout,
        )?;
        if let Ok(r) = LinkKeyRsp::decode(&a.rsp.map(|f| f.data).unwrap_or_default())
            && r.status != hub_status::OK
        {
            debug!(
                "zigate: removing the link key of {ieee:016X}: status {} (ZPS 0x{:02X})",
                r.status, r.zps_status
            );
        }
        Ok(Terminal::Done(Reply::None))
    }

    fn permit_join(
        &mut self,
        secs: u8,
        target: Option<u16>,
        timeout: Duration,
    ) -> Result<Terminal, HostError> {
        let secs = secs.min(MAX_PERMIT_S);
        let to = target.unwrap_or(0xFFFC);
        self.host.call_with(
            ty::PERMIT_JOIN,
            &msg::permit_join_request(to, secs),
            None,
            timeout,
        )?;
        // The coordinator's own window: a broadcast or itself.
        if matches!(to, 0x0000 | 0xFFFC | 0xFFFD | 0xFFFF) {
            let now = self.now();
            self.permit_until = (secs > 0).then(|| now + u64::from(secs) * 1000);
            self.permit_published = u32::from(secs);
            self.publish();
            self.out.emit(CoordEvent::PermitJoin {
                remaining_s: u32::from(secs),
            });
        }
        Ok(Terminal::Done(Reply::None))
    }

    fn manufacturer_code(&mut self, code: u16, timeout: Duration) -> Result<Terminal, HostError> {
        let a = self.host.call_with(
            ty::MANUFACTURER_CODE,
            &msg::manuf_request(manuf_op::SET, code),
            Some(Expect {
                ty: ty::MANUFACTURER_CODE_RSP,
                key: Key::None,
            }),
            timeout,
        )?;
        let r = ManufRsp::decode(&a.rsp.map(|f| f.data).unwrap_or_default()).map_err(|e| {
            HostError::Malformed {
                ty: ty::MANUFACTURER_CODE,
                why: e.to_string(),
            }
        })?;
        Ok(if r.status == 0 && r.effective == code {
            Terminal::Done(Reply::None)
        } else {
            Terminal::Refused(CoordError::described(
                CoordError::Unsupported,
                format!("the radio kept manufacturer code 0x{:04X}", r.effective),
            ))
        })
    }

    /// A `HUB_TABLE_PAGE` table, page by page; a page the radio refuses
    /// ends it (the inventory takes what it got).
    pub(super) fn table(&mut self, table: u8) -> Result<Vec<TableRow>, HostError> {
        self.table_pages(table, false)
    }

    /// A `HUB_TABLE_PAGE` table, page by page; `complete`: a page the radio
    /// refuses is an error (a keyed backup must not miss a device).
    pub(super) fn table_pages(
        &mut self,
        table: u8,
        complete: bool,
    ) -> Result<Vec<TableRow>, HostError> {
        let mut rows = Vec::new();
        let mut start = 0u8;
        // A cursor that does not advance, or more pages than a table has,
        // leaves the rows incomplete: an error when they must be complete.
        let stuck = || HostError::Malformed {
            ty: ty::HUB_TABLE_PAGE,
            why: format!("table {table}: the page cursor does not advance"),
        };
        for page in 0..32 {
            let d = self
                .host
                .hub_call(ty::HUB_TABLE_PAGE, |t| msg::table_request(t, table, start))?;
            let p = TablePage::decode(&d).map_err(|e| HostError::Malformed {
                ty: ty::HUB_TABLE_PAGE,
                why: e.to_string(),
            })?;
            if p.status != hub_status::OK {
                if complete {
                    return Err(HostError::Status {
                        ty: ty::HUB_TABLE_PAGE,
                        status: p.status,
                    });
                }
                break;
            }
            rows.extend(p.rows);
            if p.next == 0xFF {
                return Ok(rows);
            }
            if p.next <= start || page == 31 {
                if complete {
                    return Err(stuck());
                }
                break;
            }
            start = p.next;
        }
        Ok(rows)
    }

    /// The neighbour table, page by page.
    /// The neighbour table, page by page. `strict`: all of it or an error
    /// (a refused page, a cursor that does not advance, too many pages).
    pub(super) fn neighbours(&mut self, strict: bool) -> Result<Vec<Neighbour>, HostError> {
        let bad = |why: &str| HostError::Malformed {
            ty: ty::NEIGHBOURS,
            why: why.into(),
        };
        let mut rows = Vec::new();
        let mut start = 0u8;
        for _ in 0..32 {
            let a = self.host.call(
                ty::NEIGHBOURS,
                &msg::page_request(start, NEIGHBOURS_MAX),
                Some(Expect {
                    ty: ty::NEIGHBOURS_RSP,
                    key: Key::None,
                }),
            )?;
            let p = Neighbour::decode_page(&a.rsp.map(|f| f.data).unwrap_or_default()).map_err(
                |e| HostError::Malformed {
                    ty: ty::NEIGHBOURS,
                    why: e.to_string(),
                },
            )?;
            if p.status != 0 {
                if strict {
                    return Err(bad(&format!(
                        "neighbour table page at {start} refused (status {})",
                        p.status
                    )));
                }
                break;
            }
            rows.extend(p.rows.into_iter().filter(|n| n.used));
            if p.next >= p.total {
                return Ok(rows);
            }
            if p.next <= start {
                if strict {
                    return Err(bad(&format!(
                        "neighbour table cursor stuck at {start} of {}",
                        p.total
                    )));
                }
                break;
            }
            start = p.next;
        }
        if strict {
            return Err(bad("neighbour table: too many pages"));
        }
        Ok(rows)
    }

    fn inventory(&mut self) -> Result<Inventory, HostError> {
        let mut inv = Inventory::default();
        let own = self.ieee;
        let add = |inv: &mut Inventory, ieee: u64, nwk: Option<u16>, dt: Option<u8>| {
            if ieee == 0 || ieee == u64::MAX || ieee == own {
                return;
            }
            match inv.devices.iter_mut().find(|d| d.ieee == ieee) {
                Some(d) => {
                    d.nwk = d.nwk.or(nwk);
                    d.device_type = d.device_type.or(dt);
                }
                None => inv.devices.push(InventoryDevice {
                    ieee,
                    nwk,
                    capability: None,
                    device_type: dt,
                }),
            }
        };
        for row in self.table(table::ADDRESS_MAP)? {
            if let Some(ieee) = row.ieee {
                add(&mut inv, ieee, row.nwk, None);
            }
        }
        for row in self.table(table::MAC)? {
            if let Some(ieee) = row.ieee {
                add(&mut inv, ieee, row.nwk, None);
            }
        }
        match self.neighbours(false) {
            Ok(ns) => {
                for n in ns {
                    add(
                        &mut inv,
                        n.ieee,
                        Some(n.nwk),
                        Some(if n.ffd { 1 } else { 2 }),
                    );
                }
            }
            Err(e) if is_link_error(&e) => return Err(e),
            Err(_) => inv.unsupported.push(ty::NEIGHBOURS),
        }
        for d in &inv.devices {
            if let Some(n) = d.nwk {
                self.learn(d.ieee, n);
            }
        }
        Ok(inv)
    }

    fn admin(&mut self, job: Job) {
        // Events that came before go first.
        self.dispatch(true);
        self.run_job(job);
        self.dispatch(true);
    }
}
