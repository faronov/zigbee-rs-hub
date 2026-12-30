//! NCP lifecycle: what the hub does with every session, and the hub-level
//! operations on top of the [`Client`].
//!
//! On every [`DriverEvent::SessionUp`] the lifecycle thread runs the
//! **seamless resume** (spec 12.1/12.4) while normal requests are held:
//!
//! 1. UART check: an NCP without RTS/CTS turns the host's flow control off
//!    (spec 11.5, mismatch handling);
//! 2. store identity (`ncp_ieee`), NCP cookie and `table_epoch`;
//! 3. network: adopt the NCP's network into an empty store, refuse to touch
//!    a network that does not match the stored one, `NWK_INIT` with the
//!    frame-counter floors of the checkpoint log (`last + 9 × fc_stride`);
//! 4. replay: host endpoints, the install codes waiting for their devices
//!    (`icodes`: the NCP keeps them in RAM), the open permit-join remainder
//!    (open to install codes only if it was);
//! 5. `TBL_SYNC` with the store's epochs;
//! 6. NCP firmware: confirm the hub's own trial image (`FW_CONFIRM` after
//!    the resume), report a rollback;
//! 7. open the gate ([`Client::resume_done`]).
//!
//! NCP events update the store (checkpoints, device registry, table epoch)
//! and are forwarded to subscribers.

use hub_coord::mpsc::{self, Receiver};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use hub_coord::{Heard, RegistryState, StackFailing, StackReport};
use hub_coord::watchdog::{Health, Hold, Holds, Stuck, Verdict, Watchdog, WatchdogConfig, WatchdogMemory, WatchdogReport};
use log::{error, info, warn};
use zigbee_zrhp::codec::List;
use zigbee_zrhp::msg::data::{ApsDataRequest, EvtApsDataConfirm};
use zigbee_zrhp::msg::ids;
use zigbee_zrhp::msg::log::{EvtLogDropped, EvtLogRecord};
use zigbee_zrhp::msg::network::{
    EvtAddressChanged, EvtDeviceAuthorized, EvtDeviceJoined, EvtDeviceLeft, EvtNetworkState, EvtPermitJoinState,
    NwkAddEndpoint, NwkForm, NwkGetInfoRsp, NwkInit, NwkInitRsp, NwkPermitJoin,
};
use zigbee_zrhp::msg::security::{EvtFcCheckpoint, SecGetFrameCountersRsp, SecGetNetworkKey, SecGetNetworkKeyRsp};
use zigbee_zrhp::msg::system::{EvtFatal, EvtIndicationsDropped, EvtStackFailing, SysReset, capacity, caps};
use zigbee_zrhp::msg::tables::{TableKey, TblInvalidate, TblSync, TblSyncRsp};
use zigbee_zrhp::records::record_type;
use zigbee_zrhp::msg::{Kind, MessageDef};
use zigbee_zrhp::types::Status;

use crate::coord::owner;
use crate::driver::{self, CallOpts, Client, Confirm, DriverConfig, DriverEvent, Error, Message, NcpSession, SessionState};
use crate::fw::{self, FwImage, FwSource, Slot, slot_state};
use crate::install_key::{INSTALL_KEYS, permit_flags};
use crate::store::{Change, DeviceRecord, EndpointRecord, FcRecord, FwPending, JournalStats, Meta, NetworkRecord, Store};
use crate::store::state::device_flags;
use crate::transport::{Line, NcpControl, PortRx, PortTx};

#[path = "netops.rs"]
mod netops;
pub use netops::{ChannelChange, EnergyChannel, RestoreOptions, RestoreReport, TX_POWER_KEY, end_record};
#[path = "ncplog.rs"]
mod ncplog;
#[path = "icodes.rs"]
mod icodes;
pub use ncplog::{LOG_KEY, NcpLogStats};

/// Fallback `fc_stride` (spec 8.4: `0x400`).
pub const DEFAULT_FC_STRIDE: u32 = 0x400;

/// Resume behaviour.
#[derive(Debug, Clone)]
pub struct ResumePolicy {
    /// Send `NWK_INIT` (with floors) when the NCP holds a network. Off for
    /// read-only observation of a shared NCP.
    pub init_network: bool,
    /// Record the NCP's network in an empty store.
    pub adopt: bool,
    /// Replay host endpoints and the permit-join remainder.
    pub replay: bool,
    /// Also confirm trial images the hub did not activate.
    pub confirm_foreign_trial: bool,
    /// Never confirm a trial image, not even the hub's own (rollback tests:
    /// a reset of the unconfirmed trial image returns to the previous slot).
    pub hold_trial: bool,
    /// NCP log level to set in every session (`SYS_SET_CONFIG`
    /// `log_level`; `None`: leave it) unless the operator set one
    /// ([`Hub::set_ncp_log`]); also the level of the NCP's records the hub
    /// logs (`None`: info). Never above what the build writes (log's
    /// static maximum), which is sent even with `None` when it is below
    /// info.
    pub log_level: Option<u8>,
}

impl Default for ResumePolicy {
    fn default() -> Self {
        Self { init_network: true, adopt: true, replay: true, confirm_foreign_trial: false, hold_trial: false, log_level: None }
    }
}

impl ResumePolicy {
    /// Observe only: no `NWK_INIT`, no replay, nothing written to the NCP
    /// except the session handshake, `TBL_SYNC` and read-only queries.
    pub fn read_only() -> Self {
        Self { init_network: false, adopt: false, replay: false, confirm_foreign_trial: false, hold_trial: false, log_level: None }
    }
}

/// Hub settings.
#[derive(Debug, Clone)]
pub struct HubConfig {
    /// Link driver.
    pub driver: DriverConfig,
    /// Resume.
    pub resume: ResumePolicy,
    /// The NCP health watchdog ([`hub_coord::watchdog`]; on by default):
    /// an NCP that stops answering is reset through the [`NcpControl`]
    /// (its reset line), else with `SYS_RESET`. `None`: off; always off
    /// with [`ResumePolicy::read_only`].
    pub watchdog: Option<WatchdogConfig>,
    /// A remote radio's link: the watchdog holds while it is down.
    /// `None`: the NCP is the board's.
    pub remote: Option<Arc<dyn hub_coord::watchdog::RemoteLink>>,
    /// Resets of an NCP that has not answered at all since the start (the
    /// start's [`Hub::reset_if_silent`] and the watchdog's together, those
    /// that worked); then it is left alone. For a board whose radio may
    /// have no firmware and a USB port of its own: a reset would not start
    /// it, but cut its flashing there. `None` (default): no limit.
    pub silent_resets: Option<u32>,
    /// Stack of the `hub-lifecycle` thread (resume, NCP events into the
    /// store, and the coordinator's pump: [`Hub::host_pump`]).
    pub lifecycle_stack: usize,
}

/// Stack of the `hub-lifecycle` thread by default.
pub const LIFECYCLE_STACK: usize = 12 * 1024;

impl Default for HubConfig {
    fn default() -> Self {
        Self {
            driver: DriverConfig::default(),
            resume: ResumePolicy::default(),
            watchdog: Some(WatchdogConfig::default()),
            remote: None,
            silent_resets: None,
            lifecycle_stack: LIFECYCLE_STACK,
        }
    }
}

/// Why the records cannot be adopted or cleared while the NCP is another's
/// ([`Hub::ncp_mismatch`]), and what replaces its network.
pub const MISMATCH_HINT: &str = "the radio is not this hub's (ownership mismatch: another NCP, or another network): \
     adopting or clearing the records cannot make its network the hub's, the hub does not hold that network's keys and \
     frame counters; restore the hub's network or a backup onto it (network/restore), or replace its network \
     (network/reset), or switch back to the hub's radio";

/// Host store key of the extended PAN ID of the stored network an NCP
/// confirmed it runs (formed, resumed or reported up; backend scope). A
/// stored network without it is one a formation may not have made.
pub const CONFIRMED_KEY: &str = "zrhp/net_confirmed";

/// Host store key of the NCP health watchdog's [`WatchdogMemory`] (its
/// backoff across hub restarts; backend scope).
pub const WATCHDOG_KEY: &str = "zrhp/watchdog";

/// An activated image or a trial that has not answered for this long is
/// lost: longer than the hub waits for its confirmation (13 min) and the
/// NCP's own trial window (10 min).
pub const PENDING_MAX: Duration = Duration::from_secs(15 * 60);

/// The watchdog and the driver's health counters it last saw.
struct WatchdogState {
    wd: Watchdog,
    seen: (u32, u32),
}

/// Network as the NCP reports it (`NWK_GET_INFO`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetworkInfo {
    /// 0 none, 1 formed-down, 2 up.
    pub state: u8,
    /// PAN ID.
    pub pan_id: u16,
    /// Extended PAN ID.
    pub ext_pan_id: [u8; 8],
    /// Channel.
    pub channel: u8,
    /// Short address.
    pub short: u16,
    /// NWK update ID.
    pub nwk_update_id: u8,
    /// Key sequence.
    pub key_seq: u8,
    /// TX power.
    pub tx_power: i8,
}

/// NCP firmware update state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FwState {
    /// Nothing in progress.
    Idle,
    /// Streaming into the inactive slot.
    Staging {
        /// Bytes acknowledged.
        written: u32,
        /// Image size.
        total: u32,
    },
    /// The whole image is in; the NCP verifies it (`FW_FINISH`).
    Verifying {
        /// Image size.
        total: u32,
    },
    /// `FW_ACTIVATE` sent; waiting for the trial image's session.
    Activated {
        /// Expected version.
        version: u32,
    },
    /// The trial image resumed and was confirmed.
    Confirmed {
        /// Running version.
        version: u32,
    },
    /// The NCP came back with another image (H2 bootloader rollback).
    RolledBack {
        /// Version that was activated.
        expected: u32,
        /// Version running now.
        running: u32,
    },
    /// The update failed.
    Failed(String),
}

/// Network ownership as the lifecycle sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ownership {
    /// No session yet.
    Unknown,
    /// The NCP has no network and the store none either (form one).
    NoNetwork,
    /// The NCP's network is the stored one.
    Owned,
    /// The store has a network but the NCP has none (NV wiped): restore
    /// from a backup is needed (phase 2 / operator).
    Lost,
    /// The NCP runs a different network, or the store belongs to another
    /// NCP; the hub does not touch it.
    Mismatch(String),
    /// Observed only (read-only policy, store empty).
    Observed,
}

/// Snapshot of the hub state.
#[derive(Debug, Clone)]
pub struct HubStatus {
    /// Driver session state.
    pub session: SessionState,
    /// Current session.
    pub ncp: Option<Arc<NcpSession>>,
    /// NCP network state (0 none, 1 formed-down, 2 up).
    pub network_state: u8,
    /// Last `NWK_GET_INFO`.
    pub network: Option<NetworkInfo>,
    /// Ownership.
    pub ownership: Ownership,
    /// Completed resumes.
    pub resumes: u32,
    /// NCP restarts seen (new cookie).
    pub ncp_restarts: u32,
    /// Duration of the last resume.
    pub last_resume: Duration,
    /// Last NCP slots.
    pub slots: Vec<Slot>,
    /// NCP firmware update.
    pub fw: FwState,
    /// Permit-join seconds left (`EVT_PERMIT_JOIN_STATE`).
    pub permit_join_s: u8,
    /// Devices in the registry.
    pub devices: usize,
    /// Last NCP frame counters (`SEC_GET_FRAME_COUNTERS`).
    pub counters: Option<SecGetFrameCountersRsp>,
    /// Last error or warning worth showing.
    pub last_error: Option<String>,
    /// The NCP's last `EVT_FATAL`: no Zigbee stack runs on it.
    pub fatal: Option<NcpFatal>,
    /// Its stack that keeps failing, and its restarts for that.
    pub stack: StackHealth,
    /// The store does not survive a reset.
    pub store_volatile: bool,
    /// Journal occupancy.
    pub journal: JournalStats,
}

/// Marks a [`Hub::form`] in progress while it lives.
struct Forming<'a>(&'a std::sync::atomic::AtomicBool);

impl<'a> Forming<'a> {
    fn start(f: &'a std::sync::atomic::AtomicBool) -> Self {
        f.store(true, std::sync::atomic::Ordering::SeqCst);
        Forming(f)
    }
}

impl Drop for Forming<'_> {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// An NCP's `EVT_FATAL` (spec 7.1): it keeps answering `SYS_*` but runs no
/// Zigbee stack. Every boot of the same firmware sends it again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NcpFatal {
    /// The NCP cookie of the boot it describes (0: it came before that
    /// boot's session was up; the session's resume fills it in).
    pub cookie: u32,
    /// Kind ([`FATAL_LAYOUT_MISMATCH`]).
    pub kind: u8,
    /// Code (layout mismatch: the fitted flash in bytes).
    pub code: u32,
    /// The NCP's text.
    pub text: String,
}

