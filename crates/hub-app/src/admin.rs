//! Network and hub maintenance API (device-support 14.6, API 1.2): energy
//! scan with a channel recommendation, channel change, TX power, NCP
//! diagnostics, the network map, backup/restore (Open Coordinator Backup),
//! forming a network (a new one after a reset, or where the NCP has
//! none), and the hub's own settings (Wi-Fi,
//! API token, reboot, boot mode, system facts, log tail).
//!
//! Requests reach this module only from authenticated sessions. Everything
//! that talks to the NCP runs on one job thread at a time (the app thread
//! must keep serving events); its result frame and `network` events come
//! back through the app's input channel. Keys only appear in the backup
//! requests' answers (`network/backup` with keys, `network/backup/last`,
//! `network/backup/replaced`) to the requesting session and in the host
//! store, never in logs or other answers.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hub_coord::{
    BackendKind, Beacon, Capabilities, CoordError, CoordStatus, Diagnostics, EnergyChannel, FormParams, Kind, NetState, NetworkAdmin,
    NetworkOwnership, OwnershipModel, RegistryState, RestoreOptions,
};
use hub_devices::api::{ApiServer, ServerMessage, SessionId};
use hub_devices::hub::ApiError;
use hub_store::{KvStore, kv};
use log::{info, warn};
use serde_json::{Value as J, json};

use crate::backend::Records;
use crate::clock;
use crate::crash;
use crate::jobs::{self, Lane};
use crate::jw::{Jw, oom};
use crate::ocb;
#[cfg(feature = "health-extras")]
use crate::health::Sampled;
use crate::health::{Health, Member, View};
use crate::paths::Paths;
use crate::platform::Platform;
use crate::topology::{self, Known, ScanOpts};

// Install codes: every backend takes them (ZRHP on a zigbee-rs NCP with
// capability bit 27); the backend's capabilities decide at run time.
#[cfg(any(feature = "zrhp", feature = "ezsp", feature = "znp"))]
#[path = "admin_icode.rs"]
mod icode;
#[path = "admin_import.rs"]
mod import;

/// Request types handled here.
pub const TYPES: &[&str] = &[
    "network/energy_scan",
    "network/active_scan",
    "network/change_channel",
    "network/set_tx_power",
    "network/ncp_log",
    "network/diagnostics",
    "network/topology",
    "network/paths",
    "network/health",
    "network/health/set",
    "devices/health",
    "network/backup",
    "network/backup/last",
    "network/backup/replaced",
    "network/jobs",
    "network/job/result",
    "network/job/cancel",
    "network/restore",
    "network/import/preview",
    "network/import",
    "network/reset",
    "network/form",
    "network/adopt",
    "network/registry/adopt",
    "network/registry/clear",
    "network/install_code/add",
    "network/install_code/remove",
    "network/install_code/list",
    "network/manufacturer_code",
    "network/manufacturer_code/set",
    "network/manufacturer_code/rule/set",
    "network/manufacturer_code/rule/remove",
    "hub/system",
    "hub/logs",
    "hub/wifi/set",
    "hub/token/rotate",
    "hub/reboot",
    "hub/identify",
    "hub/mode/set",
    "hub/time",
    "hub/time/set",
    "hub/developer/set",
    "hub/crash",
    "hub/crash/coredump",
    "hub/crash/ack",
    "hub/crash/clear",
    "hub/radio",
    "hub/radio/set",
];

/// Host store keys of the time settings.
pub const TZ_KEY: &str = "cfg/tz";
/// The IANA name the client made [`TZ_KEY`] from (display only).
pub const TZ_NAME_KEY: &str = "cfg/tz_name";
/// SNTP servers, comma separated.
pub const NTP_KEY: &str = "cfg/ntp";
/// Host store key of the developer mode (present: on).
pub const DEVELOPER_KEY: &str = "cfg/dev";
/// Host store key of the network health settings (`network/health/set`,
/// feature `health-extras`): `{"light_scan_h": n}`.
pub const HEALTH_KEY: &str = "cfg/health";
/// The session of the hub's own jobs (the health sample, the light scan):
/// no client's, their frames go nowhere.
pub const INTERNAL_SESSION: SessionId = 1 << 41;

/// Host store key of the last complete backup: the OCB file with its
/// devices packed (`ocb::pack`, ~30 B each), in parts when it is large
/// (`hub_store::kv::put_large`: the journal's reserve, twice its largest
/// value, does not grow with the network).
pub const LAST_BACKUP_KEY: &str = "bkp/last";
/// Host store keys of the automatic backups of the networks a
/// `network/reset` or `network/restore` replaced: `bkp/replaced/<extended
/// PAN ID, big-endian hex>` (OCB text), the last [`REPLACED_KEPT`]
/// networks. Hub-scoped, unlike [`LAST_BACKUP_KEY`]: written whatever the
/// records' gate (another network's closed records), before the network is
/// left, and a registry clear keeps them.
pub const REPLACED_BACKUP_PREFIX: &str = "bkp/replaced/";
/// Their extended PAN IDs, newest first, comma separated (hub-scoped).
pub const REPLACED_ORDER_KEY: &str = "bkp/replaced";
/// Replaced networks whose backups are kept; the oldest goes first.
pub const REPLACED_KEPT: usize = 3;
/// Devices a staged restore accepts.
pub const MAX_RESTORE_DEVICES: usize = 2000;

/// A request this module handles (one of [`TYPES`]): `id`, `type` and the
/// whole frame, parameters read from it (no serde derives, which cost
/// kilobytes of firmware each).
pub use hub_devices::api::Head;

/// What a job sends back to the app thread.
pub enum JobOut {
    /// A frame for a session.
    Reply(SessionId, String),
    /// A `network` topic event.
    Event(J),
    /// The NCP's network was replaced: import its devices again.
    Reimport,
    /// A restored backup's groups (`metadata.internal.zigbee_rs.groups`)
    /// replace the hub's.
    Groups(Vec<J>),
    /// An import's devices and groups for the engine (`network/import`);
    /// the app answers on the batch's channel once they are stored.
    Import(Box<crate::migrate::Batch>),
}

/// Delivery of [`JobOut`]s.
pub type Out = Arc<dyn Fn(JobOut) + Send + Sync>;

/// Everything a request may need from the app thread.
pub struct Ctx<'a> {
    /// The hub's records in the backend's store.
    pub records: &'a Arc<dyn Records>,
    /// The coordinator's status now.
    pub status: &'a CoordStatus,
    /// Network administration (its blocking calls on job threads only).
    pub net: &'a Arc<dyn NetworkAdmin>,
    /// What the engine would make of an imported device.
    pub preview: &'a dyn Fn(&hub_devices::hub::import::ImportedDevice) -> hub_devices::hub::import::ImportPreview,
    /// API sessions (token rotation).
    pub api: &'a mut ApiServer,
    /// Devices the engine knows.
    pub known: &'a dyn Fn() -> Vec<Known>,
    /// Application facts for `hub/system`.
    pub app_facts: &'a dyn Fn() -> J,
    /// The engine's Zigbee devices for the health page, in the engine's
    /// order (by IEEE).
    pub members: &'a dyn Fn() -> Vec<Member>,
    /// The hub's delivery counters (`app.aps` `delivered`, `not_delivered`).
    pub aps: (u64, u64),
    /// The host store's state as the app last announced it (`store`
    /// events: back to `ok` only below 75 %); `None` before the first.
    pub store_state: Option<&'static str>,
    /// Delivery of job results.
    pub out: Out,
    /// Wall clock, s.
    pub now_s: f64,
}

/// The hub's time settings and clock state.
struct ClockState {
    tz: clock::Tz,
    tz_text: String,
    tz_name: Option<String>,
    servers: Vec<String>,
    source: Option<&'static str>,
    /// Engine ms → Unix ms.
    offset_ms: i64,
    /// When the clock was first known this run, Unix s.
    last_set: Option<i64>,
    /// The platform has the local time's offset (log times).
    offset_sent: bool,
}

impl Default for ClockState {
    fn default() -> Self {
        ClockState {
            tz: clock::Tz::default(),
            tz_text: clock::DEFAULT_TZ.into(),
            tz_name: None,
            servers: vec![clock::DEFAULT_SERVER.into()],
            source: None,
            offset_ms: 0,
            last_set: None,
            offset_sent: false,
        }
    }
}

/// A time zone's display name: an IANA-like token, never interpreted.
fn zone_name(n: &str) -> bool {
    (1..=64).contains(&n.len()) && n.as_bytes()[0].is_ascii_alphabetic() && n.bytes().all(|c| c.is_ascii_alphanumeric() || b"/_+-".contains(&c))
}

fn wall_s() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// Maintenance state of the app.
pub struct Admin {
    /// The platform (`None`: hub settings unsupported).
    pub platform: Option<Arc<dyn Platform>>,
    /// Hub name and version (`metadata.source` of backups).
    pub source: String,
    /// Stack of the job thread.
    pub job_stack: usize,
    /// Time zone, SNTP servers and the clock's state.
    clock: ClockState,
    /// The long-lived job thread ([`start_worker`](Self::start_worker)).
    worker: Option<jobs::Worker>,
    board: jobs::Shared,
    staged: Option<Staged>,
    /// Developer mode (`hub/developer/set`, images with the advanced
    /// console): shared with the HTTP server, which serves the web UI's
    /// developer tools (the ZCL console module) only while it is on.
    pub developer: Arc<AtomicBool>,
    /// The import being staged (`network/import`, `network/import/preview`).
    import_stage: Option<Box<import::Stage>>,
    /// An import is being applied ([`Admin::import_holds`]).
    import_hold: Arc<AtomicBool>,
    /// Random per start of the application (`hub/system` `boot_id`): a
    /// client sees the hub restarted when it changes.
    boot_id: u32,
    /// The backend the app runs on.
    pub backend: Option<BackendKind>,
    /// The passive network map: the app thread feeds it, a map scan reads
    /// it at its end.
    pub paths: Arc<Mutex<Paths>>,
    /// The largest `network/paths` reply (and `network/health` page).
    pub paths_reply_bytes: usize,
    /// The network's health: the app thread feeds it, the health jobs
    /// add the NCP's counters and energy scans.
    pub health: Arc<Mutex<Health>>,
    /// Nothing waits on the radio now (no APS request in flight, joining
    /// closed, no other job, no device OTA transfer, no firmware update):
    /// the light scan goes on only then.
    #[cfg(feature = "health-extras")]
    pub idle: Arc<AtomicBool>,
    /// Its remote radio's link (`None`: the board's own radio).
    #[cfg(feature = "remote-radio")]
    pub remote: Option<hub_link::TcpLink>,
}

fn ncp_error(what: &str, e: CoordError) -> ApiError {
    let (code, why) = match e.meaning() {
        CoordError::Unsupported => ("unsupported", "the NCP firmware does not implement it"),
        CoordError::Backend { kind: Kind::InvalidParameter, .. } => ("invalid_value", "the NCP refused a parameter"),
        CoordError::Backend { kind: Kind::InvalidState, .. } => ("invalid_value", "the network is not in a state for this (not up?)"),
        CoordError::Busy => ("busy", "the NCP is busy"),
        CoordError::Backend { kind: Kind::Denied, .. } => ("unauthorized", "the NCP refused (key export locked?)"),
        CoordError::Backend { kind: Kind::NotFound, .. } => ("not_found", "not found on the NCP"),
        CoordError::Timeout => ("timeout", "no answer from the NCP"),
        CoordError::LinkDown | CoordError::DeliveryUnknown => ("device_unavailable", "NCP link lost"),
        _ => ("failed", ""),
    };
    if why.is_empty() { ApiError::new(code, format!("{what}: {e}")) } else { ApiError::new(code, format!("{what}: {why}")) }
}

/// [`ncp_error`] that keeps the backend's own explanation (a restore's
/// refusal says what to set).
fn restore_error(e: CoordError) -> ApiError {
    let mut a = ncp_error("restore", e.clone());
    if let CoordError::Described(d) = &e {
        a.message = format!("restore: {}", d.text);
    }
    a
}

fn bad(msg: impl Into<String>) -> ApiError {
    ApiError::new("invalid_value", msg)
}

pub(crate) fn frame(id: u64, r: Result<J, ApiError>) -> String {
    match r {
        Ok(v) => ServerMessage::ok(id, v),
        Err(e) => ServerMessage::err(id, e),
    }
    .to_text()
}

/// A result frame around JSON text the caller already produced (one copy).
fn raw_frame(id: u64, json_text: &str) -> Result<String, ApiError> {
    let mut w = Jw::result(id, json_text.len() + 64)?;
    w.raw(json_text);
    w.finish()
}

type Job = Box<dyn FnOnce(&Out) -> Result<Reply, ApiError> + Send>;

/// Result of a job.
pub enum Reply {
    /// A small JSON value.
    Json(J),
    /// A complete result frame written with [`Jw`] (large results).
    Frame(String),
}

/// Centre frequency (MHz) of a 2.4 GHz Wi-Fi channel.
fn wifi_mhz(ch: u8) -> i32 {
    if ch == 14 { 2484 } else { 2407 + 5 * i32::from(ch) }
}

/// Centre frequency (MHz) of a Zigbee channel.
fn zigbee_mhz(ch: u8) -> i32 {
    2405 + 5 * (i32::from(ch) - 11)
}

/// Zigbee channel under a 20 MHz Wi-Fi channel (±11 MHz of its centre):
/// Wi-Fi 1 → 11–14, 6 → 16–19, 11 → 21–24.
pub fn wifi_overlap(zigbee: u8, wifi: u8) -> bool {
    (zigbee_mhz(zigbee) - wifi_mhz(wifi)).abs() < 12
}

/// Score per channel (lower is better) and the recommendation: energy,
/// plus a penalty under the hub's Wi-Fi channel and next to it, plus one
/// for 26 (lower power or unsupported on some devices); the Light Link
/// primaries 11/15/20/25 win ties.
pub fn recommend(scan: &[EnergyChannel], wifi: Option<u8>) -> (Option<u8>, Vec<(u8, bool, u32)>) {
    let scored: Vec<(u8, bool, u32)> = scan
        .iter()
        .map(|c| {
            let overlap = wifi.is_some_and(|w| wifi_overlap(c.channel, w));
            let near = wifi.is_some_and(|w| (zigbee_mhz(c.channel) - wifi_mhz(w)).abs() < 17);
            let mut score = u32::from(c.energy) * 4;
            if overlap {
                score += 1000;
            } else if near {
                score += 120;
            }
            if c.channel == 26 {
                score += 160;
            }
            if !matches!(c.channel, 11 | 15 | 20 | 25) {
                score += 30;
            }
            (c.channel, overlap, score)
        })
        .collect();
    let best = scored.iter().min_by_key(|(ch, _, s)| (*s, *ch)).map(|(ch, _, _)| *ch);
    (best, scored)
}

