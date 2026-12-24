//! The hub application: one thread owns the device engine, the API sessions
//! and the registry; inputs arrive over a channel. It never waits for the
//! NCP: requests go to the coordinator backend, whose events come back
//! through a bounded queue and a doorbell input.
//!
//! ```text
//!  coordinator events ─┐ (EventQueue, Input::Coord)
//!  API connections ────┼─> app thread: engine (hub-devices) ─> CoordTransport ─> Coordinator (hub-lifecycle's pump, ezsp-worker)
//!  1 s tick ───────────┘        │  ApiServer (sessions, subscriptions)
//!                               └─ Registry ─> Records (host store in hubdata)
//! ```
//!
//! The backend comes as a [`Backend`] ([`App::start_backend`]);
//! [`App::start`] and [`App::start_with`] (feature `zrhp`) start the app on
//! a running ZRHP host core.
//!
//! This module holds the app's handle, its settings, the app thread and
//! the runner's input loop; the runner's work is split by concern:
//! session routing (`route`), the coordinator backend (`coord`), the
//! tick and its housekeeping (`tick`), joining and removed devices
//! (`joins`), the automations' world (`world`) and the catalog setup
//! (`setup`).

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hub_coord::{
    BackendConfig, BackendKind, CoordEvent, JoinKind, EVENT_SLOTS, EndpointConfig, EventQueue, NcpInfo, NetChange, NetState, NetworkAdmin,
    RadioControl, Reply, Request, RequestId, SessionEvent, SessionState as CoordSession, Terminal,
};
use hub_devices::api::{ApiExtension, ApiServer, Frame, Head, SessionId};
use hub_devices::bankcat::StoreCatalog;
use hub_devices::device::Millis;
use hub_devices::hub::{Hub as Engine, HubConfig};
use hub_devices::resolve::{Catalog, MemoryCatalog};
use hub_devices::transport::Outcome;
use hub_devices::zdef_adapter::ZdefSchemaDecoder;
use hub_store::{EndpointRecord, KvStore, kv};
use hub_vecmap::{VecMap, VecSet};
use log::{info, warn};

use crate::admin::{self, Admin, JobOut};
use crate::backend::{Backend, Records};
use crate::automations::{self, Automations, Clock, World};
use crate::catalog::data::SharedFlash;
use crate::catalog::service::{CONFIG_KEY, CatalogService, load_config, load_state};
use crate::catalog::store::CatalogStore;
use crate::catalog::web::SharedWeb;
use crate::inbound::{Inbound, InboundLimits, InboundStats, Reservation};
use crate::link::LinkButton;
use crate::platform::Platform;
use crate::registry::Registry;
use crate::removed::Removed;
use crate::transport::{ApsCounters, CoordTransport};

#[path = "mfrcode_app.rs"]
mod mfrcode_app;
#[path = "ownership.rs"]
mod ownership;

mod coord;
mod joins;
mod leave;
mod route;
mod setup;
mod tick;
mod world;
#[cfg(feature = "mem-bench")]
mod bench;

#[cfg(feature = "mem-bench")]
pub use bench::{Breakdown, Growth, Live, Part};
pub use joins::CONFIRM_UNSAVED;
pub use setup::CatalogSetup;
#[cfg(any(test, feature = "examples"))]
pub use setup::builtin_catalog;
use joins::join_refused;
use route::Outbox;
use setup::{examples, open_catalog, stand_in};
use world::{AUTOMATIONS_SESSION, RequestResults, reply};

/// Where the API frames of one connection go. `false` = the connection is
/// gone (the session is dropped).
pub trait SessionSink: Send {
    /// Send one text frame.
    fn send(&mut self, text: &str) -> bool;

    /// Send one frame the caller no longer needs (large results): a sink
    /// that queues frames takes the buffer instead of copying it.
    fn send_owned(&mut self, text: String) -> bool {
        self.send(&text)
    }

    /// Whether the connection still exists. Checked every second, so a
    /// connection that went away silently (no close notification, no frame
    /// to fail on) does not keep its session.
    fn alive(&self) -> bool {
        true
    }

    /// Probe the connection (a WebSocket ping), every
    /// [`KEEPALIVE_S`] seconds; `false` ends the session. A peer that
    /// half-closed its socket is only found by sending to it.
    fn keepalive(&mut self) -> bool {
        true
    }

    /// Sinks that send one message as several WebSocket fragments: a
    /// subscription snapshot then goes piece by piece, each made once the
    /// sink's backlog allows it. `None`: whole messages only.
    fn pieces(&self) -> Option<Pieces> {
        None
    }

    /// Bytes queued and not sent yet (sinks with [`pieces`](Self::pieces));
    /// asked again and again while there are any.
    fn backlog(&self) -> usize {
        0
    }

    /// One piece of a message: `first` opens it, `last` ends it.
    fn send_piece(&mut self, text: String, first: bool, last: bool) -> bool {
        let _ = (text, first, last);
        false
    }

    /// The app dropped the session (its client fell behind): close the
    /// connection too, so the client notices and connects again.
    fn close(&mut self) {}

    /// Whether this connection may ask for the API token with the hub's
    /// link button (`hub/link/start`): the ESP hubs' WebSocket says so from
    /// its handshake (`hub_core::link::may_link`: a client on the hub's
    /// subnet, a browser there only from the hub's own page).
    fn may_link(&self) -> bool {
        true
    }
}

/// How a sink takes a message in pieces ([`SessionSink::pieces`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pieces {
    /// Size of one piece.
    pub size: usize,
    /// The next piece is made while the sink's backlog is at most this.
    pub backlog: usize,
    /// The sink's byte budget: frames held until the snapshot is complete
    /// (they cannot go between its pieces) stay below it, else the session
    /// is dropped and its client subscribes again; a held frame goes once
    /// it fits next to the sink's backlog.
    pub held: usize,
}

/// Requests served by a service outside the engine (the MQTT bridge's
/// `mqtt/*` settings), on the app thread. Must not block.
pub trait RequestHook: Send {
    /// Request types this hook serves start with this (e.g. `mqtt/`).
    fn prefix(&self) -> &'static str;
    /// A `hub/info` `maintenance` feature this hook adds.
    fn feature(&self) -> Option<&'static str> {
        None
    }
    /// Handles request `ty`; `req` is the whole frame.
    fn request(&mut self, ty: &str, req: &serde_json::Value) -> Result<serde_json::Value, hub_devices::hub::ApiError>;
    /// An event for the `network` topic (an object with its `topic`),
    /// asked once a second: e.g. the MQTT bridge's status when it changed.
    fn event(&mut self) -> Option<serde_json::Value> {
        None
    }
}

/// The result frame of request `id`. Its text is taken with fallible
/// allocation ([`ServerMessage::try_to_text`]): when the heap has no block
/// for it (a no-PSRAM hub's low or fragmented heap) the request is answered
/// `no_space` instead of aborting the firmware.
///
/// [`ServerMessage::try_to_text`]: hub_devices::api::ServerMessage::try_to_text
pub(crate) fn result(id: u64, r: Result<serde_json::Value, hub_devices::hub::ApiError>) -> String {
    let m = match r {
        Ok(v) => hub_devices::api::ServerMessage::ok(id, v),
        Err(e) => hub_devices::api::ServerMessage::err(id, e),
    };
    m.try_to_text().unwrap_or_else(|| {
        drop(m);
        hub_devices::api::ServerMessage::err(id, crate::jw::oom()).to_text()
    })
}