/// `EVT_FATAL.kind` of a zigbee-rs NCP (after 0.1.14) before it restarts itself:
/// its stack has failed for 60 s, `code` times. After 10 s it sent
/// `EVT_STACK_FAILING`; it does not tell that it recovered. The network stays.
pub const FATAL_STACK_FAILING: u8 = 2;
/// How much later than announced the restart may come before the stack counts
/// as recovered.
const STACK_RESTART_GRACE: Duration = Duration::from_secs(5);

/// What the NCP told of its failing stack since the hub's start.
#[derive(Debug, Clone, Default)]
pub struct StackHealth {
    /// Since when, how many steps failed, and when the NCP restarts itself.
    failing: Option<(Instant, u32, Instant)>,
    /// Its restarts, and the last two.
    restarts: u32,
    last: Option<Instant>,
    previous: Option<Instant>,
}

impl StackHealth {
    fn report(&self) -> Option<StackReport> {
        let ago = |t: Option<Instant>| t.map(|t| t.elapsed().as_secs());
        let failing = self.failing.filter(|f| f.2.elapsed() < STACK_RESTART_GRACE).map(|(since, failures, restart)| StackFailing {
            for_s: since.elapsed().as_secs(),
            failures,
            restart_in_s: restart.saturating_duration_since(Instant::now()).as_secs(),
        });
        (failing.is_some() || self.restarts > 0).then(|| StackReport {
            failing,
            restarts: self.restarts,
            last_restart_s: ago(self.last),
            previous_restart_s: ago(self.previous),
        })
    }
}

/// `EVT_FATAL.kind` of a zigbee-rs NCP whose partition layout ends beyond
/// the fitted flash (a 4 MB image on a 2 MB ESP32-H2): `NWK_INIT` and
/// `NWK_FORM` are refused (`INVALID_STATE`); `code` is the flash size.
pub const FATAL_LAYOUT_MISMATCH: u8 = 1;

/// How long an update waits for the NCP to take the announced restart
/// ([`Hub::announce_reset`]).
pub const ANNOUNCE_WAIT: Duration = Duration::from_secs(1);
/// From the answer to `SYS_RESET` to the NCP's reset (zigbee-rs: 50 ms) and
/// some more: what it writes before is in its flash then.
const RESET_WRITES: Duration = Duration::from_millis(150);

/// Network formation parameters; `None` fields are generated by the hub
/// (random PAN ID, EPID and key) and persisted before `NWK_FORM`.
#[derive(Debug, Clone, Copy)]
pub struct FormRequest {
    /// Channel mask (the NCP picks the quietest channel).
    pub channel_mask: u32,
    /// PAN ID.
    pub pan_id: Option<u16>,
    /// Extended PAN ID.
    pub ext_pan_id: Option<[u8; 8]>,
    /// Network key.
    pub network_key: Option<[u8; 16]>,
    /// TX power (dBm).
    pub tx_power: i8,
}

impl Default for FormRequest {
    fn default() -> Self {
        // Zigbee Light Link primary channels first is a hub-level choice;
        // the default is the whole 2.4 GHz band.
        Self { channel_mask: 0x07FF_F800, pan_id: None, ext_pan_id: None, network_key: None, tx_power: 0 }
    }
}

/// Application slot of the H2 NCP layouts (spec 8.9) for a detected flash
/// size (`SYS_GET_INFO.flash_size`, decision N4).
pub fn ncp_slot_size(flash_size: u32) -> Option<u32> {
    match flash_size {
        s if s >= 4 << 20 => Some(0x1E_0000),
        s if s >= 2 << 20 => Some(0xE_0000),
        _ => None,
    }
}

/// Random bytes from the platform (`esp_fill_random`, `/dev/urandom`).
pub type Rng = Arc<dyn Fn(&mut [u8]) + Send + Sync>;

/// A subscriber of the NCP's events ([`Hub::subscribe_into`]): called on
/// the lifecycle thread with every event, in order, after the store has
/// taken it, and with when the driver received it (a Green Power frame; for
/// the others in no session); `false` unsubscribes it. Must not block.
pub type Subscriber = Box<dyn FnMut(&Message, Heard) -> bool + Send>;

/// The coordinator's pump on its way to the lifecycle's thread
/// ([`Hub::host_pump`]); `closed` once that thread has stopped.
#[derive(Default)]
struct PumpSlot {
    pump: Option<Box<crate::coord::pump::Pump>>,
    closed: bool,
}

struct Inner {
    client: Client,
    store: Mutex<Store>,
    status: Mutex<HubStatus>,
    cv: Condvar,
    policy: ResumePolicy,
    rng: Rng,
    control: Mutex<Option<Box<dyn NcpControl>>>,
    started: Instant,
    permit_until: Mutex<Option<Instant>>,
    subscribers: Mutex<Vec<Subscriber>>,
    resumed_cookie: Mutex<Option<u32>>,
    pending_fc: Mutex<[u32; 2]>,
    coex: Mutex<Option<bool>>,
    /// Set by [`Hub::shutdown`] under the store lock: no commits afterwards.
    closed: std::sync::atomic::AtomicBool,
    /// A [`Hub::form`] waits for the NCP: its confirmation is its own.
    forming: std::sync::atomic::AtomicBool,
    /// The NCP of the last resume is not the store's, or runs another
    /// network ([`Ownership::Mismatch`]): [`Hub::ncp_mismatch`].
    mismatch: std::sync::atomic::AtomicBool,
    /// Whose the hub's network-scoped records are (locked after `store`).
    registry: Mutex<RegistryState>,
    /// The NCP's log in the hub's.
    log: ncplog::NcpLog,
    /// The NCP health watchdog, when it runs.
    watchdog: Option<Mutex<WatchdogState>>,
    /// Resets left for an NCP that has not answered since the start
    /// ([`HubConfig::silent_resets`]).
    silent_resets: Mutex<Option<u32>>,
    /// Operations it judges nothing during (backup, restore, …).
    holds: Holds,
    /// A remote radio's link ([`HubConfig::remote`]).
    remote: Option<Arc<dyn hub_coord::watchdog::RemoteLink>>,
    /// The coordinator's pump, until the lifecycle's thread takes it
    /// ([`Hub::host_pump`]).
    pump: Mutex<PumpSlot>,
    /// Install codes waiting for their devices (`icodes`).
    icodes: Mutex<icodes::InstallCodes>,
    /// The update under way: timings and the NWK frame counter before
    /// the activation ([`Hub::fw_update`]).
    fw_run: Mutex<FwRun>,
}

/// The link's losses and the NCP's restarts so far (an NCP that does not
/// service its link while it verifies loses it: the host resynchronises).
fn link_losses(c: &zigbee_zrhp::link::LinkCounters) -> u32 {
    c.link_down_events + c.peer_resync + c.peer_restarted
}

/// What [`Hub::fw_update`] measured, and what the trial image's
/// confirmation checks against.
#[derive(Debug, Default)]
struct FwRun {
    timings: hub_coord::FwTimings,
    /// The NCP's NWK frame counter just before `FW_ACTIVATE`: the trial
    /// image must not run the network below it.
    nwk_fc_before: Option<u32>,
    activated_at: Option<Instant>,
    /// Link resynchronisations and restarts at the start.
    resyncs_at_start: u32,
    /// The NCP was reset to roll back a trial image the hub refused (once
    /// per update: a trial still running after it is left to its window).
    rollback_reset: bool,
}

/// The running hub core. Cheap to clone.
#[derive(Clone)]
pub struct Hub {
    inner: Arc<Inner>,
}

impl Hub {
    /// Start the driver and the lifecycle thread.
    pub fn start<R, T>(cfg: HubConfig, rx: R, tx: T, control: Option<Box<dyn NcpControl>>, mut store: Store, rng: Rng) -> Hub
    where
        R: PortRx + 'static,
        T: PortTx + 'static,
    {
        // Before the lifecycle runs and the application loads its records.
        let registry = owner::open(&mut store, cfg.resume.adopt || cfg.resume.init_network);
        let log_level = Hub::stored_log_level(&store).or(cfg.resume.log_level).unwrap_or(ncplog::DEFAULT_LEVEL);
        let mut cookie = [0u8; 4];
        while u32::from_le_bytes(cookie) == 0 {
            rng(&mut cookie);
        }
        let (client, events) = driver::start(cfg.driver, rx, tx, u32::from_le_bytes(cookie));
        // A read-only observer never resets the NCP it shares. The backoff
        // of an earlier run goes on (a hub that keeps restarting does not
        // reset the NCP at every start).
        let watchdog = cfg.watchdog.filter(|_| cfg.resume.adopt || cfg.resume.init_network).map(|c| {
            Watchdog::start(c, 0, store.kv_get(WATCHDOG_KEY).and_then(|m| WatchdogMemory::decode(&m)).as_ref())
        });
        let status = HubStatus {
            session: SessionState::Down,
            ncp: None,
            network_state: 0,
            network: None,
            ownership: Ownership::Unknown,
            resumes: 0,
            ncp_restarts: 0,
            last_resume: Duration::ZERO,
            slots: Vec::new(),
            fw: match store.state().fw_pending {
                Some(p) if p.activated => FwState::Activated { version: p.version },
                _ => FwState::Idle,
            },
            permit_join_s: 0,
            devices: store.state().devices.len(),
            counters: None,
            last_error: None,
            fatal: None,
            stack: StackHealth::default(),
            store_volatile: store.is_volatile(),
            journal: store.stats(),
        };
        let inner = Arc::new(Inner {
            client,
            store: Mutex::new(store),
            status: Mutex::new(status),
            cv: Condvar::new(),
            policy: cfg.resume,
            rng,
            control: Mutex::new(control),
            started: Instant::now(),
            permit_until: Mutex::new(None),
            subscribers: Mutex::new(Vec::new()),
            resumed_cookie: Mutex::new(None),
            pending_fc: Mutex::new([0; 2]),
            coex: Mutex::new(None),
            closed: std::sync::atomic::AtomicBool::new(false),
            forming: std::sync::atomic::AtomicBool::new(false),
            mismatch: std::sync::atomic::AtomicBool::new(false),
            registry: Mutex::new(registry),
            log: ncplog::NcpLog::new(log_level),
            watchdog: watchdog.map(|wd| Mutex::new(WatchdogState { wd, seen: (0, 0) })),
            silent_resets: Mutex::new(cfg.silent_resets),
            holds: Holds::default(),
            remote: cfg.remote,
            pump: Mutex::new(PumpSlot::default()),
            icodes: Mutex::default(),
            fw_run: Mutex::default(),
        });
        let hub = Hub { inner };
        let worker = hub.clone();
        hub_coord::thread::spawn("hub-lifecycle", cfg.lifecycle_stack, move || worker.run(events)).expect("hub lifecycle thread");
        hub
    }

    /// Runs the coordinator's `pump` on the lifecycle's thread, between the
    /// driver's events (no thread of its own: `docs/coordinator-boundary.md`
    /// §4). The pump never waits there; the lifecycle's commits of the
    /// NCP's events stay ahead of the application's.
    // Out of line: tools/check-*-stacks.sh find the coordinator's start
    // closure by its call.
    #[inline(never)]
    pub(crate) fn host_pump(&self, pump: Box<crate::coord::pump::Pump>) {
        let late = {
            let mut slot = self.inner.pump.lock().unwrap();
            if slot.closed {
                Some(pump)
            } else {
                slot.pump = Some(pump);
                None
            }
        };
        // Its thread has stopped: dropped (it holds the hub), not kept.
        drop(late);
        self.inner.client.wake();
    }

    /// The lifecycle's thread has stopped (tests).
    #[cfg(test)]
    pub(crate) fn lifecycle_stopped(&self) -> bool {
        self.inner.pump.lock().unwrap().closed
    }

    /// Whether this hub's state is still alive once its handles are gone
    /// (tests: nothing keeps it).
    #[cfg(test)]
    pub(crate) fn alive_probe(&self) -> impl Fn() -> bool + use<> {
        let w = Arc::downgrade(&self.inner);
        move || w.upgrade().is_some()
    }

    /// The request client.
    pub fn client(&self) -> &Client {
        &self.inner.client
    }

    /// Status snapshot.
    pub fn status(&self) -> HubStatus {
        let mut s = self.inner.status.lock().unwrap().clone();
        s.session = self.inner.client.state();
        s.ncp = self.inner.client.session();
        s
    }

