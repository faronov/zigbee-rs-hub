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
//!
//! This module holds the request types, the maintenance state and the
//! request dispatch ([`Admin::handle`]); the requests are served by
//! concern: NCP jobs (`ncp`), backups, restore, reset and form
//! (`backup`), link health (`nethealth`), the job threads (`worker`), the
//! hub's own settings (`settings`) and hub facts and records (`system`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hub_coord::{
    BackendKind, Beacon, Capabilities, CoordError, CoordStatus, Diagnostics, EnergyChannel, Expected, FormParams, Kind, Made, NetState, NetworkAdmin,
    NetworkOwnership, OwnershipModel, RegistryState, RestoreBlob, RestoreOptions, SessionState,
};
use hub_devices::api::{ApiServer, SessionId};
use hub_devices::gp::bindings::GpBindingRecord;
use hub_devices::hub::ApiError;
use hub_store::{KvStore, kv};
use log::{info, warn};
use hub_devices::json;
use serde_json::Value as J;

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
#[cfg(feature = "mem-bench")]
pub use import::ESTIMATED;

mod backup;
mod ncp;
pub(crate) mod restoring;
mod nethealth;
mod settings;
mod system;
mod worker;

pub(crate) use backup::known_routers;
pub use ncp::{recommend, wifi_overlap};
use backup::{
    BackupReq, Replace, Staged, check_key_room, failed_with_backup, keep_or_last, keep_replaced, kept_backup, keys_may_leave, note_name,
    previous_backup, replace, replaced_backup, restore_error, take_backup, without_key,
};
#[cfg(feature = "health-extras")]
use ncp::current_channel;
use ncp::{TopologyReq, mask_of};
use settings::{ClockState, wall_s};
#[cfg(test)]
use system::remembered_state;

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
/// An older backup of the same network with link keys of devices the hub has
/// and [`LAST_BACKUP_KEY`] lacks: kept beside it until the last one has them.
pub const FULLER_BACKUP_KEY: &str = "bkp/fuller";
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

/// What a job that replaced or completed the radio's network knows of the
/// devices' short addresses.
pub struct Addresses {
    /// The devices the backup or import names (IEEE in wire order).
    pub named: Vec<([u8; 8], Option<u16>)>,
    /// The records were of another network: the addresses in them do not
    /// hold. Otherwise only missing ones are filled in.
    pub other: bool,
}