/// Events of devices loaded together that are made at once: the clients
/// take them before the next ones are ([`Runner::behind`]). A record or an
/// entity is about a kilobyte for each client; with 16 the two clients of a
/// hub without PSRAM had their whole budgets queued (50 KB with the
/// network's buffers).
const LOAD_BATCH: usize = 4;

/// A load is told for this long at a time; then the next input is served.
const LOAD_SLICE: Duration = Duration::from_millis(20);
/// The longest a device waits for memory to be resolved again.
const RESOLVE_WAIT: Duration = Duration::from_secs(60);

/// Period of [`SessionSink::keepalive`].
pub const KEEPALIVE_S: u64 = 30;

/// The request for the API token by the hub's link button (before `auth`).
pub const LINK_START: &str = "hub/link/start";

/// Unreadable registry records `hub/system` lists (`registry_unreadable_keys`).
pub const UNREADABLE_LISTED: usize = 16;

impl SessionSink for Sender<String> {
    fn send(&mut self, text: &str) -> bool {
        Sender::send(self, text.to_string()).is_ok()
    }
}

/// Application settings.
#[derive(Debug, Clone)]
pub struct AppConfig {
    /// Hub name in `auth_required`/`auth_ok`.
    pub hub_name: String,
    /// API token.
    pub api_token: String,
    /// Local time offset for Tuya time sync, s.
    pub tz_offset_s: i64,
    /// The hub's endpoint, registered with the NCP once and replayed on
    /// every resume.
    pub endpoint: EndpointRecord,
    /// Load the built-in example catalog.
    pub builtin_catalog: bool,
    /// Stack of the app thread (the engine's handlers are deep: an
    /// unoptimised build needs 64–96 KiB).
    pub stack_size: usize,
    /// Import devices the NCP knows but the registry does not (joined
    /// before the hub adopted the network) in every new NCP session, and
    /// interview them.
    pub import_ncp_devices: bool,
    /// Hub settings, system facts and the log tail (`hub/*` maintenance
    /// requests); `None` answers them `unsupported`.
    pub platform: Option<Arc<dyn Platform>>,
    /// Stack of the maintenance job thread (network map, backup, …),
    /// started per job.
    pub admin_stack: usize,
    /// One long-lived job thread started with the app
    /// (`Resources::job_worker`); without it every job gets a thread of
    /// its own while it runs (the lite edition: its stack stays free
    /// between jobs).
    pub job_worker: bool,
    /// The OTA image store's region (the inactive app slot on the hub; none:
    /// streamed images only).
    #[cfg(feature = "ota-store")]
    pub ota_flash: crate::ota_store::OtaFlash,
    /// Why the firmware starts the app without a [`CatalogSetup`] (its data
    /// region not in use, the mapping failed): logged, and told by
    /// `catalog/status` (`unavailable`) and `hub/system`
    /// (`app.catalog_unavailable`). `None` with a setup, or on a host that
    /// has no catalog store at all.
    pub catalog_unavailable: Option<String>,
    /// OTA images streamed at once (`Resources::ota_streams` on the hub).
    #[cfg(feature = "ota")]
    pub ota_streams: usize,
    /// The largest network map kept for every client, not only the one
    /// that asked for it (`Resources::kept_map_bytes` on the hub).
    pub kept_map_bytes: usize,
    /// Devices whose path the passive network map keeps
    /// (`Resources::passive_paths` on the hub).
    pub passive_paths: usize,
    /// The largest `network/paths` reply and `network/health` page
    /// (`Resources::paths_reply_bytes`, `health_reply_bytes` on the hub).
    pub paths_reply_bytes: usize,
    /// Devices whose link health the hub keeps and the hours of it
    /// (`Resources::health_devices`, `health_hours` on the hub).
    pub health_devices: usize,
    pub health_hours: usize,
    /// How often the link health is judged again (its `health` events), s.
    pub health_eval_s: u64,
    /// Devices the engine holds at most (`Resources::max_devices`).
    pub max_devices: Option<usize>,
    /// Frames each device keeps for its diagnostics
    /// (`Resources::diag_frames`).
    pub diag_frames: usize,
    /// Bytes all devices' kept frames take together at most
    /// (`Resources::diag_frames_bytes`).
    pub diag_frames_bytes: Option<usize>,
    /// Devices whose interview knowledge stays in RAM; the others' is read
    /// from their stored record when needed (`Resources::cold_cache`;
    /// `None`: every device's; feature `cold-data`).
    #[cfg(feature = "cold-data")]
    pub cold_cache: Option<usize>,
    /// Joining opens only with this much internal heap free
    /// ([`Platform::heap`](crate::Platform::heap); `Resources::join_min_free`):
    /// a new device's records and models come out of it.
    pub join_min_free: Option<usize>,
    /// Internal heap free for clients to be told more of a load, for a
    /// message behind others, for a snapshot (one client's at a time) and for
    /// a device that shows new attributes to be resolved again
    /// (`Resources::load_min_free`); `None`: always, and at once.
    pub load_min_free: Option<usize>,
    /// Request bytes waiting for the app thread, per session and in all
    /// (`Resources::ws_in_client_bytes`, `ws_in_total_bytes`;
    /// [`App::reserve`]).
    pub inbound: InboundLimits,
    /// The hub's link button (`hub/link/start` before `auth`, API 1.12):
    /// the firmware presses it ([`LinkButton::press`]); `None`: the
    /// request answers `unsupported`.
    pub link: Option<Arc<LinkButton>>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            hub_name: "zigbee-rs-hub".into(),
            api_token: String::new(),
            tz_offset_s: 0,
            endpoint: hub_endpoint(cfg!(feature = "ota")),
            builtin_catalog: true,
            stack_size: 96 * 1024,
            import_ncp_devices: true,
            platform: None,
            admin_stack: 16 * 1024,
            job_worker: true,
            #[cfg(feature = "ota-store")]
            ota_flash: Default::default(),
            catalog_unavailable: None,
            #[cfg(feature = "ota")]
            ota_streams: hub_ota::stream::MAX_STREAMS,
            // As with PSRAM.
            kept_map_bytes: hub_core::resources::Resources::for_psram(1).kept_map_bytes,
            passive_paths: hub_core::resources::Resources::for_psram(1).passive_paths,
            paths_reply_bytes: hub_core::resources::Resources::for_psram(1).paths_reply_bytes(),
            health_devices: hub_core::resources::Resources::for_psram(1).health_devices,
            health_hours: hub_core::resources::Resources::for_psram(1).health_hours,
            health_eval_s: 60,
            max_devices: None,
            diag_frames: hub_devices::device::DIAG_FRAMES,
            diag_frames_bytes: None,
            #[cfg(feature = "cold-data")]
            cold_cache: None,
            join_min_free: None,
            load_min_free: None,
            // The Linux daemon's (an ESP image sets its profile's).
            inbound: InboundLimits::of(&hub_core::resources::Resources::HOST),
            link: None,
        }
    }
}

