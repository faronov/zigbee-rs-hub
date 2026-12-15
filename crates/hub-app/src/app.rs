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

    /// Bytes queued and not sent yet (sinks with [`pieces`](Self::pieces)).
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

/// Frames of a session behind a snapshot that goes piece by piece.
#[derive(Default)]
struct Outbox {
    items: std::collections::VecDeque<Queued>,
    /// Bytes the items hold: the frames and the snapshots' device lists
    /// (at most [`Pieces::held`]).
    held: usize,
    /// The front snapshot's first piece has been sent.
    started: bool,
}

enum Queued {
    Frame(String),
    /// A snapshot and the bytes it holds ([`SnapshotStream::held_bytes`](hub_devices::api::SnapshotStream::held_bytes)).
    Snapshot(hub_devices::api::SnapshotStream, usize),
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

/// Request prefixes of optional services and why a build without their
/// hook lacks them: such requests answer `unsupported`, not
/// `invalid_format`.
const OPTIONAL_SERVICES: &[(&str, &str)] = &[
    ("mqtt/", "the MQTT bridge is not enabled in this firmware build"),
    ("matter/", "the Matter bridge is not in this firmware build (the ZBBridge-PR2's experimental image zrh-pr2-matter has it)"),
    (
        "firmware/",
        "this hub cannot update its own firmware: that needs two app slots (the Thread BR board's 8 MB layout, the SONOFF Dongle \
         Max); install new firmware over USB (the web flasher)",
    ),
    ("ncp/", "this hub has no NCP firmware updater"),
    #[cfg(not(feature = "ota"))]
    ("ota/", "Zigbee device OTA is not in this firmware build"),
];

/// The `unsupported` result of a request for an optional service this
/// build does not have.
fn optional_missing(head: &Head) -> Option<String> {
    let (_, why) = OPTIONAL_SERVICES.iter().find(|(p, _)| head.ty.starts_with(p))?;
    Some(result(head.id, Err(hub_devices::hub::ApiError::new("unsupported", *why))))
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
        // Zone (CIE), measurement reads.
        out_clusters: vec![0x0000, 0x0003, 0x0004, 0x0005, 0x0006, 0x0008, 0x0300, 0x0500, 0x0402, 0x0405],
    }
}

/// The definition examples of the repository (`definitions/examples`, as
/// compiled by zdefc), until the catalog banks exist. Only in a build with
/// the `examples` feature (the images with PSRAM, the Linux hub): ~5.7 KB
/// of flash, ~90 KB decoded. Always in the crate's own tests.
#[cfg(any(test, feature = "examples"))]
pub fn builtin_catalog() -> MemoryCatalog {
    macro_rules! golden {
        ($($n:literal),*) => {
            [$((($n), &include_bytes!(concat!("../../zdefc/tests/golden/", $n, ".cbor"))[..])),*]
        };
    }
    let mut cat = MemoryCatalog::default();
    for (name, cbor) in golden!(
        "aqara-rtcgq14lm-motion-p1",
        "efekta-co2-smart-monitor",
        "gp-diyruz-flowerx",
        "gp-efektalab-bgt1",
        "gp-enocean-ptm216z",
        "gp-zigbee-rs-sensor",
        "gp-zigbee-rs-switch",
        "innr-sp120",
        "philips-rwl022-dimmer",
        "philips-sml001-motion",
        "tuya-ts0601-th-sensor",
        "tuya-ts0601-trv-me167"
    ) {
        match hub_devices::zdef_adapter::load_cbor(cbor, hub_devices::model::LayerSource::Catalog) {
            Ok(d) => {
                cat.insert(d);
            }
            Err(e) => warn!("builtin catalog: {name}: {e:?}"),
        }
    }
    cat
}

/// The examples when the configuration asks for them
/// ([`AppConfig::builtin_catalog`]) and the build has them.
fn examples(wanted: bool) -> MemoryCatalog {
    #[cfg(any(test, feature = "examples"))]
    if wanted {
        return builtin_catalog();
    }
    #[cfg(not(any(test, feature = "examples")))]
    if wanted {
        warn!("builtin catalog: not in this build (feature examples)");
    }
    MemoryCatalog::default()
}

/// The examples stand in on a store without an active bank; decoded only
/// then, after the store has opened, never next to a bank.
fn stand_in(c: &mut StoreCatalog, examples: impl FnOnce() -> MemoryCatalog) {
    #[cfg(feature = "catalog-full")]
    if c.bank.is_some() {
        return;
    }
    c.builtin = examples();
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
}

/// The definitions catalog in `hubdata` (device-support 9). Clients upload
/// the signed release files; a hub with TLS (`fetch`) downloads them
/// itself as well.
pub struct CatalogSetup {
    /// `hubdata`.
    pub flash: SharedFlash,
    /// Signing keys trusted besides the built-in ones (raw Ed25519 public
    /// keys: private catalogs, tests).
    pub extra_keys: Vec<[u8; 32]>,
    /// The full catalog by default where the bank slots exist (boards with
    /// PSRAM, the Linux hub); otherwise on demand (`catalog::mode`).
    pub full_default: bool,
    /// The hub's own download (images with TLS; needs the feature
    /// `catalog-fetch`).
    pub fetch: Option<crate::catalog::FetchSetup>,
    /// Tests: this hub's clock is never set (the process's clock state is
    /// shared with the other tests' hubs, which set it).
    #[cfg(test)]
    pub unsynced: bool,
}

impl CatalogSetup {
    /// `hubdata` in `flash`, the built-in keys, the full catalog by default
    /// where it fits, no download of its own.
    pub fn new(flash: SharedFlash) -> Self {
        Self {
            flash,
            extra_keys: Vec::new(),
            full_default: true,
            fetch: None,
            #[cfg(test)]
            unsynced: false,
        }
    }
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
        let endpoints = BackendConfig { endpoints: vec![endpoint_config(&cfg.endpoint)] };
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
    /// Devices the NCP device import added in this process.
    ncp_imported: VecSet<u64>,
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

/// The app thread's stack never used below which the app warns once
/// ([`Runner::stack_tick`]).
const STACK_LOW: usize = 2048;

/// The session automations send their `request` actions through.
const AUTOMATIONS_SESSION: SessionId = 1 << 40;

/// How long a new device's interview waits for the zigbee-rs NCP's
/// `EVT_DEVICE_AUTHORIZED` (older NCPs may not send it), as zigbee-herdsman's
/// ZRHP adapter.
const AUTHORIZE_WAIT_MS: Millis = 5_000;

/// A removed device that joins this long after joining closed is still
/// paired again ([`Runner::joining_open`]).
const JOIN_GRACE_MS: Millis = 10_000;
/// The field of a `network/permit_join` that opens joining although the
/// host store could not be opened (what joins is lost at the next restart).
pub const CONFIRM_UNSAVED: &str = "confirm_unsaved";

/// The wall clock once it is set (SNTP): anything before 2024 is a clock
/// that still counts from its power-on.
fn wall_s() -> Option<i64> {
    let s = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
    (s >= 1_704_067_200).then_some(s)
}

/// What the automations act on: the engine, and the API for their
/// commands and `request` actions (group commands, scenes) through an
/// internal session whose deferred results come back as frames.
struct AppWorld<'a> {
    engine: &'a mut Engine<CoordTransport>,
    api: &'a mut ApiServer,
    /// For [`join_refused`].
    records: &'a dyn Records,
    cfg: &'a AppConfig,
    now: Millis,
    next_id: &'a mut u64,
    /// Results of request actions whose run waits for control requests.
    results: &'a mut RequestResults,
}

type ApiResult = Result<serde_json::Value, hub_devices::hub::ApiError>;
type RequestResults = Vec<(u64, ApiResult)>;

/// A result frame of the internal session.
fn reply(frame: &str) -> Option<(u64, Result<serde_json::Value, hub_devices::hub::ApiError>)> {
    let r: serde_json::Value = serde_json::from_slice(frame.as_bytes()).ok()?;
    let id = r["id"].as_u64().filter(|_| r["type"] == "result")?;
    Some((
        id,
        match r["success"].as_bool() {
            Some(true) => Ok(r["result"].clone()),
            _ => Err(hub_devices::hub::ApiError::new(
                r["error"]["code"].as_str().unwrap_or("failed"),
                r["error"]["message"].as_str().unwrap_or(""),
            )),
        },
    ))
}

/// Why a `network/permit_join` request `req` that opens joining is
/// refused, from a session or an automation: the host store could not be
/// opened (`store_unavailable`, unless [`CONFIRM_UNSAVED`]), or the internal
/// heap is below [`AppConfig::join_min_free`] (`low_memory`); `None` lets
/// it through (closing always goes).
fn join_refused(req: &serde_json::Value, records: &dyn Records, cfg: &AppConfig) -> Option<hub_devices::hub::ApiError> {
    if req["type"] != "network/permit_join" || req["duration_s"].as_u64() == Some(0) {
        return None;
    }
    if let Some(why) = records.stats().unavailable.filter(|_| req[CONFIRM_UNSAVED] != true) {
        return Some(hub_devices::hub::ApiError::new(
            "store_unavailable",
            format!(
                "the host store could not be opened ({why}): a device paired now is lost at the next restart. \
                 Send again with \"{CONFIRM_UNSAVED}\": true to open joining anyway"
            ),
        ));
    }
    let min = cfg.join_min_free?;
    let (free, _) = cfg.platform.as_ref()?.heap()?;
    (free < min).then(|| {
        hub_devices::hub::ApiError::new(
            "low_memory",
            format!(
                "{} KiB of internal RAM free, a new device needs the hub to keep {} KiB (no PSRAM): \
                 remove a device or restart the hub",
                free / 1024,
                min / 1024
            ),
        )
    })
}