fn be_hex(b: &[u8]) -> String {
    b.iter().rev().map(|x| format!("{x:02x}")).collect()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

struct ScanReq {
    passes: Option<u8>,
    channels: Option<Vec<u8>>,
    duration_exp: Option<u8>,
    count: Option<u8>,
}

struct ChannelReq {
    channel: u8,
}

struct TxPowerReq {
    dbm: i8,
}

struct DiagReq {
    reset: bool,
    groups: Option<u8>,
}

/// `network/ncp_log`: `level` 0 off, 1 error … 5 trace (absent: read).
struct NcpLogReq {
    level: Option<u8>,
}

struct TopologyReq {
    refresh: bool,
    routes: bool,
}

struct BackupReq {
    keys: bool,
    /// Also keep it as `bkp/replaced/<ext_pan_id>` (hub-scoped: it
    /// survives a backend change, e.g. before the NCP's firmware is
    /// replaced).
    keep: bool,
}

/// A restore being staged: the network's records and the device batches
/// received so far, with the first request's options.
struct Staged {
    restore: ocb::Restore,
    groups: Option<Vec<J>>,
    allow_ieee_change: bool,
    ieee_write_once: bool,
    force: bool,
    confirm: bool,
    skip_backup: bool,
}

/// What `network/reset`, `network/form` and `network/adopt` do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Replace {
    Reset,
    Form,
    Adopt,
}

struct ResetReq {
    confirm: String,
    channel: Option<u8>,
    channels: Option<Vec<u8>>,
    pan_id: Option<u16>,
    ext_pan_id: Option<String>,
    tx_power: Option<i8>,
    skip_backup: bool,
    /// The coordinator announces its leave (an explicit "leave network").
    leave: bool,
}

struct WifiReq {
    ssid: String,
    password: String,
}

struct ModeReq {
    mode: String,
}

struct LogsReq {
    lines: Option<usize>,
}

/// Request parameters from the frame's JSON (no serde derives: each derive
/// costs kilobytes of firmware).
fn field<'a>(v: &'a J, k: &str) -> Option<&'a J> {
    v.get(k).filter(|x| !x.is_null())
}

fn num<T: TryFrom<i64>>(v: &J, k: &str) -> Result<Option<T>, ApiError> {
    field(v, k)
        .map(|x| x.as_i64().and_then(|n| T::try_from(n).ok()).ok_or_else(|| bad(format!("{k}: an integer in range"))))
        .transpose()
}

fn flag(v: &J, k: &str, default: bool) -> Result<bool, ApiError> {
    field(v, k).map_or(Ok(default), |x| x.as_bool().ok_or_else(|| bad(format!("{k}: true or false"))))
}

fn text<'a>(v: &'a J, k: &str) -> Result<Option<&'a str>, ApiError> {
    field(v, k).map(|x| x.as_str().ok_or_else(|| bad(format!("{k}: a string")))).transpose()
}

fn need<T>(x: Option<T>, k: &str) -> Result<T, ApiError> {
    x.ok_or_else(|| ApiError::new("invalid_format", format!("missing {k}")))
}

fn channels(v: &J, k: &str) -> Result<Option<Vec<u8>>, ApiError> {
    field(v, k)
        .map(|x| {
            x.as_array()
                .and_then(|a| a.iter().map(|c| c.as_u64().and_then(|c| u8::try_from(c).ok())).collect::<Option<Vec<u8>>>())
                .ok_or_else(|| bad(format!("{k}: a list of channel numbers")))
        })
        .transpose()
}

impl ScanReq {
    fn from(v: &J) -> Result<Self, ApiError> {
        Ok(Self { channels: channels(v, "channels")?, duration_exp: num(v, "duration_exp")?, count: num(v, "count")?, passes: num(v, "passes")? })
    }
}

impl ChannelReq {
    fn from(v: &J) -> Result<Self, ApiError> {
        Ok(Self { channel: need(num(v, "channel")?, "channel")? })
    }
}

impl TxPowerReq {
    fn from(v: &J) -> Result<Self, ApiError> {
        Ok(Self { dbm: need(num(v, "dbm")?, "dbm")? })
    }
}

impl DiagReq {
    fn from(v: &J) -> Result<Self, ApiError> {
        Ok(Self { reset: flag(v, "reset", false)?, groups: num(v, "groups")? })
    }
}

impl NcpLogReq {
    fn from(v: &J) -> Result<Self, ApiError> {
        let level = num(v, "level")?;
        if level.is_some_and(|l: u8| l > 5) {
            return Err(bad("level: 0 (off) … 5 (trace)"));
        }
        Ok(Self { level })
    }
}

fn ncp_log_json(l: &hub_coord::NcpLog) -> J {
    json!({"level": l.level, "forwarded": l.forwarded, "suppressed": l.suppressed, "dropped": l.dropped})
}

impl TopologyReq {
    fn from(v: &J) -> Result<Self, ApiError> {
        Ok(Self { refresh: flag(v, "refresh", true)?, routes: flag(v, "routes", true)? })
    }
}

impl BackupReq {
    fn from(v: &J) -> Result<Self, ApiError> {
        Ok(Self { keys: flag(v, "keys", true)?, keep: flag(v, "keep", false)? })
    }
}

impl ResetReq {
    fn from(v: &J) -> Result<Self, ApiError> {
        Ok(Self {
            confirm: text(v, "confirm")?.unwrap_or_default().to_string(),
            channel: num(v, "channel")?,
            channels: channels(v, "channels")?,
            pan_id: num(v, "pan_id")?,
            ext_pan_id: text(v, "ext_pan_id")?.map(str::to_string),
            tx_power: num(v, "tx_power")?,
            skip_backup: flag(v, "skip_backup", false)?,
            leave: flag(v, "leave", false)?,
        })
    }
}

impl WifiReq {
    fn from(v: &J) -> Result<Self, ApiError> {
        Ok(Self { ssid: need(text(v, "ssid")?, "ssid")?.to_string(), password: text(v, "password")?.unwrap_or_default().to_string() })
    }
}

impl ModeReq {
    fn from(v: &J) -> Result<Self, ApiError> {
        Ok(Self { mode: need(text(v, "mode")?, "mode")?.to_string() })
    }
}

impl LogsReq {
    fn from(v: &J) -> Result<Self, ApiError> {
        Ok(Self { lines: num(v, "lines")? })
    }
}

fn mask_of(channels: &[u8]) -> Result<u32, ApiError> {
    channels.iter().try_fold(0u32, |m, c| if (11..=26).contains(c) { Ok(m | 1 << c) } else { Err(bad(format!("channel {c} outside 11–26"))) })
}

/// A backup: the result frame of request `id` holding the OCB file, and
/// where the file is inside it.
struct Backup {
    frame: String,
    file: std::ops::Range<usize>,
    /// The network's extended PAN ID (wire order; zero when unknown).
    ext_pan_id: [u8; 8],
    /// What it holds, without keys.
    summary: ocb::ExportSummary,
    /// Kept as [`LAST_BACKUP_KEY`] (complete, the records' gate open).
    stored: bool,
    /// The request that returns it as kept (the network a reset, restore
    /// or import replaced): `network/backup/replaced` or
    /// `network/backup/last`.
    kept: &'static str,
}

impl Backup {
    fn file(&self) -> &str {
        &self.frame[self.file.clone()]
    }
}

/// Keys leave the hub only through a session of a hub with an API token,
/// and only through the backup requests (`network/backup` with keys,
/// `network/backup/last`, `network/backup/replaced`): the answers of
/// `network/reset`, `network/restore` and `network/import` summarise the
/// replaced network's automatic backup ([`previous_backup`]), without keys.
fn keys_may_leave(api: &ApiServer) -> bool {
    !api.token().is_empty()
}

/// The automatic backup before a network is replaced is made durable
/// before the network is left (`bkp/replaced/<ext_pan_id>`, one per
/// network, the last [`REPLACED_KEPT`]): neither a failure after the leave
/// nor a lost session (a long restore's answer goes to its session only)
/// loses the network's keys and frame counters, and replacing another
/// network keeps them. Without the network key nothing is kept, nor
/// replaced: refused.
fn keep_replaced(kv: &dyn KvStore, b: &Backup) -> Result<(), ApiError> {
    if !b.summary.complete {
        return Err(ApiError::new(
            "backup_incomplete",
            "the running network's automatic backup is incomplete (the backend exported no network key); nothing was changed; set skip_backup to go on without it",
        ));
    }
    let epid = be_hex(&b.ext_pan_id);
    kv::with(kv, |s| {
        kv::put_large(s, &format!("{REPLACED_BACKUP_PREFIX}{epid}"), &ocb::pack(b.file()))?;
        let mut order = replaced_order(&*s);
        order.retain(|e| *e != epid);
        order.insert(0, epid);
        let gone = order.split_off(order.len().min(REPLACED_KEPT));
        // The backup is kept; a failed order or eviction only costs
        // the order or flash space.
        if let Err(e) = s.put(REPLACED_ORDER_KEY, order.join(",").as_bytes()) {
            warn!("admin: order of the replaced networks' backups not stored: {e}");
        }
        for e in gone {
            if let Err(e) = kv::delete_large(s, &format!("{REPLACED_BACKUP_PREFIX}{e}")) {
                warn!("admin: an old replaced network's backup not deleted: {e}");
            }
        }
        Ok(())
    })
    .map_err(|e: std::io::Error| {
        ApiError::new(
            "failed",
            format!("the running network's automatic backup could not be kept ({e}); nothing was changed; set skip_backup to go on without it"),
        )
    })
}

/// `kept` of a [`previous_backup`].
const KEPT_REPLACED: &str = "network/backup/replaced";

/// The automatic backup before a restore or an import of the network
/// `ext_pan_id` with key `key_id` is kept ([`keep_replaced`]), unless the
/// NCP runs that very network, already kept as the last backup (a retry
/// after a restore that failed late, not another network to keep: the
/// kept one it replaced stays). Anything else (another key, closed
/// records, no key) is kept or refused. The request that returns it.
fn keep_or_last(kv: &dyn KvStore, b: &Backup, ext_pan_id: [u8; 8], key_id: [u8; 8]) -> Result<&'static str, ApiError> {
    if b.stored && b.ext_pan_id == ext_pan_id && b.summary.key_id == Some(key_id) {
        return Ok("network/backup/last");
    }
    keep_replaced(kv, b)?;
    Ok(KEPT_REPLACED)
}

/// The extended PAN IDs of the kept replaced networks' backups, newest
/// first (those missing from the order key, after an interrupted write,
/// follow the ordered ones).
fn replaced_order(s: &dyn kv::Kv) -> Vec<String> {
    let keys = s.keys(REPLACED_BACKUP_PREFIX);
    // Not the parts of a large one (`<epid>/<generation>/<i>`).
    let kept: Vec<&str> = keys.iter().map(|k| &k[REPLACED_BACKUP_PREFIX.len()..]).filter(|e| !e.contains('/')).collect();
    let order = s.get(REPLACED_ORDER_KEY).and_then(|v| String::from_utf8(v).ok()).unwrap_or_default();
    let mut out: Vec<String> = Vec::new();
    for e in order.split(',').filter(|e| kept.contains(e)).chain(kept.iter().copied()) {
        if !out.iter().any(|o| o == e) {
            out.push(e.to_string());
        }
    }
    out
}

/// A kept backup's answer: `{"backup": …}` of `key` (null when none). It
/// holds keys: an API token is needed.
fn kept_backup(kv: &dyn KvStore, api: &ApiServer, id: u64, key: &str) -> String {
    if !keys_may_leave(api) {
        return frame(id, Err(ApiError::new("unauthorized", "backups with keys need an API token")));
    }
    let r = kv::with(kv, |s| {
        let last = kv::get_large(s, key).and_then(|b| ocb::unpack(&b));
        let last = last.as_deref().unwrap_or("null");
        let mut w = Jw::result(id, last.len() + 80)?;
        w.obj().key("backup").raw(last).end_obj();
        w.finish()
    });
    r.unwrap_or_else(|e| frame(id, Err(e)))
}

/// `network/backup/replaced`: `{"backup": …, "replaced": [ext_pan_id…]}`,
/// the backup of the network `ext_pan_id` names (`not_found` if none is
/// kept), else of the last one replaced (null when none), and the kept
/// ones' extended PAN IDs, newest first. An API token is needed.
fn replaced_backup(kv: &dyn KvStore, api: &ApiServer, id: u64, v: &J) -> String {
    if !keys_may_leave(api) {
        return frame(id, Err(ApiError::new("unauthorized", "backups with keys need an API token")));
    }
    let want = match v.get("ext_pan_id") {
        None | Some(J::Null) => None,
        Some(J::String(e)) if e.len() == 16 && e.bytes().all(|c| c.is_ascii_hexdigit()) => Some(e.to_ascii_lowercase()),
        Some(_) => return frame(id, Err(bad("ext_pan_id: 16 hex digits (big-endian)"))),
    };
    let r = kv::with(kv, |s| {
        let order = replaced_order(&*s);
        let Some(epid) = want.or_else(|| order.first().cloned()) else {
            let mut w = Jw::result(id, 80)?;
            w.obj().key("backup").null().key("replaced").arr().end_arr().end_obj();
            return w.finish();
        };
        let Some(file) = kv::get_large(s, &format!("{REPLACED_BACKUP_PREFIX}{epid}")).and_then(|b| ocb::unpack(&b)) else {
            return Err(ApiError::new("not_found", format!("no backup of network {epid} is kept")));
        };
        let mut w = Jw::result(id, file.len() + 100 + 20 * order.len())?;
        w.obj().key("backup").raw(&file).key("replaced").arr();
        for e in &order {
            w.str(e);
        }
        w.end_arr().end_obj();
        w.finish()
    });
    r.unwrap_or_else(|e| frame(id, Err(e)))
}

/// The replaced network's automatic backup in the answers of
/// `network/reset`, `network/restore` and `network/import`
/// (`previous_backup`, null when none was taken): a summary without keys
/// and `kept`, the request that returns the file (`network/backup/replaced`
/// with this `ext_pan_id`, or `network/backup/last`; an API token needed).
fn previous_backup(b: Option<&Backup>) -> Result<String, ApiError> {
    let Some(b) = b else { return Ok("null".into()) };
    let s = &b.summary;
    let mut w = Jw::value(300)?;
    w.obj().key("ext_pan_id").str(&be_hex(&b.ext_pan_id)).key("pan_id").num(s.pan_id).key("channel").num(s.channel);
    w.key("devices").num(s.devices).key("link_keys").num(s.link_keys).key("nwk_frame_counter").num(s.nwk_fc);
    w.key("aps_frame_counter").num(s.aps_fc).key("kept").str(b.kept).end_obj();
    w.finish_value()
}