/// What a job sends back to the app thread.
pub enum JobOut {
    /// A frame for a session.
    Reply(SessionId, String),
    /// A `network` topic event.
    Event(J),
    /// The NCP's network is about to be replaced (before
    /// [`Reimport`](Self::Reimport), which follows only if it was).
    Replacing,
    /// The NCP's network was replaced: import its devices again.
    Reimport,
    /// The addresses in that network; the app answers once they are stored.
    Addresses(Addresses, hub_coord::mpsc::Sender<()>),
    /// A restored backup's groups and Green Power bindings
    /// (`groups`, `gp_bindings` in `metadata.internal.zigbee_rs`) replace
    /// the hub's; the app answers whether they are stored.
    Groups { groups: Option<Vec<J>>, gp_bindings: Option<Vec<GpBindingRecord>>, done: hub_coord::mpsc::Sender<bool> },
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
    /// What the hub adds to a network backup.
    pub host: &'a dyn Fn() -> HostRecords,
    /// Devices the engine holds at most.
    pub max_devices: Option<usize>,
    /// Those it holds (`known` has the Zigbee ones only).
    pub live: usize,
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

/// The hub's part of a network backup, as the engine has it now: a change
/// just answered is in it, stored or not.
pub struct HostRecords {
    /// Devices.
    pub known: Vec<Known>,
    /// Groups in their stored form, a JSON array.
    pub groups: String,
    /// Green Power bindings, likewise.
    pub gp_bindings: String,
    /// IDs of the paired Green Power devices: their pairings are not in the
    /// backup.
    pub gp_devices: Vec<String>,
    /// Keys of stored groups and bindings that could not be read: they are
    /// not in the backup.
    pub unreadable: Vec<String>,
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

/// The network token (API 1.17, `network/info` `token`): what a client
/// was shown, which `network/reset` confirms. A hash of this app's start
/// (`boot_id`), the backend, the radio's session generation, the
/// coordinator's IEEE, the network's state and identity, the ownership,
/// the held network in full and the network revision
/// ([`CoordStatus::revision`]): any of them changed, another token.
/// `None` while the session is not ready.
pub(crate) fn network_token(boot_id: u32, st: &CoordStatus, generation: Option<u32>, held: Option<&str>) -> Option<String> {
    use sha2::{Digest, Sha256};
    let generation = generation.filter(|_| st.session == SessionState::Ready)?;
    let backend = st.caps.as_ref().map_or("", |c| c.backend.as_str());
    let ieee = st.ncp.as_ref().and_then(|n| n.ieee);
    let network = st.network.as_ref().map(|n| (n.ext_pan_id, n.pan_id, n.channel));
    let mut h = Sha256::new();
    h.update(format!(
        "zrh-net/1|{boot_id:08x}|{backend}|{generation}|{ieee:?}|{:?}|{network:?}|{:?}|{}|{}",
        st.network_state,
        st.ownership,
        held.unwrap_or(""),
        st.revision
    ));
    Some(h.finalize()[..16].iter().map(|b| format!("{b:02x}")).collect())
}

fn ncp_error(what: &str, e: CoordError) -> ApiError {
    if hub_coord::is_network_changed(&e) {
        return backup::network_changed();
    }
    if hub_coord::is_session_changed(&e) {
        return ApiError::new("invalid_state", format!("{what}: {e}"));
    }
    let (code, why) = match e.meaning() {
        CoordError::Unsupported => ("unsupported", "the NCP firmware does not implement it"),
        CoordError::Backend { kind: Kind::InvalidParameter, .. } => ("invalid_value", "the NCP refused a parameter"),
        CoordError::Backend { kind: Kind::InvalidState, .. } => ("invalid_value", "the network is not in a state for this (not up?)"),
        CoordError::Busy => ("busy", "the NCP is busy"),
        CoordError::Backend { kind: Kind::Denied, .. } => ("unauthorized", "the NCP refused (key export locked?)"),
        CoordError::Backend { kind: Kind::NotFound, .. } => ("not_found", "not found on the NCP"),
        CoordError::Timeout => ("timeout", "no answer from the NCP"),
        // Sent, but the answer was lost with the link: the NCP may have
        // done it.
        CoordError::DeliveryUnknown => {
            return ApiError::new(
                "in_doubt",
                format!("{what}: sent, but its outcome is unknown (the NCP's link reset before it answered): the radio may have done it; check network/info before anything else"),
            );
        }
        CoordError::LinkDown => ("device_unavailable", "NCP link lost"),
        _ => ("failed", ""),
    };
    if why.is_empty() { ApiError::new(code, format!("{what}: {e}")) } else { ApiError::new(code, format!("{what}: {why}")) }
}

fn bad(msg: impl Into<String>) -> ApiError {
    ApiError::new("invalid_value", msg)
}

/// The result frame of request `id` (`no_space` when the heap has no block
/// for its text: [`crate::app::result`]).
pub(crate) fn frame(id: u64, r: Result<J, ApiError>) -> String {
    crate::app::result(id, r)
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

fn be_hex(b: &[u8]) -> String {
    b.iter().rev().map(|x| format!("{x:02x}")).collect()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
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

impl Admin {
    /// `hub/system` `boot_id`: random per start of the application.
    pub fn boot_id(&self) -> u32 {
        self.boot_id
    }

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
                // The NCP's sink (zigbee-rs), or the hub's own (`host-gp`).
                (c.green_power(), "green_power"),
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
    pub fn handle(&mut self, ctx: Ctx<'_>, sid: SessionId, head: &mut Head) -> Vec<String> {
        let id = head.id;
        // Taken apart as it is staged: a batch of devices parsed is several
        // times its text.
        if matches!(head.ty.as_str(), "network/import" | "network/import/preview") {
            let v = std::mem::take(&mut head.v);
            return self.import(ctx, sid, id, v, head.ty == "network/import/preview");
        }
        let v = &head.v;
        let r = match head.ty.as_str() {
            "hub/system" => return vec![self.system(&ctx, id).unwrap_or_else(|e| frame(id, Err(e)))],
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
            "network/backup/last" => {
                return vec![match flag(v, "fuller", false) {
                    Ok(f) => kept_backup(&**ctx.records, ctx.api, id, if f { FULLER_BACKUP_KEY } else { LAST_BACKUP_KEY }),
                    Err(e) => frame(id, Err(e)),
                }];
            }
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
            (
                Error::LinkReset,
                named(
                    "in_doubt",
                    "sent, but its outcome is unknown (the NCP's link reset before it answered): the radio may have done it; check network/info before anything else",
                ),
            ),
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
                    fault: None,
                    revision: 0,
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
        let view = View { members: &members, paths: None, channel: Some(25), now_s: 0.0, notes: &[], incidents: false };
        let r: J = serde_json::from_str(&h.reply(1, &view, 0, None, 64 * 1024).unwrap()).unwrap();
        let scan = &r["result"]["energy"]["scans"][0];
        assert_eq!((&scan["light"], &scan["channels"][9]), (&json!(true), &json!(40)), "{scan}");
    }
}