impl AppWorld<'_> {
    /// Sends `req` on the internal session: its ID, and the result unless
    /// it follows later.
    fn call(&mut self, mut req: serde_json::Value) -> (u64, Option<Result<serde_json::Value, hub_devices::hub::ApiError>>) {
        *self.next_id += 1;
        let id = *self.next_id;
        req["id"] = id.into();
        let head = match Head::of(req) {
            Ok(head) => head,
            Err((_, m)) => return (id, Some(Err(hub_devices::hub::ApiError::new("invalid_format", m)))),
        };
        let frames: Vec<String> = self
            .api
            .handle_head(self.engine, AUTOMATIONS_SESSION, head, self.now, None)
            .into_iter()
            .map(|f| f.render(self.engine, self.now))
            .collect();
        settle(self.engine, self.now);
        if frames.is_empty() {
            return (id, self.api.take_result(self.engine, AUTOMATIONS_SESSION, id));
        }
        (id, frames.first().and_then(|f| reply(f)).map(|(_, r)| r))
    }
}

impl World for AppWorld<'_> {
    fn state(&self, uid: &str) -> Option<serde_json::Value> {
        self.engine.state_of(uid)
    }

    fn available(&self, device: &str) -> Option<bool> {
        self.engine.device(device).map(|d| d.available)
    }

    fn command(
        &mut self,
        uid: &str,
        command: &str,
        params: &serde_json::Value,
    ) -> Result<(u64, &'static str), hub_devices::hub::ApiError> {
        let req = serde_json::json!({"type": "entities/command", "uid": uid, "command": command, "params": params});
        match self.call(req) {
            (id, None) => Ok((id, "pending")),
            (id, Some(Ok(r))) => Ok((id, if r["status"] == "queued" { "queued" } else { "ok" })),
            (_, Some(Err(e))) => Err(e),
        }
    }

    fn request(&mut self, req: &serde_json::Value) -> Result<(u64, Option<serde_json::Value>), hub_devices::hub::ApiError> {
        if let Some(e) = join_refused(req, self.records, self.cfg) {
            return Err(e);
        }
        let before = self.engine.transport.controls_submitted();
        let (id, r) = self.call(req.clone());
        // What the request's control requests decide (its deferred result,
        // the rest of a group deletion) is done before the rule's next
        // action: the run waits for them.
        let submitted = self.engine.transport.controls_submitted() != before;
        if self.engine.transport.controls_open() && (submitted || r.is_none()) {
            if let Some(r) = r {
                self.results.push((id, r));
            }
            return Ok((id, None));
        }
        match r {
            Some(r) => r.map(|v| (id, Some(v))),
            // A deferred result (a device command): sent.
            None => Ok((id, Some(serde_json::Value::Null))),
        }
    }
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

/// Opens the catalog store in `hubdata` and its service; else why not.
#[inline(never)]
fn open_catalog(kv: &dyn KvStore, setup: CatalogSetup, web: SharedWeb) -> Result<(StoreCatalog, CatalogService), String> {
    let size = setup.flash.lock().unwrap().size();
    let Some(map) = hub_core::layout::HubdataMap::for_size(size) else {
        return Err(format!("hubdata of {size} B has no catalog areas"));
    };
    let opened = {
        let mut f = setup.flash.lock().unwrap();
        let mut keys = crate::catalog::trusted_keys();
        keys.extend(setup.extra_keys.iter().map(|k| zdef::sign::TrustedKey::new(*k)));
        CatalogStore::open(&mut **f, map, keys)
    };
    let (store, bank) = opened.map_err(|e| format!("store: {e}"))?;
    for w in &store.warnings {
        warn!("catalog: {w}");
    }
    #[cfg(feature = "catalog-full")]
    if let Some(c) = &store.active {
        info!("catalog: bank generation {} ({} definitions, key {})", c.generation, c.definitions, c.kid);
    }
    info!(
        "catalog: store open ({} KiB of hubdata, bank slots {} KiB, {} fetched definitions)",
        size / 1024,
        store.map.bank_a.size / 1024,
        store.local.defs().len()
    );
    let cfg = load_config(kv::get(kv, CONFIG_KEY));
    let state = load_state(kv::get(kv, crate::catalog::state::KEY));
    let profile = crate::catalog::mode::Profile { slot_size: map.bank_a.size, full_default: setup.full_default, self_fetch: false };
    #[cfg(feature = "catalog-full")]
    let cat = StoreCatalog { bank, fetched: store.local.catalog(), ..Default::default() };
    #[cfg(not(feature = "catalog-full"))]
    let cat = {
        if let Some(b) = bank {
            match b {}
        }
        StoreCatalog { fetched: store.local.catalog(), ..Default::default() }
    };
    #[cfg(test)]
    let unsynced = setup.unsynced;
    #[allow(unused_mut)]
    let mut svc = CatalogService::new(setup.flash, store, cfg, web, profile, state, setup.fetch);
    #[cfg(test)]
    {
        svc.unsynced = unsynced;
    }
    Ok((cat, svc))
}