/// The failure of a job that left the network, with its kept backup's
/// summary next to `error` ([`previous_backup`]).
fn failed_with_backup(id: u64, e: ApiError, b: Option<&Backup>) -> Result<Reply, ApiError> {
    if b.is_none() {
        return Err(e);
    }
    let err = serde_json::to_string(&e).map_err(|_| oom())?;
    let prev = previous_backup(b)?;
    Ok(Reply::Frame(format!("{{\"id\":{id},\"type\":\"result\",\"success\":false,\"error\":{err},\"previous_backup\":{prev}}}")))
}

/// Export (keys optional) and write the OCB file straight into a result
/// frame (one buffer, reserved fallibly); complete backups are also kept in
/// the host store.
/// The registry's routers (node descriptor), wire-order IEEEs.
pub(crate) fn known_routers(known: &[Known]) -> hub_vecmap::VecSet<[u8; 8]> {
    known.iter().filter(|k| k.router).map(|k| k.ieee.to_le_bytes()).collect()
}

fn take_backup(net: &dyn NetworkAdmin, kv: &dyn KvStore, keys: bool, known: &[Known], source: &str, now_s: f64, id: u64) -> Result<Backup, ApiError> {
    let mut export = ocb::Export::default();
    net.backup_export(keys, &mut export).map_err(|e| ncp_error("backup export", e))?;
    let status = net.status();
    let ext_pan_id = status.as_ref().and_then(|s| s.network.as_ref()).map_or([0; 8], |n| n.ext_pan_id);
    let ncp = status.and_then(|s| s.ncp);
    let info = ocb::ExportInfo {
        source: source.to_string(),
        creation_time: ocb::rfc3339(now_s as u64),
        ncp_fw: ncp.as_ref().map(|n| n.fw.clone()).unwrap_or_default(),
        ncp_chip: ncp.as_ref().map_or(0, |n| n.chip),
        ncp_build_id: ncp.as_ref().map(|n| hex(&n.build_id)).unwrap_or_default(),
        ezsp_version: ncp
            .as_ref()
            .filter(|_| net.status().and_then(|s| s.caps).is_some_and(|c| c.backend == BackendKind::Ezsp))
            .map(|n| n.protocol.0),
        znp_version: net.status().and_then(|s| s.caps).filter(|c| c.backend == BackendKind::Znp).map(|_| 1),
        host_devices: known.iter().map(|k| (k.ieee.to_le_bytes(), k.nwk)).collect(),
        // The hub's groups as stored (device-support 14.9).
        groups: kv::with(kv, |s| {
            let v: Vec<String> = kv::records(s, hub_devices::hub::zgroups::GROUP_KEY)
                .into_iter()
                .filter_map(|(_, v)| String::from_utf8(v).ok())
                .collect();
            format!("[{}]", v.join(","))
        }),
        tx_power_set: net.tx_power_setting(),
    };
    let mut frame = Jw::result(id, 0)?.finish()?;
    frame.pop();
    let start = frame.len();
    let summary = ocb::from_export(export, &info, &mut frame).map_err(|e| match e {
        ocb::ExportError::NoMemory => oom(),
        ocb::ExportError::Invalid(e) => ApiError::new("failed", e),
    })?;
    let end = frame.len();
    frame.try_reserve(1).map_err(|_| oom())?;
    frame.push('}');
    info!("admin: backup taken ({} devices, {} link keys, complete {})", summary.devices, summary.link_keys, summary.complete);
    let mut b = Backup { frame, file: start..end, ext_pan_id, summary, stored: false, kept: "" };
    if b.summary.complete {
        // A kept backup of another network (registry foreign) stays; one
        // the store cannot take (full) is still returned.
        b.stored = kv::with(kv, |s| s.gate() == hub_store::Gate::Open && kv::put_large(s, LAST_BACKUP_KEY, &ocb::pack(b.file())).inspect_err(|e| warn!("admin: backup not stored: {e}")).is_ok());
    }
    Ok(b)
}