/// The hub endpoint (1, HA profile). Server clusters: Basic, Identify, Time
/// and, with the OTA server (`ota`: every released image, the 4 MB S3
/// images after 0.5.0), OTA Upgrade (0x0019), so devices find no OTA
/// server in a build without it. A stored endpoint that differs (an image
/// with the other feature set ran before) is registered again at start
/// (`NWK_ADD_ENDPOINT` replaces it on the NCP) and stored.
pub fn hub_endpoint(ota: bool) -> EndpointRecord {
    let mut in_clusters = vec![0x0000, 0x0003, 0x000A];
    if ota {
        in_clusters.push(0x0019);
    }
    EndpointRecord {
        ep: 1,
        profile: 0x0104,
        device_id: 0x0005,
        version: 0,
        in_clusters,
        // Clients the hub drives: On/Off, Level, Scenes, Groups, Color, IAS
        // Zone (CIE), measurement reads, Poll Control.
        out_clusters: vec![0x0000, 0x0003, 0x0004, 0x0005, 0x0006, 0x0008, 0x0300, 0x0500, 0x0402, 0x0405, 0x0020],
    }
}

/// Application status.
#[derive(Debug, Clone, Default)]
pub struct AppStatus {
    /// Devices in the engine.
    pub devices: usize,
    /// API sessions.
    pub sessions: usize,
    /// Devices restored from the store at start.
    pub restored: usize,
    /// Registry writes and failures.
    pub registry_writes: u64,
    /// Kept last values: `(restored, writes, bytes, errors)`.
    pub last_values: (usize, u64, u64, u64),
    /// Registry write failures.
    pub registry_errors: u64,
    /// Registry records whose last write or delete failed, to be tried
    /// again (`Registry::pending`).
    pub registry_pending: usize,
    /// Stored registry records kept because they could not be read or
    /// decoded: how many, the first [`UNREADABLE_LISTED`] (key, why).
    pub registry_unreadable: (usize, Vec<(String, String)>),
    /// The engine's knowledge cache, with [`AppConfig::cold_cache`].
    #[cfg(feature = "cold-data")]
    pub knowledge: Option<hub_devices::know::ColdStats>,
    /// APS outcome counters.
    pub aps: ApsCounters,
    /// The hub endpoint is registered with the NCP.
    pub endpoint_registered: bool,
    /// Devices imported from the NCP's tables (see
    /// [`AppConfig::import_ncp_devices`]).
    pub imported: usize,
    /// Devices the operator removed that the NCP's tables still listed:
    /// not imported (counted at every import).
    pub removed_skipped: usize,
    /// The backend's session is ready (requests flow); for a status LED.
    pub session_up: bool,
    /// The NCP's network is up.
    pub network_up: bool,
    /// The coordinator's IEEE address (`hub/info` `coordinator_ieee`),
    /// once the backend's session reported it.
    pub coordinator_ieee: Option<u64>,
    /// Permit-join seconds left.
    pub permit_join_s: u32,
    /// Maintenance jobs running on their threads (`network/jobs`); they
    /// write the hub's records too.
    pub jobs: usize,
    /// Why the catalog store expected by the firmware is not there (its
    /// [`AppConfig::catalog_unavailable`], or the store's open failed);
    /// `None` while it runs, or on a host without one.
    pub catalog_unavailable: Option<String>,
    /// The most events the engine ever queued at once.
    #[cfg(test)]
    pub(crate) events_peak: usize,
    /// A load is not told to its end.
    #[cfg(test)]
    pub(crate) telling: bool,
}

/// The app thread's mailbox. Only [`Input::Text`] comes from a client's
/// data, within its [`Reservation`]; the others are control, bounded by
/// what they are (a connection's start and end, one doorbell for the
/// coordinator's bounded [`EventQueue`], a job's results).
enum Input {
    /// Coordinator events are queued ([`EventQueue`]).
    Coord,
    Connect(SessionId, Box<dyn SessionSink>),
    ConnectTrusted(SessionId, Box<dyn SessionSink>),
    Hook(Box<dyn RequestHook>),
    /// A request frame; its room is given back once it is handled.
    Text(Reservation, String),
    Disconnect(SessionId),
    Admin(JobOut),
    /// The retained-heap benchmark's breakdown (it takes the app apart).
    #[cfg(feature = "mem-bench")]
    Bench(bench::Op, Sender<Option<Breakdown>>),
    Shutdown,
}

/// Handle to the running application. Cheap to clone.
#[derive(Clone)]
pub struct App {
    tx: Sender<Input>,
    status: Arc<Mutex<AppStatus>>,
    stopped: Arc<AtomicBool>,
    // 32-bit: the S3 has no 64-bit atomics.
    next_session: Arc<AtomicU32>,
    web: SharedWeb,
    radio: Option<Arc<dyn RadioControl>>,
    developer: Arc<AtomicBool>,
    inbound: Arc<Inbound>,
    /// The backend's administration (its NCP firmware update for the
    /// platform's job threads: [`crate::ncpfw`]).
    net: Arc<dyn NetworkAdmin>,
}

fn endpoint_config(e: &EndpointRecord) -> EndpointConfig {
    EndpointConfig {
        ep: e.ep,
        profile: e.profile,
        device_id: e.device_id,
        version: e.version,
        in_clusters: e.in_clusters.clone(),
        out_clusters: e.out_clusters.clone(),
    }
}

/// What the app thread builds its [`Runner`] from.
struct AppThread {
    records: Arc<dyn Records>,
    coord: Box<dyn hub_coord::Coordinator>,
    net: Arc<dyn NetworkAdmin>,
    events: Arc<EventQueue>,
    cfg: AppConfig,
    status: Arc<Mutex<AppStatus>>,
    jobs: Sender<Input>,
    catalog: Option<CatalogSetup>,
    web: SharedWeb,
    developer: Arc<AtomicBool>,
    inbound: Arc<Inbound>,
    kind: hub_coord::BackendKind,
    #[cfg(feature = "remote-radio")]
    remote: Option<hub_link::TcpLink>,
}

/// The app thread's body (out of line: `tools/stack-check.py` takes it as
/// the `hub-app` thread's root). [`Runner::new`] is out of line too: what
/// it builds and moves into the runner (the engine, the catalog service,
/// the API server: 9 KB of frame on the ESP32) is off the stack before
/// the records are restored and the runner runs, instead of under every
/// request it handles (inlined here, they made a frame of 11.4 KB in
/// 0.6.0, 40 % of the lite edition's 28 KiB app stack). The runner itself
/// (3.4 KB on the ESP32) is on the heap, not in this frame under all of
/// them.
#[inline(never)]
fn app_thread(parts: AppThread, rx: Receiver<Input>, stop: Arc<AtomicBool>) {
    let AppThread { records, coord, net, events, cfg, status, jobs, catalog, web, developer, inbound, kind, .. } = parts;
    #[cfg(feature = "remote-radio")]
    let remote = parts.remote;
    {
        let mut r = Runner::new(records, coord, net, events, cfg, status, jobs, catalog, web, developer);
        r.restore();
        r.inbound = inbound;
        r.admin.backend = Some(kind);
        #[cfg(feature = "host-gp")]
        if kind != hub_coord::BackendKind::Zrhp {
            let group = r.engine.cfg.gp_group;
            r.engine.transport.gp = Some(crate::gphost::GpHost::new(group));
        } else {
            r.engine.transport.gp_mirror = Some(Box::default());
        }
        #[cfg(feature = "remote-radio")]
        r.set_remote(kind, remote);
        r.run(rx);
        // The coordinator (its pump) stops with the engine.
    }
    stop.store(true, Ordering::SeqCst);
}

fn wall_ms() -> Millis {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as Millis)
}

impl App {
    /// Start the application on a running ZRHP host core.
    #[cfg(feature = "zrhp")]
    pub fn start(ncp: hub_ncp::Hub, cfg: AppConfig) -> App {
        Self::start_with(ncp, cfg, None)
    }