/// Opened, closed (or expired), or re-opened since the last look; the
/// countdown itself is not an event.
fn permit_changed(before: u32, now: u32) -> bool {
    (before == 0) != (now == 0) || now > before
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
            Some(Ok((mut c, svc))) => {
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
            ..HubConfig::default()
        };
        let mut transport = CoordTransport::new(coord, net.clone());
        transport.records = Some(records.clone());
        let mut engine = Engine::new(transport, hub_cfg, catalog);
        #[cfg(feature = "cold-data")]
        if cfg.cold_cache.is_some() {
            let kv: Arc<dyn hub_store::KvStore> = records.clone();
            engine.set_device_records(Box::new(crate::registry::StoreRecords(kv)));
        }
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
        let mut admin = Admin::new(cfg.platform.clone(), cfg.hub_name.clone());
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
            ncp_imported: VecSet::new(),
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
        let auth = serde_json::json!({"type": "auth", "token": self.cfg.api_token}).to_string();
        let _ = self.api.handle_text(&mut self.engine, AUTOMATIONS_SESSION, &auth, now);
        self.api.set_info(
            "automations",
            serde_json::json!({"format": automations::rule::FORMAT, "max_rules": automations::rule::MAX_RULES}),
        );
        // What works without the NCP, until its session is up (the
        // platform's; the hooks' as they come).
        self.set_maintenance(false, None);
        // Restored devices produce added events; nobody is subscribed yet,
        // and their snapshots are what the store holds.
        let _ = self.engine.drain_events();
    }

    fn clock(&self) -> Clock {
        Clock {
            mono_ms: self.t0.elapsed().as_millis() as u64,
            now_ms: self.now(),
            wall_s: wall_s(),
            // The hub's time zone (hub/time/set), DST included; the admin's
            // clock tick keeps it current.
            tz_offset_s: self.engine.cfg.tz_offset_s,
        }
    }

    /// Runs `f` on the automations with the engine as their world.
    fn with_automations<R>(&mut self, f: impl FnOnce(&mut Automations, &mut AppWorld, &Clock) -> R) -> R {
        let clk = self.clock();
        let mut w = AppWorld {
            engine: &mut self.engine,
            api: &mut self.api,
            records: &*self.records,
            cfg: &self.cfg,
            now: clk.now_ms,
            next_id: &mut self.automation_requests,
            results: &mut self.request_results,
        };
        f(&mut self.automations, &mut w, &clk)
    }

    /// Changed rules to the store, automation events to subscribers.
    fn pump_automations(&mut self) {
        let dirty = std::mem::take(&mut self.automations.dirty);
        if !dirty.is_empty() {
            let a = &self.automations;
            kv::with(&*self.records, |s| {
                for id in &dirty {
                    let k = format!("{}{id}", automations::PREFIX);
                    let r = match a.rule(id) {
                        Some(rule) => s.put(&k, rule.src.as_bytes()),
                        None => s.delete(&k),
                    };
                    if let Err(e) = r {
                        warn!("automations: {k}: {e}");
                    }
                }
            });
        }
        for e in std::mem::take(&mut self.automations.events) {
            for (sid, frame) in self.api.publish("automations", e) {
                self.send(sid, &frame);
            }
        }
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
            // A snapshot waits for its sink to send the previous pieces.
            if !self.outboxes.is_empty() {
                wait = wait.min(Duration::from_millis(10));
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
    }

    /// The tick when it is due, then what follows every input.
    fn after(&mut self, next_tick: &mut Instant) {
        if Instant::now() >= *next_tick {
            *next_tick += Duration::from_secs(1);
            self.tick();
        }
        self.after_input();
    }

    /// One event of the coordinator. Out of line, as [`Self::tick`]: their
    /// locals stay out of the frames under every input and event
    /// ([`Self::after`], the event queue's drain).
    #[inline(never)]
    fn coord_event(&mut self, ev: CoordEvent) {
        let now = self.now();
        match ev {
            CoordEvent::Indication(i) => {
                if self.removed_heard(&i, now) {
                    return;
                }
                let announced = crate::paths::announced(&i);
                if let Some(ieee) = announced.filter(|_| self.joining_open(now)) {
                    self.paired_again(ieee);
                    self.mfr_joined(ieee, true, now);
                }
                self.new_address(i.src_ieee, i.src_nwk, announced);
                self.admin.paths.lock().unwrap().frame(&i);
                self.health_frame(&i);
                self.engine.on_aps_indication(i, now);
            }
            // A removed device paired again is adopted: a new join (an
            // association the trust center admitted needs joining open on
            // the network, also when it was opened on one router only,
            // which the host core does not count), or a rejoin while
            // joining is open. A rejoin with the network key it kept while
            // joining is closed is not a pairing: asked to leave again.
            CoordEvent::DeviceJoined { ieee, nwk, kind } => {
                let paired = matches!(kind, JoinKind::Association | JoinKind::Direct) || self.joining_open(now);
                if self.removed.contains(ieee) {
                    if !paired {
                        self.remove_again(ieee, nwk, "rejoin", now);
                        return;
                    }
                    self.removed.clear(ieee);
                    info!("app: removed device {ieee:016x} joined again: paired again");
                }
                if paired {
                    self.paired_again(ieee);
                }
                // First: the device may read the coordinator's node
                // descriptor at once.
                self.mfr_joined(ieee, false, now);
                self.new_address(Some(ieee), nwk, Some(ieee));
                self.admin.paths.lock().unwrap().rejoined(nwk);
                if matches!(kind, JoinKind::SecuredRejoin | JoinKind::TcRejoin) {
                    self.admin.health.lock().unwrap().rejoined(ieee, nwk, kind == JoinKind::TcRejoin);
                }
                self.engine.on_join(ieee, nwk, kind, now);
            }
            CoordEvent::DeviceAuthorized { ieee, nwk, result } => {
                if result == 2 {
                    warn!("app: link key verification of {ieee:016x} (0x{nwk:04X}) failed");
                }
                if !self.removed.contains(ieee) {
                    self.engine.on_authorized(ieee, nwk, now);
                }
            }
            CoordEvent::JoinDenied { ieee, nwk, kind } => {
                warn!("app: {kind:?} of {ieee:016x} (0x{nwk:04X}) denied, joining {}", if self.permit_left == 0 { "closed" } else { "open" });
                self.engine.on_join_denied(ieee, nwk, kind, self.permit_left == 0, now);
            }
            // The device stays (unavailable with the reason `left` until it
            // is heard again, unless it said it rejoins or only aged out of
            // the NCP's child table); removal stays the operator's
            // (`devices/remove`).
            CoordEvent::DeviceLeft { ieee, nwk, rejoin, aged_out } => {
                info!("app: device {ieee:016x} (0x{nwk:04X}) {}, rejoin {rejoin:?}", if aged_out { "aged out" } else { "left" });
                let removed = self.removed.contains(ieee);
                if !aged_out && rejoin != Some(true) {
                    self.admin.paths.lock().unwrap().forget(nwk);
                }
                let who = Some(ieee).filter(|i| *i != 0).or_else(|| self.engine.device_by_nwk(nwk).and_then(|d| d.ieee()));
                if let Some(who) = who {
                    self.admin.health.lock().unwrap().left(who, rejoin, aged_out);
                }
                self.engine.on_leave(ieee, nwk, rejoin, removed, aged_out, now);
            }
            CoordEvent::ChildPoll { ieee, nwk, frame_pending } => self.engine.on_child_poll(ieee, nwk, frame_pending, now),
            CoordEvent::RouteRecord { src, relays } => {
                let route = {
                    let mut p = self.admin.paths.lock().unwrap();
                    p.route_record(src, &relays);
                    p.route_of(src).and_then(|r| r.0)
                };
                if let (Some(r), Some(ieee)) = (route, self.engine.device_by_nwk(src).and_then(|d| d.ieee())) {
                    self.admin.health.lock().unwrap().route(ieee, src, r);
                }
            }
            CoordEvent::Gp(e) => self.engine.on_gp_event(*e, now),
            CoordEvent::NetworkState(c) => {
                let state = match c {
                    NetChange::Down => "down",
                    NetChange::Forming => "forming",
                    NetChange::Up => "up",
                    NetChange::Leaving => "leaving",
                };
                self.engine.network_event(serde_json::json!({"topic": "network_state", "state": state}));
            }
            // The host core's remaining time decides (see `observe_permit`).
            CoordEvent::PermitJoin { .. } => {}
            CoordEvent::ScanProgress { done, total, .. } => self.admin.scan_progress(done, total),
            CoordEvent::Progress { id, p } => self.outcome(id, p.into(), now),
            CoordEvent::Done { id, t } => self.outcome(id, t.into(), now),
            CoordEvent::Session(s) => match *s {
                // The zigbee-rs NCP reports when the trust center sees a new
                // device use its network key (0.1.5: at its first
                // announcement): the interview waits for it, at most as
                // long as zigbee-herdsman's ZRHP adapter waits; EZSP's
                // devices are interviewed at their join, as before.
                SessionEvent::Up { info, caps, .. } => {
                    self.engine.cfg.authorize_wait_ms = (caps.backend == BackendKind::Zrhp).then_some(AUTHORIZE_WAIT_MS);
                    self.register(&info)
                }
                // The NCP's network is unknown until the next session's
                // ownership report.
                SessionEvent::Down | SessionEvent::Incompatible => self.records.observe(None),
            },
            CoordEvent::Ownership(o) => self.records.reported(&o, &self.engine.transport.status()),
            CoordEvent::Dropped { events } => warn!("app: {events} coordinator events lost"),
        }
    }

    /// A frame for the link health ([`crate::health`]): a unicast of a
    /// Zigbee device the engine knows, with its path and measured hop as
    /// the passive map has them now.
    fn health_frame(&mut self, i: &hub_devices::transport::ApsIndication) {
        let unicast = !i.broadcast && i.group.is_none() && crate::paths::announced(i).is_none();
        if !unicast || i.src_nwk == 0 || i.src_nwk >= 0xFFF8 {
            return;
        }
        let Some(ieee) = self.engine.device_by_nwk(i.src_nwk).and_then(|d| d.ieee()) else { return };
        let (route, link) = self.admin.paths.lock().unwrap().route_of(i.src_nwk).unwrap_or((None, None));
        // Z-Stack's ZDO frames carry no LQI (the backend says 0, RSSI unknown).
        let lqi = Some(i.lqi).filter(|q| *q > 0 || i.rssi().is_some());
        self.admin.health.lock().unwrap().frame(ieee, i.src_nwk, lqi, i.rssi(), link, route);
    }

    /// Once a second: the delivery outcomes into the link health (with
    /// `health-extras`: whether the radio is idle, the light scan waits for
    /// it); once a minute the health judged again (its events) and the
    /// hourly sample and the light scan when due.
    #[inline(never)]
    #[cfg_attr(not(feature = "health-extras"), allow(unused_variables))]
    fn health_tick(&mut self, ready: bool) {
        let deliveries = self.engine.transport.take_deliveries();
        if !deliveries.is_empty() {
            let who: Vec<(u64, bool)> = deliveries
                .into_iter()
                .filter_map(|(dst, ok)| {
                    let ieee = match dst {
                        hub_coord::ApsDst::Ieee(i) => i,
                        hub_coord::ApsDst::Nwk(n) => self.engine.device_by_nwk(n)?.ieee()?,
                        hub_coord::ApsDst::Group(_) => return None,
                    };
                    Some((ieee, ok))
                })
                .collect();
            let mut h = self.admin.health.lock().unwrap();
            for (ieee, ok) in who {
                h.delivery(ieee, ok);
            }
        }
        #[cfg(feature = "health-extras")]
        {
            // A device OTA transfer has nothing in flight between its
            // blocks, but the next one is due any moment.
            #[cfg(feature = "ota")]
            let ota = self.ota.transferring();
            #[cfg(not(feature = "ota"))]
            let ota = false;
            let idle = ready
                && self.permit_left == 0
                && self.admin.jobs_running() <= 1
                && self.engine.transport.aps_in_flight() == 0
                && !ota
                && crate::selfupdate::LOCK.holder().is_none();
            self.admin.idle.store(idle, Ordering::Relaxed);
        }
        if !self.t0.elapsed().as_secs().is_multiple_of(self.cfg.health_eval_s.max(1)) {
            return;
        }
        let st = self.engine.transport.status();
        let channel = st.network.as_ref().map(|n| n.channel);
        let engine = &self.engine;
        let events = {
            let mut h = self.admin.health.lock().unwrap();
            h.retain(|ieee| engine.device(&hub_devices::hub::zigbee_id(ieee)).is_some());
            h.evaluate(channel)
        };
        for ev in events {
            self.engine.app_event_text("network", ev);
        }
        #[cfg(feature = "health-extras")]
        self.health_jobs(ready, &st);
    }

    /// The hourly sample and the light scan when due (each counts once its
    /// job started).
    #[cfg(feature = "health-extras")]
    fn health_jobs(&mut self, ready: bool, st: &hub_coord::CoordStatus) {
        if !ready || st.network_state != NetState::Up {
            return;
        }
        let out = self.job_out();
        let (sample, light) = {
            let h = self.admin.health.lock().unwrap();
            let scan = st.caps.as_ref().is_some_and(|c| c.radio.energy_scan);
            (h.sample_due(), scan && h.light_scan_due())
        };
        let aps = &self.engine.transport.counters;
        let aps = (aps.delivered, aps.not_delivered);
        if sample {
            self.admin.health_sample(&self.net, out.clone(), aps);
        }
        if light {
            self.admin.light_scan(&self.net, out);
        }
    }

    /// Delivery of a job's results to the app thread.
    fn job_out(&self) -> admin::Out {
        let jobs = Mutex::new(self.jobs.clone());
        Arc::new(move |o| {
            let _ = jobs.lock().unwrap().send(Input::Admin(o));
        })
    }

    /// `ieee` uses `nwk`: the passive map forgets the path of the address
    /// it had (not for a frame without a short source: Z-Stack's 0xFFFE,
    /// ZRHP's 0xFFFF). `announced`: a join or a Device_annce, where the
    /// engine's record has the address it had too (a conflict resolved
    /// without a rejoin, an NCP that names no source IEEE: EmberZNet).
    fn new_address(&mut self, ieee: Option<u64>, nwk: u16, announced: Option<u64>) {
        let cached = ieee.and_then(|ieee| self.engine.transport.nwk.insert(ieee, nwk));
        let known = announced.and_then(|ieee| self.engine.device(&hub_devices::hub::zigbee_id(ieee))?.nwk());
        if nwk >= 0xFFF8 {
            return;
        }
        for old in [cached, known].into_iter().flatten().filter(|old| *old != nwk) {
            self.admin.paths.lock().unwrap().forget(old);
        }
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
        settle(&mut self.engine, now);
        self.resume_requests();
    }

    /// Continues the automation runs that wait for their request action
    /// once no control request is open: with the request's result (known
    /// at once, deferred, or none for a device command, as before); then
    /// answers the `automations/run` requests that waited for them.
    fn resume_requests(&mut self) {
        loop {
            let keys = self.automations.waiting_requests();
            self.request_results.retain(|(k, _)| keys.contains(k));
            for key in &keys {
                // Taken before the session's frames are sent.
                if let Some(r) = self.api.take_result(&mut self.engine, AUTOMATIONS_SESSION, *key) {
                    self.request_results.push((*key, r));
                }
            }
            if keys.is_empty() || self.engine.transport.controls_open() {
                break;
            }
            for key in keys {
                let i = self.request_results.iter().position(|(k, _)| *k == key);
                let r = i.map_or(Ok(serde_json::Value::Null), |i| self.request_results.swap_remove(i).1);
                self.with_automations(|a, w, clk| a.request_result(key, r, w, clk));
            }
        }
        if self.run_answers.is_empty() {
            return;
        }
        let (ready, waiting): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.run_answers).into_iter().partition(|(_, _, run)| !self.automations.pending(*run));
        self.run_answers = waiting;
        for (sid, id, run) in ready {
            let v = self.automations.run_result(run);
            self.send(sid, &hub_devices::api::ServerMessage::ok(id, v).to_text());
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
                let auth = serde_json::json!({"type": "auth", "token": self.api.token()}).to_string();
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
                        self.deliver(sid, frame, now);
                    }
                }
            }
            Input::Disconnect(sid) => self.drop_session(sid),
            Input::Admin(out) => match out {
                JobOut::Reply(sid, frame) => self.send_owned(sid, frame),
                JobOut::Event(body) => self.engine.network_event(body),
                JobOut::Groups(list) => {
                    self.engine.zg_replace_groups(&list, now);
                    info!("app: {} groups from the restored backup", self.engine.zg.groups.len());
                }
                // A network formed, reset or restored: the removed devices
                // are forgotten with the state the operator replaced.
                JobOut::Reimport => {
                    self.imported_in = None;
                    self.import_retry = None;
                    self.import_gen = self.import_gen.wrapping_add(1);
                    self.removed.clear_all();
                    // Another network (reset, form, restore, import): its
                    // devices' addresses are new.
                    self.admin.paths.lock().unwrap().clear();
                    self.admin.health.lock().unwrap().clear();
                }
                JobOut::Import(b) => self.apply_import(*b, now),
            },
            Input::Shutdown => {}
        }
    }

    /// A request of an authenticated session. Bulk uploads keep their
    /// base64 in the frame ([`Head::bulk`]); any other request is parsed
    /// once, its frame dropped, and routed by its top-level `type`
    /// ([`Runner::route`]).
    #[inline(never)]
    fn request(&mut self, sid: SessionId, text: String, now: Millis) {
        #[cfg(feature = "ota")]
        if let Some(frame) = self.ota.block_data_text(sid, &text) {
            drop(text);
            return self.send_owned(sid, frame);
        }
        if let Some(c) = self.catalog.as_mut()
            && let Some((id, r)) = ApiExtension::<CoordTransport>::request_text(c, &mut self.engine, &text, now)
        {
            drop(text);
            return self.send_owned(sid, result(id, r));
        }
        let head = match Head::parse(&text) {
            Ok(head) => head,
            Err(m) => return self.send_owned(sid, m.into_text()),
        };
        drop(text);
        self.route(sid, head, now);
    }

    /// Where a request goes, by its `type`: the OTA server, a hook (or an
    /// optional service this build lacks), the maintenance requests, the
    /// automations, the app's checks before the engine's own requests,
    /// then the engine with the catalog.
    #[inline(never)]
    fn route(&mut self, sid: SessionId, head: Head, now: Millis) {
        let ty = head.ty.as_str();
        #[cfg(feature = "ota")]
        if crate::ota::TYPES.contains(&ty) {
            let frame = self.ota_request(sid, &head, now);
            return self.send_owned(sid, frame);
        }
        if let Some(frame) = self.hook_request(&head) {
            return self.send_owned(sid, frame);
        }
        if admin::TYPES.contains(&ty) {
            if matches!(ty, "hub/reboot" | "hub/mode/set") {
                self.registry.flush(&*self.records, &mut self.engine, now, true);
                self.last.flush(&*self.records, &self.engine, now, true);
                self.removed.flush(&*self.records, now);
            }
            for frame in self.admin_request(sid, &head, now) {
                self.send_owned(sid, frame);
            }
            return;
        }
        if ty.starts_with("automations/")
            && let Some(r) = {
                self.automations.free_heap = self.cfg.platform.as_ref().and_then(|p| p.data_heap_free());
                match self.automations_refused(ty) {
                    Some(e) => Some(Err(e)),
                    None => self.with_automations(|a, w, clk| a.request(ty, &head.v, w, clk)),
                }
            }
        {
            // A run waiting for its request action (or deferred behind
            // one) answers once it goes on, as it did when the result
            // was known in place.
            if ty == "automations/run"
                && let Ok(v) = &r
                && let Some(run) = v["run"].as_u64().map(|r| r as u32).filter(|r| self.automations.pending(*r))
            {
                self.run_answers.push((sid, head.id, run));
                self.pump_automations();
                return;
            }
            self.send_owned(sid, result(head.id, r));
            self.pump_automations();
            return;
        }
        if let Some(e) = join_refused(&head.v, &*self.records, &self.cfg) {
            return self.send_owned(sid, result(head.id, Err(e)));
        }
        if ty == "devices/remove"
            && let Some(frame) = self.remove_stored(&head)
        {
            return self.send_owned(sid, frame);
        }
        let changed = matches!(ty, "definitions/upload" | "definitions/delete");
        let ext: &mut dyn ApiExtension<CoordTransport> = match self.catalog.as_mut() {
            Some(c) => c,
            None => &mut self.no_catalog,
        };
        for frame in self.api.handle_head(&mut self.engine, sid, head, now, Some(ext)) {
            self.deliver(sid, frame, now);
        }
        if changed {
            self.registry.definitions_changed(now);
        }
    }

    /// Once a minute, the least of the app thread's stack ever left (the
    /// platform's high-water mark): a warning the first time it is below
    /// [`STACK_LOW`]. `tools/check-gateway-stacks.sh` sizes the deepest
    /// paths in CI; the calls through trait objects it estimates.
    fn stack_tick(&mut self) {
        if self.stack_low || !self.t0.elapsed().as_secs().is_multiple_of(60) {
            return;
        }
        let Some(left) = self.cfg.platform.as_ref().and_then(|p| p.stack_high_water()) else {
            return;
        };
        if left < STACK_LOW {
            self.stack_low = true;
            warn!(
                "app: {left} B of the app thread's {} B stack never used: a deeper path would run past its end",
                self.cfg.stack_size
            );
        }
    }

    /// Devices whose record the store refused (`storage full`): the
    /// warning `not_saved` (shown with the device) and an event (topic
    /// `network`, `store_refused` with the `device`); cleared once the
    /// record is taken.
    fn note_unsaved(&mut self) {
        for (id, on) in self.registry.take_unsaved() {
            if self.engine.set_warning(&id, hub_devices::persist::NOT_SAVED, on) && on {
                self.engine.network_event(serde_json::json!({"topic": "store_refused", "device": id}));
            }
        }
    }

    /// The host store filling up, not opened or its compactions stuck: an
    /// event (topic `network`, `store`) when its state changes (`ok`,
    /// `almost_full` from 80 %, `full`, `unavailable` and `error` with the
    /// `error`), a log line when it is not `ok`.
    fn store_tick(&mut self) {
        let j = self.records.stats();
        let state = crate::backend::store_state(&j, self.store_state);
        let was = self.store_state.replace(state);
        if was == Some(state) || (was.is_none() && state == "ok") {
            return;
        }
        let mut ev = serde_json::json!({"topic": "store", "state": state, "fill_pct": j.fill_pct()});
        if let Some(e) = j.unavailable {
            warn!("host store unavailable ({e}): RAM only, what is paired now is lost at the next restart");
            ev["error"] = e.into();
        } else if let Some(e) = crate::backend::store_error(&j) {
            warn!("host store {e}: records that would take the room kept for compacting are refused");
            ev["error"] = e.into();
        } else if state != "ok" {
            warn!("host store {state}: {} of {} bytes ({} %)", j.used_bytes, j.capacity_bytes, j.fill_pct());
        }
        self.engine.network_event(ev);
    }

    /// `devices/remove` of a device the engine lacks whose record is stored
    /// but not loaded (it could not be read or decoded, the engine holds
    /// its limit): `not_found` saying so; with `force` its stored record
    /// and last values are deleted, and it is not imported from the NCP
    /// again unless it is paired again.
    #[inline(never)]
    fn remove_stored(&mut self, head: &Head) -> Option<String> {
        let (id, v) = (head.id, &head.v);
        let device = v["device"].as_str()?;
        if v["cancel"] == true || self.engine.device(device).is_some() {
            return None;
        }
        let why = self.registry.unloaded_device(device)?;
        let r = if v["force"] != true {
            Err(hub_devices::hub::ApiError::new("not_found", format!("{device} is stored but not loaded ({why}); force deletes its stored record, and the device is asked to leave when it is heard")))
        } else {
            self.registry.forget(&*self.records, device).map_err(|e| hub_devices::hub::ApiError::new("failed", e)).map(|()| {
                info!("app: the stored record of {device}, not loaded, deleted");
                if let Some(ieee) = device.strip_prefix("zb:").and_then(|h| u64::from_str_radix(h, 16).ok()) {
                    self.removed.add(ieee);
                }
                serde_json::json!({"status": "removed"})
            })
        };
        Some(match r {
            Ok(v) => hub_devices::api::ServerMessage::ok(id, v),
            Err(e) => hub_devices::api::ServerMessage::err(id, e),
        }
        .to_text())
    }

    /// An `ota/*` request's result frame.
    #[cfg(feature = "ota")]
    fn ota_request(&mut self, sid: SessionId, head: &Head, now: Millis) -> String {
        let (id, ty) = (head.id, head.ty.as_str());
        // A job and a device's policy are network records (see `ota`).
        if matches!(ty, "ota/start" | "ota/devices/policy")
            && let Some(e) = self.registry_read_only()
        {
            return hub_devices::api::ServerMessage::err(id, e).to_text();
        }
        match self.ota.request(&mut self.engine, &*self.records, sid, ty, &head.v, now) {
            Ok(r) => r.frame(id),
            Err(e) => hub_devices::api::ServerMessage::err(id, e).to_text(),
        }
    }

    /// The OTA server: client commands, paced responses, persistence and
    /// the streams' block requests.
    #[cfg(feature = "ota")]
    fn pump_ota(&mut self, now: Millis) {
        self.ota.frames(&mut self.engine, now);
        self.ota.poll(&mut self.engine, &*self.records, now);
        // Streams of sessions that are gone wait for a client.
        let sinks = &self.sinks;
        self.ota.prune(|sid| sinks.contains_key(&sid), now);
        for (sid, frame) in self.ota.outbox() {
            self.send_owned(sid, frame);
        }
    }

    /// The remote radio's link of the backend the app runs on.
    #[cfg(feature = "remote-radio")]
    fn set_remote(&mut self, kind: hub_coord::BackendKind, remote: Option<hub_link::TcpLink>) {
        self.admin.remote = remote.clone();
        self.engine.transport.remote = remote.clone();
        self.remote = remote.map(|l| (kind, l));
        self.radio_tick();
    }

    /// `hub/info` `radio` of a remote radio (its state, a warning), once a
    /// second; also samples the backend's protocol errors for the warning.
    #[cfg(feature = "remote-radio")]
    fn radio_tick(&mut self) {
        let Some((kind, l)) = &self.remote else { return };
        let v = crate::radio::info_json(&l.status(), *kind);
        self.set_infos([("radio", v)]);
    }

    /// `hub/info` `maintenance`: the admin features and the hooks'
    /// (`ncp_up`: the NCP session has been up, with `caps`).
    fn set_maintenance(&mut self, ncp_up: bool, caps: Option<&hub_coord::Capabilities>) {
        let mut f = self.admin.features(ncp_up, caps);
        f.extend(self.hooks.iter().filter_map(|h| h.feature()));
        self.set_infos([("maintenance", f.into())]);
    }

    /// Sets `hub/info` fields; the changed ones are announced
    /// (`hub_updated`, topic `network`).
    fn set_infos<const N: usize>(&mut self, fields: [(&'static str, serde_json::Value); N]) {
        let mut changed = serde_json::Map::new();
        for (k, v) in fields {
            if self.api.set_info(k, v.clone()) {
                changed.insert(k.into(), v);
            }
        }
        if !changed.is_empty() {
            changed.insert("topic".into(), "hub_updated".into());
            self.engine.network_event(serde_json::Value::Object(changed));
        }
    }

    /// A request of a [`RequestHook`] (by its type's prefix), or of an
    /// optional service this build lacks: the result frame; `None` for
    /// other requests.
    fn hook_request(&mut self, head: &Head) -> Option<String> {
        let ty = head.ty.as_str();
        let Some(h) = self.hooks.iter_mut().find(|h| ty.starts_with(h.prefix())) else {
            return optional_missing(head);
        };
        Some(result(head.id, h.request(ty, &head.v)))
    }

    /// A maintenance request (`admin`), with what it may need from here.
    fn admin_request(&mut self, sid: SessionId, head: &Head, now: Millis) -> Vec<String> {
        if head.ty.starts_with("network/registry/") {
            return vec![self.registry_request(head, now)];
        }
        if head.ty.starts_with("network/manufacturer_code") {
            return vec![self.mfr_request(head, now)];
        }
        let engine = &self.engine;
        let known = || {
            engine
                .devices()
                .filter_map(|d| {
                    Some(crate::topology::Known {
                        ieee: d.ieee()?,
                        nwk: d.nwk(),
                        id: d.id.clone(),
                        name: d.user_name.clone().or_else(|| d.model()),
                        router: d.ident().logical_type() == Some(hub_devices::zdo::LogicalType::Router),
                        end_device: d.ident().logical_type() == Some(hub_devices::zdo::LogicalType::EndDevice),
                    })
                })
                .collect()
        };
        let status = self.status.clone();
        let sessions = self.sinks.len();
        let inbound = self.inbound.stats();
        let mfr = self.mfr.json(now);
        let app_facts = || {
            let a = status.lock().unwrap().clone();
            #[cfg_attr(not(feature = "cold-data"), allow(unused_mut))]
            let mut v = serde_json::json!({
                "devices": a.devices,
                "sessions": sessions,
                "restored": a.restored,
                "imported": a.imported,
                "registry_writes": a.registry_writes,
                "registry_errors": a.registry_errors,
                "registry_pending": a.registry_pending,
                "registry_unreadable": a.registry_unreadable.0,
                "registry_unreadable_keys": a.registry_unreadable.1.iter().map(|(k, why)| [k, why]).collect::<Vec<_>>(),
                // Kept last values: [states restored, records written, bytes, errors].
                "last_values": [a.last_values.0, a.last_values.1, a.last_values.2, a.last_values.3],
                "aps": {"accepted": a.aps.accepted, "busy": a.aps.busy, "failed": a.aps.failed,
                    "delivered": a.aps.delivered, "not_delivered": a.aps.not_delivered, "unconfirmed": a.aps.unconfirmed},
                // API 1.11: the clients' request bytes waiting for the app.
                "inbound": {"queued": inbound.queued, "high_water": inbound.high_water, "refused": inbound.refused},
                // The coordinator's manufacturer code (LUMI joins).
                "manufacturer_code": mfr,
            });
            // A catalog store the firmware expected and the app does not have.
            if let Some(why) = &a.catalog_unavailable {
                v["catalog_unavailable"] = why.as_str().into();
            }
            // API 1.11, without PSRAM: devices whose interview knowledge is
            // in RAM, the cache, the records read back.
            #[cfg(feature = "cold-data")]
            if let Some(k) = a.knowledge {
                v["knowledge"] = serde_json::json!({
                    "in_ram": k.resident, "cache": k.cache, "loads": k.loads, "reads": k.reads,
                    "failed": k.failed, "evictions": k.evictions,
                });
            }
            v
        };
        // The engine's order (by id, `zb:` and the IEEE in hex) keeps pages
        // stable.
        let members = || {
            engine
                .devices()
                .filter_map(|d| {
                    Some(crate::health::Member {
                        ieee: d.ieee()?,
                        id: d.id.clone(),
                        role: match d.ident().logical_type() {
                            Some(hub_devices::zdo::LogicalType::Router) => "router",
                            Some(hub_devices::zdo::LogicalType::EndDevice) => "end_device",
                            _ => "unknown",
                        },
                        sleepy: d.sleepy(),
                        available: d.available,
                    })
                })
                .collect::<Vec<_>>()
        };
        let aps = (self.engine.transport.counters.delivered, self.engine.transport.counters.not_delivered);
        let out = self.job_out();
        let st = self.engine.transport.status();
        let preview = |d: &hub_devices::hub::import::ImportedDevice| engine.preview_import(d);
        let ctx = admin::Ctx {
            records: &self.records,
            status: &st,
            net: &self.net,
            preview: &preview,
            api: &mut self.api,
            known: &known,
            app_facts: &app_facts,
            members: &members,
            aps,
            store_state: self.store_state,
            out,
            now_s: hub_devices::device::ts(now),
        };
        self.admin.handle(ctx, sid, head)
    }

    fn send(&mut self, sid: SessionId, frame: &str) {
        if sid == AUTOMATIONS_SESSION {
            // A command result that followed later.
            if let Some((id, r)) = reply(frame) {
                self.automations.command_result(id, r.map(|_| ()));
            }
            return;
        }
        if self.outboxes.contains_key(&sid) {
            self.hold(sid, frame.to_string());
        } else if let Some(sink) = self.sinks.get_mut(&sid)
            && !sink.send(frame)
        {
            self.drop_session(sid);
        }
    }

    /// [`send`](Self::send) of a frame the caller no longer needs.
    fn send_owned(&mut self, sid: SessionId, frame: String) {
        if sid == AUTOMATIONS_SESSION {
            return self.send(sid, &frame);
        }
        if self.outboxes.contains_key(&sid) {
            self.hold(sid, frame);
        } else if let Some(sink) = self.sinks.get_mut(&sid)
            && !sink.send_owned(frame)
        {
            self.drop_session(sid);
        }
    }

    fn deliver(&mut self, sid: SessionId, frame: Frame, now: Millis) {
        match frame {
            Frame::Text(t) => self.send_owned(sid, t),
            Frame::Snapshot(snap) => {
                if let Some(p) = self.sinks.get(&sid).and_then(|s| s.pieces()) {
                    // A client subscribing again and again while it reads
                    // nothing holds a device list each time (the one being
                    // sent does not count).
                    let out = self.outboxes.entry(sid).or_default();
                    let cost = if out.items.is_empty() { 0 } else { snap.held_bytes() };
                    out.held += cost;
                    if out.held > p.held {
                        warn!("api: session {sid}: {} B held behind its snapshot, dropping it", out.held);
                        self.drop_session(sid);
                        return;
                    }
                    out.items.push_back(Queued::Snapshot(snap, cost));
                    self.pump_outboxes(now);
                } else {
                    let text = snap.render(&mut self.engine, now);
                    self.send_owned(sid, text);
                }
            }
        }
    }

    /// A frame behind a snapshot still being sent.
    fn hold(&mut self, sid: SessionId, frame: String) {
        let limit = self.sinks.get(&sid).and_then(|s| s.pieces()).map_or(0, |p| p.held);
        let Some(out) = self.outboxes.get_mut(&sid) else { return };
        out.held += frame.len();
        if out.held > limit {
            warn!("api: session {sid}: {} B held behind its snapshot, dropping it", out.held);
            self.drop_session(sid);
            return;
        }
        out.items.push_back(Queued::Frame(frame));
    }

    /// Sends what the sinks of snapshots in progress can take now.
    fn pump_outboxes(&mut self, now: Millis) {
        let sids: Vec<SessionId> = self.outboxes.keys().copied().collect();
        for sid in sids {
            let (Some(sink), Some(out)) = (self.sinks.get_mut(&sid), self.outboxes.get_mut(&sid)) else {
                self.drop_session(sid);
                continue;
            };
            let Some(p) = sink.pieces() else {
                self.drop_session(sid);
                continue;
            };
            let mut ok = true;
            while ok {
                match out.items.front_mut() {
                    None => break,
                    Some(Queued::Frame(f)) => {
                        let backlog = sink.backlog();
                        if backlog > 0 && (backlog > p.backlog || backlog + f.len() > p.held) {
                            break;
                        }
                        let Some(Queued::Frame(f)) = out.items.pop_front() else { unreachable!() };
                        out.held -= f.len();
                        ok = sink.send_owned(f);
                    }
                    Some(Queued::Snapshot(snap, cost)) => {
                        if sink.backlog() > p.backlog {
                            break;
                        }
                        let cost = *cost;
                        match snap.next_piece(&mut self.engine, now, p.size) {
                            Some((piece, last)) => {
                                ok = sink.send_piece(piece, !out.started, last);
                                out.started = !last;
                                if last {
                                    out.items.pop_front();
                                    out.held -= cost;
                                }
                            }
                            None => {
                                out.items.pop_front();
                                out.held -= cost;
                                out.started = false;
                            }
                        }
                    }
                }
            }
            if !ok {
                self.drop_session(sid);
            } else if out.items.is_empty() {
                self.outboxes.remove(&sid);
            }
        }
    }

    /// `hub/link/start` from session `sid` (not authenticated): it waits
    /// for the hub's button, answered by [`Self::link_tick`].
    fn link_start(&mut self, sid: SessionId, id: u64) {
        use hub_core::link::Start;
        let Some(link) = self.cfg.link.clone() else {
            let e = hub_devices::hub::ApiError::new(
                "unsupported",
                "this hub has no link button: read the API token where the hub keeps it (the console's `token`, the data directory's `token`)",
            );
            return self.send_owned(sid, result(id, Err(e)));
        };
        if !self.sinks.get(&sid).is_some_and(|s| s.may_link()) {
            let e = hub_devices::hub::ApiError::new(
                "forbidden",
                "only a device on the hub's own network (its subnet) may ask, a browser from the hub's own page (its address or its .local name): from another subnet or VLAN read the token on the hub's console (`token`) or in its web UI",
            );
            return self.send_owned(sid, result(id, Err(e)));
        }
        let (ended, started) = link.start(sid);
        if let Some(e) = ended {
            self.link_answer(e);
        }
        let conflict = |retry_ms: u64| {
            hub_devices::hub::ApiError::new(
                "conflict",
                format!(
                    "another client asked for the token at the same time, so none gets it: try again in {} s",
                    retry_ms.div_ceil(1000)
                ),
            )
        };
        match started {
            Start::Waiting { left_ms } => {
                warn!(
                    "api: session {sid} asks for the API token: hold the hub's button 3-10 s within {} s to give it (or `link confirm` on the console)",
                    left_ms / 1000
                );
                self.link_request = Some((sid, id));
                // The asking page knows the hub waits for its request (not
                // another client's) before it says to hold the button.
                self.send_owned(sid, serde_json::json!({"type": "link_waiting", "id": id, "left_s": left_ms / 1000}).to_string());
            }
            Start::Busy => {
                let e = hub_devices::hub::ApiError::new("busy", "this connection waits for the hub's button already");
                self.send_owned(sid, result(id, Err(e)));
            }
            Start::Conflict { voided, retry_ms } => {
                // Logged when it voids a waiting request (not for each
                // request refused meanwhile).
                if let Some(v) = voided {
                    warn!("api: session {sid} asks for the API token while session {v}'s request waited: neither counts for {} s", retry_ms / 1000);
                    if let Some((s, rid)) = self.link_request.take_if(|(s, _)| *s == v) {
                        self.send_owned(s, result(rid, Err(conflict(retry_ms))));
                    }
                }
                self.send_owned(sid, result(id, Err(conflict(retry_ms))));
            }
        }
    }

    /// Answers the `hub/link/start` that ended: the token once the hub's
    /// button granted it.
    fn link_answer(&mut self, (sid, outcome): (SessionId, hub_core::link::Outcome)) {
        use hub_core::link::Outcome;
        let Some((s, id)) = self.link_request.take_if(|(s, _)| *s == sid) else { return };
        let r = match outcome {
            Outcome::Granted => {
                warn!("api: the API token given to session {s} (the hub's button)");
                Ok(serde_json::json!({"token": self.api.token()}))
            }
            Outcome::TimedOut => Err(hub_devices::hub::ApiError::new("timeout", "nobody held the hub's button in time: ask again")),
            Outcome::Voided => {
                warn!("api: session {s}'s request for the token came during the hold: voided");
                Err(hub_devices::hub::ApiError::new(
                    "conflict",
                    "the request came while the hub's button was already held, so it does not count: try again in a minute",
                ))
            }
        };
        self.send_owned(s, result(id, r));
    }

    /// Each second: the `hub/link/start` that ended.
    fn link_tick(&mut self) {
        if let Some(e) = self.cfg.link.as_ref().and_then(|l| l.ended()) {
            self.link_answer(e);
        }
    }

    fn drop_session(&mut self, sid: SessionId) {
        if let Some(l) = &self.cfg.link {
            l.cancel(sid);
        }
        self.link_request.take_if(|(s, _)| *s == sid);
        if let Some(mut sink) = self.sinks.remove(&sid) {
            sink.close();
        }
        self.outboxes.remove(&sid);
        self.api.disconnect(sid);
        self.admin.session_closed(sid);
    }

    #[inline(never)]
    fn tick(&mut self) {
        let now = self.now();
        // While an import is applied, the records its restore opens load
        // right before its devices go in (`apply_import`).
        if !self.admin.import_holds() {
            self.check_registry(now);
        }
        let probe = self.t0.elapsed().as_secs().is_multiple_of(KEEPALIVE_S);
        let dead: Vec<SessionId> = self
            .sinks
            .iter_mut()
            .filter_map(|(sid, s)| (!s.alive() || (probe && !s.keepalive())).then_some(*sid))
            .collect();
        for sid in dead {
            self.drop_session(sid);
        }
        self.link_tick();
        let st = self.engine.transport.status();
        let ready = st.session == CoordSession::Ready;
        // Device traffic waits until the NCP's network is the records'
        // (`NcpNv` backends; always for ZRHP).
        let verified = self.records.verified();
        {
            let mut s = self.status.lock().unwrap();
            s.session_up = ready;
            s.network_up = ready && st.network_state == NetState::Up;
            s.jobs = self.admin.jobs_running();
        }
        self.store_tick();
        self.stack_tick();
        // The NCP health watchdog's resets go into the network log (its
        // count includes earlier runs').
        if let Some(w) = self.net.watchdog()
            && self.ncp_resets.replace(w.resets).is_some_and(|n| n != w.resets)
        {
            let reason = w.last_reason.map_or("", |r| r.as_str());
            self.engine.on_ncp_reset(self.engine.cfg.coordinator_ieee, reason, now);
            self.admin.health.lock().unwrap().ncp_reset();
        }
        let cookie = st.epoch;
        if ready && self.maintenance_for != cookie {
            self.maintenance_for = cookie;
            #[cfg(feature = "ota")]
            self.ota.set_asdu(st.caps.as_ref().map(|c| u32::from(c.max_asdu)));
            self.set_maintenance(true, st.caps.as_deref());
            // The hub endpoint's groups: as many as the NCP's group table holds.
            self.engine.cfg.hub_groups_max = st.caps.as_ref().and_then(|c| c.tables.multicast);
        }
        // Group memberships of the hub endpoint, once per NCP session.
        if self.registered && ready && verified && self.groups_for != cookie {
            self.groups_for = cookie;
            let n = self.engine.groups_resync(now);
            if n > 0 {
                info!("app: hub endpoint joined {n} groups");
            }
        }
        // Not while a migration imports its devices: the NCP's would all
        // be interviewed first.
        if self.registered && self.cfg.import_ncp_devices && ready && verified && !self.admin.import_holds() {
            self.import_ncp_devices(cookie);
        }
        self.refresh(ready && verified, now);
        #[cfg(feature = "remote-radio")]
        self.radio_tick();
        self.admin.clock_tick(&mut self.engine.cfg, now);
        self.admin.import_tick();
        // Background maintenance jobs report progress once a second.
        for ev in self.admin.progress_events() {
            self.engine.network_event(ev);
        }
        for h in &mut self.hooks {
            if let Some(ev) = h.event() {
                self.engine.network_event(ev);
            }
        }
        // Requests that waited for the records' decision in vain end.
        self.engine.transport.expire_waiting();
        self.mfr_pump(now);
        // Confirms first: the tick fails undeliverable requests at once.
        for (id, t) in self.engine.transport.take_done() {
            self.engine.on_outcome(id, t.into(), now);
        }
        self.health_tick(ready && verified);
        self.engine.tick(now);
        self.settled();
        self.with_automations(|a, w, clk| a.tick(w, clk));
        let now = self.now();
        if let Some(c) = self.catalog.as_mut()
            && self.registered
        {
            c.tick(&self.engine);
            c.poll(&mut self.engine, now);
        }
    }

    /// Catalog events to subscribers, changed catalog settings to the store.
    #[inline(never)]
    fn pump_catalog(&mut self) {
        let Some(c) = self.catalog.as_mut() else { return };
        let evs = std::mem::take(&mut c.events);
        if c.config_dirty {
            c.config_dirty = false;
            let v = c.cfg.to_json().to_string();
            if let Err(e) = kv::with(&*self.records, |s| s.put(CONFIG_KEY, v.as_bytes())) {
                warn!("catalog: saving the settings: {e}");
            }
        }
        if c.state_dirty {
            c.state_dirty = false;
            let v = c.state.to_json().to_string();
            if let Err(e) = kv::with(&*self.records, |s| s.put(crate::catalog::state::KEY, v.as_bytes())) {
                warn!("catalog: saving its state: {e}");
            }
        }
        for e in evs {
            for (sid, frame) in self.api.publish("catalog", e) {
                self.send(sid, &frame);
            }
        }
    }

    /// Every session: the coordinator IEEE (a restore may give the NCP the
    /// backup's: binds and the IAS CIE address follow it) and the NCP's
    /// board. Once per process, when the first session is up (the backend
    /// has registered the hub endpoint by then): the hub endpoint and the
    /// automations.
    fn register(&mut self, info: &NcpInfo) {
        if let Some(ieee) = info.ieee.map(u64::from_le_bytes) {
            if self.registered && ieee != self.engine.cfg.coordinator_ieee {
                warn!("app: coordinator now {ieee:016X} (was {:016X})", self.engine.cfg.coordinator_ieee);
            }
            self.engine.cfg.coordinator_ieee = ieee;
            self.status.lock().unwrap().coordinator_ieee = Some(ieee);
            self.set_infos([
                ("coordinator_ieee", format!("{ieee:016x}").into()),
                ("ncp_board", info.board.clone().into()),
                ("ncp_product", info.product.clone().into()),
                // The NCP's firmware as its backend names it (Z-Stack:
                // SYS_VERSION's product, build, MT version, transport).
                ("ncp_fw", info.fw.clone().into()),
            ]);
        }
        if self.registered {
            return;
        }
        self.registered = true;
        self.engine.cfg.hub_endpoint = self.cfg.endpoint.ep;
        info!("app: hub endpoint {} registered, coordinator {:016X}", self.cfg.endpoint.ep, self.engine.cfg.coordinator_ieee);
        self.with_automations(|a, w, clk| a.started(w, clk));
    }

    /// Once per NCP session: the NCP's devices are read
    /// ([`Self::own_outcome`] imports them).
    fn import_ncp_devices(&mut self, cookie: Option<u32>) {
        let Some(cookie) = cookie else { return };
        if self.imported_in == Some(cookie)
            || self.import.is_some()
            || self.import_retry.is_some_and(|(c, t)| c == cookie && Instant::now() < t)
        {
            return;
        }
        match self.engine.transport.submit_own(Request::DeviceInventory) {
            Ok(id) => self.import = Some((id, cookie, self.import_gen)),
            Err(e) => {
                warn!("app: NCP device inventory: {e}");
                self.import_retry = Some((cookie, Instant::now() + Duration::from_secs(30)));
            }
        }
    }

    /// The outcome of the app's own request (the device inventory): devices
    /// the NCP knows and the engine does not are added as if they had just
    /// joined (interview, then configure). A sleepy device answers when it
    /// next polls.
    fn own_outcome(&mut self, id: RequestId, o: Outcome, now: Millis) {
        if let Outcome::Done(t) = &o
            && self.mfr_outcome(id, t, now)
        {
            return;
        }
        let Some((_, cookie, generation)) = self.import.filter(|(r, ..)| *r == id) else { return };
        let Outcome::Done(t) = o else { return };
        self.import = None;
        match t {
            Terminal::Done(Reply::Inventory(inv)) => self.import_devices(&inv, cookie, generation, now),
            t => {
                match t {
                    Terminal::Refused(e) | Terminal::NotDelivered(e) | Terminal::Unknown(e) => {
                        warn!("app: NCP device inventory: {e}")
                    }
                    _ => warn!("app: NCP device inventory: no devices in the answer"),
                }
                self.import_retry = Some((cookie, Instant::now() + Duration::from_secs(30)));
            }
        }
        let ready = self.engine.transport.status().session == CoordSession::Ready && self.records.verified();
        self.refresh(ready, now);
    }

    /// The unknown states of restored devices are read once (the registry
    /// keeps devices, not live states), after the import of the NCP's
    /// devices, whose interviews go first, as before.
    fn refresh(&mut self, ready: bool, now: Millis) {
        if self.registered && !self.refreshed && ready && self.import.is_none() {
            self.refreshed = true;
            let n = self.engine.refresh_unknown(now);
            if n > 0 {
                info!("app: reading {n} unknown states of restored devices");
            }
        }
    }

    fn import_devices(&mut self, inv: &hub_coord::Inventory, cookie: u32, generation: u32, now: Millis) {
        if generation == self.import_gen {
            self.imported_in = Some(cookie);
        }
        let (mut added, mut removed, mut kept) = (0, 0, 0);
        for d in &inv.devices {
            let Some(nwk) = d.nwk.filter(|n| *n < 0xFFF8) else { continue };
            if self.engine.devices().any(|x| x.ieee() == Some(d.ieee)) {
                continue;
            }
            // Removed by the operator: back only when it joins.
            if self.removed.contains(d.ieee) {
                removed += 1;
                continue;
            }
            // Its stored record is not loaded: a device made now would
            // replace it (its name, its settings).
            if self.registry.unloaded_device(&hub_devices::hub::zigbee_id(d.ieee)).is_some() {
                kept += 1;
                continue;
            }
            self.engine.transport.nwk.insert(d.ieee, nwk);
            self.engine.on_device_joined(d.ieee, nwk, now);
            self.ncp_imported.insert(d.ieee);
            added += 1;
        }
        self.imported += added;
        self.removed_skipped += removed;
        if added > 0 || removed > 0 || kept > 0 || !inv.unsupported.is_empty() {
            info!(
                "app: imported {added} of {} NCP devices, {removed} removed ones and {kept} with a stored record not loaded skipped (not answered by the NCP: {:04X?})",
                inv.devices.len(),
                inv.unsupported
            );
        }
    }

    /// The Zigbee devices `devices/remove` removed: remembered, so that the
    /// coordinator's tables do not bring them back. Asked to leave just now
    /// (their answer is no reason to ask again).
    fn note_removed(&mut self, now: Millis) {
        for ieee in self.engine.take_removed() {
            info!("app: device {ieee:016x} removed: not imported from the NCP again unless it is paired again");
            self.removed.add(ieee);
            self.removed.ask_again(ieee, now);
            // Created again, it is no longer the import's.
            self.ncp_imported.remove(&ieee);
        }
    }

    /// A frame of a device the operator removed (its IEEE known: the
    /// frame's, or a Device_annce's): asked to leave again, the frame goes
    /// no further. A Device_annce while joining is open is the device paired
    /// again: no longer removed (see [`Removed`]).
    fn removed_heard(&mut self, i: &hub_devices::transport::ApsIndication, now: Millis) -> bool {
        let annce = i.profile == 0 && i.cluster == hub_devices::zdo::cluster::DEVICE_ANNCE;
        let announced = i.payload.get(3..11).filter(|_| annce).map(|b| u64::from_le_bytes(b.try_into().unwrap()));
        let Some(ieee) = announced.or(i.src_ieee).filter(|x| self.removed.contains(*x)) else {
            return false;
        };
        if annce && self.joining_open(now) {
            self.removed.clear(ieee);
            info!("app: removed device {ieee:016x} announced itself while joining was open: paired again");
            return false;
        }
        self.remove_again(ieee, i.src_nwk, if annce { "announce" } else { "frame" }, now);
        true
    }

    /// A device paired again (a new join, a rejoin or an announcement
    /// while joining is open): its stored record, if not loaded, is
    /// replaced by its new one.
    fn paired_again(&mut self, ieee: u64) {
        let id = hub_devices::hub::zigbee_id(ieee);
        if self.registry.release(&id) {
            info!("app: {id} paired again: its stored record, not loaded, is replaced");
        }
    }

    /// A removed device heard again (`via` a rejoin, an announcement, a
    /// frame) is asked to leave again, at most once a minute, and stays
    /// removed; a `removed_device_back` network event says so.
    fn remove_again(&mut self, ieee: u64, nwk: u16, via: &str, now: Millis) {
        if !self.removed.ask_again(ieee, now) {
            return;
        }
        warn!("app: removed device {ieee:016x} (0x{nwk:04X}) is back ({via}): asked to leave again");
        self.engine.transport.nwk.insert(ieee, nwk);
        self.engine.ask_to_leave(ieee, nwk, now);
        let device = hub_devices::hub::zigbee_id(ieee);
        self.engine.network_event(serde_json::json!({"topic": "removed_device_back", "device": device, "nwk": nwk, "via": via}));
    }

    /// A device created other than by the NCP device import (a device
    /// announcement, a migration import, the registry) is no longer
    /// removed.
    fn note_added(&mut self, events: &[hub_devices::hub::HubEvent]) {
        for e in events {
            if let hub_devices::hub::HubEvent::DeviceAdded(id) = e
                && let Some(ieee) = id.strip_prefix("zb:").and_then(|h| u64::from_str_radix(h, 16).ok())
                && !self.ncp_imported.contains(&ieee)
                && self.removed.clear(ieee)
            {
                info!("app: removed device {ieee:016x} is back");
            }
        }
    }

    /// Joining is open and a device was added while the internal heap is
    /// below [`AppConfig::join_min_free`]: joining closes, as opening it
    /// would have been refused (`low_memory`), and the event `join_closed`
    /// (topic `network`) says why. Opening checks the heap once; devices
    /// that join during the window are checked here. Devices restored at
    /// boot or imported are bounded by the device limit only.
    fn guard_joining(&mut self, events: &[hub_devices::hub::HubEvent], now: Millis) {
        let Some(min) = self.cfg.join_min_free else {
            return;
        };
        if self.engine.transport.permit_join_s() == 0
            || !events.iter().any(|e| matches!(e, hub_devices::hub::HubEvent::DeviceAdded(_)))
        {
            return;
        }
        let Some((free, _)) = self.cfg.platform.as_ref().and_then(|p| p.heap()) else {
            return;
        };
        if free >= min {
            return;
        }
        warn!("app: {free} B of internal RAM free, below {min} B: joining closed");
        let _ = self.engine.permit_join(0, None, false, false, now);
        let text = format!("{{\"topic\":\"join_closed\",\"reason\":\"low_memory\",\"free\":{free},\"min\":{min}}}");
        self.engine.app_event_text("network", text);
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

    /// The devices and groups of a migration (`network/import`): into the
    /// engine (they appear with their entities), the registry written at
    /// once; the answer goes back to the import job.
    #[inline(never)]
    fn apply_import(&mut self, b: crate::migrate::Batch, now: Millis) {
        // A restore over records that were closed at the start (foreign,
        // unverified) opened them: their stored devices load first, so
        // that the imported ones replace or keep them, and not the other
        // way round at the next tick.
        self.check_registry(now);
        let mut a = crate::migrate::Applied::default();
        for d in &b.devices {
            match self.engine.import_device(d, b.mode, now) {
                Ok(action) => a.counts.add(action),
                Err(e) => {
                    warn!("app: import of {:016x}: {e}", d.ieee);
                    a.failed += 1;
                }
            }
            self.engine.transport.nwk.insert(d.ieee, d.nwk);
        }
        if b.remove_missing {
            let gone: Vec<String> = self
                .engine
                .devices()
                .filter(|d| d.ieee().is_some_and(|i| !b.devices.iter().any(|x| x.ieee == i)))
                .map(|d| d.id.clone())
                .collect();
            for id in &gone {
                self.engine.forget_device(id);
            }
            a.removed = gone.len();
        }
        a.groups = self.engine.zg_merge_groups(&b.groups, now);
        let errors = self.registry.errors;
        self.registry.flush(&*self.records, &mut self.engine, now, true);
        self.note_unsaved();
        let open = kv::with(&*self.records, |s| s.gate()) == hub_store::Gate::Open;
        a.stored = self.registry.loaded && open && self.registry.errors == errors;
        a.pending = self.engine.imported_pending();
        info!(
            "app: imported {} new, {} replaced, {} kept, {} failed, {} removed, {} groups (stored {})",
            a.counts.new, a.counts.replace, a.counts.keep, a.failed, a.removed, a.groups, a.stored
        );
        let _ = b.done.send(a);
    }

    /// `permit_join` events whoever opened or closed joining (API, console,
    /// an NCP event) and on expiry: NCP images need not send
    /// `EVT_PERMIT_JOIN_STATE` (the zigbee-rs NCP does not), so the event
    /// follows the host core's remaining time.
    fn observe_permit(&mut self) {
        let left = self.engine.transport.permit_join_s();
        if permit_changed(self.permit_left, left) {
            self.engine.network_event(serde_json::json!({"topic": "permit_join", "remaining_s": left}));
        }
        if self.permit_left > 0 && left == 0 {
            self.permit_closed_at = Some(self.now());
        }
        self.permit_left = left;
    }

    /// Joining is open, or closed less than [`JOIN_GRACE_MS`] ago: the
    /// events of a device that joined at the end of the window may come
    /// a little later.
    fn joining_open(&self, now: Millis) -> bool {
        self.engine.transport.permit_join_s() > 0 || self.permit_closed_at.is_some_and(|t| now.saturating_sub(t) < JOIN_GRACE_MS)
    }

    fn after_input(&mut self) {
        let now = self.now();
        self.settled();
        self.observe_permit();
        if !self.outboxes.is_empty() {
            self.pump_outboxes(now);
        }
        if self.catalog.as_ref().is_some_and(|c| c.needs_pump()) {
            self.pump_catalog();
        }
        #[cfg(feature = "ota")]
        self.pump_ota(now);
        self.with_automations(|a, w, clk| a.resume(w, clk));
        // Automations act on the events; what their commands change follows
        // in the next round (a few rounds here, the rest at the next input
        // or tick).
        for _ in 0..4 {
            self.engine.end_refused();
            let events = self.engine.drain_events();
            if events.is_empty() {
                break;
            }
            self.registry.note(&events, now);
            self.note_added(&events);
            self.mfr_events(&events, now);
            self.guard_joining(&events, now);
            self.last.note(&events, &self.engine);
            self.with_automations(|a, w, clk| a.observe(&events, w, clk));
            for (sid, frame) in self.api.pump_events(&mut self.engine, events) {
                self.send_owned(sid, frame);
            }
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

#[cfg(all(test, feature = "catalog-full"))]
mod stand_in_tests {
    use hub_devices::bankcat::BankCatalog;
    use hub_devices::held::Held;

    use super::*;

    fn bank() -> BankCatalog {
        let cbor = include_bytes!("../../zdefc/tests/golden/innr-sp120.cbor").to_vec();
        let item = zdefc::bank::Item::new("innr-sp120", cbor).unwrap();
        let b = zdefc::bank::build_bank(&[&item], &zdefc::bank::BankParams::default()).unwrap();
        BankCatalog::open(Held::from(b.bytes), || Box::new(zdef::bank::MinizInflate::new())).unwrap()
    }

    #[test]
    fn the_examples_are_decoded_only_without_a_bank() {
        let mut with_bank = StoreCatalog { bank: Some(bank()), ..Default::default() };
        stand_in(&mut with_bank, || panic!("examples decoded next to a bank"));
        assert!(with_bank.builtin.all().is_empty());

        let mut without = StoreCatalog::default();
        stand_in(&mut without, builtin_catalog);
        assert_eq!(without.builtin.all().len(), 12);
    }
}