impl Admin {
    /// No platform, default job stack.
    pub fn new(platform: Option<Arc<dyn Platform>>, source: String) -> Self {
        let mut b = [0u8; 4];
        match &platform {
            Some(p) => match p.boot_id() {
                Some(id) => b = id.to_le_bytes(),
                None => p.random(&mut b),
            },
            None => b = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()) as u32).to_le_bytes(),
        }
        Self {
            boot_id: u32::from_le_bytes(b),
            platform,
            source,
            job_stack: 16 * 1024,
            board: jobs::Shared::default(),
            staged: None,
            worker: None,
            clock: ClockState::default(),
            developer: Arc::default(),
            import_stage: None,
            import_hold: Arc::default(),
            backend: None,
            paths: Arc::new(Mutex::new(Paths::new(hub_core::resources::Resources::for_psram(1).passive_paths))),
            paths_reply_bytes: hub_core::resources::Resources::for_psram(1).paths_reply_bytes(),
            health: Arc::new(Mutex::new(Health::new(
                hub_core::resources::Resources::for_psram(1).health_devices,
                hub_core::resources::Resources::for_psram(1).health_hours,
            ))),
            #[cfg(feature = "health-extras")]
            idle: Arc::default(),
            #[cfg(feature = "remote-radio")]
            remote: None,
        }
    }

    /// The largest network map kept for every client
    /// (`Resources::kept_map_bytes`).
    pub fn keep_maps_up_to(&mut self, bytes: usize) {
        self.board.lock().unwrap().set_map_limit(bytes);
    }

    /// Start the long-lived job thread (with `job_stack`); call once,
    /// early, while the heap is in one piece.
    pub fn start_worker(&mut self) {
        if self.worker.is_none() {
            self.worker = jobs::Worker::start(self.job_stack);
            if self.worker.is_none() {
                warn!("admin: no job worker thread, jobs get threads of their own");
            }
        }
    }

    /// `hub/info` `maintenance`: what this hub and its NCP (`caps`)
    /// support. Before the NCP session is first up (`ncp_up` false) only
    /// what works without it: the platform's (the caller adds the hooks').
    pub fn features(&self, ncp_up: bool, caps: Option<&Capabilities>) -> Vec<&'static str> {
        let mut f = Vec::new();
        if ncp_up {
            f.extend(["diagnostics", "topology", "paths", "health", "change_channel", "reset"]);
        }
        if let Some(c) = caps.filter(|_| ncp_up) {
            for (has, name) in [
                (c.radio.energy_scan, "energy_scan"),
                // API 1.11: the web UI shows only what this NCP runs.
                (c.radio.active_scan, "active_scan"),
                (c.radio.tx_power, "tx_power"),
                (c.backup.export, "backup"),
                (c.backup.restore, "restore"),
                (c.backend == BackendKind::Zrhp, "ncp_log"),
                // Green Power: the zigbee-rs NCP's sink only (EZSP and ZNP
                // refuse `gp/*`).
                (c.backend == BackendKind::Zrhp, "green_power"),
                (c.install_codes.keys, "install_codes"),
                (c.install_codes.only_policy, "install_code_only"),
                (c.manufacturer_code, "manufacturer_code"),
            ] {
                if has {
                    f.push(name);
                }
            }
        }
        let platform = self.platform.as_ref().map(|p| p.features()).unwrap_or_default();
        // `radio` (Settings › Zigbee radio) needs the remote radio here too.
        f.extend(platform.into_iter().filter(|p| cfg!(feature = "remote-radio") || *p != "radio"));
        f
    }

    /// Handle one request; returns frames to send now (a job's frame
    /// follows through [`Ctx::out`]).
    pub fn handle(&mut self, ctx: Ctx<'_>, sid: SessionId, head: &Head) -> Vec<String> {
        let id = head.id;
        let v = &head.v;
        let r = match head.ty.as_str() {
            "hub/system" => Ok(self.system(&ctx)),
            "hub/logs" => self.logs(v),
            "hub/time" => return vec![self.time_frame(id)],
            "hub/time/set" => match self.set_time(&**ctx.records, v) {
                Ok(()) => return vec![self.time_frame(id)],
                Err(e) => Err(e),
            },
            "hub/developer/set" => self.set_developer(&**ctx.records, ctx.api, &ctx.out, v),
            "hub/crash" | "hub/crash/coredump" | "hub/crash/ack" | "hub/crash/clear" => {
                return vec![self.crash(&**ctx.records, &ctx.out, id, &head.ty, v).unwrap_or_else(|e| frame(id, Err(e)))];
            }
            "hub/wifi/set" => self.wifi(v),
            "hub/token/rotate" => self.rotate_token(ctx.api),
            "hub/reboot" => self.platform().and_then(|p| p.reboot().map_err(|e| ApiError::new("failed", e))).map(|_| json!({"rebooting": true})),
            "hub/identify" => self.identify(v),
            "hub/mode/set" => self.mode(v),
            #[cfg(feature = "remote-radio")]
            "hub/radio" => Ok(self.radio_info()),
            #[cfg(feature = "remote-radio")]
            "hub/radio/set" => return self.radio_set(ctx, sid, id, v),
            #[cfg(not(feature = "remote-radio"))]
            "hub/radio" | "hub/radio/set" => Err(ApiError::new(
                "unsupported",
                "this firmware image has no remote radio (feature remote-radio): the hub runs on its own radio only",
            )),
            "network/backup/last" => return vec![kept_backup(&**ctx.records, ctx.api, id, LAST_BACKUP_KEY)],
            "network/backup/replaced" => return vec![replaced_backup(&**ctx.records, ctx.api, id, v)],
            "network/topology" => match TopologyReq::from(v) {
                Ok(q) if !q.refresh => {
                    let b = self.board.lock().unwrap();
                    let r = raw_frame(id, b.result(None, Some(jobs::TOPOLOGY)).map_or("null", |(_, _, t)| t));
                    return vec![r.unwrap_or_else(|e| frame(id, Err(e)))];
                }
                Ok(q) => return self.job_topology(ctx, sid, id, q),
                Err(e) => Err(e),
            },
            "network/paths" => return vec![self.passive_map(&ctx, id).unwrap_or_else(|e| frame(id, Err(e)))],
            "network/health" => match flag(v, "refresh", false) {
                #[cfg(feature = "health-extras")]
                Ok(true) => return self.health_job(&ctx, sid, id, v),
                // Without the counters there is nothing to read first.
                Ok(_) => return vec![self.health_reply(&ctx, id, v).unwrap_or_else(|e| frame(id, Err(e)))],
                Err(e) => Err(e),
            },
            "devices/health" => return vec![self.device_health(&ctx, id, v).unwrap_or_else(|e| frame(id, Err(e)))],
            "network/health/set" => self.set_health(&**ctx.records, v),
            "network/jobs" => {
                let r = self.board.lock().unwrap().list_frame(id);
                return vec![r.unwrap_or_else(|e| frame(id, Err(e)))];
            }
            "network/job/result" => {
                let job = field(v, "job").and_then(J::as_u64);
                let r = self.board.lock().unwrap().result_reply(id, job, field(v, "kind").and_then(J::as_str));
                return vec![r.unwrap_or_else(|e| frame(id, Err(e)))];
            }
            "network/job/cancel" => match field(v, "job").and_then(J::as_u64) {
                Some(job) if self.board.lock().unwrap().cancel(job) => {
                    return vec![format!("{{\"id\":{id},\"type\":\"result\",\"success\":true,\"result\":{{\"cancelling\":true}}}}")];
                }
                Some(_) => Err(ApiError::new("not_found", "no such running job")),
                None => Err(bad("job: the job ID")),
            },
            "network/restore" => return self.restore(ctx, sid, id, v),
            "network/import/preview" => return self.import(ctx, sid, id, v, true),
            "network/import" => return self.import(ctx, sid, id, v, false),
            #[cfg(any(feature = "zrhp", feature = "ezsp", feature = "znp"))]
            "network/install_code/add" | "network/install_code/remove" | "network/install_code/list" => {
                return self.install_code(ctx, sid, head);
            }
            #[cfg(not(any(feature = "zrhp", feature = "ezsp", feature = "znp")))]
            "network/install_code/add" | "network/install_code/remove" | "network/install_code/list" => {
                Err(ApiError::new("unsupported", "this build has no coordinator backend (docs/install-codes.md)"))
            }
            _ => return self.ncp_job(ctx, sid, head, v),
        };
        vec![frame(id, r)]
    }

    /// `hub/identify` {`duration_s`: 1–30, default 5}: "find my hub"
    /// ([`Platform::identify`]); `unsupported` on a hub without a buzzer.
    fn identify(&self, v: &J) -> Result<J, ApiError> {
        let s = match v.get("duration_s") {
            None | Some(J::Null) => 5,
            Some(d) => d.as_u64().filter(|d| (1..=30).contains(d)).ok_or_else(|| ApiError::new("invalid_value", "duration_s: 1-30"))?,
        };
        match self.platform()?.identify(s as u32 * 1000) {
            None => Err(ApiError::new("unsupported", "this hub has nothing to identify itself with (no buzzer)")),
            Some(Err(e)) => Err(ApiError::new("failed", e)),
            Some(Ok(())) => Ok(json!({"identifying": true, "duration_s": s})),
        }
    }

    fn platform(&self) -> Result<&Arc<dyn Platform>, ApiError> {
        self.platform.as_ref().ok_or_else(|| ApiError::new("unsupported", "no platform settings here"))
    }

    fn system(&self, ctx: &Ctx<'_>) -> J {
        let mut v = self.platform.as_ref().map(|p| p.system()).unwrap_or_else(|| json!({}));
        if let Some(o) = v.as_object_mut() {
            o.insert("app".into(), (ctx.app_facts)());
            let (mut store, ncp) = ctx.records.system(ctx.status);
            remembered_state(&mut store, &ctx.records.stats(), ctx.store_state);
            o.insert("store".into(), store);
            o.insert("ncp".into(), ncp);
            o.insert("time".into(), ctx.now_s.into());
            o.insert("time_synced".into(), hub_devices::device::time_synced().into());
            o.insert("boot_id".into(), format!("{:08x}", self.boot_id).into());
            if let Some(c) = o.get_mut("crash").and_then(J::as_object_mut) {
                let (records, unacked) = crash::counts(&**ctx.records);
                c.insert("records".into(), records.into());
                c.insert("unacked".into(), unacked.into());
            }
            #[cfg(feature = "remote-radio")]
            if let Some(l) = &self.remote {
                let link = crate::radio::status_json(&l.status());
                match (o.get_mut("radio"), link) {
                    // The platform's own facts of the radio (the Linux
                    // daemon's setting and detection) keep theirs.
                    (Some(J::Object(r)), J::Object(link)) => r.extend(link),
                    (_, link) => {
                        o.insert("radio".into(), link);
                    }
                }
            }
        }
        v
    }

    /// The previous boot's crash from the platform into the host store
    /// (at the app's start).
    pub fn load_crash(&mut self, kv: &dyn KvStore) {
        match crash::tidy(kv) {
            Ok(0) => {}
            Ok(n) => warn!("crash reports: {n} kept record(s) of an earlier format removed"),
            Err(e) => warn!("crash reports: old records not removed: {e}"),
        }
        let Some(r) = self.platform.as_ref().and_then(|p| p.take_crash()) else { return };
        let now = Some(wall_s()).filter(|t| *t >= clock::VALID_AFTER_UNIX);
        match crash::store(kv, &r, now) {
            Ok(id) => {
                warn!("crash report {id}: the previous boot crashed ({}, {}: {})", r.firmware.version, r.reset, r.reason);
                if let Some(p) = &self.platform {
                    p.crash_stored();
                }
            }
            Err(e) => warn!("crash report not stored: {e}"),
        }
    }

    /// The core dump in flash and the kept record whose crash wrote it.
    fn coredump_owner(&self, kept: &[crash::Kept]) -> Option<(crash::Coredump, Option<u32>)> {
        let d = self.platform.as_ref()?.coredump()?;
        Some((d, kept.iter().find(|r| r.wrote(&d)).map(|r| r.id)))
    }

    /// `hub/crash*` (written as text: no JSON tree of the records).
    #[inline(never)]
    fn crash(&self, kv: &dyn KvStore, out: &Out, id: u64, ty: &str, v: &J) -> Result<String, ApiError> {
        let record = num::<u32>(v, "record")?;
        let mut kept = crash::list(kv);
        if let Some(r) = record
            && !kept.iter().any(|k| k.id == r)
        {
            return Err(ApiError::new("not_found", format!("no crash record {r}")));
        }
        let dump = self.coredump_owner(&kept);
        let failed = |e: String| ApiError::new("failed", e);
        match ty {
            "hub/crash" => {
                let running = self.platform.as_ref().and_then(|p| p.firmware());
                let log = record.map(|r| crash::log(kv, r));
                kept.retain(|k| record.is_none_or(|r| k.id == r));
                let size = kept.iter().map(|k| k.json.len() + 80).sum::<usize>() + log.as_ref().map_or(0, String::len) + 400;
                let mut w = Jw::result(id, size)?;
                w.obj().key("records").arr();
                for k in &kept {
                    // Only a record this version wrote is spliced (`list` skips others).
                    let Some(members) = k.members() else { continue };
                    w.obj().key("acked").num(k.seen).key("running");
                    match &running {
                        Some(f) => w.num(k.same_build(&f.elf_sha256)),
                        None => w.null(),
                    };
                    w.key("coredump_available").num(dump.as_ref().is_some_and(|d| d.1 == Some(k.id)));
                    // The stored object's members after these.
                    w.raw(members);
                    if let Some(l) = &log {
                        w.key("log").raw(l);
                    }
                    w.end_obj();
                }
                w.end_arr().key("coredump");
                match &dump {
                    Some((d, owner)) => {
                        w.obj().key("size").num(d.size).key("checksum").str(&format!("{:08x}", d.checksum)).key("record");
                        match owner {
                            Some(o) => w.num(o),
                            None => w.null(),
                        };
                        w.key("mismatch").num(owner.is_none()).end_obj()
                    }
                    None => w.null(),
                };
                w.key("coredump_kept").num(self.platform.as_ref().is_none_or(|p| p.coredump_kept()));
                w.key("firmware");
                match &running {
                    Some(f) => f.write(&mut w),
                    None => {
                        w.null();
                    }
                }
                w.end_obj();
                w.finish()
            }
            "hub/crash/coredump" => {
                let p = self.platform()?;
                let (d, owner) = dump.ok_or_else(|| ApiError::new("not_found", "no core dump in flash"))?;
                let offset = num::<usize>(v, "offset")?.unwrap_or(0);
                let length = num::<usize>(v, "length")?.unwrap_or(crash::CHUNK_DEFAULT).clamp(1, crash::CHUNK_MAX);
                if offset > d.size {
                    return Err(bad(format!("offset: at most {}", d.size)));
                }
                let mut buf = vec![0u8; length.min(d.size - offset)];
                let n = p.coredump_read(offset, &mut buf).map_err(failed)?;
                buf.truncate(n);
                let data = crash::base64(&buf);
                drop(buf);
                let mut w = Jw::result(id, data.len() + 160)?;
                w.obj().key("offset").num(offset).key("size").num(d.size).key("done").num(offset + n >= d.size).key("record");
                match owner {
                    Some(o) => w.num(o),
                    None => w.null(),
                };
                w.key("mismatch").num(owner.is_none()).key("data").str(&data).end_obj();
                w.finish()
            }
            _ => {
                let mut w = Jw::result(id, 120)?;
                if ty == "hub/crash/clear" {
                    // With the record that owns the core dump (or all, or
                    // `coredump: true`) the dump goes too.
                    let owner = dump.map(|d| d.1);
                    let erase = flag(v, "coredump", false)? || (record.is_none() && owner.is_some()) || owner.flatten().is_some_and(|o| Some(o) == record);
                    let n = crash::clear(kv, record).map_err(failed)?;
                    if erase {
                        self.platform()?.coredump_erase().map_err(failed)?;
                    }
                    w.obj().key("cleared").num(n).key("coredump_erased").num(erase).end_obj();
                } else {
                    w.obj().key("acked").num(crash::ack(kv, record).map_err(failed)?).end_obj();
                }
                let (records, unacked) = crash::counts(kv);
                out(JobOut::Event(json!({"topic": "crash_updated", "records": records, "unacked": unacked})));
                w.finish()
            }
        }
    }

    /// The platform that keeps a radio setting (`hub/radio/set`).
    #[cfg(feature = "remote-radio")]
    fn radio_platform(&self) -> Option<&Arc<dyn Platform>> {
        self.platform.as_ref().filter(|p| p.features().contains(&"radio"))
    }

    /// `hub/radio`: the radio running, the one set for the next boot, and
    /// the backends this image runs on a remote radio.
    #[cfg(feature = "remote-radio")]
    fn radio_info(&self) -> J {
        use crate::radio::{RadioConfig, remote_backends};
        let kind = self.backend.map(BackendKind::as_str);
        let running = match &self.remote {
            Some(l) => {
                let mut o = crate::radio::status_json(&l.status());
                o["radio"] = l.url().into();
                o["backend"] = kind.into();
                o
            }
            None => json!({"radio": "local", "backend": kind}),
        };
        let configured = self.radio_platform().map(|p| RadioConfig::load(p.radio_setting().as_deref()));
        let restart = configured.as_ref().is_some_and(|c| {
            c.radio.url() != running["radio"].as_str().unwrap_or_default()
                || (c.remote().is_some() && c.remote_backend().map(BackendKind::as_str) != kind)
        });
        json!({
            "running": running,
            "configured": configured.map(|c| c.to_json()),
            "restart_required": restart,
            "backends": remote_backends().into_iter().map(BackendKind::as_str).collect::<Vec<_>>(),
            "default_port": hub_link::DEFAULT_PORT,
        })
    }

    /// `hub/radio/set`: `radio` (`local`, `tcp://host:port`), `backend`
    /// (`auto`, `ezsp`, `zrhp`, `znp`), `baud` (the bridge's UART rate, optional),
    /// stored for the next boot. `auto` asks the radio now (a job): a
    /// remote radio boots with a definite backend.
    #[cfg(feature = "remote-radio")]
    fn radio_set(&mut self, ctx: Ctx<'_>, sid: SessionId, id: u64, v: &J) -> Vec<String> {
        use crate::backend::select::Setting;
        use crate::radio::{RadioConfig, remote_backends};
        let fail = |e: ApiError| vec![frame(id, Err(e))];
        let Some(p) = self.radio_platform().cloned() else {
            return fail(ApiError::new(
                "unsupported",
                "this hub's radio is not set through the API: the board's own radio only, or the Linux daemon's configuration (radio, backend)",
            ));
        };
        let mut cfg = match RadioConfig::from_json(v) {
            Ok(c) => c,
            Err(e) => return fail(bad(e)),
        };
        cfg.detected = None;
        let Some(addr) = cfg.remote().cloned() else {
            return vec![frame(id, store_radio(&*p, RadioConfig::default(), None))];
        };
        let backends = remote_backends();
        if let Some(k) = cfg.backend.fixed()
            && !backends.contains(&k)
        {
            let has: Vec<&str> = backends.iter().map(|b| b.as_str()).collect();
            return fail(ApiError::new(
                "unsupported",
                format!("this firmware image has no {k} backend for a remote radio (it has: {})", has.join(", ")),
            ));
        }
        if cfg.backend != Setting::Auto {
            return vec![frame(id, store_radio(&*p, cfg, None))];
        }
        // The radio running now: what runs is what answers (a probe would
        // be a second client on its bridge).
        if self.remote.as_ref().is_some_and(|l| l.config().addr == addr) {
            cfg.detected = self.backend;
            return vec![frame(id, store_radio(&*p, cfg, None))];
        }
        let mut b = [0u8; 4];
        while u32::from_le_bytes(b) == 0 {
            p.random(&mut b);
        }
        let cookie = u32::from_le_bytes(b);
        self.spawn("radio probe", ctx.out.clone(), sid, id, move |_| {
            let found = crate::radio::probe(&addr, cfg.baud, cookie, Duration::from_secs(8)).map_err(|e| ApiError::new("failed", e))?;
            cfg.detected = found.backend();
            store_radio(&*p, cfg, Some(found.describe())).map(Reply::Json)
        })
    }

    fn logs(&self, v: &J) -> Result<J, ApiError> {
        let q = LogsReq::from(v)?;
        let p = self.platform()?;
        Ok(json!({"lines": p.logs(q.lines.unwrap_or(100).min(500))}))
    }

    /// Time settings from the host store; hands them to the platform.
    #[inline(never)]
    pub fn load_clock(&mut self, kv: &dyn KvStore) {
        let (tz, name, ntp) = kv::with(kv, |s| {
            let get = |k| s.get(k).and_then(|b| String::from_utf8(b).ok());
            (get(TZ_KEY), get(TZ_NAME_KEY), get(NTP_KEY))
        });
        if let Some(t) = tz.as_deref().and_then(clock::parse) {
            self.clock.tz = t;
            self.clock.tz_text = tz.unwrap_or_default();
            self.clock.tz_name = name.filter(|n| zone_name(n));
        }
        if let Some(n) = ntp {
            self.clock.servers = n.split(',').map(str::to_string).collect();
        }
        if let Some(p) = &self.platform
            && let Err(e) = p.set_time(&self.clock.servers)
        {
            warn!("time: {e}");
        }
    }

    /// Once a second: the wall-clock offset, the engine's time zone and its
    /// Time cluster clock.
    #[inline(never)]
    pub fn clock_tick(&mut self, engine: &mut hub_devices::hub::HubConfig, now: hub_devices::device::Millis) {
        let source = match &self.platform {
            Some(p) => p.time_source(),
            None => (wall_s() >= clock::VALID_AFTER_UNIX).then_some("system"),
        };
        let wall_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
        let c = &mut self.clock;
        c.source = source;
        if source.is_some() {
            let off = wall_ms - now as i64;
            // Small corrections are SNTP slewing; the offset only follows jumps.
            if (off - c.offset_ms).abs() > 1000 {
                c.offset_ms = off;
                hub_devices::device::set_wall_offset(off);
            }
            c.last_set.get_or_insert(wall_ms / 1000);
        }
        hub_devices::device::set_time_synced(source.is_some());
        let t = wall_ms / 1000;
        let off = c.tz.offset_at(t).0;
        // Also at the first tick: until then the platform stamps its log
        // lines with the uptime, not a wall time in a wrong zone.
        if (i64::from(off) != engine.tz_offset_s || !c.offset_sent)
            && let Some(p) = &self.platform
        {
            p.set_utc_offset(off);
            c.offset_sent = true;
        }
        engine.tz_offset_s = i64::from(off);
        engine.clock = clock::zcl_clock(&c.tz, t, source.is_some(), c.last_set);
    }

    /// The `hub/time` result frame.
    fn time_frame(&self, id: u64) -> String {
        let c = &self.clock;
        let t = wall_s();
        let (off, in_dst) = c.tz.offset_at(t);
        let synced = c.source.is_some();
        let w = Jw::result(id, 400).map(|mut w| {
            let opt = |w: &mut Jw, k: &str, v: Option<i64>| {
                w.key(k);
                match v {
                    Some(v) => w.num(v),
                    None => w.null(),
                };
            };
            w.obj();
            opt(&mut w, "time_utc", synced.then_some(t));
            w.key("time_synced").num(synced).key("source");
            match c.source {
                Some(s) => w.str(s),
                None => w.null(),
            };
            w.key("local");
            if synced { w.str(&clock::civil(t, off)) } else { w.null() };
            w.key("tz").str(&c.tz_text).key("tz_name");
            match &c.tz_name {
                Some(n) => w.str(n),
                None => w.null(),
            };
            w.key("tz_offset_s").num(off).key("dst");
            match c.tz.dst_utc(clock::civil_from_days(t.div_euclid(86_400)).0) {
                Some((s, e, shift)) => w.obj().key("start").num(s).key("end").num(e).key("shift_s").num(shift).key("active").num(in_dst).end_obj(),
                None => w.null(),
            };
            w.key("servers").arr();
            for s in &c.servers {
                w.str(s);
            }
            w.end_arr();
            opt(&mut w, "last_set", c.last_set);
            w.end_obj();
            w
        });
        w.and_then(Jw::finish).unwrap_or_else(|e| frame(id, Err(e)))
    }

    /// The kept developer mode (`hub/info` `developer_mode`, with the
    /// advanced console only) and the image's `edition`.
    pub fn load_developer(&mut self, kv: &dyn KvStore, api: &mut ApiServer) {
        api.set_info("edition", if cfg!(feature = "dev") { "devtools" } else { "standard" }.into());
        if cfg!(feature = "advanced") {
            let on = kv::get(kv, DEVELOPER_KEY).is_some();
            self.developer.store(on, Ordering::Relaxed);
            api.set_info("developer_mode", on.into());
        }
    }

    fn set_developer(&mut self, kv: &dyn KvStore, api: &mut ApiServer, out: &Out, v: &J) -> Result<J, ApiError> {
        if !cfg!(feature = "advanced") {
            return Err(ApiError::new("unsupported", "this image has no developer tools"));
        }
        let on = field(v, "enabled").and_then(J::as_bool).ok_or_else(|| bad("enabled: true or false"))?;
        kv::with(kv, |s| if on { s.put(DEVELOPER_KEY, b"1") } else { s.delete(DEVELOPER_KEY) })
            .map_err(|e| ApiError::new("failed", e.to_string()))?;
        self.developer.store(on, Ordering::Relaxed);
        api.set_info("developer_mode", on.into());
        // Other pages follow without a reconnect (topic `network`).
        out(JobOut::Event(json!({"topic": "hub_updated", "developer_mode": on})));
        info!("admin: developer mode {}", if on { "on" } else { "off" });
        Ok(json!({"developer_mode": on}))
    }

    #[inline(never)]
    fn set_time(&mut self, kv: &dyn KvStore, v: &J) -> Result<(), ApiError> {
        let name = text(v, "tz_name")?.map(str::trim).filter(|n| !n.is_empty());
        if let Some(tz) = text(v, "tz")? {
            let t = clock::parse(tz).ok_or_else(|| bad("tz: a POSIX TZ string such as EET-2EEST,M3.5.0/3,M10.5.0/4"))?;
            if name.is_some_and(|n| !zone_name(n)) {
                return Err(bad("tz_name: an IANA zone name such as Europe/Kyiv (1–64 of A–Z a–z 0–9 / _ + -)"));
            }
            kv::with(kv, |s| {
                s.put(TZ_KEY, tz.trim().as_bytes())?;
                match name {
                    Some(n) => s.put(TZ_NAME_KEY, n.as_bytes()),
                    None => s.delete(TZ_NAME_KEY),
                }
            })
            .map_err(|e| ApiError::new("failed", e.to_string()))?;
            self.clock.tz = t;
            self.clock.tz_text = tz.trim().to_string();
            self.clock.tz_name = name.map(str::to_string);
        } else if name.is_some() {
            return Err(bad("tz_name: only with tz"));
        }
        if let Some(list) = field(v, "servers") {
            let servers: Vec<String> = list
                .as_array()
                .and_then(|a| a.iter().map(|s| s.as_str().map(|s| s.trim().to_string())).collect::<Option<Vec<_>>>())
                .filter(|l| (1..=3).contains(&l.len()) && l.iter().all(|s| (1..=64).contains(&s.len()) && !s.contains(',')))
                .ok_or_else(|| bad("servers: 1–3 host names"))?;
            kv::with(kv, |s| s.put(NTP_KEY, servers.join(",").as_bytes())).map_err(|e| ApiError::new("failed", e.to_string()))?;
            self.clock.servers = servers;
        }
        if let Some(p) = &self.platform {
            p.set_time(&self.clock.servers).map_err(|e| ApiError::new("failed", e))?;
        }
        info!("time: zone {} ({}), servers {}", self.clock.tz_text, self.clock.tz_name.as_deref().unwrap_or("-"), self.clock.servers.join(","));
        Ok(())
    }

    fn wifi(&self, v: &J) -> Result<J, ApiError> {
        let q = WifiReq::from(v)?;
        if q.ssid.is_empty() || q.ssid.len() > 32 {
            return Err(bad("ssid: 1–32 bytes"));
        }
        if !q.password.is_empty() && !(8..=63).contains(&q.password.len()) {
            return Err(bad("password: empty (open network) or 8–63 characters"));
        }
        self.platform()?.set_wifi(&q.ssid, &q.password).map_err(|e| ApiError::new("failed", e))?;
        warn!("admin: Wi-Fi credentials changed (SSID {:?})", q.ssid);
        Ok(json!({"stored": true, "reconnecting": true}))
    }

    fn rotate_token(&self, api: &mut ApiServer) -> Result<J, ApiError> {
        let p = self.platform()?;
        let mut b = [0u8; 12];
        p.random(&mut b);
        let token = hex(&b);
        p.save_token(&token).map_err(|e| ApiError::new("failed", e))?;
        api.set_token(token.clone());
        warn!("admin: API token rotated");
        Ok(json!({"token": token}))
    }

    fn mode(&self, v: &J) -> Result<J, ApiError> {
        let q = ModeReq::from(v)?;
        if q.mode != "hub" && q.mode != "bridge" {
            return Err(bad("mode: hub or bridge"));
        }
        self.platform()?.set_mode(&q.mode).map_err(|e| ApiError::new("failed", e))?;
        Ok(json!({"mode": q.mode, "rebooting": true}))
    }

    /// Run `f` on the job thread; `busy` while another job runs.
    fn spawn(
        &mut self,
        name: &'static str,
        out: Out,
        sid: SessionId,
        id: u64,
        f: impl FnOnce(&Out) -> Result<Reply, ApiError> + Send + 'static,
    ) -> Vec<String> {
        // One thread entry for every job (no per-closure copy of it).
        self.spawn_job(name, out, sid, id, Box::new(f))
    }

    fn spawn_job(&mut self, name: &'static str, out: Out, sid: SessionId, id: u64, f: Job) -> Vec<String> {
        let body: jobs::BgBody = Box::new(move |bg| {
            f(bg.out()).map(|r| match r {
                Reply::Json(v) => frame(id, Ok(v)),
                Reply::Frame(t) => t,
            })
        });
        self.launch(name, false, 1, Duration::from_secs(1), out, sid, id, body)
    }

    /// A background job on the heavy lane: answered at once with its ID;
    /// progress and the end come as `network` events, the result as a
    /// `job_result` frame to this session (and `network/job/result`).
    #[allow(clippy::too_many_arguments)]
    fn start_bg(&mut self, kind: &'static str, passes: u32, estimate: Duration, out: Out, sid: SessionId, id: u64, body: jobs::BgBody) -> Vec<String> {
        self.launch(kind, true, passes, estimate, out, sid, id, body)
    }

    /// Register and start a job: a request/response one (its body returns
    /// the whole result frame) or a background one.
    #[allow(clippy::too_many_arguments)]
    fn launch(&mut self, kind: &'static str, background: bool, passes: u32, estimate: Duration, out: Out, sid: SessionId, id: u64, body: jobs::BgBody) -> Vec<String> {
        // Reads and settings do not wait for a scan.
        let lane = if !background && matches!(kind, "diagnostics" | "TX power" | "install code" | "health") { Lane::Light } else { Lane::Heavy };
        let (job, cancel) = match self.board.lock().unwrap().start(lane, kind, background, passes, estimate) {
            Ok(j) => j,
            Err(e) => return vec![frame(id, Err(e))],
        };
        // A job thread needs its stack in one block plus room for its
        // result and the frames in flight: without it, refuse instead of
        // running the heap dry. Both in byte-accessible internal RAM
        // (`Platform::heap`), where thread stacks are: on the Dongle Max
        // the internal RAM in all also counts IRAM that no stack can use.
        // The worker's stack exists already; only a second job needs its
        // own.
        let own_stack = self.worker.as_ref().is_none_or(jobs::Worker::is_busy);
        let need = if own_stack { self.job_stack } else { 0 };
        if let Some((free, largest)) = self.platform.as_ref().and_then(|p| p.heap())
            && (free < need + JOB_HEAP_RESERVE || largest < need)
        {
            self.board.lock().unwrap().finish(job);
            let e = ApiError::new(
                "busy",
                format!(
                    "low memory ({} KB free, largest block {} KB, of byte-accessible internal RAM): try again when the running job ended",
                    free / 1024,
                    largest / 1024
                ),
            );
            return vec![frame(id, Err(e))];
        }
        let exec = jobs::Exec { worker: self.worker.as_ref(), stack: self.job_stack, platform: self.platform.clone() };
        match jobs::run(self.board.clone(), job, kind, cancel, out, sid, exec, (!background).then_some(id), body) {
            Ok(()) if background => {
                vec![format!("{{\"id\":{id},\"type\":\"result\",\"success\":true,\"result\":{{\"job\":{job},\"kind\":\"{kind}\",\"passes\":{passes}}}}}")]
            }
            Ok(()) => Vec::new(),
            Err(e) => vec![frame(id, Err(e))],
        }
    }

    /// Progress events of the running background jobs (the app sends them
    /// once a second).
    #[inline(never)]
    pub fn progress_events(&self) -> Vec<J> {
        self.board.lock().unwrap().progress_events()
    }

    /// Maintenance jobs running (on their threads).
    pub fn jobs_running(&self) -> usize {
        self.board.lock().unwrap().running()
    }

    /// Scan progress from the coordinator: `done` of `total` channels.
    #[inline(never)]
    pub fn scan_progress(&self, done: u8, total: u8) {
        self.board.lock().unwrap().scan_progress(done, total);
    }

    fn ncp_job(&mut self, ctx: Ctx<'_>, sid: SessionId, head: &Head, v: &J) -> Vec<String> {
        let id = head.id;
        let records = ctx.records.clone();
        let net = ctx.net.clone();
        let out = ctx.out.clone();
        let fail = |e: ApiError| vec![frame(id, Err(e))];
        match head.ty.as_str() {
            "network/energy_scan" => {
                let (mask, duration, passes) = match scan_params(v, 8) {
                    Ok(p) => p,
                    Err(e) => return fail(e),
                };
                let wifi = self.platform.as_ref().and_then(|p| p.wifi_channel());
                let est = scan_estimate(mask, duration);
                #[cfg(feature = "health-extras")]
                let health = self.health.clone();
                self.start_bg(
                    "energy_scan",
                    passes,
                    est,
                    out,
                    sid,
                    id,
                    Box::new(move |bg| {
                        let t = std::time::Instant::now();
                        // Per channel 11..=26: (sum, max) of the energy, max RSSI.
                        let mut agg = [(0u32, 0u8, i8::MIN); 16];
                        let mut done = 0;
                        let mut text = String::new();
                        while done < passes && !bg.cancelled() {
                            let p = std::time::Instant::now();
                            let scan = net.energy_scan(mask, duration).map_err(|e| ncp_error("energy scan", e))?;
                            for c in scan.iter().filter(|c| (11..=26).contains(&c.channel)) {
                                let a = &mut agg[usize::from(c.channel - 11)];
                                *a = (a.0 + u32::from(c.energy), a.1.max(c.energy), a.2.max(c.max_rssi_dbm));
                            }
                            done += 1;
                            bg.pass_done(done, p.elapsed());
                            text = energy_result(&agg, mask, done, passes, bg.cancelled(), wifi, current_channel(&*net), t)?;
                            if done < passes && !bg.cancelled() {
                                bg.partial(&text);
                            }
                        }
                        // The health page's history of scans.
                        #[cfg(feature = "health-extras")]
                        {
                            let seen: Vec<(u8, u8, u8)> = (11u8..=26)
                                .filter(|c| mask & (1 << c) != 0 && done > 0)
                                .map(|c| {
                                    let a = agg[usize::from(c - 11)];
                                    (c, (a.0 / done) as u8, a.1)
                                })
                                .collect();
                            health.lock().unwrap().scan(&seen, false);
                        }
                        Ok(text)
                    }),
                )
            }
            "network/active_scan" => {
                let (mask, duration, _) = match scan_params(v, 6) {
                    Ok(p) => p,
                    Err(e) => return fail(e),
                };
                self.start_bg(
                    "active_scan",
                    1,
                    scan_estimate(mask, duration),
                    out,
                    sid,
                    id,
                    Box::new(move |_| {
                        let t = std::time::Instant::now();
                        let found = net.active_scan(mask, duration).map_err(|e| ncp_error("active scan", e))?;
                        let own = net.status().and_then(|s| s.network).map(|n| (n.pan_id, n.ext_pan_id));
                        // Every router of a network beacons: one entry per
                        // network and channel, its best beacon, and the count.
                        let mut nets: Vec<(&Beacon, u32)> = Vec::new();
                        for b in &found {
                            match nets.iter_mut().find(|(n, _)| (n.channel, n.pan_id, n.ext_pan_id) == (b.channel, b.pan_id, b.ext_pan_id)) {
                                Some((n, c)) => {
                                    *c += 1;
                                    if b.lqi > n.lqi {
                                        *n = b;
                                    }
                                }
                                None => nets.push((b, 1)),
                            }
                        }
                        let mut w = Jw::value(100 + 200 * nets.len())?;
                        w.obj().key("networks").arr();
                        for (b, n) in nets {
                            w.obj().key("channel").num(b.channel).key("pan_id").num(b.pan_id).key("ext_pan_id").str(&be_hex(&b.ext_pan_id));
                            w.key("src").num(b.src).key("lqi").num(b.lqi).key("rssi").num(b.rssi).key("permit_join").num(b.permit_join);
                            w.key("stack_profile").num(b.stack_profile).key("update_id").num(b.update_id);
                            w.key("beacons").num(n).key("own").num(own == Some((b.pan_id, b.ext_pan_id))).end_obj();
                        }
                        w.end_arr().key("duration_ms").num(t.elapsed().as_millis() as u64).end_obj();
                        w.finish_value()
                    }),
                )
            }
            "network/change_channel" => {
                let q = match ChannelReq::from(v) {
                    Ok(q) => q,
                    Err(e) => return fail(e),
                };
                if !(11..=26).contains(&q.channel) {
                    return fail(bad("channel: 11–26"));
                }
                self.spawn("channel change", out, sid, id, move |out| {
                    let r = net.change_channel(q.channel).map_err(|e| ncp_error("channel change", e))?;
                    out(JobOut::Event(
                        json!({"topic": "network_updated", "reason": "channel_changed", "channel": r.channel, "nwk_update_id": r.nwk_update_id}),
                    ));
                    Ok(Reply::Json(json!({"channel": r.channel, "nwk_update_id": r.nwk_update_id})))
                })
            }
            "network/set_tx_power" => {
                let q = match TxPowerReq::from(v) {
                    Ok(q) => q,
                    Err(e) => return fail(e),
                };
                self.spawn("TX power", out, sid, id, move |out| {
                    let applied = net.set_tx_power(q.dbm).map_err(|e| ncp_error("TX power", e))?;
                    records.tx_power_set(q.dbm);
                    out(JobOut::Event(json!({"topic": "network_updated", "reason": "tx_power", "tx_power": applied})));
                    Ok(Reply::Json(json!({"requested_dbm": q.dbm, "applied_dbm": applied})))
                })
            }
            "network/ncp_log" => {
                let q = match NcpLogReq::from(v) {
                    Ok(q) => q,
                    Err(e) => return fail(e),
                };
                self.spawn("NCP log", out, sid, id, move |_| {
                    net.ncp_log(q.level).map(|l| Reply::Json(ncp_log_json(&l))).map_err(|e| ncp_error("NCP log", e))
                })
            }
            "network/diagnostics" => {
                let q = match DiagReq::from(v) {
                    Ok(q) => q,
                    Err(e) => return fail(e),
                };
                let groups = q.groups.unwrap_or(0xFF);
                #[cfg(feature = "remote-radio")]
                let remote = self.remote.clone();
                self.spawn("diagnostics", out, sid, id, move |_| {
                    #[cfg(feature = "remote-radio")]
                    let radio = remote.map(|l| {
                        let st = l.status();
                        let down = st.state != hub_link::LinkState::Connected || st.warning.is_some();
                        (crate::radio::status_json(&st), down.then(|| st.summary()))
                    });
                    #[cfg(not(feature = "remote-radio"))]
                    let radio = None;
                    diagnostics(&net.diagnostics(groups, q.reset), radio, id).map(Reply::Frame)
                })
            }
            "network/backup" => {
                let q = match BackupReq::from(v) {
                    Ok(q) => q,
                    Err(e) => return fail(e),
                };
                if q.keys && !keys_may_leave(ctx.api) {
                    return fail(ApiError::new("unauthorized", "backups with keys need an API token"));
                }
                if q.keep && !q.keys {
                    return fail(bad("keep: a kept backup holds the network key (keys true)"));
                }
                if !ctx.status.caps.as_ref().is_some_and(|c| c.backup.export) {
                    return fail(ApiError::new("unsupported", "the NCP has no BACKUP_RESTORE"));
                }
                let known = (ctx.known)();
                let source = self.source.clone();
                let now_s = ctx.now_s;
                self.spawn("backup", out, sid, id, move |_| {
                    let b = take_backup(&*net, &*records, q.keys, &known, &source, now_s, id)?;
                    if q.keep {
                        keep_replaced(&*records, &b)?;
                    }
                    Ok(Reply::Frame(b.frame))
                })
            }
            "network/reset" => self.reset(ctx, sid, id, v, Replace::Reset),
            "network/form" => self.reset(ctx, sid, id, v, Replace::Form),
            "network/adopt" => self.reset(ctx, sid, id, v, Replace::Adopt),
            other => fail(ApiError::new("unsupported", other.to_string())),
        }
    }

    /// `network/paths`: the passive map now (no airtime, no job).
    fn passive_map(&self, ctx: &Ctx<'_>, id: u64) -> Result<String, ApiError> {
        let snap = self.paths.lock().unwrap().snapshot();
        let known = (ctx.known)();
        let coord_ieee = ctx.status.ncp.as_ref().and_then(|n| n.ieee);
        let route_records = ctx.status.caps.as_ref().is_some_and(|c| c.route_records);
        let mut notes: Vec<&str> = Vec::new();
        notes.extend(match self.backend {
            Some(BackendKind::Ezsp) => Some("EmberZNet names no last hop: paths come from Route Records only"),
            Some(BackendKind::Zrhp) if route_records => Some("paths from the zigbee-rs NCP's Route Records and the last hop of every frame"),
            Some(BackendKind::Zrhp) => Some("the zigbee-rs NCP sends no Route Records yet: a device behind routers shows its last hop only"),
            Some(BackendKind::Znp) => Some("paths from Route Records and the last hop of every frame (Z-Stack reports no RSSI)"),
            None => None,
        });
        if snap.is_empty() {
            notes.push("no device heard yet");
        }
        snap.reply(id, &known, coord_ieee, ctx.now_s, &notes, self.paths_reply_bytes)
    }

    /// What `network/health` notes of this backend and the samples.
    #[cfg_attr(not(feature = "health-extras"), allow(unused_variables))]
    fn health_notes(&self, health: &Health, route_records: bool) -> Vec<&'static str> {
        let mut notes: Vec<&'static str> = Vec::new();
        notes.extend(match self.backend {
            Some(BackendKind::Ezsp) => Some("EmberZNet names no last hop: a device's LQI and RSSI are its last relay's once its Route Record says it is relayed"),
            Some(BackendKind::Zrhp) if route_records => None,
            Some(BackendKind::Zrhp) => Some("the zigbee-rs NCP sends no Route Records yet: route changes are changes of a device's last hop"),
            Some(BackendKind::Znp) => Some("Z-Stack reports no RSSI and few NCP counters: the hub's own delivery counters stand in"),
            None => None,
        });
        #[cfg(feature = "health-extras")]
        if !health.sampled() {
            notes.push("the NCP's counters are read five minutes after the start, then hourly (refresh reads them now)");
        }
        notes
    }

    /// `network/health` at once: the network and a page of devices
    /// (`offset`, `limit`), within the reply limit.
    fn health_reply(&self, ctx: &Ctx<'_>, id: u64, v: &J) -> Result<String, ApiError> {
        let (offset, limit) = (num::<usize>(v, "offset")?.unwrap_or(0), num::<usize>(v, "limit")?);
        let members = (ctx.members)();
        let snap = self.paths.lock().unwrap().snapshot();
        let channel = ctx.status.network.as_ref().map(|n| n.channel);
        let h = self.health.lock().unwrap();
        let notes = self.health_notes(&h, ctx.status.caps.as_ref().is_some_and(|c| c.route_records));
        let view = View { members: &members, paths: Some(&snap), channel, now_s: ctx.now_s, notes: &notes };
        h.reply(id, &view, offset, limit, self.paths_reply_bytes)
    }

    /// `devices/health`: one device (with `health-extras` every hour of its
    /// ring).
    fn device_health(&self, ctx: &Ctx<'_>, id: u64, v: &J) -> Result<String, ApiError> {
        let dev = need(text(v, "device")?, "device")?;
        let members = (ctx.members)();
        let m = members.iter().find(|m| m.id == dev).ok_or_else(|| ApiError::new("not_found", format!("no Zigbee device {dev}")))?;
        let snap = self.paths.lock().unwrap().snapshot();
        let channel = ctx.status.network.as_ref().map(|n| n.channel);
        let view = View { members: &members, paths: Some(&snap), channel, now_s: ctx.now_s, notes: &[] };
        self.health.lock().unwrap().device_reply(id, m, &view)
    }

    /// `network/health/set`: `light_scan_h` (0 off, 1–24: the periodic
    /// light scan's interval), kept in the host store.
    #[cfg(feature = "health-extras")]
    fn set_health(&mut self, kv: &dyn KvStore, v: &J) -> Result<J, ApiError> {
        let h: u8 = need(num(v, "light_scan_h")?, "light_scan_h")?;
        if h > 24 {
            return Err(bad("light_scan_h: 0 (off) to 24"));
        }
        let text = format!("{{\"light_scan_h\":{h}}}");
        kv::with(kv, |s| s.put(HEALTH_KEY, text.as_bytes())).map_err(|e| ApiError::new("failed", format!("not stored: {e}")))?;
        self.health.lock().unwrap().set_light_scan_h(h);
        Ok(json!({"light_scan_h": h}))
    }

    /// Without `health-extras`: no light scan to set.
    #[cfg(not(feature = "health-extras"))]
    fn set_health(&mut self, _kv: &dyn KvStore, _v: &J) -> Result<J, ApiError> {
        Err(ApiError::new("unsupported", "this image has no light scan (the 4 MB image leaves out the health extras)"))
    }

    /// The health settings from the host store (at the start).
    #[cfg(feature = "health-extras")]
    pub fn load_health(&mut self, kv: &dyn KvStore) {
        let v = kv::with(kv, |s| s.get(HEALTH_KEY)).and_then(|b| serde_json::from_slice::<J>(&b).ok());
        if let Some(h) = v.as_ref().and_then(|v| v["light_scan_h"].as_u64()).filter(|h| *h <= 24) {
            self.health.lock().unwrap().set_light_scan_h(h as u8);
        }
    }

    /// `network/health` with `refresh`: a health sample on the light lane
    /// (the NCP's counters and the coordinator's tables into
    /// [`Self::health`]), then the answer.
    #[cfg(feature = "health-extras")]
    fn health_job(&mut self, ctx: &Ctx<'_>, sid: SessionId, id: u64, v: &J) -> Vec<String> {
        let page = match (num::<usize>(v, "offset"), num::<usize>(v, "limit")) {
            (Ok(o), Ok(l)) => (o.unwrap_or(0), l),
            (Err(e), _) | (_, Err(e)) => return vec![frame(id, Err(e))],
        };
        let (net, health, paths, aps) = (ctx.net.clone(), self.health.clone(), self.paths.clone(), ctx.aps);
        let members = (ctx.members)();
        let channel = ctx.status.network.as_ref().map(|n| n.channel);
        let notes = self.health_notes(&health.lock().unwrap(), ctx.status.caps.as_ref().is_some_and(|c| c.route_records));
        let (now_s, max) = (ctx.now_s, self.paths_reply_bytes);
        self.spawn("health", ctx.out.clone(), sid, id, move |_| {
            take_sample(&*net, &health, aps);
            let snap = paths.lock().unwrap().snapshot();
            let view = View { members: &members, paths: Some(&snap), channel, now_s, notes: &notes };
            health.lock().unwrap().reply(id, &view, page.0, page.1, max).map(Reply::Frame)
        })
    }

    /// The hourly health sample (the app's tick): nothing when a light job
    /// runs, the next evaluation tries again (the sample counts once its
    /// job started).
    #[cfg(feature = "health-extras")]
    pub fn health_sample(&mut self, net: &Arc<dyn NetworkAdmin>, out: Out, aps: (u64, u64)) {
        let health = self.health.clone();
        let net = net.clone();
        let r = self.spawn("health", out, INTERNAL_SESSION, 0, move |_| {
            take_sample(&*net, &health, aps);
            Ok(Reply::Frame(String::new()))
        });
        if r.is_empty() {
            self.health.lock().unwrap().sample_started();
        } else {
            log::debug!("health: sample not taken now (a light job runs)");
        }
    }

    /// The periodic light scan (heavy lane, the app's tick): each channel
    /// alone at the shortest duration (15.36 ms × 3), the network's first,
    /// half a second apart, each only while [`Self::idle`] (up to a minute
    /// each; else it ends there and keeps what it has). Refused while a
    /// heavy job runs: the next evaluation tries again.
    #[cfg(feature = "health-extras")]
    pub fn light_scan(&mut self, net: &Arc<dyn NetworkAdmin>, out: Out) {
        let health = self.health.clone();
        let idle = self.idle.clone();
        let net = net.clone();
        let r = self.spawn("light_scan", out, INTERNAL_SESSION, 0, move |_| {
            let own = current_channel(&*net);
            let order = own.into_iter().chain((11u8..=26).filter(|c| Some(*c) != own));
            let mut seen: Vec<(u8, u8, u8)> = Vec::new();
            'channels: for c in order {
                let t = std::time::Instant::now();
                while !idle.load(Ordering::Relaxed) {
                    if t.elapsed() > Duration::from_secs(60) {
                        break 'channels;
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
                match net.energy_scan(1 << c, 1) {
                    Ok(r) => seen.extend(r.iter().filter(|e| e.channel == c).map(|e| (c, e.energy, e.energy))),
                    Err(e) if matches!(e.meaning(), CoordError::Unsupported) => break,
                    Err(e) => warn!("health: light scan of channel {c}: {e}"),
                }
                std::thread::sleep(LIGHT_SCAN_GAP);
            }
            info!("health: light scan, {} channels", seen.len());
            health.lock().unwrap().scan(&seen, true);
            Ok(Reply::Frame(String::new()))
        });
        if r.is_empty() {
            self.health.lock().unwrap().light_scan_started();
        } else {
            log::debug!("health: light scan not started now (a heavy job runs)");
        }
    }

    fn job_topology(&mut self, ctx: Ctx<'_>, sid: SessionId, id: u64, q: TopologyReq) -> Vec<String> {
        let net = ctx.net.clone();
        let known = (ctx.known)();
        let now_s = ctx.now_s;
        let paths = self.paths.clone();
        self.start_bg(
            jobs::TOPOLOGY,
            1,
            Duration::from_secs(10),
            ctx.out.clone(),
            sid,
            id,
            Box::new(move |bg| {
                let opts = ScanOpts { routes: q.routes, cancel: Some(bg.cancel_flag()), ..ScanOpts::default() };
                let mut progress = |scanned: usize, queued: usize| bg.fraction((scanned * 1000 / (scanned + queued).max(1)) as u32);
                topology::scan(&*net, &known, opts, now_s, Some(&paths), &mut progress)
            }),
        )
    }

    /// `network/restore`: `backup` (OCB, its `devices` optional), then any
    /// number of `devices` batches while `more` is true; the last request
    /// starts the restore. Each request is one small JSON value: a large
    /// backup never has to be in RAM at once. Replacing a network the NCP
    /// stores needs `force`; re-tagging records of another network
    /// (`NcpNv`), `confirm`; a coordinator IEEE the NCP can store only once
    /// (EZSP), `confirm_ieee_write_once`. The backend checks first
    /// (`restore_check`): a refusal changes nothing.
    fn restore(&mut self, ctx: Ctx<'_>, sid: SessionId, id: u64, v: &J) -> Vec<String> {
        let fail = |e: ApiError| vec![frame(id, Err(e))];
        let more = match flag(v, "more", false) {
            Ok(m) => m,
            Err(e) => return fail(e),
        };
        if let Some(b) = field(v, "backup") {
            let opts = (
                flag(v, "allow_ieee_change", true),
                flag(v, "force", false),
                flag(v, "confirm", false),
                flag(v, "skip_backup", false),
                flag(v, "confirm_ieee_write_once", false),
            );
            let (Ok(allow_ieee_change), Ok(force), Ok(confirm), Ok(skip_backup), Ok(ieee_write_once)) = opts else {
                return fail(bad("allow_ieee_change, force, confirm, skip_backup, confirm_ieee_write_once: true or false"));
            };
            self.staged = None;
            let groups = b.pointer("/metadata/internal/zigbee_rs/groups").and_then(J::as_array).cloned();
            let encoder = match ctx.net.restore_encoder() {
                Ok(e) => e,
                Err(e) => return fail(ncp_error("restore", e)),
            };
            // Routers the registry knows (node descriptor) get no child
            // entry, whatever an older backup's `is_child` says.
            let policy = ocb::DevicePolicy { routers: known_routers(&(ctx.known)()), defer: false };
            match ocb::to_restore(b, encoder, policy) {
                Ok(restore) => self.staged = Some(Staged { restore, groups, allow_ieee_change, ieee_write_once, force, confirm, skip_backup }),
                Err(e) => return fail(bad(e)),
            }
        } else if let Some(devices) = field(v, "devices") {
            let Some(st) = self.staged.as_mut() else {
                return fail(bad("no restore staged: send the backup first"));
            };
            if let Err(e) = ocb::add_devices(&mut st.restore, devices) {
                self.staged = None;
                return fail(bad(e));
            }
        } else {
            return fail(bad("backup (OCB object) or devices (a batch after the backup)"));
        }
        let staged = self.staged.as_ref().map_or(0, |s| s.restore.devices.len());
        if staged > MAX_RESTORE_DEVICES {
            self.staged = None;
            return fail(bad(format!("more than {MAX_RESTORE_DEVICES} devices")));
        }
        if more {
            return vec![frame(id, Ok(json!({"staged_devices": staged})))];
        }
        let Some(Staged { restore, groups, allow_ieee_change, ieee_write_once, force, confirm, skip_backup }) = self.staged.take() else {
            return fail(bad("no restore staged"));
        };
        let records = ctx.records.clone();
        let net = ctx.net.clone();
        if !ctx.status.caps.as_ref().is_some_and(|c| c.backup.restore) {
            return fail(ApiError::new("unsupported", "the NCP has no BACKUP_RESTORE"));
        }
        let st = ctx.status;
        if st.network_state != NetState::None && !force {
            let pan = st.network.map_or(String::from("?"), |n| format!("0x{:04X}", n.pan_id));
            return fail(bad(format!(
                "the NCP runs a network (PAN {pan}); set force to replace it (it is backed up first unless skip_backup)"
            )));
        }
        // NcpNv: the records are another network's, or of unknown origin.
        if !confirm && !ctx.records.may_restore(restore.ext_pan_id) {
            return fail(ApiError::new(
                "registry_read_only",
                format!(
                    "the device registry ({}) holds the records of another network than the backup's: the restore re-tags them as the restored network's; set confirm to do so",
                    ctx.records.registry().as_str()
                ),
            ));
        }
        let ncp_nv = st.caps.as_ref().is_some_and(|c| c.ownership == OwnershipModel::NcpNv);
        let known = (ctx.known)();
        let source = self.source.clone();
        let now_s = ctx.now_s;
        let opts = RestoreOptions {
            allow_ieee_change,
            ieee_write_once,
            nwk_margin: 10_000,
            aps_margin: if restore.tclk_counter_known { 10_000 } else { ocb::UNKNOWN_APS_MARGIN },
        };
        self.spawn("restore", ctx.out.clone(), sid, id, move |out| {
            let ocb::Restore { encoder, ext_pan_id, key_id, .. } = restore;
            let blob = encoder.finish();
            // A refusal (e.g. an IEEE the NCP cannot take) changes nothing.
            net.restore_check(&blob, opts).map_err(restore_error)?;
            let mut previous = None;
            if network_state(&*net) == NetState::Up && !skip_backup {
                let mut b = take_backup(&*net, &*records, true, &known, &source, now_s, id).map_err(|e| {
                    ApiError::new(&e.code, format!("automatic backup before the restore failed ({}); set skip_backup to restore anyway", e.message))
                })?;
                b.kept = keep_or_last(&*records, &b, ext_pan_id, key_id)?;
                previous = Some(b);
            }
            let replaced = replace(&*net, &*records, || {
                // NcpNv: the network the NCP stores goes first, then the
                // records are tagged with the backup's network (as for
                // network/reset), so that an interrupted restore leaves
                // them the restored network's (refusals came before, in
                // restore_check, and changed nothing).
                if ncp_nv && network_state(&*net) != NetState::None {
                    net.leave_reset(false).map_err(|e| ncp_error("leave/reset", e))?;
                }
                records.forming(Some(ext_pan_id));
                net.backup_restore(blob, opts).map_err(restore_error)
            });
            let report = match replaced {
                Ok(r) => r,
                Err(e) => return failed_with_backup(id, e, previous.as_ref()),
            };
            // The operator's TX power: this hub's, else the one a backup of
            // a hub carries (this hub's from now on); neither: the NCP's own.
            if let Some(p) = net.tx_power_setting().or(restore.tx_power_set) {
                match net.set_tx_power(p) {
                    Ok(_) => records.tx_power_set(p),
                    Err(e) => warn!("admin: TX power after the restore: {e}"),
                }
            }
            out(JobOut::Reimport);
            if let Some(g) = groups {
                out(JobOut::Groups(g));
            }
            out(JobOut::Event(json!({"topic": "network_updated", "reason": "restored"})));
            let note = note_name;
            // The previous network's backup (kept as bkp/replaced/<epid>
            // unless it is the backup's network, and as bkp/last unless the
            // records were another network's), as network/reset answers it.
            let prev = previous_backup(previous.as_ref())?;
            let mut w = Jw::result(id, 400 + 40 * report.notes.len() + prev.len())?;
            w.obj().key("pan_id").num(restore.pan_id).key("channel").num(restore.channel);
            w.key("coordinator_ieee").str(&be_hex(&restore.coordinator_ieee)).key("devices").num(restore.devices.len());
            w.key("nwk_fc_start").num(report.nwk_fc_start).key("aps_fc_start").num(report.aps_fc_start);
            w.key("link_keys_on_ncp").num(report.link_keys_on_ncp).key("link_keys_host_backed").num(report.link_keys_host_backed);
            w.key("children").num(report.children).key("notes").arr();
            for (i, n) in &report.notes {
                w.obj().key("index").num(i).key("note").str(note(*n)).end_obj();
            }
            w.end_arr().key("previous_network_backed_up").num(previous.is_some()).key("previous_backup").raw(&prev).end_obj();
            drop(previous);
            Ok(Reply::Frame(w.finish()?))
        })
    }

    /// `network/reset` (leave the network, backed up first unless
    /// `skip_backup`, then form a new one), `network/form` (only where the
    /// backend reports no network; nothing to confirm) and `network/adopt`
    /// (`confirm` = `"ADOPT"`: the network stored on the NCP that the
    /// session held down because the records do not own it, EZSP's stick
    /// moved from another coordinator, is brought up and becomes the
    /// records', as a formed one; nothing on the NCP changes).
    fn reset(&mut self, ctx: Ctx<'_>, sid: SessionId, id: u64, v: &J, mode: Replace) -> Vec<String> {
        let fail = |e: ApiError| vec![frame(id, Err(e))];
        let q = match ResetReq::from(v) {
            Ok(q) => q,
            Err(e) => return fail(e),
        };
        let form_only = mode == Replace::Form;
        let adopt = mode == Replace::Adopt;
        if adopt {
            if q.confirm != "ADOPT" {
                return fail(bad("confirm must be \"ADOPT\""));
            }
            if ctx.records.held().is_none() {
                return fail(ApiError::new("invalid_state", "no stored network is held (network/info held)"));
            }
        }
        if form_only && ctx.status.ownership != NetworkOwnership::NoNetwork {
            return fail(bad(format!(
                "the NCP reports {} network ownership, not no_network: network/reset replaces a network",
                ctx.status.ownership.as_str()
            )));
        }
        // Forming takes the records: only the hub's own of no formed
        // network (or none yet). Foreign or unverified ones, or those of a
        // network the NCP lost, need adopt/clear (with confirm), or a
        // network/reset ("RESET").
        if form_only && !ctx.records.may_form() {
            let why = match ctx.records.registry() {
                RegistryState::Owned => "the device registry holds a network the NCP no longer runs".to_string(),
                s => format!("the device registry is {}", s.as_str()),
            };
            let hint = match ctx.records.adopt_refused() {
                Some(h) => format!("{why}: {h}"),
                None => format!("{why}: network/registry/adopt or clear it, or replace the network with network/reset"),
            };
            return fail(ApiError::new("registry_read_only", hint));
        }
        if mode == Replace::Reset && q.confirm != "RESET" {
            return fail(bad("confirm must be \"RESET\""));
        }
        let channels = match (q.channel, &q.channels) {
            (Some(c), _) => vec![c],
            (None, Some(list)) => list.clone(),
            (None, None) => Vec::new(),
        };
        let mask = match mask_of(&channels) {
            Ok(0) => FormParams::default().channel_mask,
            Ok(m) => m,
            Err(e) => return fail(e),
        };
        if q.pan_id.is_some_and(|p| p == 0 || p >= 0xFFF7) {
            return fail(bad("pan_id: 0x0001–0xFFF6"));
        }
        let epid = match q.ext_pan_id.as_deref().map(|h| {
            let digits: String = h.chars().filter(|c| c.is_ascii_hexdigit()).collect();
            let mut b = [0u8; 8];
            if digits.len() != 16 {
                return Err(bad("ext_pan_id: 16 hex digits (big-endian)"));
            }
            for i in 0..8 {
                b[7 - i] = u8::from_str_radix(&digits[2 * i..2 * i + 2], 16).map_err(|_| bad("ext_pan_id"))?;
            }
            if b == [0; 8] || b == [0xFF; 8] { Err(bad("ext_pan_id: not all zero or all ones")) } else { Ok(b) }
        }) {
            Some(Err(e)) => return fail(e),
            Some(Ok(b)) => Some(b),
            None => None,
        };
        let records = ctx.records.clone();
        let net = ctx.net.clone();
        let known = (ctx.known)();
        let source = self.source.clone();
        let now_s = ctx.now_s;
        let skip_backup = q.skip_backup;
        let tx_power = q.tx_power;
        // Only the operator's "leave" is announced on air: the replaced
        // network stays restorable from its kept backup, its routers still
        // knowing the coordinator.
        let announce = q.leave;
        let name = match mode {
            Replace::Reset => "network reset",
            Replace::Form => "form",
            Replace::Adopt => "network adopt",
        };
        self.spawn(name, ctx.out.clone(), sid, id, move |out| {
            let mut backup = None;
            let state = if mode == Replace::Reset { network_state(&*net) } else { NetState::None };
            // An NCP whose stored network is unknown (an EZSP session that
            // held it down: the records do not own it) is left too: the
            // reset replaces whatever it stores.
            let stored = mode == Replace::Reset && net.status().is_some_and(|s| s.ownership == NetworkOwnership::Unknown);
            if state == NetState::Up && !skip_backup {
                let mut b = take_backup(&*net, &*records, true, &known, &source, now_s, id).map_err(|e| {
                    ApiError::new(&e.code, format!("automatic backup failed ({}); nothing was changed; set skip_backup to reset anyway", e.message))
                })?;
                keep_replaced(&*records, &b)?;
                b.kept = KEPT_REPLACED;
                backup = Some(b);
            }
            let formed = replace(&*net, &*records, || {
                if adopt {
                    net.bring_up_stored().map_err(|e| ncp_error("adopt", e))?;
                    return net.status().and_then(|s| s.network).ok_or_else(|| ApiError::new("failed", "adopt: no network"));
                }
                if state != NetState::None || stored {
                    net.leave_reset(announce).map_err(|e| ncp_error("leave/reset", e))?;
                }
                let req = FormParams {
                    channel_mask: mask,
                    pan_id: q.pan_id,
                    ext_pan_id: records.forming(epid),
                    network_key: None,
                    tx_power: tx_power.or(net.tx_power_setting()).unwrap_or(0),
                };
                net.form(req).map_err(|e| ncp_error("form", e))
            });
            let formed = match formed {
                Ok(f) => f,
                Err(e) => return failed_with_backup(id, e, backup.as_ref()),
            };
            if let Some(dbm) = tx_power {
                match net.set_tx_power(dbm) {
                    Ok(_) => records.tx_power_set(dbm),
                    Err(e) => warn!("admin: TX power after forming: {e}"),
                }
            }
            out(JobOut::Reimport);
            out(JobOut::Event(json!({"topic": "network_updated", "reason": if adopt { "adopted" } else { "formed" }})));
            let prev = previous_backup(backup.as_ref())?;
            let mut w = Jw::result(id, prev.len() + 160)?;
            w.obj().key("network").obj().key("pan_id").num(formed.pan_id).key("ext_pan_id").str(&be_hex(&formed.ext_pan_id));
            w.key("channel").num(formed.channel).end_obj().key("previous_backup").raw(&prev).end_obj();
            drop(backup);
            Ok(Reply::Frame(w.finish()?))
        })
    }
}