    /// [`App::start`] with the catalog store in `hubdata`:
    /// [`App::start_backend`] with [`Backend::zrhp`].
    #[cfg(feature = "zrhp")]
    pub fn start_with(ncp: hub_ncp::Hub, cfg: AppConfig, catalog: Option<CatalogSetup>) -> App {
        Self::start_backend(Backend::zrhp(ncp), cfg, catalog)
    }

    /// Start the application on a coordinator backend (its coordinator is
    /// started here, on the app's event queue, with the hub endpoint of
    /// `cfg`), with the catalog store in `hubdata` when `catalog` is given.
    pub fn start_backend(backend: Backend, cfg: AppConfig, catalog: Option<CatalogSetup>) -> App {
        let (tx, rx) = mpsc::channel();
        let status = Arc::new(Mutex::new(AppStatus::default()));
        let stopped = Arc::new(AtomicBool::new(false));
        let bell = tx.clone();
        let events = Arc::new(EventQueue::new(
            EVENT_SLOTS,
            Box::new(move || {
                let _ = bell.send(Input::Coord);
            }),
        ));
        #[cfg_attr(not(feature = "host-gp"), allow(unused_mut))]
        let mut endpoints = BackendConfig { endpoints: vec![endpoint_config(&cfg.endpoint)] };
        // These NCPs have no Green Power sink: the hub runs it. EmberZNet
        // hands over the GPDFs its radio hears, Z-Stack does not.
        #[cfg(feature = "host-gp")]
        if backend.kind != hub_coord::BackendKind::Zrhp {
            endpoints.endpoints.push(hub_gp::endpoint(backend.kind == hub_coord::BackendKind::Ezsp));
        }
        let (coord, net) = (backend.coordinator)(endpoints, events.clone());
        let admin = net.clone();
        let records = backend.kv;
        let kind = backend.kind;
        #[cfg(feature = "remote-radio")]
        let remote = backend.remote;
        let st = status.clone();
        let stop = stopped.clone();
        let jobs = tx.clone();
        let web = SharedWeb::default();
        let web2 = web.clone();
        let developer = Arc::new(AtomicBool::new(false));
        let dev2 = developer.clone();
        let inbound = Inbound::new(cfg.inbound);
        let inbound2 = inbound.clone();
        hub_coord::thread::spawn("hub-app", cfg.stack_size, move || {
            let parts = AppThread {
                records,
                coord,
                net,
                events,
                cfg,
                status: st,
                jobs,
                catalog,
                web: web2,
                developer: dev2,
                inbound: inbound2,
                kind,
                #[cfg(feature = "remote-radio")]
                remote,
            };
            app_thread(parts, rx, stop)
        })
        .expect("hub-app thread");
        App { tx, status, stopped, next_session: Arc::new(AtomicU32::new(1)), web, radio: backend.radio, developer, inbound, net: admin }
    }

    /// The backend's network administration, for a platform's job threads
    /// (its NCP firmware update, [`NetworkAdmin::firmware`]). The app's own
    /// maintenance requests go through the app thread's jobs instead.
    pub fn network_admin(&self) -> Arc<dyn NetworkAdmin> {
        self.net.clone()
    }

    /// The backend's Wi-Fi coexistence control (the firmware's Wi-Fi
    /// callbacks); `None` when the NCP has none.
    pub fn radio(&self) -> Option<&Arc<dyn RadioControl>> {
        self.radio.as_ref()
    }

    /// A new API connection; the `auth_required` frame goes to `sink`.
    ///
    /// Never waits for the app thread: the caller may be the transport's
    /// own thread (esp_http_server's WebSocket handler), which the app
    /// thread itself waits for when it sends through a blocking sink.
    pub fn connect(&self, sink: Box<dyn SessionSink>) -> Option<SessionId> {
        let sid = SessionId::from(self.next_session.fetch_add(1, Ordering::SeqCst));
        self.tx.send(Input::Connect(sid, sink)).ok()?;
        Some(sid)
    }

    /// An in-process API session that is authenticated already (with the
    /// current token, so a rotation does not lock it out): `auth_required`
    /// and `auth_ok` go to `sink`. For services inside the hub (the MQTT
    /// bridge); never exposed to the network.
    pub fn connect_trusted(&self, sink: Box<dyn SessionSink>) -> Option<SessionId> {
        let sid = SessionId::from(self.next_session.fetch_add(1, Ordering::SeqCst));
        self.tx.send(Input::ConnectTrusted(sid, sink)).ok()?;
        Some(sid)
    }

    /// Serve the requests of `hook` (types starting with its prefix).
    pub fn add_hook(&self, hook: Box<dyn RequestHook>) {
        let _ = self.tx.send(Input::Hook(hook));
    }

    /// Room for a request frame of `len` bytes from session `s`, reserved
    /// before the transport reads (and allocates) it; `None` when the
    /// session or all sessions have as much waiting for the app thread as
    /// they may ([`AppConfig::inbound`]): the transport closes the client
    /// or reads the frame later. Never waits.
    pub fn reserve(&self, s: SessionId, len: usize) -> Option<Reservation> {
        self.inbound.reserve(s, len)
    }

    /// A text frame from a connection, within the room reserved for it
    /// ([`App::reserve`]); `false` when the app has stopped.
    pub fn text_reserved(&self, room: Reservation, text: String) -> bool {
        self.tx.send(Input::Text(room, text)).is_ok()
    }

    /// A text frame from a connection; `false` when it does not fit
    /// ([`App::reserve`]) or the app has stopped. Never waits.
    pub fn text(&self, s: SessionId, text: String) -> bool {
        self.reserve(s, text.len()).is_some_and(|room| self.text_reserved(room, text))
    }

    /// Request bytes waiting for the app thread, the most there were and
    /// the frames refused.
    pub fn inbound(&self) -> InboundStats {
        self.inbound.stats()
    }

    /// A closed connection.
    pub fn disconnect(&self, s: SessionId) {
        let _ = self.tx.send(Input::Disconnect(s));
    }

    /// The web tools (`/zdefc/<file>`, served by the HTTP server).
    pub fn web(&self) -> &SharedWeb {
        &self.web
    }

    /// The hub's developer mode (`hub/developer/set`, kept in the host
    /// store; always off without the advanced console): whether the HTTP
    /// server serves the web UI's developer tools (`hub_web::Gate`).
    pub fn developer_mode(&self) -> bool {
        self.developer.load(Ordering::Relaxed)
    }

    /// Status snapshot.
    pub fn status(&self) -> AppStatus {
        self.status.lock().unwrap().clone()
    }

    /// [`AppStatus::coordinator_ieee`] without the snapshot (the ESP hubs'
    /// mDNS responder asks every turn).
    pub fn coordinator_ieee(&self) -> Option<u64> {
        self.status.lock().unwrap().coordinator_ieee
    }

    /// Wait until `pred` holds.
    pub fn wait(&self, timeout: Duration, pred: impl Fn(&AppStatus) -> bool) -> bool {
        let until = Instant::now() + timeout;
        while Instant::now() < until {
            if pred(&self.status()) {
                return true;
            }
            thread::sleep(Duration::from_millis(10));
        }
        false
    }