    /// A copy of the store state.
    pub fn store_state(&self) -> crate::store::HostState {
        self.inner.store.lock().unwrap().state().clone()
    }

    /// Wait until requests flow (session negotiated and resumed).
    pub fn wait_ready(&self, timeout: Duration) -> bool {
        self.inner.client.wait_state(timeout, |s| matches!(s, SessionState::Ready | SessionState::Incompatible))
            == Some(SessionState::Ready)
    }

    /// Wait until the status satisfies `pred`.
    pub fn wait_status(&self, timeout: Duration, pred: impl Fn(&HubStatus) -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        let mut g = self.inner.status.lock().unwrap();
        loop {
            if pred(&g) {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            g = self.inner.cv.wait_timeout(g, (deadline - now).min(Duration::from_millis(100))).unwrap().0;
        }
    }

    /// Every NCP event from now on.
    pub fn subscribe(&self) -> Receiver<Message> {
        let (tx, rx) = mpsc::channel();
        self.subscribe_into(Box::new(move |m, _| tx.send(m.clone()).is_ok()));
        rx
    }

    /// Every NCP event from now on, handed to `f` (no thread of its own).
    pub fn subscribe_into(&self, f: Subscriber) {
        self.inner.subscribers.lock().unwrap().push(f);
    }

    /// Stop the driver. Waits for a store commit in progress and refuses
    /// later ones, so the process can exit without tearing a record.
    pub fn shutdown(&self) {
        self.inner.client.shutdown();
        let _store = self.inner.store.lock().unwrap();
        self.inner.closed.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    fn update(&self, f: impl FnOnce(&mut HubStatus)) {
        let mut g = self.inner.status.lock().unwrap();
        f(&mut g);
        let mismatch = matches!(g.ownership, Ownership::Mismatch(_));
        self.inner.mismatch.store(mismatch, std::sync::atomic::Ordering::SeqCst);
        self.inner.cv.notify_all();
    }

    /// The NCP the hub resumed last is not the store's, or runs another
    /// network ([`Ownership::Mismatch`]: another radio, e.g. a remote one
    /// with its own network): the hub's records are read-only meanwhile
    /// ([`registry`](Self::registry) `Unverified`) and the application sends
    /// no device traffic, until a restore, a network reset or the store's
    /// NCP replaces it (a radio swap's checks).
    pub fn ncp_mismatch(&self) -> bool {
        self.inner.mismatch.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn note_error(&self, what: String) {
        warn!("hub: {what}");
        self.update(|s| s.last_error = Some(what));
    }

    fn commit(&self, change: Change) {
        let mut store = self.inner.store.lock().unwrap();
        if self.inner.closed.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        if let Err(e) = store.commit_if_changed(change) {
            error!("hub: store commit failed: {e}");
        }
        let (devices, journal) = (store.state().devices.len(), store.stats());
        drop(store);
        self.update(|s| {
            s.devices = devices;
            s.journal = journal;
        });
    }

    fn now_s(&self) -> u32 {
        self.inner.started.elapsed().as_secs() as u32
    }

    /// The `hub-lifecycle` thread's body (out of line: `tools/stack-check.py`
    /// takes it as the thread's root).
    #[inline(never)]
    fn run(self, events: Receiver<DriverEvent>) {
        use crate::coord::pump::{Drive, POLL};
        let mut pump: Option<Box<crate::coord::pump::Pump>> = None;
        // The pump has more queued: take the driver's next event, if any,
        // without waiting.
        let mut more = false;
        loop {
            let wait = match (&pump, more) {
                (_, true) => Duration::ZERO,
                (Some(_), false) => POLL,
                // The driver's ticks come every second.
                (None, false) => Duration::from_secs(3600),
            };
            match events.recv_timeout(wait) {
                // The NCP's events are taken here and not in on_driver_event,
                // whose frame (a resume's) would be under all they do.
                Ok(DriverEvent::Event(m)) => self.event(&m, Heard::now(0)),
                Ok(DriverEvent::GpFrame(e)) => self.event(&e.0, e.1),
                Ok(ev) => {
                    if !self.on_driver_event(ev) {
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            if pump.is_none() {
                pump = self.inner.pump.lock().unwrap().pump.take();
            }
            more = false;
            if let Some(p) = pump.as_mut() {
                match p.drive() {
                    Drive::Idle => {}
                    Drive::More => more = true,
                    Drive::Stopped => pump = None,
                }
            }
        }
        // A pump hosted from now on is dropped, not kept: it holds the hub.
        let late = {
            let mut slot = self.inner.pump.lock().unwrap();
            slot.closed = true;
            slot.pump.take()
        };
        drop((late, pump));
    }

    /// One driver event but the NCP's ([`Self::event`]); `false` once the
    /// driver stopped. Out of line: a resume needs a large frame.
    #[inline(never)]
    fn on_driver_event(&self, ev: DriverEvent) -> bool {
        match ev {
            DriverEvent::SessionUp(session) => {
                let t0 = Instant::now();
                match self.resume(&session) {
                    Ok(()) => {
                        self.inner.client.resume_done();
                        *self.inner.resumed_cookie.lock().unwrap() = session.ready.as_ref().map(|r| r.ncp_cookie);
                        self.update(|s| {
                            s.resumes += 1;
                            s.last_resume = t0.elapsed();
                        });
                        info!("hub: resumed in {:?}", t0.elapsed());
                    }
                    Err(Error::LinkReset | Error::Closed) => {
                        warn!("hub: session lost during resume; waiting for the next one");
                    }
                    Err(e) => {
                        self.note_error(format!("resume: {e}"));
                        self.inner.client.resume_done();
                    }
                }
            }
            DriverEvent::Event(_) | DriverEvent::GpFrame(_) => {}
            DriverEvent::Request(m) => self.on_ncp_request(&m),
            DriverEvent::Incompatible(why) => self.note_error(format!("NCP incompatible: {why}")),
            DriverEvent::PeerReset { .. } | DriverEvent::LinkLost { .. } | DriverEvent::LinkUp(_) => {
                self.update(|_| {});
            }
            DriverEvent::Tick => {
                self.watchdog_tick();
                self.install_codes_tick();
            }
            // The pump's work ([`Hub::host_pump`]), done after each event.
            DriverEvent::Wake => {}
            DriverEvent::Stopped => return false,
        }
        true
    }

    fn now_ms(&self) -> u64 {
        self.inner.started.elapsed().as_millis() as u64
    }

    /// The watchdog's second ([`DriverEvent::Tick`], [`hub_coord::watchdog`]):
    /// the driver's counters, the session and network, the holds; then a
    /// keepalive (`SYS_GET_STATUS`) or a reset when it says so. On this
    /// thread: a keepalive to a stuck NCP holds the NCP's events back, of
    /// which a stuck NCP sends none.
    fn watchdog_tick(&self) {
        let Some(wd) = &self.inner.watchdog else { return };
        let health = self.watchdog_health();
        let held = self.watchdog_held();
        let (responses, timeouts) = self.inner.client.health();
        let now = self.now_ms();
        let (verdict, probe_timeout) = {
            let mut w = wd.lock().unwrap();
            let (r0, t0) = std::mem::replace(&mut w.seen, (responses, timeouts));
            // Any answer in this second: the NCP's request handler runs.
            if responses != r0 {
                w.wd.answered(now);
            } else {
                for _ in 0..timeouts.wrapping_sub(t0).min(64) {
                    w.wd.timed_out(now);
                }
            }
            w.wd.observe(now, health);
            (w.wd.poll(now, held), w.wd.config().probe_timeout)
        };
        match verdict {
            Verdict::Ok => {}
            Verdict::Probe => {
                let answered = match self.inner.client.call_empty(ids::SYS_GET_STATUS, CallOpts::timeout(probe_timeout)) {
                    Ok(_) | Err(Error::Status(_)) => Some(true),
                    Err(Error::Timeout) if self.inner.client.state() == SessionState::Ready => Some(false),
                    // The session's end, not the NCP's silence.
                    Err(_) => None,
                };
                if let Some(a) = answered {
                    wd.lock().unwrap().wd.probed(self.now_ms(), a);
                }
            }
            // Nobody answers there: an NCP without firmware, which its owner
            // may be flashing over its own USB port now.
            Verdict::Reset(_) if self.never_answered() && *self.inner.silent_resets.lock().unwrap() == Some(0) => {}
            Verdict::Reset(why) => {
                let silent = self.never_answered();
                let ok = self.watchdog_reset(why);
                self.silent_reset(silent && ok);
                wd.lock().unwrap().wd.reset_done(self.now_ms(), why, ok);
            }
        }
        // A write per reset, and once when a stable NCP ends the streak.
        let changed = wd.lock().unwrap().wd.take_changed();
        if let Some(m) = changed {
            let mut store = self.inner.store.lock().unwrap();
            if !self.inner.closed.load(std::sync::atomic::Ordering::SeqCst)
                && let Err(e) = store.kv_put(WATCHDOG_KEY, &m.encode())
            {
                warn!("hub: NCP watchdog: its backoff not stored: {e}");
            }
        }
    }

    /// The session ready, and the hub's network up when it runs one.
    fn watchdog_health(&self) -> Health {
        match self.inner.client.state() {
            SessionState::Stopped | SessionState::Incompatible => Health::Exempt,
            SessionState::Ready => {
                let (state, ours) = {
                    let s = self.inner.status.lock().unwrap();
                    (s.network_state, matches!(s.ownership, Ownership::Owned | Ownership::Unknown))
                };
                let stored = self.inner.store.lock().unwrap().state().network.is_some();
                if self.inner.policy.init_network && stored && ours && state != 2 { Health::NotReady } else { Health::Ready }
            }
            _ => Health::NotReady,
        }
    }

    /// Why the watchdog judges nothing now: an operation's hold, an NCP
    /// image being staged or activated, a trial image not confirmed (a
    /// reset rolls it back), a remote radio's link down, the lines taken
    /// by an NCP updater.
    fn watchdog_held(&self) -> Option<&'static str> {
        if let Some(why) = self.in_progress(false) {
            return Some(why);
        }
        if let Some(why) = self.inner.remote.as_ref().and_then(|r| r.down()) {
            return Some(why);
        }
        self.inner.control.lock().unwrap().as_ref().and_then(|c| c.busy())
    }

    /// An operation's hold, an image being sent; unless `lost`, an
    /// activated image or a trial not confirmed.
    fn in_progress(&self, lost: bool) -> Option<&'static str> {
        if let Some(why) = self.inner.holds.current() {
            return Some(why);
        }
        {
            let s = self.inner.status.lock().unwrap();
            if matches!(s.fw, FwState::Staging { .. } | FwState::Verifying { .. }) || (!lost && matches!(s.fw, FwState::Activated { .. })) {
                return Some("ncp update");
            }
            if !lost && fw::running(&s.slots).is_some_and(|r| r.state == slot_state::RUNNING_TRIAL) {
                return Some("trial image");
            }
        }
        None
    }

    /// The watchdog's reset: the reset line, else `SYS_RESET` (which an
    /// NCP whose request handler is stuck may not take). `true` when it
    /// went out.
    fn watchdog_reset(&self, why: Stuck) -> bool {
        let mut control = self.inner.control.lock().unwrap();
        if let Some(c) = control.as_mut() {
            warn!("hub: NCP watchdog: {why}; resetting the NCP through its reset line");
            return c.reset().inspect_err(|e| warn!("hub: NCP watchdog: reset line: {e}")).is_ok();
        }
        drop(control);
        warn!("hub: NCP watchdog: {why}; resetting the NCP with SYS_RESET (no reset line)");
        self.inner.client.call(&SysReset { mode: 0, confirm: 0 }, CallOpts::timeout(Duration::from_secs(5))).is_ok()
    }

    /// The NCP health watchdog's report (`network/diagnostics`); `None`
    /// when it is off.
    pub fn watchdog_report(&self) -> Option<WatchdogReport> {
        let wd = self.inner.watchdog.as_ref()?;
        let mut r = wd.lock().unwrap().wd.report(self.now_ms());
        r.reset_line = self.inner.control.lock().unwrap().is_some();
        Some(r)
    }

    /// The NCP's failing stack ([`HubStatus::stack`]); `None`: it never told.
    pub fn stack_report(&self) -> Option<StackReport> {
        self.inner.status.lock().unwrap().stack.report()
    }

    /// Holds the NCP health watchdog for `why` while the guard lives.
    pub fn watchdog_hold(&self, why: &'static str) -> Hold<'_> {
        self.inner.holds.hold(why)
    }

    fn opts(&self, timeout: Duration) -> CallOpts {
        CallOpts { timeout, during_resume: true, ..CallOpts::default() }
    }

    fn resume(&self, session: &NcpSession) -> Result<(), Error> {
        let policy = &self.inner.policy;
        let c = &self.inner.client;
        let ready = session.ready.clone();
        let info = session.info.clone();
        let negotiated = &session.negotiated;
        info!(
            "hub: NCP fw {:?} chip {} caps 0x{:X} flash {} B, network_state {}",
            negotiated.fw,
            negotiated.chip,
            negotiated.ncp_caps,
            info.as_ref().map_or(0, |i| i.flash_size),
            ready.as_ref().map_or(0, |r| r.network_state)
        );
        // The NCP sends its fatal right after EVT_NCP_READY, before the
        // session is up: one that came without a session is this boot's,
        // one of an earlier session's boot is over.
        let cookie = session.link.peer_cookie;
        self.update(|s| {
            s.stack.failing = None;
            match &mut s.fatal {
                Some(f) if f.cookie == 0 => f.cookie = cookie,
                Some(f) if f.cookie != cookie => s.fatal = None,
                _ => {}
            }
        });

        // 1. UART flow-control mismatch (spec 11.5).
        if let Some(i) = &info
            && session.line.flow && i.transport == 2 && i.uart_flow == 0 {
                warn!("hub: NCP reports no RTS/CTS; turning host flow control off");
                c.set_line(Line { baud: session.line.baud, flow: false });
            }

        // Quick path: same NCP instance, already resumed in this process.
        // The cookie alone does not prove it: an NCP whose per-boot cookie
        // is not random comes back from a reboot with the same one, its
        // network formed-down and its endpoints gone. A network state other
        // than the one the hub last saw means a restart: resume in full.
        let cookie = ready.as_ref().map(|r| r.ncp_cookie);
        let mut restarted_same_cookie = false;
        if session.resync && cookie.is_some() && *self.inner.resumed_cookie.lock().unwrap() == cookie {
            let reported = ready.as_ref().map_or(0, |r| r.network_state);
            let known = self.inner.status.lock().unwrap().network_state;
            if reported == known {
                info!("hub: resync with the same NCP instance, nothing to replay");
                return Ok(());
            }
            warn!(
                "hub: resync with the same NCP cookie but network_state {reported} (was {known}): \
                 the NCP restarted; resuming in full"
            );
            restarted_same_cookie = true;
        }
        // Only a completed resume enables the quick path again: one that
        // fails on the way (a replay step timing out) leaves this NCP
        // instance to be resumed in full at its next session.
        *self.inner.resumed_cookie.lock().unwrap() = None;

        // 2. Store identity, cookie, table epoch.
        let meta = self.inner.store.lock().unwrap().state().meta;
        let ieee = info.as_ref().map(|i| i.ieee_active).unwrap_or_default();
        let foreign_store = meta.ncp_ieee != [0; 8] && ieee != [0; 8] && meta.ncp_ieee != ieee;
        let mut new_meta = meta;
        if meta.ncp_ieee == [0; 8] && (policy.adopt || policy.init_network) {
            new_meta.ncp_ieee = ieee;
        }
        if let Some(r) = &ready {
            if restarted_same_cookie || (meta.last_ncp_cookie != 0 && meta.last_ncp_cookie != r.ncp_cookie) {
                self.update(|s| s.ncp_restarts += 1);
            }
            if meta.table_epoch != 0 && meta.table_epoch != r.table_epoch {
                warn!("hub: NCP table epoch 0x{:08X} -> 0x{:08X}", meta.table_epoch, r.table_epoch);
            }
            new_meta.last_ncp_cookie = r.ncp_cookie;
            new_meta.table_epoch = r.table_epoch;
        }
        if foreign_store {
            let why = format!("store belongs to NCP {:02X?}, connected NCP is {:02X?}", meta.ncp_ieee, ieee);
            // Not resumed or compared, but what the NCP stores is reported:
            // a network/reset has to leave a network it holds.
            let reported = ready.as_ref().map_or(0, |r| r.network_state);
            self.update(|s| {
                s.ownership = Ownership::Mismatch(why.clone());
                s.network_state = reported;
            });
            self.note_error(why);
            return Ok(());
        }

        // 3. Network.
        let mut network_state = ready.as_ref().map_or(0, |r| r.network_state);
        let mut stored = self.inner.store.lock().unwrap().state().network;
        // A network stored for a formation no NCP confirmed (channel still
        // 0, no confirmation mark) that this NCP does not hold either, with
        // nothing that used it (no device, frame counter or network record),
        // was never formed. Hubs before the refused formation was undone
        // kept such a record ("restore needed"). One that may have run
        // stays: a restore may need its key.
        if network_state == 0
            && stored.is_some_and(|n| n.channel == 0 && self.never_used(&n))
            && (policy.adopt || policy.init_network)
        {
            warn!("hub: dropping the stored network of a formation the NCP never confirmed");
            self.commit(Change::NetworkClear);
            stored = None;
        }
        let stride = negotiated.capacity(capacity::FC_STRIDE);
        let mut initialized = false;
        if network_state == 1 && policy.init_network && (stored.is_some() || policy.adopt) {
            // A formed-down NCP loads its NIB only in NWK_INIT: before that
            // NWK_GET_INFO has no PAN, EPID or channel to compare. Start it,
            // then compare; a mismatch below is reported as usual.
            self.nwk_init(stride, network_state)?;
            network_state = 2;
            initialized = true;
        }
        self.update(|s| s.network_state = network_state);
        let mut ownership = Ownership::NoNetwork;
        if network_state == 0 {
            if stored.is_some() {
                ownership = Ownership::Lost;
                self.note_error("the NCP has no network but the store has one: restore needed".into());
            }
        } else if network_state == 1 {
            // Formed but down and not started here (read-only): nothing to compare.
            ownership = Ownership::Observed;
        } else {
            let nwk = self.get_network_info(self.opts(Duration::from_secs(5)))?;
            match stored {
                None if policy.adopt => {
                    let key = self.read_network_key(negotiated.has(caps::KEY_EXPORT));
                    self.commit(Change::Network(NetworkRecord {
                        pan_id: nwk.pan_id,
                        ext_pan_id: nwk.ext_pan_id,
                        channel: nwk.channel,
                        channel_mask: 1 << nwk.channel,
                        network_key: key.unwrap_or([0; 16]),
                        key_seq: nwk.key_seq,
                        nwk_update_id: nwk.nwk_update_id,
                        tx_power: nwk.tx_power,
                        nwk_manager: 0,
                    }));
                    warn!("hub: adopted network PAN 0x{:04X} channel {}", nwk.pan_id, nwk.channel);
                    ownership = Ownership::Owned;
                }
                None => ownership = Ownership::Observed,
                Some(n) if n.pan_id != nwk.pan_id || n.ext_pan_id != nwk.ext_pan_id => {
                    let why = format!(
                        "NCP runs PAN 0x{:04X}, the store owns PAN 0x{:04X}; not touching it",
                        nwk.pan_id, n.pan_id
                    );
                    self.note_error(why.clone());
                    ownership = Ownership::Mismatch(why);
                }
                Some(mut n) => {
                    // A channel change or key rotation completed during the outage.
                    if nwk.nwk_update_id != n.nwk_update_id || nwk.key_seq != n.key_seq || nwk.channel != n.channel {
                        n.channel = nwk.channel;
                        n.nwk_update_id = nwk.nwk_update_id;
                        n.key_seq = nwk.key_seq;
                        self.commit(Change::Network(n));
                    }
                    // Its channel is filled in now: confirmed.
                    ownership = Ownership::Owned;
                }
            }
            if ownership == Ownership::Owned && policy.init_network && !initialized {
                self.nwk_init(stride, network_state)?;
                self.get_network_info(self.opts(Duration::from_secs(5)))?;
            }
        }
        self.update(|s| s.ownership = ownership.clone());

        // 4. Replay.
        if policy.replay && ownership == Ownership::Owned {
            let endpoints: Vec<EndpointRecord> =
                self.inner.store.lock().unwrap().state().endpoints.values().cloned().collect();
            for ep in &endpoints {
                self.send_endpoint(ep, true)?;
            }
            // Before the window: the device of a code may be joining.
            self.replay_install_codes(negotiated)?;
            let remaining = self.inner.permit_until.lock().unwrap().and_then(|t| t.checked_duration_since(Instant::now()));
            if let Some(left) = remaining {
                let secs = left.as_secs().clamp(1, 254) as u8;
                let only = self.window_only();
                if only && !negotiated.has(INSTALL_KEYS) {
                    // This NCP would ignore flags bit 1: open to everyone.
                    warn!("hub: joining was open to install codes only, which this NCP cannot limit it to: not reopened");
                    *self.inner.permit_until.lock().unwrap() = None;
                    self.set_window_only(false);
                    self.update(|s| s.permit_join_s = 0);
                } else {
                    let flags = permit_flags(only);
                    c.call(&NwkPermitJoin { duration_s: secs, target: 0xFFFC, flags }, self.opts(Duration::from_secs(5)))?;
                }
            }
        }
        if policy.replay {
            let coex = *self.inner.coex.lock().unwrap();
            if let Some(on) = coex {
                self.apply_coex(on, true)?;
            }
        }
        if policy.replay && ownership == Ownership::Owned {
            self.replay_tx_power()?;
        }
        let set = Hub::stored_log_level(&self.inner.store.lock().unwrap()).or(policy.log_level);
        if let Some(level) = ncplog::session_level(set, ncplog::max_level())
            && let Err(e) = self.log_config(level, true)
        {
            warn!("hub: NCP log level {level}: {e}");
        }

        // 5. TBL_SYNC (not in read-only observation).
        if policy.adopt || policy.init_network {
            let sync = TblSync {
                host_db_epoch: meta.host_db_epoch,
                last_ncp_table_epoch: meta.table_epoch,
                host_max_rev: meta.host_max_rev,
                flags: 0,
            };
            match c.call(&sync, self.opts(Duration::from_secs(5))) {
                Ok(rsp) => {
                    if let Ok(r) = rsp.body::<TblSyncRsp>() {
                        new_meta.table_epoch = r.ncp_table_epoch;
                    }
                }
                Err(Error::Status(s)) => warn!("hub: TBL_SYNC: {s:?}"),
                Err(e) => return Err(e),
            }
        }
        if policy.adopt || policy.init_network || meta.ncp_ieee != [0; 8] {
            self.commit(Change::Meta(new_meta));
        }
        if ownership == Ownership::Owned {
            self.sync_owner(false);
        }

        // 6. Frame counters, then the NCP firmware (a trial image is
        // confirmed only when its NWK frame counter did not go back).
        let mut fc = None;
        if let Ok(rsp) = c.call_empty(ids::SEC_GET_FRAME_COUNTERS, self.opts(Duration::from_secs(5))) {
            let read = rsp.body::<SecGetFrameCountersRsp>().ok();
            fc = read.as_ref().map(|f| f.nwk_current);
            self.update(|s| s.counters = read);
        }
        if negotiated.has(caps::NCP_FW_UPDATE) {
            // A trial image is confirmed only with the hub's network back
            // (owned, its frame counter checked) or when the hub has no
            // network of its own. An NCP that boots without the network the
            // store holds (lost), with another one (mismatch) or with one
            // the hub only observes is not confirmed: it rolls back.
            let confirm = match &ownership {
                Ownership::Owned => Ok(Some(fc)),
                Ownership::NoNetwork => Ok(None),
                Ownership::Lost => Err("the NCP has no network but the hub owns one"),
                Ownership::Mismatch(_) => Err("the NCP runs a network other than the hub's"),
                Ownership::Observed => Err("the hub does not own the NCP's network"),
                _ => Err("the hub's network did not resume"),
            };
            self.check_firmware(confirm)?;
        }
        Ok(())
    }

    pub(crate) fn get_network_info(&self, opts: CallOpts) -> Result<NetworkInfo, Error> {
        let rsp = self.inner.client.call_empty(ids::NWK_GET_INFO, opts)?;
        let r: NwkGetInfoRsp = rsp.body()?;
        let nwk = NetworkInfo {
            state: r.state,
            pan_id: r.pan_id,
            ext_pan_id: r.ext_pan_id,
            channel: r.channel,
            short: r.short,
            nwk_update_id: r.nwk_update_id,
            key_seq: r.key_seq,
            tx_power: r.tx_power,
        };
        self.update(|s| {
            s.network = Some(nwk);
            s.network_state = nwk.state;
        });
        Ok(nwk)
    }

    fn read_network_key(&self, exportable: bool) -> Option<[u8; 16]> {
        if !exportable {
            return None;
        }
        let rsp = self.inner.client.call(&SecGetNetworkKey { which: 0 }, self.opts(Duration::from_secs(5))).ok()?;
        rsp.body::<SecGetNetworkKeyRsp>().ok().map(|k| k.key)
    }

    /// Checkpoint floors for `NWK_INIT` (spec 8.4): `last logged + 9 × stride`.
    pub fn floors(&self, stride: Option<u32>) -> (u32, u32) {
        let stride = stride.unwrap_or(DEFAULT_FC_STRIDE);
        let fc = self.inner.store.lock().unwrap().state().fc;
        let floor = |f: Option<FcRecord>| f.map_or(0, |f| f.limit.saturating_add(stride.saturating_mul(9)));
        (floor(fc[0]), floor(fc[1]))
    }

    fn nwk_init(&self, stride: Option<u32>, network_state: u8) -> Result<(), Error> {
        self.nwk_init_in(stride, network_state, None)
    }

    /// [`Self::nwk_init`] released to the link only in session generation
    /// `session` (a restore's).
    pub(crate) fn nwk_init_in(&self, stride: Option<u32>, network_state: u8, session: Option<u32>) -> Result<(), Error> {
        let (nwk_fc_floor, aps_fc_floor) = self.floors(stride);
        let mut opts = self.opts(Duration::from_secs(10));
        opts.session = session;
        if network_state == 1 {
            opts.confirm = Some(Confirm::network_state(Duration::from_secs(30)));
        }
        let outcome = self.inner.client.call_raw(
            NwkInit::ID,
            &driver::encode_body(&NwkInit { nwk_fc_floor, aps_fc_floor })?,
            opts,
        )?;
        let state = outcome.reply.body::<NwkInitRsp>().map(|r| r.network_state).unwrap_or(0);
        if let Some(ev) = outcome.confirm.as_ref().and_then(|m| m.decode::<EvtNetworkState>().ok())
            && ev.state != 2 {
                return Err(Error::Other(format!("NWK_INIT: network state {} zb_status 0x{:02X}", ev.state, ev.zb_status)));
            }
        info!("hub: NWK_INIT (floors {nwk_fc_floor}/{aps_fc_floor}) -> state {state}");
        Ok(())
    }

    fn send_endpoint(&self, ep: &EndpointRecord, during_resume: bool) -> Result<(), Error> {
        let opts = CallOpts { during_resume, ..endpoint_opts() };
        self.inner.client.call_raw(NwkAddEndpoint::ID, &endpoint_request(ep)?, opts).map(|_| ())
    }

    /// The NWK frame counter a trial image must have reached: the one
    /// before its activation and the last checkpoint the store holds.
    fn fc_floor(&self) -> u32 {
        let before = self.inner.fw_run.lock().unwrap().nwk_fc_before.unwrap_or(0);
        let logged = self.inner.store.lock().unwrap().state().fc[0].map_or(0, |f| f.limit);
        before.max(logged)
    }

    /// Why a trial image must not be confirmed for its frame counter:
    /// `nwk_fc` is `None` without a network, `Some(None)` when it could
    /// not be read.
    fn fc_refusal(&self, nwk_fc: Option<Option<u32>>) -> Option<String> {
        match nwk_fc {
            None => None,
            Some(None) => Some("its NWK frame counter could not be read".into()),
            Some(Some(now)) => {
                let floor = self.fc_floor();
                (now < floor).then(|| format!("its NWK frame counter {now} is below {floor} (before the update)"))
            }
        }
    }

    /// `confirm`: whether a trial image may be confirmed. `Ok(None)`: the
    /// hub has no network of its own; `Ok(Some(fc))`: the hub's network is
    /// back with the NCP's NWK frame counter `fc` (`None`: not read);
    /// `Err(why)`: not confirmed (the trial rolls back).
    fn check_firmware(&self, confirm: Result<Option<Option<u32>>, &str>) -> Result<(), Error> {
        let c = &self.inner.client;
        let slots = match fw::slots(c, self.opts(Duration::from_secs(5))) {
            Ok(s) => s,
            Err(Error::Status(s)) => {
                warn!("hub: FW_GET_SLOTS: {s:?}");
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        self.update(|s| s.slots = slots.clone());
        let Some(run) = fw::running(&slots) else {
            return Ok(());
        };
        let pending = self.inner.store.lock().unwrap().state().fw_pending;
        // The store is cleared before the outcome is published: a waiter on
        // the status finds no pending update left.
        match pending {
            Some(p) if p.activated => {
                {
                    let mut run = self.inner.fw_run.lock().unwrap();
                    if let Some(at) = run.activated_at.take() {
                        run.timings.restart_ms = u32::try_from(at.elapsed().as_millis()).unwrap_or(u32::MAX);
                    }
                }
                // By slot, not by SHA-256: the NCP reports the digest of the
                // staged ESP image, which for a signed envelope is not the
                // digest of the transferred file.
                if run.version != p.version || run.slot != p.slot {
                    self.note_error(format!(
                        "NCP update 0x{:08X} rolled back: running 0x{:08X} in slot {}",
                        p.version, run.version, run.slot
                    ));
                    self.commit(Change::FwClear);
                    self.update(|s| s.fw = FwState::RolledBack { expected: p.version, running: run.version });
                } else if run.state == slot_state::RUNNING_TRIAL {
                    if self.inner.policy.hold_trial {
                        warn!("hub: trial image 0x{:08X} (slot {}) running, held unconfirmed", run.version, run.slot);
                        return Ok(());
                    }
                    // Without the hub's network the trial image keeps the
                    // network down: reset it once at once (a reboot, not a
                    // factory reset) so that the bootloader rolls back now,
                    // not when the trial window ends; the next session
                    // reports the rollback and resumes the network.
                    let (refusal, roll_back_now) = match confirm {
                        Err(why) => (Some(why.to_string()), true),
                        Ok(nwk_fc) => (self.fc_refusal(nwk_fc), false),
                    };
                    if let Some(why) = refusal {
                        let reset = roll_back_now && !std::mem::replace(&mut self.inner.fw_run.lock().unwrap().rollback_reset, true);
                        let why = format!(
                            "trial image 0x{:08X} not confirmed: {why}; {}",
                            run.version,
                            if reset {
                                "the NCP is reset to roll it back"
                            } else {
                                "it rolls back at its next reset or when its trial window ends"
                            }
                        );
                        self.note_error(why.clone());
                        self.update(|s| s.fw = FwState::Failed(why));
                        if reset {
                            warn!("hub: SYS_RESET to roll back trial image 0x{:08X} (slot {})", run.version, run.slot);
                            if let Err(e) = c.call(&SysReset { mode: 0, confirm: 0 }, self.opts(Duration::from_secs(5))) {
                                warn!("hub: SYS_RESET for the rollback: {e}; the trial rolls back when its window ends");
                            }
                        }
                        return Ok(());
                    }
                    c.call_empty(ids::FW_CONFIRM, self.opts(Duration::from_secs(10)))?;
                    warn!("hub: FW_CONFIRM 0x{:08X} (slot {})", run.version, run.slot);
                    self.commit(Change::FwClear);
                    self.update(|s| s.fw = FwState::Confirmed { version: run.version });
                    if let Ok(slots) = fw::slots(c, self.opts(Duration::from_secs(5))) {
                        self.update(|s| s.slots = slots);
                    }
                } else {
                    self.commit(Change::FwClear);
                    self.update(|s| s.fw = FwState::Confirmed { version: run.version });
                }
            }
            _ if run.state == slot_state::RUNNING_TRIAL => {
                if self.inner.policy.confirm_foreign_trial && confirm.is_ok_and(|fc| self.fc_refusal(fc).is_none()) {
                    c.call_empty(ids::FW_CONFIRM, self.opts(Duration::from_secs(10)))?;
                    warn!("hub: FW_CONFIRM of a trial image the hub did not start (policy)");
                } else {
                    self.note_error(format!(
                        "NCP runs trial image 0x{:08X} not started by this hub; not confirming",
                        run.version
                    ));
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// An event, for the store and then for the subscribers. Out of line:
    /// tools/zrhp-stacks.sh anchors the subscribers' call (the pump's
    /// inbox) on it.
    #[inline(never)]
    fn event(&self, m: &Message, heard: Heard) {
        self.on_event(m);
        self.inner.subscribers.lock().unwrap().retain_mut(|s| s(m, heard));
    }

    fn on_event(&self, m: &Message) {
        // An NCP of another store or network (a remote radio, a swapped
        // NCP): what it reports of its network is not the hub's; the store
        // stays as it is (devices, frame counters, channel, table epoch).
        if self.ncp_mismatch()
            && matches!(
                m.msg_id,
                ids::EVT_CHANNEL_CHANGED
                    | ids::EVT_FC_CHECKPOINT
                    | ids::EVT_DEVICE_JOINED
                    | ids::EVT_DEVICE_AUTHORIZED
                    | ids::EVT_DEVICE_LEFT
                    | ids::EVT_ADDRESS_CHANGED
                    | ids::EVT_TBL_EPOCH_CHANGED
            )
        {
            return;
        }
        match m.msg_id {
            ids::EVT_NETWORK_STATE => {
                if let Ok(e) = m.decode::<EvtNetworkState>() {
                    // Down (0) or leaving (3): a warning, kept in the
                    // crash report's log of a `log-warn` image too.
                    let level = if matches!(e.state, 0 | 3) { log::Level::Warn } else { log::Level::Info };
                    log::log!(level, "hub: network state {} (reason {}, zb 0x{:02X})", e.state, e.reason, e.zb_status);
                    let state = match e.state {
                        2 => 2,
                        0 => 1,
                        _ => return,
                    };
                    self.update(|s| {
                        s.network_state = state;
                        // A stack that runs is no fatal any more.
                        if state == 2 {
                            s.fatal = None;
                        }
                    });
                    if state == 2 {
                        self.confirm_late();
                    }
                }
            }
            ids::EVT_CHANNEL_CHANGED => {
                if let Ok(e) = m.decode::<zigbee_zrhp::msg::network::EvtChannelChanged>() {
                    warn!("hub: NCP on channel {} (update ID {})", e.channel, e.nwk_update_id);
                    self.on_channel_changed(e.channel, e.nwk_update_id);
                }
            }
            ids::EVT_FC_CHECKPOINT => {
                if let Ok(e) = m.decode::<EvtFcCheckpoint>() {
                    self.on_checkpoint(e);
                }
            }
            ids::EVT_DEVICE_JOINED => {
                self.install_codes_event(m);
                if let Ok(e) = m.decode::<EvtDeviceJoined>() {
                    info!("hub: device {:02X?} 0x{:04X} joined (decision {})", e.ieee.0, e.nwk, e.decision);
                    if e.decision == 0 {
                        self.commit(Change::Device(DeviceRecord {
                            ieee: e.ieee.0,
                            nwk: e.nwk,
                            capability: e.capability,
                            flags: 0,
                            last_seen: self.now_s(),
                        }));
                    }
                }
            }
            ids::EVT_DEVICE_AUTHORIZED => {
                if let Ok(e) = m.decode::<EvtDeviceAuthorized>() {
                    let mut store = self.inner.store.lock().unwrap();
                    let known = store.state().devices.get(&e.ieee.0).copied();
                    drop(store.commit_if_changed(Change::Device(DeviceRecord {
                        ieee: e.ieee.0,
                        nwk: e.nwk,
                        capability: known.map_or(0, |d| d.capability),
                        flags: known.map_or(0, |d| d.flags)
                            | if e.result < 2 { device_flags::AUTHORIZED } else { 0 },
                        last_seen: self.now_s(),
                    })));
                }
            }
            ids::EVT_DEVICE_LEFT => {
                if let Ok(e) = m.decode::<EvtDeviceLeft>() {
                    info!("hub: device {:02X?} 0x{:04X} left (flags 0x{:02X}, reason {})", e.ieee.0, e.nwk, e.flags, e.reason);
                    // A child that only aged out stays (a router child
                    // routes through others; an end device may poll again),
                    // and so does a device that rejoined under another
                    // address before the leave of its old one was reported.
                    let stale = self.inner.store.lock().unwrap().state().devices.get(&e.ieee.0).is_some_and(|d| e.nwk < 0xFFF8 && d.nwk != e.nwk);
                    if e.flags & 0x01 == 0 && e.reason != crate::coord::convert::LEFT_CHILD_TIMEOUT && e.ieee.0 != [0; 8] && !stale {
                        self.commit(Change::DeviceDel(e.ieee.0));
                    }
                }
            }
            ids::EVT_ADDRESS_CHANGED => {
                if let Ok(e) = m.decode::<EvtAddressChanged>() {
                    let known = self.inner.store.lock().unwrap().state().devices.get(&e.ieee.0).copied();
                    if let Some(mut d) = known {
                        d.nwk = e.new_nwk;
                        d.last_seen = self.now_s();
                        self.commit(Change::Device(d));
                    }
                }
            }
            ids::EVT_PERMIT_JOIN_STATE => {
                if let Ok(e) = m.decode::<EvtPermitJoinState>() {
                    self.update(|s| s.permit_join_s = e.remaining_s);
                    if e.remaining_s == 0 {
                        *self.inner.permit_until.lock().unwrap() = None;
                        // The window closed, and its install-codes-only policy with it.
                        self.set_window_only(false);
                    }
                }
            }
            // A Device_annce uses its device's install code up.
            ids::EVT_APS_DATA_INDICATION => self.install_codes_event(m),
            ids::EVT_TBL_EPOCH_CHANGED => {
                if let Some(epoch) = m.payload.get(..4) {
                    let epoch = u32::from_le_bytes(epoch.try_into().unwrap());
                    let mut meta: Meta = self.inner.store.lock().unwrap().state().meta;
                    meta.table_epoch = epoch;
                    self.commit(Change::Meta(meta));
                }
            }
            ids::EVT_STACK_FAILING => {
                if let Ok(e) = m.decode::<EvtStackFailing>() {
                    warn!(
                        "hub: the radio's stack keeps failing for {} s ({} failed steps); it restarts itself in {} s, the network stays",
                        e.since_ms / 1000,
                        e.failures,
                        e.restart_ms / 1000
                    );
                    let (now, ms) = (Instant::now(), |v: u32| Duration::from_millis(v.into()));
                    let since = now.checked_sub(ms(e.since_ms)).unwrap_or(now);
                    self.update(|s| s.stack.failing = Some((since, e.failures, now + ms(e.restart_ms))));
                }
            }
            ids::EVT_FATAL => {
                if let Ok(e) = m.decode::<EvtFatal>()
                    && e.kind == FATAL_STACK_FAILING
                {
                    // It restarts: no fatal that other firmware has to fix.
                    warn!("hub: the radio's stack kept failing ({} failed steps): it restarts itself, the network stays", e.code);
                    self.update(|s| {
                        let h = &mut s.stack;
                        h.restarts += 1;
                        h.previous = h.last.replace(Instant::now());
                    });
                } else if let Ok(e) = m.decode::<EvtFatal>() {
                    let text = String::from_utf8_lossy(e.text.0).into_owned();
                    self.note_error(format!("NCP fatal kind {} code 0x{:08X}: {text}", e.kind, e.code));
                    let cookie = self.inner.client.session().map_or(0, |s| s.link.peer_cookie);
                    self.update(|s| s.fatal = Some(NcpFatal { cookie, kind: e.kind, code: e.code, text }));
                }
            }
            ids::EVT_INDICATIONS_DROPPED => {
                if let Ok(e) = m.decode::<EvtIndicationsDropped>() {
                    warn!("hub: NCP dropped {} indications on endpoint {} (reason {})", e.count, e.endpoint, e.reason);
                }
            }
            ids::EVT_LOG_RECORD => {
                if let Ok(e) = m.decode::<EvtLogRecord>() {
                    self.inner.log.record(&e);
                }
            }
            ids::EVT_LOG_DROPPED => {
                if let Ok(e) = m.decode::<EvtLogDropped>() {
                    self.inner.log.dropped(&e);
                }
            }
            _ => {}
        }
    }

    /// Persist every 4th checkpoint per domain (spec 8.4 requires ≤ 8);
    /// the floors add 9 strides on top of the logged limit.
    fn on_checkpoint(&self, e: EvtFcCheckpoint) {
        let Some(slot) = usize::from(e.domain).checked_sub(1).filter(|i| *i < 2) else {
            return;
        };
        let logged = self.inner.store.lock().unwrap().state().fc[slot];
        let mut skipped = self.inner.pending_fc.lock().unwrap();
        let due = logged.is_none_or(|f| f.key_seq != e.key_seq || e.durable_limit < f.limit) || skipped[slot] >= 3;
        if due {
            skipped[slot] = 0;
            drop(skipped);
            self.commit(Change::Fc(e.domain, FcRecord { key_seq: e.key_seq, limit: e.durable_limit, generation: e.generation }));
        } else {
            skipped[slot] += 1;
        }
    }

    fn on_ncp_request(&self, m: &Message) {
        // Phase 1 does not set HOST_TABLES, so the NCP should not page; a
        // lookup is answered NOT_FOUND (the NCP applies its policy), a
        // writeback is refused (the NCP keeps the entry dirty).
        let status = match m.msg_id {
            ids::TBL_LOOKUP => Status::NotFound,
            ids::TBL_WRITEBACK => Status::StorageError,
            _ => Status::UnsupportedCommand,
        };
        if m.kind == Kind::Request {
            self.inner.client.respond(m.msg_id, m.tid, vec![status.to_u8()]);
        }
    }

    // ── Operations ──────────────────────────────────────────────────

    /// Form a new network with host-chosen parameters (spec 7.2
    /// `NWK_FORM`). The parameters are persisted before the request.
    pub fn form(&self, req: FormRequest) -> Result<NetworkRecord, Error> {
        self.form_in(req, None)
    }

    /// [`form`](Self::form) only in the session of peer cookie `session`
    /// (`None`: any): another one is refused before anything changes, and
    /// the request is bound to it ([`CallOpts::session`]).
    pub fn form_in(&self, req: FormRequest, session: Option<u32>) -> Result<NetworkRecord, Error> {
        self.same_session(session)?;
        if self.status().network_state != 0 {
            return Err(Error::Status(Status::AlreadyExists));
        }
        if let Some(f) = self.fatal() {
            return Err(Error::Other(format!("the NCP runs no Zigbee stack ({}): its firmware has to be replaced", f.text)));
        }
        let _hold = self.watchdog_hold("form");
        let rng = &self.inner.rng;
        let pan_id = req.pan_id.unwrap_or_else(|| loop {
            let mut b = [0u8; 2];
            rng(&mut b);
            let p = u16::from_le_bytes(b);
            if (0x0001..0xFFF7).contains(&p) {
                break p;
            }
        });
        let ext_pan_id = req.ext_pan_id.unwrap_or_else(|| loop {
            let mut b = [0u8; 8];
            rng(&mut b);
            if b != [0; 8] && b != [0xFF; 8] {
                break b;
            }
        });
        let network_key = req.network_key.unwrap_or_else(|| {
            let mut k = [0u8; 16];
            rng(&mut k);
            k
        });
        let mut record = NetworkRecord {
            pan_id,
            ext_pan_id,
            channel: 0,
            channel_mask: req.channel_mask,
            network_key,
            key_seq: 0,
            nwk_update_id: 0,
            tx_power: req.tx_power,
            nwk_manager: 0,
        };
        let before = self.with_store(|s| (s.state().network, s.kv_get(hub_store::OWNER_KEY)));
        let registry_before = *self.inner.registry.lock().unwrap();
        self.commit(Change::Network(record));
        // The records follow it now: an interrupted formation leaves them
        // this network's, not foreign.
        self.sync_owner(true);
        let body = NwkForm {
            channel_mask: req.channel_mask,
            pan_id,
            ext_pan_id,
            network_key,
            key_seq: 0,
            nwk_update_id: 0,
            tx_power: req.tx_power,
            nwk_manager: 0,
        };
        let opts = CallOpts { confirm: Some(Confirm::network_state(Duration::from_secs(60))), session, ..CallOpts::default() };
        // The NCP drops its install keys with the old network.
        self.install_codes_clear();
        let _forming = Forming::start(&self.inner.forming);
        // An NCP that refused the request, or reported the formation failed
        // with no network, never had this one: the store goes back to what
        // it held. One whose outcome is unknown (timeout, NCP restart) stays
        // stored, tagged, unconfirmed (channel 0) until the NCP shows it.
        let outcome = self.inner.client.call_raw(NwkForm::ID, &driver::encode_body(&body)?, opts);
        // A formation is a network change of the host's own.
        self.inner.client.raise_network_revision();
        let outcome = match outcome {
            Ok(o) => o,
            Err(e) => {
                if matches!(e, Error::Status(_) | Error::Rejected(_) | Error::SessionChanged | Error::NetworkChanged) {
                    self.form_undone(before, registry_before);
                }
                return Err(e);
            }
        };
        let ev: EvtNetworkState = outcome.confirm.as_ref().ok_or(Error::Codec)?.decode()?;
        if ev.state != 2 {
            if ev.state == 0 {
                self.form_undone(before, registry_before);
            }
            return Err(Error::Other(format!("formation failed: state {} zb_status 0x{:02X}", ev.state, ev.zb_status)));
        }
        // Read and published in the formation's session: after a restart
        // (a reconnect, maybe another radio) nothing of it is the formation's.
        let nwk = self.get_network_info(CallOpts { session, ..CallOpts::default() })?;
        self.same_session(session)?;
        record.channel = nwk.channel;
        self.formed(record);
        warn!("hub: formed PAN 0x{:04X} on channel {}", pan_id, nwk.channel);
        Ok(record)
    }

    /// The session generation destructive calls bind to
    /// ([`CallOpts::session`]); `None` without a session.
    pub fn session_generation(&self) -> Option<u32> {
        self.inner.client.session().map(|_| self.inner.client.generation())
    }

    /// `Err(SessionChanged)` unless the current session is generation
    /// `session` (`None`: any).
    pub(crate) fn same_session(&self, session: Option<u32>) -> Result<(), Error> {
        match session {
            Some(g) if self.session_generation() != Some(g) => Err(Error::SessionChanged),
            _ => Ok(()),
        }
    }

    /// The NCP runs the stored network `record` (its channel filled in):
    /// stored, confirmed, the records' and the coordinator's.
    fn formed(&self, record: NetworkRecord) {
        self.commit(Change::Network(record));
        let mut meta = self.inner.store.lock().unwrap().state().meta;
        if let Some(i) = self.inner.client.session().and_then(|s| s.info.clone()) {
            meta.ncp_ieee = i.ieee_active;
        }
        self.commit(Change::Meta(meta));
        self.mark_confirmed(&record);
        self.sync_owner(true);
        self.update(|s| s.ownership = Ownership::Owned);
    }

    /// `EVT_NETWORK_STATE` up outside a [`Hub::form`]: a stored network
    /// whose formation's outcome was unknown (no confirmation in time, or
    /// its network info not read) that the NCP now runs becomes the hub's
    /// as a formed one.
    #[inline(never)]
    fn confirm_late(&self) {
        let Some(n) = self.inner.store.lock().unwrap().state().network else { return };
        if n.channel != 0 || self.is_confirmed(&n) || self.inner.forming.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let Ok(nwk) = self.get_network_info(self.opts(Duration::from_secs(5))) else { return };
        if nwk.state == 2 && nwk.pan_id == n.pan_id && nwk.ext_pan_id == n.ext_pan_id {
            warn!("hub: the NCP runs the stored network PAN 0x{:04X} (channel {}): its formation confirmed late", n.pan_id, nwk.channel);
            self.formed(NetworkRecord { channel: nwk.channel, ..n });
        }
    }

    /// The NCP confirmed it runs `n` ([`CONFIRMED_KEY`]).
    fn mark_confirmed(&self, n: &NetworkRecord) {
        if !self.is_confirmed(n) {
            let r = self.with_store(|s| s.kv_put(CONFIRMED_KEY, &n.ext_pan_id));
            if let Err(e) = r {
                error!("hub: the network's confirmation not stored: {e}");
            }
        }
    }

    fn is_confirmed(&self, n: &NetworkRecord) -> bool {
        self.inner.store.lock().unwrap().kv_get(CONFIRMED_KEY).is_some_and(|v| v == n.ext_pan_id)
    }

    /// `n` was never confirmed by an NCP and nothing used it: no device,
    /// frame counter checkpoint or network-scoped record.
    fn never_used(&self, n: &NetworkRecord) -> bool {
        if self.is_confirmed(n) {
            return false;
        }
        let store = self.inner.store.lock().unwrap();
        let st = store.state();
        st.devices.is_empty() && st.fc.iter().all(Option::is_none) && !hub_store::kv::has_network_records(&*store)
    }

    /// The fatal of the NCP running now ([`HubStatus::fatal`] of this boot).
    pub fn fatal(&self) -> Option<NcpFatal> {
        let cookie = self.inner.client.session().map(|s| s.link.peer_cookie)?;
        self.status().fatal.filter(|f| f.cookie == cookie)
    }

    /// Seconds of open joining left: from this hub's own `permit_join`,
    /// else the NCP's last `EVT_PERMIT_JOIN_STATE`.
    pub fn permit_join_remaining(&self) -> u32 {
        match *self.inner.permit_until.lock().unwrap() {
            // Rounded up: 60 right after opening for 60 s, 0 only once over.
            Some(t) => t.saturating_duration_since(Instant::now()).as_millis().div_ceil(1000) as u32,
            None => u32::from(self.status().permit_join_s),
        }
    }

    /// Open joining on the whole network (TC significance) for `secs`; the
    /// remainder is replayed after an NCP restart.
    pub fn permit_join(&self, secs: u8) -> Result<(), Error> {
        self.permit_join_with(secs, None, false)
    }

    /// Run `f` on the host store (also used for the application's
    /// key/value records).
    pub fn with_store<R>(&self, f: impl FnOnce(&mut Store) -> R) -> R {
        let mut store = self.inner.store.lock().unwrap();
        let r = f(&mut store);
        let (devices, journal) = (store.state().devices.len(), store.stats());
        drop(store);
        self.update(|s| {
            s.devices = devices;
            s.journal = journal;
        });
        r
    }

    /// Whose the hub's network-scoped records are (`network/info.registry`):
    /// foreign ones are neither readable nor writable through
    /// [`KvStore`](hub_store::KvStore), unverified ones only readable: the
    /// hub's own while the NCP is another's ([`ncp_mismatch`](Self::ncp_mismatch)).
    pub fn registry(&self) -> RegistryState {
        let r = *self.inner.registry.lock().unwrap();
        match r {
            RegistryState::Owned | RegistryState::Untagged if self.ncp_mismatch() => RegistryState::Unverified,
            r => r,
        }
    }

    /// `network/registry/adopt`: the records become this hub's, of the
    /// stored network. Refused while the NCP is another's
    /// ([`ncp_mismatch`](Self::ncp_mismatch)): the store does not hold its
    /// network.
    pub fn registry_adopt(&self) -> std::io::Result<RegistryState> {
        self.refuse_mismatch()?;
        let mut r = Err(std::io::ErrorKind::Interrupted.into());
        self.registry_op(&mut |s, state| {
            r = owner::adopt(s);
            *state = *r.as_ref().unwrap_or(state);
        });
        r
    }

    /// `network/registry/clear`: the network-scoped records deleted, the
    /// rest adopted; how many were deleted. Refused, deleting nothing, while
    /// the NCP is another's, as [`registry_adopt`](Self::registry_adopt).
    pub fn registry_clear(&self) -> std::io::Result<usize> {
        self.refuse_mismatch()?;
        let mut r = Err(std::io::ErrorKind::Interrupted.into());
        self.registry_op(&mut |s, state| {
            r = owner::clear(s);
            if r.is_ok() {
                *state = RegistryState::Owned;
            }
        });
        r
    }

    fn refuse_mismatch(&self) -> std::io::Result<()> {
        if self.ncp_mismatch() {
            return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, MISMATCH_HINT));
        }
        Ok(())
    }

    /// The tag follows the stored network once it is owned or changed
    /// (`force`: the operator formed or restored one). Not while observing.
    fn sync_owner(&self, force: bool) {
        if self.inner.policy.adopt || self.inner.policy.init_network {
            self.registry_op(&mut |s, state| *state = owner::mirror(s, *state, force));
        }
    }

    /// A formation the NCP refused: the network it stored and the tag it
    /// wrote replaced by what the store held before ([`Hub::form`]).
    #[inline(never)]
    fn form_undone(&self, before: (Option<NetworkRecord>, Option<Vec<u8>>), registry: RegistryState) {
        let (network, tag) = before;
        warn!("hub: the NCP refused the formation: the stored network is left as it was");
        self.commit(network.map_or(Change::NetworkClear, Change::Network));
        if !(self.inner.policy.adopt || self.inner.policy.init_network) {
            return;
        }
        self.registry_op(&mut |s, state| {
            let r = match &tag {
                Some(t) => s.kv_put(hub_store::OWNER_KEY, t),
                None => s.kv_delete(hub_store::OWNER_KEY),
            };
            match r {
                Ok(()) => *state = registry,
                Err(e) => error!("hub: ownership tag not restored: {e}"),
            }
        });
    }

    /// `op` on the store and the records' state (locked in this order),
    /// unless the hub was shut down.
    fn registry_op(&self, op: &mut dyn FnMut(&mut Store, &mut RegistryState)) {
        self.with_store(|s| {
            if !self.inner.closed.load(std::sync::atomic::Ordering::SeqCst) {
                op(s, &mut self.inner.registry.lock().unwrap());
            }
        });
    }

    /// `NWK_PERMIT_JOIN` on one router (`Some(nwk)`, not replayed) or the
    /// whole network (`None`, as [`permit_join`](Self::permit_join)).
    pub fn permit_join_on(&self, secs: u8, target: Option<u16>) -> Result<(), Error> {
        self.permit_join_with(secs, target, false)
    }

    /// [`permit_join_on`](Self::permit_join_on); `codes_only` (with
    /// `secs` > 0): the trust center admits only devices with an install
    /// code ([`Hub::install_code_add`]) while the window lasts (flags bit
    /// 1, replayed with the window's remainder). Only an NCP with
    /// capability bit 27 (`INSTALL_KEYS`) honours the bit (an older one
    /// would open joining to every device): without it nothing is sent
    /// and the answer is `UNSUPPORTED_COMMAND`.
    pub fn permit_join_with(&self, secs: u8, target: Option<u16>, codes_only: bool) -> Result<(), Error> {
        let (payload, only) = self.permit_join_request(secs, target, codes_only)?;
        self.inner.client.call_raw(NwkPermitJoin::ID, &payload, CallOpts::default())?;
        self.permit_join_applied(secs, target, only);
        Ok(())
    }

    /// The `NWK_PERMIT_JOIN` payload of [`permit_join_with`](Self::permit_join_with)
    /// and whether it opens to install codes only.
    pub(crate) fn permit_join_request(&self, secs: u8, target: Option<u16>, codes_only: bool) -> Result<(Vec<u8>, bool), Error> {
        let only = codes_only && secs > 0;
        if only && !self.ncp_has(INSTALL_KEYS) {
            return Err(Error::Status(Status::UnsupportedCommand));
        }
        let body = NwkPermitJoin { duration_s: secs, target: target.unwrap_or(0xFFFC), flags: permit_flags(only) };
        Ok((driver::encode_body(&body)?, only))
    }

    /// The NCP accepted the [`permit_join_request`](Self::permit_join_request).
    pub(crate) fn permit_join_applied(&self, secs: u8, target: Option<u16>, only: bool) {
        // The trust center's policy is the last accepted request's.
        self.set_window_only(only);
        if target.is_none() {
            *self.inner.permit_until.lock().unwrap() =
                (secs > 0).then(|| Instant::now() + Duration::from_secs(secs.into()));
        }
    }

    /// `NWK_GROUP_MEMBERSHIP` (`op` 1 add, 2 remove, 3 clear) of a host
    /// endpoint.
    pub fn group_membership(&self, op: u8, group: u16, ep: u8) -> Result<(), Error> {
        let body = zigbee_zrhp::msg::network::NwkGroupMembership { op, group, ep };
        self.inner.client.call(&body, CallOpts::default()).map(|_| ())
    }

    /// `NWK_REMOVE_DEVICE` (`flags` bit0 rejoin, bit1 remove children,
    /// bit2 TC remove via parent).
    pub fn remove_device(&self, nwk: u16, ieee: [u8; 8], flags: u8) -> Result<(), Error> {
        let body = zigbee_zrhp::msg::network::NwkRemoveDevice { nwk, ieee: zigbee_zrhp::types::Ieee(ieee), flags };
        self.inner.client.call(&body, CallOpts::default()).map(|_| ())
    }

    /// The host's deletion of a device (spec 8.3 I5), reachable or not:
    /// the store's device record, then `NWK_REMOVE_DEVICE` (flags bit2:
    /// the Trust Center asks it to leave through its parent, no rejoin;
    /// zigbee-rs NCPs before zigbee-rs #113 answer `UNSUPPORTED_COMMAND`,
    /// later ones evict their own child from the durable child table and
    /// answer `NOT_FOUND` for any other device), then `TBL_INVALIDATE`
    /// of its `DEVICE` entry
    /// (the NCP drops its Trust Center record and link key). Neither the
    /// store nor the table lists it in [`Hub::ncp_devices`] afterwards; a
    /// child entry stays on an NCP without that until the child ages out or
    /// rejoins. A
    /// status of either request is logged, not an error: a link failure
    /// is.
    pub fn purge_device(&self, nwk: u16, ieee: [u8; 8]) -> Result<(), Error> {
        for (msg_id, payload) in self.purge_requests(nwk, ieee)? {
            purge_tolerated(msg_id, &ieee, self.inner.client.call_raw(msg_id, &payload, CallOpts::default()).map(|_| ()))?;
        }
        Ok(())
    }

    /// Whether `ieee` has a record of a join, since its purge began
    /// (`was` `None`) or under another address than `was`: a purge of the
    /// association before would drop the new one.
    pub(crate) fn joined_again(&self, ieee: [u8; 8], was: Option<u16>) -> bool {
        let store = self.inner.store.lock().unwrap();
        store.state().devices.get(&ieee).is_some_and(|d| was.is_none_or(|n| n < 0xFFF8 && d.nwk != n))
    }

    /// [`purge_device`](Self::purge_device): the store's record goes, then
    /// these requests, in order, each [`purge_tolerated`].
    pub(crate) fn purge_requests(&self, nwk: u16, ieee: [u8; 8]) -> Result<[(u16, Vec<u8>); 2], Error> {
        self.commit(Change::DeviceDel(ieee));
        let remove = zigbee_zrhp::msg::network::NwkRemoveDevice { nwk, ieee: zigbee_zrhp::types::Ieee(ieee), flags: 0x04 };
        let invalidate = TblInvalidate { table: record_type::DEVICE, key: TableKey::Ieee(zigbee_zrhp::types::Ieee(ieee)) };
        Ok([
            (zigbee_zrhp::msg::network::NwkRemoveDevice::ID, driver::encode_body(&remove)?),
            (TblInvalidate::ID, driver::encode_body(&invalidate)?),
        ])
    }

    /// PTA coexistence (`coex_enable`, spec 11.5 / decision N7): the hub
    /// turns it on while its Wi-Fi is up. Volatile on the NCP, so it is
    /// re-applied in every resume; a no-op without `PTA_COEX`.
    pub fn set_coex(&self, on: bool) -> Result<(), Error> {
        *self.inner.coex.lock().unwrap() = Some(on);
        if self.inner.client.state() != SessionState::Ready {
            return Ok(());
        }
        self.apply_coex(on, false)
    }

    fn apply_coex(&self, on: bool, during_resume: bool) -> Result<(), Error> {
        let Some(session) = self.inner.client.session() else { return Ok(()) };
        if !session.negotiated.has(caps::PTA_COEX) {
            return Ok(());
        }
        let value = [u8::from(on)];
        let item = [zigbee_zrhp::msg::system::ConfigValue {
            id: zigbee_zrhp::msg::system::config::COEX_ENABLE,
            value: zigbee_zrhp::codec::Bytes8(&value),
        }];
        let body = zigbee_zrhp::msg::system::SysSetConfig { values: List::new(&item) };
        let opts = CallOpts { during_resume, ..CallOpts::timeout(Duration::from_secs(5)) };
        self.inner.client.call(&body, opts).map(|_| ())
    }

    /// Register a host endpoint now and on every resume.
    pub fn add_endpoint(&self, ep: EndpointRecord) -> Result<(), Error> {
        self.send_endpoint(&ep, false)?;
        self.endpoint_added(ep);
        Ok(())
    }

    /// The NCP took an endpoint ([`endpoint_request`]): replayed on every
    /// resume from now on.
    pub(crate) fn endpoint_added(&self, ep: EndpointRecord) {
        self.commit(Change::Endpoint(ep));
    }

    /// `APS_DATA_REQUEST` and its `EVT_APS_DATA_CONFIRM`.
    pub fn send_aps(&self, req: &ApsDataRequest<'_>, timeout: Duration) -> Result<EvtApsDataConfirm, Error> {
        let opts = CallOpts { confirm: Some(Confirm::aps(timeout)), ..CallOpts::default() };
        let outcome = self.inner.client.call_raw(ApsDataRequest::ID, &driver::encode_body(req)?, opts)?;
        outcome.confirm.as_ref().ok_or(Error::Codec)?.decode()
    }

    /// `FW_GET_SLOTS`.
    pub fn fw_slots(&self) -> Result<Vec<Slot>, Error> {
        let slots = fw::slots(&self.inner.client, CallOpts::default())?;
        self.update(|s| s.slots = slots.clone());
        Ok(slots)
    }

    /// Stream `image` into the NCP's inactive slot, verify it and activate
    /// it as a trial boot. The next session confirms it (or reports the
    /// rollback): only with the network the hub owns up again and its NWK
    /// frame counter not below the one before the activation.
    pub fn fw_update(&self, image: &FwImage, src: &mut dyn FwSource) -> Result<u8, Error> {
        let session = self.inner.client.session().ok_or(Error::Status(Status::InvalidState))?;
        if !session.negotiated.has(caps::NCP_FW_UPDATE) {
            return Err(Error::Status(Status::UnsupportedCommand));
        }
        let slot_size = session.info.as_ref().and_then(|i| ncp_slot_size(i.flash_size));
        if slot_size.is_some_and(|max| image.size > max) {
            return Err(Error::Status(Status::TooLarge));
        }
        let c = &self.inner.client;
        {
            let counters = c.counters();
            *self.inner.fw_run.lock().unwrap() = FwRun { resyncs_at_start: link_losses(&counters), ..FwRun::default() };
        }
        self.update(|s| s.fw = FwState::Staging { written: 0, total: image.size });
        let fail = |e: Error, what: &str| {
            let text = if what.is_empty() { e.to_string() } else { format!("{what}: {e}") };
            self.note_resyncs();
            self.update(|s| s.fw = FwState::Failed(text));
            e
        };
        let t0 = Instant::now();
        let (slot, chunk) = fw::begin(c, image).map_err(|e| fail(e, "FW_BEGIN"))?;
        let this = self.clone();
        let mut progress = move |written: u32, total: u32| this.update(|s| s.fw = FwState::Staging { written, total });
        if let Err(e) = fw::write_all(c, image.size, src, chunk, 2, &mut progress) {
            let _ = c.call_empty(ids::FW_ABORT, CallOpts::default());
            return Err(fail(e, "FW_WRITE"));
        }
        let transfer_ms = u32::try_from(t0.elapsed().as_millis()).unwrap_or(u32::MAX);
        self.inner.fw_run.lock().unwrap().timings.transfer_ms = transfer_ms;
        self.update(|s| s.fw = FwState::Verifying { total: image.size });
        let report = match fw::finish(c) {
            Ok(r) => r,
            Err(e) => {
                // A refused image is discarded by the NCP; one that did
                // not answer in time may still be verifying.
                let _ = c.call_empty(ids::FW_ABORT, CallOpts::default());
                return Err(fail(e, "FW_FINISH"));
            }
        };
        {
            let mut run = self.inner.fw_run.lock().unwrap();
            run.timings.verify_ms = report.verify_ms;
            run.timings.verify_silence_ms = report.silence_ms;
        }
        warn!(
            "hub: NCP image of {} B sent in {} ms, verified in {} ms (link silent {} ms at most)",
            image.size, transfer_ms, report.verify_ms, report.silence_ms
        );
        // The trial image must not run the network below this.
        let fc = c
            .call_empty(ids::SEC_GET_FRAME_COUNTERS, CallOpts::timeout(Duration::from_secs(5)))
            .ok()
            .and_then(|r| r.body::<SecGetFrameCountersRsp>().ok());
        self.inner.fw_run.lock().unwrap().nwk_fc_before = fc.map(|f| f.nwk_current);
        self.commit(Change::FwPending(FwPending { version: image.version, sha256: image.sha256, slot, activated: true }));
        // An NCP before 0.1.10 checks the image again before it answers.
        match fw::activate(c, 200) {
            Ok(r) => {
                let mut run = self.inner.fw_run.lock().unwrap();
                run.timings.activate_ms = r.verify_ms;
                run.timings.activate_silence_ms = r.silence_ms;
            }
            Err(e @ Error::Status(_)) => {
                self.commit(Change::FwClear);
                return Err(fail(e, "FW_ACTIVATE"));
            }
            // No answer: it may have activated and rebooted; its next
            // session tells (the record stays).
            Err(e) => warn!("hub: FW_ACTIVATE: {e}; the NCP's next session tells whether it took it"),
        }
        self.inner.fw_run.lock().unwrap().activated_at = Some(Instant::now());
        self.update(|s| s.fw = FwState::Activated { version: image.version });
        warn!("hub: NCP image 0x{:08X} staged in slot {slot}, trial boot", image.version);
        Ok(slot)
    }

    /// Counts the link resynchronisations and NCP restarts since the
    /// update started into its timings.
    fn note_resyncs(&self) {
        let counters = self.inner.client.counters();
        let mut run = self.inner.fw_run.lock().unwrap();
        run.timings.link_resyncs = link_losses(&counters).saturating_sub(run.resyncs_at_start);
    }

    /// What the last [`Self::fw_update`] measured.
    pub fn fw_timings(&self) -> hub_coord::FwTimings {
        self.note_resyncs();
        self.inner.fw_run.lock().unwrap().timings
    }

    /// `FW_ABORT`: drops a transfer, or an activation the NCP has not
    /// rebooted into yet (it selects its running image again). A trial
    /// image already running is not affected.
    pub fn fw_abort(&self) -> Result<(), Error> {
        let r = self.inner.client.call_empty(ids::FW_ABORT, CallOpts::timeout(Duration::from_secs(10))).map(|_| ());
        let activated = matches!(self.inner.status.lock().unwrap().fw, FwState::Activated { .. });
        if r.is_ok() && activated {
            self.commit(Change::FwClear);
            self.update(|s| s.fw = FwState::Failed("aborted: the NCP keeps its running image".into()));
        }
        r
    }

    /// `FW_CONFIRM` (manual; the resume confirms the hub's own updates).
    pub fn fw_confirm(&self) -> Result<(), Error> {
        self.inner.client.call_empty(ids::FW_CONFIRM, CallOpts::default())?;
        self.commit(Change::FwClear);
        Ok(())
    }

    /// Reset the NCP: `SYS_RESET` (soft) or the EN line (hard).
    pub fn reset_ncp(&self, hard: bool) -> Result<(), Error> {
        if hard {
            let mut control = self.inner.control.lock().unwrap();
            let control = control.as_mut().ok_or(Error::Status(Status::UnsupportedCommand))?;
            return control.reset().map_err(|e| Error::Other(e.to_string()));
        }
        self.inner.client.call(&SysReset { mode: 0, confirm: 0 }, CallOpts::default()).map(|_| ())
    }

    /// Tells the NCP that it is about to be reset, for whoever then takes
    /// its lines (an update through the ROM loader): `SYS_RESET`, then the
    /// time the NCP needs to write what it holds back, as the counters of
    /// Green Power switches. `false`: it did not take the request within
    /// `wait` (no session, an NCP that hangs); the reset then comes without
    /// warning.
    pub fn announce_reset(&self, wait: Duration) -> bool {
        let c = &self.inner.client;
        if c.state() != SessionState::Ready {
            return false;
        }
        let taken = c.call(&SysReset { mode: 0, confirm: 0 }, CallOpts::timeout(wait)).is_ok();
        if taken {
            thread::sleep(RESET_WRITES);
        }
        taken
    }

    /// Boot recovery, called once: when nothing answered on the link within
    /// `wait` of the start (no link session at all; an NCP left in its ROM
    /// loader by an interrupted flash never answers), reset the NCP once
    /// through its EN line ([`NcpControl::reset`]: a normal boot) and let
    /// the driver keep trying. An NCP that answered (even with another
    /// protocol version), a stopped driver, an activated NCP image waiting
    /// for its first session, or no EN line: nothing. `true` when it reset
    /// the NCP.
    pub fn reset_if_silent(&self, wait: Duration) -> bool {
        let c = &self.inner.client;
        while c.state() == SessionState::Down && self.inner.started.elapsed() < wait {
            thread::sleep(Duration::from_millis(100));
        }
        let activating = !matches!(self.inner.status.lock().unwrap().fw, FwState::Idle);
        if !self.never_answered() || activating {
            return false;
        }
        let mut control = self.inner.control.lock().unwrap();
        let Some(control) = control.as_mut() else { return false };
        warn!("hub: no answer from the NCP within {} s of the start (left in its ROM loader?): resetting it", wait.as_secs());
        let ok = control.reset().is_ok();
        self.silent_reset(ok);
        ok
    }

    /// One of [`HubConfig::silent_resets`] was made (`made`).
    fn silent_reset(&self, made: bool) {
        if made && let Some(left) = self.inner.silent_resets.lock().unwrap().as_mut() {
            *left = left.saturating_sub(1);
        }
    }

    /// No link session since the start, and none now.
    fn never_answered(&self) -> bool {
        self.inner.client.generation() == 0 && self.inner.client.down_for().is_some()
    }

    /// The outage under way: its number (the sessions before it: another
    /// one after every session, however short) and how long it has been.
    /// `None`: the NCP answers, or begins to.
    pub fn outage(&self) -> Option<(u32, Duration)> {
        let g = self.inner.client.generation();
        let since = self.inner.client.down_for()?;
        (g == self.inner.client.generation()).then_some((g, since))
    }

    /// What uses the NCP now, or waits for it: a network operation, an
    /// image being sent, an activated image or a trial that has not come
    /// back yet. After [`PENDING_MAX`] without an answer it will not.
    pub fn operation(&self) -> Option<&'static str> {
        self.in_progress(self.outage().is_some_and(|(_, since)| since >= PENDING_MAX))
    }

    /// Manual recovery path (spec 11.5): stop ZRHP and reset the NCP into
    /// its ROM serial loader. The byte stream then belongs to the
    /// operator's flasher (the phase-0 bridge on the Thread BR board); the
    /// hub keeps no NCP image and never does this on its own.
    pub fn enter_rom_loader(&self) -> Result<(), Error> {
        let mut control = self.inner.control.lock().unwrap();
        let control = control.as_mut().ok_or(Error::Status(Status::UnsupportedCommand))?;
        self.inner.client.shutdown();
        control.enter_rom_loader().map_err(|e| Error::Other(e.to_string()))
    }
}

/// The hub's own records share the journal and its lock with the
/// lifecycle; every call refreshes the status counters as
/// [`Hub::with_store`] does.
impl hub_store::KvStore for Hub {
    /// Network-scoped records behind the registry's gate ([`Hub::registry`]).
    fn with_kv(&self, f: &mut dyn FnMut(&mut dyn hub_store::Kv)) {
        self.with_store(|s| {
            let gate = owner::gate(self.registry());
            match gate {
                hub_store::Gate::Open => f(s),
                gate => f(&mut hub_store::Guarded::new(s, gate)),
            }
        });
    }
    fn stats(&self) -> JournalStats {
        self.inner.status.lock().unwrap().journal
    }
}


/// The `NWK_ADD_ENDPOINT` payload of a host endpoint.
pub(crate) fn endpoint_request(ep: &EndpointRecord) -> Result<Vec<u8>, Error> {
    driver::encode_body(&NwkAddEndpoint {
        ep: ep.ep,
        profile: ep.profile,
        device_id: ep.device_id,
        version: ep.version,
        in_clusters: List::new(&ep.in_clusters),
        out_clusters: List::new(&ep.out_clusters),
    })
}

/// The options of an endpoint's registration.
pub(crate) fn endpoint_opts() -> CallOpts {
    CallOpts::timeout(Duration::from_secs(5))
}

/// A [`Hub::purge_device`] request's outcome: a status is logged, not an
/// error (the NCP may not implement it, or not know the device); a link
/// failure is.
pub(crate) fn purge_tolerated(msg_id: u16, ieee: &[u8; 8], r: Result<(), Error>) -> Result<(), Error> {
    match r {
        Ok(()) => Ok(()),
        Err(Error::Status(s)) => {
            if !matches!(s, Status::UnsupportedCommand | Status::NotFound) {
                let what = if msg_id == TblInvalidate::ID { "TBL_INVALIDATE" } else { "NWK_REMOVE_DEVICE" };
                warn!("hub: {what} of {ieee:02X?}: {s:?}");
            }
            Ok(())
        }
        Err(e) => Err(e),
    }
}