/// The API name of a [`hub_coord::restore_note`].
fn note_name(n: u8) -> &'static str {
    ["", "host_backed", "child_demoted", "ignored", "floor_raised", "ieee_kept", "ieee_written_once", "ieee_rewritten", "tclk_root_generated", "update_id_not_restored", "counters_unknown"]
        .get(usize::from(n))
        .copied()
        .unwrap_or("unknown")
}

/// `hub/system` `store.state` as the `store` events last announced it
/// (`was`): `almost_full` stays until the fill is below 75 %, so a client
/// that connects sees the state the others were told.
fn remembered_state(store: &mut J, j: &hub_store::JournalStats, was: Option<&'static str>) {
    if let Some(o) = store.as_object_mut() {
        o.insert("state".into(), crate::backend::store_state(j, was).into());
    }
}

/// The NCP's counters and the coordinator's tables (and capacities) into
/// `health`, with the hub's delivery counters `aps` (a job thread: the
/// reads block).
#[cfg(feature = "health-extras")]
fn take_sample(net: &dyn NetworkAdmin, health: &Mutex<Health>, aps: (u64, u64)) {
    let d = net.diagnostics(0xFF, false);
    let t = net.coordinator_tables(true);
    let caps = net.status().and_then(|s| s.caps);
    let sample = Sampled::new(&d, &t, caps.as_deref(), aps);
    health.lock().unwrap().sample(&sample);
}