    /// The retained-heap benchmark (tests): what the app holds, kind by
    /// kind, counted with `live` (the caller's allocator). The app is
    /// taken apart doing so: only [`Self::shutdown`] is of use afterwards.
    #[cfg(feature = "mem-bench")]
    pub fn retained_breakdown(&self, live: Live, timeout: Duration) -> Option<Breakdown> {
        let (tx, rx) = mpsc::channel();
        self.tx.send(Input::Bench(bench::Op::Breakdown(live), tx)).ok()?;
        rx.recv_timeout(timeout).ok().flatten()
    }

    /// The retained-heap benchmark (tests): what a running hub writes
    /// within its first hours, written now (the registry's and the last
    /// values' records, as on a stop); whether done within `timeout`.
    #[cfg(feature = "mem-bench")]
    pub fn retained_flush(&self, timeout: Duration) -> bool {
        let (tx, rx) = mpsc::channel();
        self.tx.send(Input::Bench(bench::Op::Flush, tx)).is_ok() && rx.recv_timeout(timeout).is_ok()
    }

    /// Persist and stop; whether the app thread stopped within 5 s (it
    /// writes nothing more then).
    pub fn shutdown(&self) -> bool {
        let _ = self.tx.send(Input::Shutdown);
        let until = Instant::now() + Duration::from_secs(5);
        while !self.stopped.load(Ordering::SeqCst) && Instant::now() < until {
            thread::sleep(Duration::from_millis(5));
        }
        self.stopped.load(Ordering::SeqCst)
    }
}

struct Runner {
    /// The hub's records and whose they are.
    records: Arc<dyn Records>,
    /// The backend and, on a remote radio, its link (`hub/info` `radio`).
    #[cfg(feature = "remote-radio")]
    remote: Option<(hub_coord::BackendKind, hub_link::TcpLink)>,
    cfg: AppConfig,
    engine: Engine<CoordTransport>,
    /// The coordinator's events.
    events: Arc<EventQueue>,
    api: ApiServer,
    sinks: VecMap<SessionId, Box<dyn SessionSink>>,
    /// Sessions whose snapshot is being sent piece by piece.
    outboxes: VecMap<SessionId, Outbox>,
    /// Subscriptions whose snapshot waits, the first first.
    waiting: Vec<route::Waiting>,
    /// A load is told.
    telling: Option<route::TellingLoad>,
    /// Since when a device waits for memory to be resolved again.
    resolve_wait: Option<Instant>,
    registry: Registry,
    last: crate::laststate::LastValues,
    status: Arc<Mutex<AppStatus>>,
    wall0: Millis,
    t0: Instant,
    registered: bool,
    /// NCP cookie of the session the last import ran in.
    imported_in: Option<u32>,
    /// A failed inventory is asked again from then on in the same NCP
    /// session (by cookie); a new session asks at once.
    import_retry: Option<(u32, Instant)>,
    /// The device inventory in flight: request, NCP cookie, generation.
    import: Option<(RequestId, u32, u32)>,
    /// Bumped when the NCP's devices must be imported again (an inventory
    /// in flight then does not count).
    import_gen: u32,
    imported: usize,
    removed_skipped: usize,
    /// The devices the operator removed (not imported again).
    removed: Removed,
    /// Devices made whose record of before is still to be replaced, and when
    /// that is tried again.
    back: (Vec<u64>, Millis),
    /// Devices the NCP device import added in this process.
    ncp_imported: VecSet<u64>,
    /// Those of them without a stored record when a replacement of the
    /// network began ([`JobOut::Replacing`]): the replaced network's,
    /// dropped once it is replaced, also if their records were written
    /// meanwhile.
    replaced_imports: VecSet<u64>,
    /// Unknown states of restored mains devices have been read.
    refreshed: bool,
    /// Permit-join seconds left at the last look.
    permit_left: u32,
    /// When joining last closed (or expired).
    permit_closed_at: Option<Millis>,
    /// The coordinator's manufacturer code while LUMI devices join.
    mfr: Box<crate::mfrcode::MfrCode>,
    /// Maintenance requests and their jobs.
    admin: Admin,
    /// Network administration for the maintenance jobs.
    net: Arc<dyn NetworkAdmin>,
    /// Job results come back on the app's own channel.
    jobs: Sender<Input>,
    /// NCP cookie `hub/info` `maintenance` was computed for.
    maintenance_for: Option<u32>,
    /// The NCP health watchdog's resets (in all runs) at the last look:
    /// the ones after the first look go into the network log.
    ncp_resets: Option<u32>,
    /// How full the host store is (`backend::store_state`), as last told.
    store_state: Option<&'static str>,
    /// NCP cookie the hub endpoint's group memberships were replayed in.
    groups_for: Option<u32>,
    /// ... and the Green Power bindings' targets.
    gp_for: Option<u32>,
    /// The catalog store and its downloads.
    catalog: Option<CatalogService>,
    /// Without one, the `catalog/` requests' answers with the reason.
    no_catalog: crate::catalog::service::Unavailable,
    /// Local automations.
    automations: Automations,
    /// Last request ID of the automations' internal session.
    automation_requests: u64,
    /// `automations/run` answers that wait for their run's request action:
    /// session, request ID, run.
    run_answers: Vec<(SessionId, u64, u32)>,
    /// Results of request actions whose run waits for control requests.
    request_results: RequestResults,
    /// Requests served outside the engine (`mqtt/*`).
    hooks: Vec<Box<dyn RequestHook>>,
    /// The OTA Upgrade server.
    #[cfg(feature = "ota")]
    ota: crate::ota::Ota,
    /// The clients' requests waiting (`hub/system` `app.inbound`).
    inbound: Arc<Inbound>,
    /// The `hub/link/start` request waiting for the hub's button: session,
    /// request ID.
    link_request: Option<(SessionId, u64)>,
    /// Less than [`STACK_LOW`] of the app thread's stack was ever left
    /// (warned once).
    stack_low: bool,
}

/// Hands the outcomes of control requests the app has to the engine, and
/// ends the requests the transport refused (`CoordTransport` defers them,
/// `ZigbeeTransport::DEFER_REFUSALS`): after the input that sent them, on
/// this much of the app thread's stack, not under that input's calls.
fn settle(engine: &mut Engine<CoordTransport>, now: Millis) {
    engine.end_refused();
    while let Some((id, o)) = engine.transport.take_control() {
        engine.on_outcome(id, o, now);
        engine.end_refused();
    }
}