/// The NCP's network state as the backend reports it now.
fn network_state(net: &dyn NetworkAdmin) -> NetState {
    net.status().map_or(NetState::None, |s| s.network_state)
}

/// The channel the network runs on now.
fn current_channel(net: &dyn NetworkAdmin) -> Option<u8> {
    net.status().and_then(|s| s.network).map(|n| n.channel)
}

/// `f` replaces the NCP's network: meanwhile the records decide nothing
/// on what the NCP reports, then the new network becomes theirs. Fails when
/// its ownership could not be saved (the next session would not bring it
/// up as the hub's).
fn replace<T>(net: &dyn NetworkAdmin, records: &dyn Records, f: impl FnOnce() -> Result<T, ApiError>) -> Result<T, ApiError> {
    records.replacing();
    let r = f();
    let now = r.as_ref().ok().and_then(|_| net.status()).and_then(|s| Some((s.ownership, s.epoch?)));
    let saved = records.replaced(now.as_ref().map(|(o, e)| (o, *e)));
    let v = r?;
    saved.map_err(|e| ApiError::new("failed", format!("the hub's ownership record of the network could not be saved: {e}")))?;
    Ok(v)
}

/// Between two channels of the light scan: the radio back on the
/// network's channel.
#[cfg(feature = "health-extras")]
const LIGHT_SCAN_GAP: Duration = Duration::from_millis(if cfg!(test) { 1 } else { 500 });

/// Heap a job needs besides its stack (its result, frames in flight).
const JOB_HEAP_RESERVE: usize = 16 * 1024;

/// `(channel mask, duration_exp, passes)` of a scan request.
#[inline(never)]
fn scan_params(v: &J, max_exp: u8) -> Result<(u32, u8, u32), ApiError> {
    let q = ScanReq::from(v)?;
    let mask = q.channels.as_deref().map(mask_of).transpose()?.unwrap_or(0x07FF_F800);
    if mask == 0 {
        return Err(bad("no channels"));
    }
    Ok((mask, q.duration_exp.unwrap_or(3).min(max_exp), u32::from(q.passes.unwrap_or(q.count.unwrap_or(1)).clamp(1, 10))))
}

/// Radio time of one scan pass (spec 7.2: 15.36 ms × (2ⁿ + 1) per channel),
/// ×1.5 for the NCP interleaving it with the stack.
fn scan_estimate(mask: u32, duration_exp: u8) -> Duration {
    let per_us = 15_360 * ((1u64 << duration_exp.min(14)) + 1);
    Duration::from_micros(per_us * u64::from((mask & 0x07FF_F800).count_ones()) * 3 / 2 + 200_000)
}

/// The energy-scan result after `done` passes: average and peak energy per
/// channel, the recommendation on the averages.
#[allow(clippy::too_many_arguments)]
fn energy_result(
    agg: &[(u32, u8, i8); 16],
    mask: u32,
    done: u32,
    passes: u32,
    cancelled: bool,
    wifi: Option<u8>,
    current: Option<u8>,
    t: std::time::Instant,
) -> Result<String, ApiError> {
    let avg: Vec<EnergyChannel> = (11u8..=26)
        .filter(|c| mask & (1 << c) != 0)
        .map(|c| {
            let a = agg[usize::from(c - 11)];
            EnergyChannel { channel: c, max_rssi_dbm: a.2, energy: (a.0 / done.max(1)) as u8 }
        })
        .collect();
    let (best, scored) = recommend(&avg, wifi);
    let mut w = Jw::value(200 + 110 * avg.len())?;
    w.obj().key("passes").num(done).key("passes_requested").num(passes).key("cancelled").num(cancelled).key("channels").arr();
    for (c, (_, overlap, score)) in avg.iter().zip(&scored) {
        w.obj().key("channel").num(c.channel).key("energy").num(c.energy).key("energy_max").num(agg[usize::from(c.channel - 11)].1);
        w.key("max_rssi_dbm").num(c.max_rssi_dbm).key("wifi_overlap").num(overlap).key("score").num(score).end_obj();
    }
    w.end_arr();
    for (k, v) in [("current", current), ("wifi_channel", wifi), ("recommended", best)] {
        w.key(k);
        match v {
            Some(v) => w.num(v),
            None => w.null(),
        };
    }
    w.key("duration_ms").num(t.elapsed().as_millis() as u64).end_obj();
    w.finish_value()
}