impl Runner {
    /// Out of line: see [`app_thread`].
    #[allow(clippy::too_many_arguments)]
    #[inline(never)]
    fn new(
        records: Arc<dyn Records>,
        coord: Box<dyn hub_coord::Coordinator>,
        net: Arc<dyn NetworkAdmin>,
        events: Arc<EventQueue>,
        cfg: AppConfig,
        status: Arc<Mutex<AppStatus>>,
        jobs: Sender<Input>,
        setup: Option<CatalogSetup>,
        web: SharedWeb,
        developer: Arc<AtomicBool>,
    ) -> Box<Self> {
        let opened = match setup {
            Some(s) => Some(open_catalog(&*records, s, web)),
            None => cfg.catalog_unavailable.clone().map(Err),
        };
        let unavailable = match &opened {
            Some(Err(why)) => {
                warn!("catalog: unavailable: {why} (catalog/status and hub/system say so)");
                Some(why.clone())
            }
            _ => None,
        };
        status.lock().unwrap().catalog_unavailable = unavailable.clone();
        let (catalog, service): (Box<dyn Catalog>, Option<CatalogService>) = match opened {
            #[allow(unused_mut)]
            Some(Ok((mut c, mut svc))) => {
                #[cfg(feature = "host-storage")]
                {
                    svc.room = cfg.platform.clone();
                }
                // The examples stand in until a bank is installed.
                stand_in(&mut c, || examples(cfg.builtin_catalog));
                (Box::new(c), Some(svc))
            }
            _ => (Box::new(examples(cfg.builtin_catalog)), None),
        };
        // `HUB_COLD_STRESS=1 cargo test --features cold-data`: every app of
        // the tests with its devices' knowledge out of RAM whenever their
        // records hold it.
        #[cfg(all(test, feature = "cold-data"))]
        let cfg = AppConfig {
            cold_cache: if std::env::var_os("HUB_COLD_STRESS").is_some() { Some(0) } else { cfg.cold_cache },
            ..cfg
        };
        let hub_cfg = HubConfig {
            tz_offset_s: cfg.tz_offset_s,
            max_devices: cfg.max_devices,
            diag_frames: cfg.diag_frames,
            diag_frames_bytes: cfg.diag_frames_bytes,
            #[cfg(feature = "cold-data")]
            cold_cache: cfg.cold_cache,
            resolve_later: cfg.load_min_free.is_some(),
            ..HubConfig::default()
        };
        let mut admin = Admin::new(cfg.platform.clone(), cfg.hub_name.clone());
        let mut transport = CoordTransport::new(coord, net.clone());
        transport.records = Some(records.clone());
        transport.boot_id = admin.boot_id();
        let mut engine = Engine::new(transport, hub_cfg, catalog);
        #[cfg(feature = "cold-data")]
        if cfg.cold_cache.is_some() {
            let kv: Arc<dyn hub_store::KvStore> = records.clone();
            engine.set_device_records(Box::new(crate::registry::StoreRecords(kv)));
        }
        let kv: Arc<dyn hub_store::KvStore> = records.clone();
        let running = net.clone();
        engine.kept = Some(Box::new(move |id| crate::registry::kept(&*kv, id, running.status()?.network?.ext_pan_id)));
        engine.set_schema_decoder(Box::new(ZdefSchemaDecoder));
        // Without the OTA server, OTA cluster commands take the engine's
        // generic path (a requested Default Response, no OTA answer).
        #[cfg(feature = "ota")]
        engine.app_clusters.push(hub_ota::server::CLUSTER);
        #[cfg(feature = "ota")]
        let ota = crate::ota::Ota::new(&cfg);
        #[allow(unused_mut)]
        let mut api = ApiServer::new(cfg.hub_name.clone(), cfg.api_token.clone());
        #[cfg(feature = "ota")]
        api.set_info("ota", ota.info());
        admin.job_stack = cfg.admin_stack;
        admin.keep_maps_up_to(cfg.kept_map_bytes);
        admin.paths = Arc::new(Mutex::new(crate::paths::Paths::new(cfg.passive_paths)));
        admin.paths_reply_bytes = cfg.paths_reply_bytes;
        admin.health = Arc::new(Mutex::new(crate::health::Health::new(cfg.health_devices, cfg.health_hours)));
        admin.developer = developer;
        if cfg.job_worker {
            admin.start_worker();
        }
        admin.load_clock(&*records);
        admin.load_developer(&*records, &mut api);
        admin.load_crash(&*records);
        #[cfg(feature = "health-extras")]
        admin.load_health(&*records);
        // Replaced by the one the App handle shares.
        let inbound = Inbound::new(cfg.inbound);
        Box::new(Self {
            records,
            #[cfg(feature = "remote-radio")]
            remote: None,
            cfg,
            engine,
            events,
            api,
            sinks: VecMap::new(),
            outboxes: VecMap::new(),
            waiting: Vec::new(),
            telling: None,
            resolve_wait: None,
            registry: Registry::default(),
            last: Default::default(),
            status,
            wall0: wall_ms(),
            t0: Instant::now(),
            registered: false,
            imported_in: None,
            import_retry: None,
            import: None,
            import_gen: 0,
            imported: 0,
            removed_skipped: 0,
            removed: Removed::default(),
            back: Default::default(),
            ncp_imported: VecSet::new(),
            replaced_imports: VecSet::new(),
            refreshed: false,
            permit_left: 0,
            permit_closed_at: None,
            mfr: Default::default(),
            admin,
            net,
            jobs,
            maintenance_for: None,
            ncp_resets: None,
            store_state: None,
            groups_for: None,
            gp_for: None,
            catalog: service,
            no_catalog: crate::catalog::service::Unavailable(
                unavailable.unwrap_or_else(|| "this hub has no catalog store".into()),
            ),
            automations: Automations::default(),
            automation_requests: 0,
            run_answers: Vec::new(),
            request_results: Vec::new(),
            hooks: Vec::new(),
            #[cfg(feature = "ota")]
            ota,
            inbound,
            link_request: None,
            stack_low: false,
        })
    }

    /// What the records hold (devices, clock, the network records), and
    /// the automations' session: after [`Self::new`], on the app thread's
    /// stack without its frame (see [`app_thread`]).
    #[inline(never)]
    fn restore(&mut self) {
        if let Some(l) = &self.cfg.link {
            self.api.set_link(Some(l.info()));
        }
        let now = self.now();
        // Restored devices produce added events; nobody is subscribed yet,
        // and their snapshots are what the store holds.
        self.engine.set_quiet(true);
        let mut registry = std::mem::take(&mut self.registry);
        registry.load(&*self.records, &mut self.engine, now);
        self.registry = registry;
        // The clock first: kept times convert only once the time is known.
        self.admin.clock_tick(&mut self.engine.cfg, now);
        #[cfg(feature = "ota")]
        self.ota.load_settings(&*self.records);
        self.mfr_load();
        // The other network records as when they become readable later:
        // each kind once, unless the gate hides it (it may close between
        // them).
        self.load_network(now);
        let _ = self.api.connect_as(AUTOMATIONS_SESSION);
        let auth = hub_devices::json!({"type": "auth", "token": self.cfg.api_token}).to_string();
        let _ = self.api.handle_text(&mut self.engine, AUTOMATIONS_SESSION, &auth, now);
        self.api.set_info(
            "automations",
            hub_devices::json!({"format": automations::rule::FORMAT, "max_rules": automations::rule::MAX_RULES}),
        );
        // What works without the NCP, until its session is up (the
        // platform's; the hooks' as they come).
        self.set_maintenance(false, None);
        self.engine.set_quiet(false);
        let _ = self.engine.drain_events();
    }

    fn now(&self) -> Millis {
        self.wall0 + self.t0.elapsed().as_millis() as Millis
    }