/// Stores the radio setting: the answer of `hub/radio/set`.
#[cfg(feature = "remote-radio")]
fn store_radio(p: &dyn Platform, cfg: crate::radio::RadioConfig, found: Option<String>) -> Result<J, ApiError> {
    p.set_radio_setting(&cfg.to_json().to_string()).map_err(|e| ApiError::new("failed", e))?;
    warn!("radio: {} set for the next boot{}", cfg.radio.url(), found.as_ref().map_or(String::new(), |f| format!(" ({f})")));
    Ok(json!({"configured": cfg.to_json(), "found": found, "applies": "at the next boot (hub/reboot)"}))
}

/// The `network/diagnostics` result frame; `radio`: the remote radio's
/// link (its status, and for `errors` a connection that is down or garbage
/// on the stream).
fn diagnostics(d: &Diagnostics, radio: Option<(J, Option<String>)>, id: u64) -> Result<String, ApiError> {
    let mut w = Jw::result(id, 1350 + 75 * d.counters.len() + 50 * d.host_link.len())?;
    w.obj().key("ncp");
    match &d.status {
        Some(s) => {
            w.obj().key("network_state").num(s.network_state).key("uptime_s").num(s.uptime_s);
            w.key("free_aps_slots").num(s.free_aps_slots).key("host_absent_queue").num(s.host_absent_queue);
            w.key("dirty_writebacks").num(s.dirty_writebacks).key("restore_in_progress").num(s.restore_in_progress);
            for (on, k) in [
                (s.key_export_locked, "key_export_locked"),
                (s.paging_active, "paging_active"),
                (s.pta_coex, "pta_coex"),
                (s.gp_commissioning, "gp_commissioning"),
                (s.permit_join, "permit_join"),
            ] {
                w.key(k).num(on);
            }
            w.end_obj()
        }
        None => w.null(),
    };
    let mut hexid = String::new();
    w.key("counters").arr();
    for c in &d.counters {
        hexid.clear();
        let _ = std::fmt::Write::write_fmt(&mut hexid, format_args!("0x{:04X}", c.id));
        w.obj().key("id").str(&hexid).key("group").str(c.group);
        w.key("name").str(c.name.unwrap_or(&hexid)).key("value").num(c.value).end_obj();
    }
    w.end_arr().key("frame_counters");
    match &d.frame_counters {
        Some(f) => {
            w.obj().key("nwk").num(f.nwk).key("nwk_limit").num(f.nwk_limit).key("aps").num(f.aps);
            w.key("aps_limit").num(f.aps_limit).key("stride").num(f.stride).end_obj()
        }
        None => w.null(),
    };
    w.key("host_link").arr();
    for c in d.host_link.iter().filter(|c| c.value != 0) {
        w.obj().key("name").str(c.name.unwrap_or("?")).key("value").num(c.value).end_obj();
    }
    w.end_arr().key("pta").obj().key("capable").num(d.coex).key("enabled");
    match &d.status {
        Some(s) => w.num(s.pta_coex),
        None => w.null(),
    };
    w.end_obj().key("tx_power_set");
    match d.tx_power_set {
        Some(p) => w.num(p),
        None => w.null(),
    };
    if let Some(h) = d.ezsp_hashed_tclk {
        w.key("ezsp_hashed_tclk").num(h);
    }
    if let Some(l) = &d.ncp_log {
        w.key("ncp_log").obj().key("level").num(l.level).key("forwarded").num(l.forwarded);
        w.key("suppressed").num(l.suppressed).key("dropped").num(l.dropped).end_obj();
    }
    if let Some(g) = &d.watchdog {
        let opt = |w: &mut Jw, k: &str, v: Option<u64>| {
            w.key(k);
            match v {
                Some(v) => w.num(v),
                None => w.null(),
            };
        };
        w.key("watchdog").obj().key("resets").num(g.resets);
        w.opt_str("last_reason", g.last_reason.map(|r| r.as_str()));
        opt(&mut w, "last_reset_s", g.last_reset_s);
        w.key("backoff_s").num(g.backoff_s).opt_str("held", g.held);
        w.key("timeouts").num(g.timeouts).key("probe_misses").num(g.probe_misses).key("probes").num(g.probes);
        opt(&mut w, "not_ready_s", g.not_ready_s);
        w.key("deferred").num(g.deferred).key("failed").num(g.failed).key("reset_line").num(g.reset_line).end_obj();
    }
    if let Some((r, _)) = &radio {
        w.key("radio").raw(&r.to_string());
    }
    w.key("unsupported").arr();
    for u in &d.unsupported {
        w.str(u);
    }
    w.end_arr().key("errors").arr();
    for e in &d.errors {
        w.str(e);
    }
    if let Some((_, Some(e))) = &radio {
        w.str(e);
    }
    w.end_arr().end_obj();
    w.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wifi_overlap_matches_the_usual_chart() {
        let under = |w| (11..=26).filter(|z| wifi_overlap(*z, w)).collect::<Vec<u8>>();
        assert_eq!(under(1), vec![11, 12, 13, 14]);
        assert_eq!(under(6), vec![16, 17, 18, 19]);
        assert_eq!(under(11), vec![21, 22, 23, 24]);
        assert_eq!(under(13), vec![23, 24, 25, 26]);
    }

    #[test]
    fn recommendation_avoids_the_hub_wifi_channel() {
        let scan: Vec<EnergyChannel> = (11..=26)
            .map(|c| EnergyChannel { channel: c, max_rssi_dbm: -90, energy: if c == 20 { 5 } else { 40 } })
            .collect();
        assert_eq!(recommend(&scan, None).0, Some(20), "quietest");
        // Wi-Fi 9 (2452 MHz) covers 19–22: channel 20 is out.
        let (best, scored) = recommend(&scan, Some(9));
        assert!(scored.iter().any(|(c, o, _)| *c == 20 && *o));
        assert_eq!(best, Some(11), "the lowest Light Link primary away from Wi-Fi");
        let busy: Vec<EnergyChannel> = scan.iter().map(|c| EnergyChannel { energy: if c.channel == 15 { 250 } else { 40 }, ..*c }).collect();
        assert_eq!(recommend(&busy, Some(1)).0, Some(20));
    }

    /// Every ZRHP status and host core error keeps its API code and message
    /// (as before the coordinator boundary).
    #[test]
    fn ncp_errors_keep_their_api_codes_and_messages() {
        use hub_ncp::Error;
        use zigbee_zrhp::types::Status;
        let named = |code: &str, why: &str| (code.to_string(), format!("x: {why}"));
        let mut table: Vec<(Error, (String, String))> = vec![
            (Error::Status(Status::Success), named("failed", "NCP status Success")),
            (Error::Status(Status::Failure), named("failed", "NCP status Failure")),
            (Error::Status(Status::Busy), named("busy", "the NCP is busy")),
            (Error::Status(Status::InvalidParameter), named("invalid_value", "the NCP refused a parameter")),
            (Error::Status(Status::UnsupportedCommand), named("unsupported", "the NCP firmware does not implement it")),
            (Error::Status(Status::InvalidState), named("invalid_value", "the network is not in a state for this (not up?)")),
            (Error::Status(Status::NotFound), named("not_found", "not found on the NCP")),
            (Error::Status(Status::NoSpace), named("failed", "NCP status NoSpace")),
            (Error::Status(Status::Timeout), named("failed", "NCP status Timeout")),
            (Error::Status(Status::LinkReset), named("failed", "NCP status LinkReset")),
            (Error::Status(Status::AccessDenied), named("unauthorized", "the NCP refused (key export locked?)")),
            (Error::Status(Status::NotFormed), named("failed", "NCP status NotFormed")),
            (Error::Status(Status::AlreadyExists), named("failed", "NCP status AlreadyExists")),
            (Error::Status(Status::StorageError), named("failed", "NCP status StorageError")),
            (Error::Status(Status::SecurityError), named("failed", "NCP status SecurityError")),
            (Error::Status(Status::VersionMismatch), named("failed", "NCP status VersionMismatch")),
            (Error::Status(Status::InProgress), named("busy", "the NCP is busy")),
            (Error::Status(Status::TooLarge), named("failed", "NCP status TooLarge")),
            (Error::Status(Status::WrongEndpoint), named("failed", "NCP status WrongEndpoint")),
            (Error::Status(Status::Conflict), named("failed", "NCP status Conflict")),
            (Error::Status(Status::Aborted), named("failed", "NCP status Aborted")),
            (Error::Status(Status::LinkRejected), named("failed", "NCP status LinkRejected")),
        ];
        // Unnamed statuses, 0x16–0xFF.
        table.extend((0x16..=0xFF).map(|b| (Error::Status(Status::from_u8(b)), named("failed", &format!("NCP status Other({b})")))));
        table.extend([
            (Error::Timeout, named("timeout", "no answer from the NCP")),
            (Error::LinkReset, named("device_unavailable", "NCP link lost")),
            (Error::Closed, named("device_unavailable", "NCP link lost")),
            (Error::Rejected(3), named("failed", "frame rejected (reason 3)")),
            (Error::Codec, named("failed", "encode/decode error")),
            (Error::Other("formation failed: state 1 zb_status 0xC2".into()), named("failed", "formation failed: state 1 zb_status 0xC2")),
        ]);
        for (i, (e, want)) in table.into_iter().enumerate() {
            if i < 0x16 {
                assert_eq!(e, Error::Status(Status::from_u8(i as u8)), "the table follows the status values");
            }
            let a = ncp_error("x", hub_ncp::coord::coord_error(e.clone()));
            assert_eq!((a.code, a.message), want, "{e:?}");
        }
    }

    /// `hub/system` `store.state` keeps the state the `store` events
    /// announced (back to `ok` below 75 %), not the fill's alone.
    #[test]
    fn the_system_store_state_is_the_announced_one() {
        let j = |used: u32| hub_store::JournalStats {
            sectors: 8,
            live_sectors: 4,
            generation: 0,
            appended: 0,
            torn: 0,
            used_bytes: used,
            capacity_bytes: 1000,
            extended: false,
            refused: 0,
            refusing: false,
            ..Default::default()
        };
        let state = |used, was| {
            let mut v = crate::backend::store_facts(false, &j(used));
            remembered_state(&mut v, &j(used), was);
            v["state"].clone()
        };
        assert_eq!(crate::backend::store_facts(false, &j(770))["state"], "ok", "the fill alone");
        assert_eq!(state(770, Some("almost_full")), "almost_full");
        assert_eq!(state(770, Some("ok")), "ok");
        assert_eq!(state(770, None), "ok");
        assert_eq!(state(740, Some("almost_full")), "ok");
        assert_eq!(state(810, Some("ok")), "almost_full");
    }

    /// The periodic light scan: every channel alone at the shortest
    /// duration, the network's first, each only while the radio is idle;
    /// kept as a light scan in the health's history.
    #[cfg(feature = "health-extras")]
    #[test]
    fn the_light_scan_takes_a_channel_at_a_time_while_idle() {
        struct Net(Mutex<Vec<(u32, u8)>>);
        impl NetworkAdmin for Net {
            fn status(&self) -> Option<CoordStatus> {
                let network = hub_coord::NetworkParams { pan_id: 1, ext_pan_id: [2; 8], channel: 25, nwk_update_id: 0, key_seq: 0, tx_power: None };
                Some(CoordStatus {
                    session: hub_coord::SessionState::Ready,
                    epoch: None,
                    ncp: None,
                    caps: None,
                    network_state: NetState::Up,
                    network: Some(network),
                    ownership: NetworkOwnership::Unknown,
                    permit_join_s: 0,
                })
            }
            fn energy_scan(&self, mask: u32, exp: u8) -> Result<Vec<EnergyChannel>, CoordError> {
                self.0.lock().unwrap().push((mask, exp));
                let channel = mask.trailing_zeros() as u8;
                Ok(vec![EnergyChannel { channel, max_rssi_dbm: -90, energy: channel * 2 }])
            }
        }
        let net = Arc::new(Net(Mutex::default()));
        let mut a = Admin::new(None, "test".into());
        let out: Out = Arc::new(|_| {});
        // Busy: nothing yet.
        a.light_scan(&(net.clone() as Arc<dyn NetworkAdmin>), out.clone());
        std::thread::sleep(Duration::from_millis(300));
        assert!(net.0.lock().unwrap().is_empty());
        a.idle.store(true, Ordering::Relaxed);
        let t = std::time::Instant::now();
        while net.0.lock().unwrap().len() < 16 || !a.health.lock().unwrap().sampled_scans() {
            assert!(t.elapsed() < Duration::from_secs(10), "{:?}", net.0.lock().unwrap());
            std::thread::sleep(Duration::from_millis(10));
        }
        let calls = net.0.lock().unwrap().clone();
        let order: Vec<u32> = calls.iter().map(|(m, _)| m.trailing_zeros()).collect();
        assert_eq!(order, [25, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 26]);
        assert!(calls.iter().all(|(m, e)| m.count_ones() == 1 && *e == 1));
        let h = a.health.lock().unwrap();
        let members: Vec<Member> = Vec::new();
        let view = View { members: &members, paths: None, channel: Some(25), now_s: 0.0, notes: &[] };
        let r: J = serde_json::from_str(&h.reply(1, &view, 0, None, 64 * 1024).unwrap()).unwrap();
        let scan = &r["result"]["energy"]["scans"][0];
        assert_eq!((&scan["light"], &scan["channels"][9]), (&json!(true), &json!(40)), "{scan}");
    }
}