    /// Out of line: see [`app_thread`].
    #[inline(never)]
    fn run(&mut self, rx: Receiver<Input>) {
        let mut next_tick = Instant::now();
        loop {
            // An automation's delay may end before the next tick.
            let due = self.automations.next_wake().map(|ms| self.t0 + Duration::from_millis(ms));
            let mut wait = due.map_or(next_tick, |d| d.min(next_tick)).saturating_duration_since(Instant::now());
            // A paced OTA block response may be due before both.
            #[cfg(feature = "ota")]
            if let Some(due) = self.ota.next_due() {
                wait = wait.min(Duration::from_millis(due.saturating_sub(self.now())));
            }
            #[cfg(feature = "host-gp")]
            if let Some(ms) = self.engine.transport.gp.as_ref().and_then(|g| g.due_in()) {
                wait = wait.min(Duration::from_millis(ms));
            }
            // A snapshot waits for its sink to send the previous pieces.
            if !self.outboxes.is_empty() {
                wait = wait.min(Duration::from_millis(10));
            }
            // Frames wait for a client that takes them slowly: the sink is
            // asked again ([`SessionSink::backlog`]).
            if self.sinks.values().any(|s| s.backlog() > 0) {
                wait = wait.min(Duration::from_millis(20));
            }
            if !self.waiting.is_empty() {
                wait = wait.min(Duration::from_millis(50));
            }
            // The rest of a load is to be told.
            if self.engine.load_pending() {
                wait = wait.min(Duration::from_millis(5));
            } else if self.engine.resolve_due() {
                wait = wait.min(Duration::from_millis(50));
            }
            match rx.recv_timeout(wait) {
                Ok(Input::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
                // Each event is an input of its own, as the NCP's messages
                // always were.
                Ok(Input::Coord) => {
                    let events = self.events.clone();
                    events.drain(EVENT_SLOTS, |ev| {
                        self.coord_event(ev);
                        self.settled();
                        self.after(&mut next_tick);
                    });
                    continue;
                }
                Ok(input) => {
                    self.handle(input);
                    self.settled();
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
            self.after(&mut next_tick);
        }
        let now = self.now();
        self.registry.flush(&*self.records, &mut self.engine, now, true);
        self.last.flush(&*self.records, &self.engine, now, true);
        self.removed.flush(&*self.records, now);
        #[cfg(feature = "host-gp")]
        self.engine.transport.gp_settle();
    }

    /// The tick when it is due, then what follows every input.
    fn after(&mut self, next_tick: &mut Instant) {
        if Instant::now() >= *next_tick {
            *next_tick += Duration::from_secs(1);
            self.tick();
        }
        self.after_input();
    }

    /// The outcome of a request: the engine's (control outcomes are
    /// settled at once, APS ones in the tick) or the app's own.
    fn outcome(&mut self, id: RequestId, o: Outcome, now: Millis) {
        if let Some(o) = self.engine.transport.outcome(id, o) {
            self.own_outcome(id, o, now);
        }
    }

    /// [`settle`], then the automation runs waiting for what it decided.
    fn settled(&mut self) {
        let now = self.now();
        #[cfg(feature = "host-gp")]
        self.gp_host(now);
        settle(&mut self.engine, now);
        self.resume_requests();
    }

    #[cfg(feature = "host-gp")]
    fn gp_session(&mut self) {
        if self.engine.transport.gp_session() {
            self.engine.gp_sink_loaded();
        }
        let t = &mut self.engine.transport;
        if t.gp_mirror.is_none() {
            return;
        }
        let st = t.status();
        let Some(m) = &mut t.gp_mirror else { return };
        m.save(&*self.records);
        if let Some(ieee) = m.due(&st, self.records.verified()) {
            m.asked(st.epoch, true);
            let started = self.admin.gp_table(self.job_out(), self.net.clone(), self.records.clone(), ieee);
            if let Some(m) = &mut self.engine.transport.gp_mirror {
                m.asked(st.epoch, started);
            }
        }
    }

    /// The hub's own Green Power sink ([`crate::gphost`]): its requests and
    /// timers, then its events into the engine.
    #[cfg(feature = "host-gp")]
    #[inline(never)]
    fn gp_host(&mut self, now: Millis) {
        let t = &mut self.engine.transport;
        if t.gp.is_none() {
            return;
        }
        t.gp_run(self.admin.platform.as_deref());
        while let Some((e, heard)) = self.engine.transport.gp.as_mut().and_then(|g| g.event()) {
            self.gp_event(e, heard, now);
        }
    }

    /// Out of line: its locals are not in [`Self::run`]'s frame under the
    /// coordinator's events, the tick and the automations.
    #[inline(never)]
    fn handle(&mut self, input: Input) {
        let now = self.now();
        match input {
            Input::Coord => {}
            Input::Connect(sid, mut sink) => {
                let hello = self.api.connect_as(sid);
                if sink.send(&hello) {
                    self.sinks.insert(sid, sink);
                } else {
                    self.api.disconnect(sid);
                }
            }
            Input::ConnectTrusted(sid, mut sink) => {
                let hello = self.api.connect_as(sid);
                let auth = hub_devices::json!({"type": "auth", "token": self.api.token()}).to_string();
                let frames = self.api.handle_text(&mut self.engine, sid, &auth, now);
                if sink.send(&hello) && frames.iter().all(|f| sink.send(f)) {
                    self.sinks.insert(sid, sink);
                } else {
                    self.api.disconnect(sid);
                }
            }
            Input::Hook(h) => {
                self.hooks.push(h);
                // Listed before the NCP is up too: a radio its backend
                // refuses needs `ncp_update` most.
                let st = self.maintenance_for.is_some().then(|| self.engine.transport.status());
                self.set_maintenance(st.is_some(), st.as_ref().and_then(|s| s.caps.as_deref()));
            }
            // `room` is given back once the request has been handled.
            Input::Text(room, text) => {
                let sid = room.session();
                if self.api.is_authed(sid) {
                    self.request(sid, text, now);
                } else if let Some(head) = Head::parse(&text).ok().filter(|h| h.ty == LINK_START) {
                    self.link_start(sid, head.id);
                } else {
                    // Authentication first: nothing is routed before it.
                    for frame in self.api.handle_text_frames(&mut self.engine, sid, &text, now, None) {
                        self.deliver(sid, frame);
                    }
                }
            }
            Input::Disconnect(sid) => self.drop_session(sid),
            Input::Admin(out) => match out {
                JobOut::Reply(sid, frame) => self.send_owned(sid, frame),
                JobOut::Event(body) => self.engine.network_event(body),
                JobOut::Groups { groups, gp_bindings, done } => {
                    let _ = done.send(self.restore_groups(groups.as_deref(), gp_bindings, now));
                }
                // A network formed, reset or restored: the removed devices
                // are forgotten with the state the operator replaced.
                JobOut::Reimport => {
                    self.imported_in = None;
                    self.import_retry = None;
                    self.import_gen = self.import_gen.wrapping_add(1);
                    self.removed.clear_all();
                    self.drop_replaced_imports(&[]);
                    // Another network (reset, form, restore, import): its
                    // devices' addresses are new.
                    self.admin.paths.lock().unwrap().clear();
                    self.admin.health.lock().unwrap().clear();
                }
                JobOut::Replacing => self.replaced_imports = self.unstored_imports(),
                JobOut::Import(b) => self.apply_import(*b, now),
                #[cfg(feature = "host-gp")]
                JobOut::GpTable(ieee, table) => {
                    if let (Some(m), Some(t)) = (&mut self.engine.transport.gp_mirror, table) {
                        m.table(&*self.records, ieee, &t);
                        self.engine.gp_sink_loaded();
                    }
                }
            },
            #[cfg(feature = "mem-bench")]
            Input::Bench(op, tx) => {
                let _ = tx.send(match op {
                    bench::Op::Flush => {
                        self.registry.flush(&*self.records, &mut self.engine, now, true);
                        self.last.flush(&*self.records, &self.engine, now, true);
                        None
                    }
                    bench::Op::Breakdown(live) => Some(bench::breakdown(self, live)),
                });
            }
            Input::Shutdown => {}
        }
    }

    /// The removed devices, once their record is readable; devices the
    /// NCP device import added before (the records were hidden) and that
    /// the registry does not hold go again.
    pub(super) fn load_removed(&mut self) {
        if !self.removed.load(&*self.records) {
            return;
        }
        for ieee in self.removed.list().to_vec() {
            let id = hub_devices::hub::zigbee_id(ieee);
            if self.engine.device(&id).is_none() {
                continue;
            }
            let stored = kv::get(&*self.records, &format!("{}{id}", crate::registry::DEV)).is_some();
            if self.ncp_imported.contains(&ieee) && !stored {
                info!("app: {id} was removed: dropped");
                self.engine.forget_device(&id);
                self.engine.transport.nwk.remove(&ieee);
            } else {
                self.removed.clear(ieee);
            }
        }
    }

    /// The network was replaced: devices the NCP device import added that
    /// the registry does not hold (records hidden then, or not written yet)
    /// were the replaced network's, known from its tables only. They go,
    /// not interviewed at their old addresses on the new network; the
    /// new network's import, or a join, adds them again. Stored devices
    /// stay (they must join again), and so do those in `keep` (the
    /// restored network's, of a `network/import`). Of devices that left the
    /// replaced network by themselves nothing is kept.
    pub(super) fn drop_replaced_imports(&mut self, keep: &[u64]) {
        self.registry.forget_all_departed(&*self.records);
        let mut gone = std::mem::take(&mut self.replaced_imports);
        for ieee in self.unstored_imports() {
            gone.insert(ieee);
        }
        self.ncp_imported.clear();
        for ieee in gone {
            if keep.contains(&ieee) {
                continue;
            }
            let id = hub_devices::hub::zigbee_id(ieee);
            if self.engine.device(&id).is_none() {
                continue;
            }
            info!("app: {id} was imported from the replaced network's tables: dropped");
            // Its record, if one was written meanwhile, goes with it.
            self.engine.forget_device(&id);
            self.engine.transport.nwk.remove(&ieee);
        }
    }

    /// The NCP-imported devices in the engine without a stored record.
    fn unstored_imports(&self) -> VecSet<u64> {
        let mut out = VecSet::new();
        for &ieee in &self.ncp_imported {
            let id = hub_devices::hub::zigbee_id(ieee);
            if self.engine.device(&id).is_some() && kv::get(&*self.records, &format!("{}{id}", crate::registry::DEV)).is_none() {
                out.insert(ieee);
            }
        }
        out
    }

    /// The devices a load touched are stored (or their records deleted)
    /// whatever their events do.
    fn note_touched(&mut self, now: Millis) {
        for id in self.engine.take_touched() {
            let gone = self.engine.device(&id).is_none();
            self.registry.touched(&id, gone, now);
            if !id.starts_with("grp:") {
                self.last.touched(&id, gone);
            }
        }
    }

    /// Less than [`AppConfig::load_min_free`] is free.
    fn low_memory(&self) -> bool {
        route::low_memory(&self.cfg)
    }

    /// One device that waits to be resolved again (`HubConfig::resolve_later`):
    /// not while a load is told (it would be told of again, and both need
    /// the memory), nor while a snapshot is sent or memory is short, for
    /// [`RESOLVE_WAIT`] at most.
    fn resolve_next(&mut self, now: Millis) {
        if !self.engine.resolve_due() || self.engine.load_pending() {
            return;
        }
        if (self.low_memory() || !self.outboxes.is_empty()) && self.resolve_wait.get_or_insert_with(Instant::now).elapsed() < RESOLVE_WAIT {
            return;
        }
        self.resolve_wait = None;
        self.engine.resolve_next(now);
    }

    fn after_input(&mut self) {
        let now = self.now();
        self.settled();
        self.observe_permit();
        if !self.outboxes.is_empty() {
            self.pump_outboxes();
        }
        self.catch_up();
        if self.catalog.as_ref().is_some_and(|c| c.needs_pump()) {
            self.pump_catalog();
        }
        #[cfg(feature = "ota")]
        self.pump_ota(now);
        self.with_automations(|a, w, clk| a.resume(w, clk));
        self.resolve_next(now);
        // Automations act on the events; what their commands change follows
        // in the next round (a few rounds here, the rest at the next input
        // or tick).
        // What was loaded together is told first, a few events at a time, as
        // fast as the clients take them and with other inputs in between;
        // all other events, what these cause included, follow it.
        let (mut rounds, mut closed) = (0, false);
        let begun = Instant::now();
        loop {
            self.engine.end_refused();
            self.note_touched(now);
            self.note_back(now);
            // Automations do not wait for the clients.
            let live = self.engine.live_events();
            if !live.is_empty() {
                self.with_automations(|a, w, clk| a.observe(&live, w, clk));
            }
            let mut events = Vec::new();
            if self.engine.load_pending() {
                if begun.elapsed() >= LOAD_SLICE || self.behind() {
                    break;
                }
                events = self.engine.loaded_events(LOAD_BATCH);
            }
            if events.is_empty() {
                self.telling = None;
                if rounds == 4 {
                    break;
                }
                rounds += 1;
                events = self.engine.drain_events();
                if events.is_empty() {
                    break;
                }
            }
            self.registry.note(&events, now);
            self.note_added(&events);
            self.mfr_events(&events, now);
            closed = closed || self.guard_joining(&events, now);
            self.last.note(&events, &self.engine);
            self.with_automations(|a, w, clk| a.observe(&events, w, clk));
            self.tell(events);
        }
        if !self.engine.load_pending() {
            self.begin_waiting();
        }
        // The refusals of the last round's commands: their events go out
        // after the next input, as those of the commands do.
        self.engine.end_refused();
        self.pump_automations();
        self.note_removed(now);
        let _stored = self.registry.flush(&*self.records, &mut self.engine, now, false);
        #[cfg(feature = "cold-data")]
        if _stored && self.engine.cold_over() {
            // Devices whose record now holds their knowledge: out of RAM;
            // the record of others beyond the cache is written first.
            for id in self.engine.trim_cold() {
                self.registry.mark(id, now);
            }
        }
        self.note_unsaved();
        self.last.flush(&*self.records, &self.engine, now, false);
        self.removed.flush(&*self.records, now);
        let mut st = self.status.lock().unwrap();
        st.last_values = (self.last.restored, self.last.writes, self.last.bytes, self.last.errors);
        st.devices = self.engine.devices().count();
        st.sessions = self.sinks.len();
        st.restored = self.registry.restored;
        #[cfg(test)]
        {
            st.events_peak = self.engine.events_peak();
            st.telling = self.engine.load_pending();
        }
        st.registry_writes = self.registry.writes;
        st.registry_errors = self.registry.errors;
        st.registry_pending = self.registry.pending();
        #[cfg(feature = "cold-data")]
        {
            st.knowledge = self.engine.cfg.cold_cache.map(|_| self.engine.cold_stats());
        }
        // Records become unreadable at a load, readable one at a time.
        let n = self.registry.unreadable_count();
        if st.registry_unreadable.0 != n {
            st.registry_unreadable = (n, self.registry.unreadable().take(UNREADABLE_LISTED).map(|(k, why)| (k.into(), why.into())).collect());
        }
        st.aps = self.engine.transport.counters;
        st.endpoint_registered = self.registered;
        st.imported = self.imported;
        st.removed_skipped = self.removed_skipped;
        st.permit_join_s = self.permit_left;
        st.jobs = self.admin.jobs_running();
    }
}

