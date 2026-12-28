//! `network/import/preview` and `network/import` (`docs/migration.md`): a
//! migration from Zigbee2MQTT or ZHA in the normalized import document
//! ([`migrate`]), staged request by request like `network/restore`.
//!
//! The apply runs on the job thread in this order: the backend's restore
//! check (a refusal changes nothing), the running network's backup, kept
//! as `bkp/replaced/<ext_pan_id>` before the network is left, the restore
//! with the import margins, then the devices and groups on the app thread
//! (the registry flushed), and only then the NCP's own device inventory
//! (which would interview them all). Meanwhile the app imports nothing of
//! the NCP's tables ([`Admin::import_hold`]). Running it again over the
//! same network skips the restore and changes no device it imported
//! before.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use hub_coord::{
    CoordStatus, NetState, NetworkIdentity, NetworkOwnership, OwnerTag, OwnershipModel,
    RegistryState, RestoreOptions, restore_note,
};
use hub_devices::api::SessionId;
use hub_devices::hub::ApiError;
use hub_devices::hub::import::{IMPORT_RECONFIGURE, IMPORT_VERIFY, ImportAction, ImportPreview, ImportedDevice, snapshot};
use hub_store::{OWNER_KEY, kv};
use log::info;
use hub_devices::json;
use serde_json::Value as J;

use super::{
    Addresses, Admin, Ctx, JobOut, Reply, bad, be_hex, check_key_room, failed_with_backup, field, flag, frame, keep_or_last,
    keys_may_leave, ncp_error, previous_backup, replace, restore_error, take_backup, without_key,
};
use crate::jw::Jw;
use crate::migrate::{self, Counts, Entry, NetworkFacts, Reconfigure};
use crate::ocb;

/// A staged import is dropped this long after its last request.
#[cfg(not(test))]
const STAGE_TTL: Duration = Duration::from_secs(600);
#[cfg(test)]
const STAGE_TTL: Duration = Duration::from_secs(3);
/// How long the apply waits for the app thread to take the devices.
#[cfg(not(test))]
pub(super) const APPLY_WAIT: Duration = Duration::from_secs(120);
#[cfg(test)]
pub(super) const APPLY_WAIT: Duration = Duration::from_secs(2);
/// How long the apply waits, after the restore, for the device registry
/// to become writable (the backend's report of the restored network).
const REGISTRY_WAIT: Duration = Duration::from_secs(30);
/// Heap left free while staging (the heap the staged data come from,
/// `Platform::data_heap_free`: PSRAM included where it holds them, else
/// `Platform::heap`): below it the staging is refused (`busy`), as a job's
/// launch is. The request is parsed by then (25 KB for one of 6 KB); its
/// devices' definitions, resolved one by one, are checked for each
/// ([`PREVIEW_HEAP`]). A zrh-gw03 with 24 devices and two clients has 35 KB
/// here, and must be able to repeat an import that was cut short.
const STAGE_HEAP_RESERVE: usize = 24 * 1024;

/// Heap an import keeps, on a 32-bit hub: per new device, per entity, per
/// entity definition the hub does not hold yet (one copy for all devices),
/// per group (its record made, stored and told of too). `ezsp_import` of
/// `tests/lite_retained.rs` holds these and [`HEAP_RESOLVE`] against what
/// an import takes.
const HEAP_DEVICE: usize = 400;
const HEAP_ENTITY: usize = 80;
const HEAP_DEF: usize = 400;
const HEAP_GROUP: usize = 1024;
/// Beyond that at its peak, whatever takes most: the running network
/// backed up and the imported one restored (36 KB measured on a
/// zrh-gw03), the clients told (their queues and the network stack's
/// buffers: 25 KB with two clients), or one device's definition resolved,
/// by the entities of the largest: then, and again with the devices in
/// once it reports.
const HEAP_RESTORE: usize = 40 * 1024;
const HEAP_TOLD: usize = 26 * 1024;
const HEAP_RESOLVE: usize = 10 * 1024;
const HEAP_RESOLVE_ENTITY: usize = 1000;
/// Left free at that peak: other requests, a page load.
const HEAP_SPARE: usize = 10 * 1024;
/// A stored device the restore makes readable, of which nothing is known
/// before: on hubs with PSRAM (the others refuse such an import).
const HEAP_HIDDEN: usize = 16 * 1024;

/// The same for resolving one device's definition while it is staged, by
/// its input clusters (each makes an entity or a few).
const PREVIEW_HEAP: usize = 16 * 1024;
const PREVIEW_HEAP_CLUSTER: usize = 1024;

/// What an apply needs of one staged device.
struct Need {
    ieee: u64,
    entities: usize,
    /// Bytes of its record.
    record: usize,
    /// The hub's own stays.
    keep: bool,
}

/// What the staged devices need, one copy of each definition.
#[derive(Default)]
struct Needs {
    devices: Vec<Need>,
    /// Entity definitions the hub does not hold ([`ImportPreview::new_defs`]).
    defs: Vec<u32>,
}

/// What an apply adds to the hub.
struct Projected {
    /// Devices the hub does not have.
    new: usize,
    /// Heap at its peak.
    heap: usize,
    /// Bytes of the store its records take, those of devices the hub has
    /// included: how much they grow is not known.
    records: usize,
}

impl Needs {
    fn add(&mut self, d: &ImportedDevice, p: &ImportPreview) {
        let keep = p.action == ImportAction::Keep;
        let record = crate::registry::encode(&snapshot(d, IMPORT_VERIFY)).len();
        self.devices.push(Need { ieee: d.ieee, entities: p.entities, record, keep });
        if !keep {
            for x in &p.new_defs {
                if let Err(at) = self.defs.binary_search(x) {
                    self.defs.insert(at, *x);
                }
            }
        }
    }

    /// Beside the devices the hub has (`known`), those whose records it
    /// cannot read yet (`hidden`) and `groups`; `restore`: the network is
    /// restored first.
    fn projected(&self, known: &[crate::topology::Known], hidden: usize, groups: usize, restore: bool) -> Projected {
        let (mut new, mut entities, mut largest, mut records) = (0, 0, 0, 0);
        for d in &self.devices {
            let had = known.iter().find(|k| k.ieee == d.ieee);
            if d.keep && had.is_some() {
                continue;
            }
            new += usize::from(had.is_none());
            entities += d.entities.saturating_sub(had.map_or(0, |k| k.entities));
            largest = largest.max(d.entities);
            records += d.record + RECORD_OVERHEAD;
        }
        let kept = HEAP_DEVICE * new
            + HEAP_ENTITY * entities
            + HEAP_DEF * self.defs.len()
            + HEAP_GROUP * groups
            + HEAP_HIDDEN * hidden;
        let step = if restore { HEAP_RESTORE } else { HEAP_TOLD };
        let peak = kept + step.max(HEAP_RESOLVE + HEAP_RESOLVE_ENTITY * largest);
        #[cfg(feature = "mem-bench")]
        {
            *ESTIMATED.lock().unwrap() = (kept, peak);
        }
        Projected {
            new,
            heap: peak + HEAP_SPARE,
            records,
        }
    }
}

/// The replaced network's backup, kept in the store: its header and a
/// device's entry (`docs/ezsp-backend.md`).
const BACKUP_RECORD: usize = 1024;
const BACKUP_RECORD_DEVICE: usize = 100;

/// What the last import was taken to keep and to take at its peak.
#[cfg(feature = "mem-bench")]
pub static ESTIMATED: std::sync::Mutex<(usize, usize)> = std::sync::Mutex::new((0, 0));

/// Bytes of the store a device's record takes beside its value (its key,
/// the journal's header), and of its last values.
const RECORD_OVERHEAD: usize = 64;

/// The operator's options (the first request's).
#[derive(Debug, Clone, Copy, Default)]
struct Opts {
    force: bool,
    confirm: bool,
    skip_backup: bool,
    ieee_write_once: bool,
    fewer_keys: bool,
    allow_ieee_change: bool,
    remove_missing: bool,
    reconfigure: Reconfigure,
}

impl Opts {
    fn from(v: &J) -> Result<Self, ApiError> {
        Ok(Self {
            force: flag(v, "force", false)?,
            confirm: flag(v, "confirm", false)?,
            skip_backup: flag(v, "skip_backup", false)?,
            ieee_write_once: flag(v, "confirm_ieee_write_once", false)?,
            fewer_keys: flag(v, "confirm_fewer_keys", false)?,
            allow_ieee_change: flag(v, "allow_ieee_change", true)?,
            remove_missing: flag(v, "remove_missing", false)?,
            reconfigure: Reconfigure::parse(v.get("reconfigure")).map_err(bad)?,
        })
    }
}

/// An import being staged.
pub(super) struct Stage {
    sid: SessionId,
    dry_run: bool,
    header: migrate::Header,
    restore: ocb::Restore,
    facts: NetworkFacts,
    link_keys: usize,
    /// Short addresses of the network part's devices.
    addresses: Vec<(u64, u16)>,
    /// Devices to apply (not kept for a preview).
    devices: migrate::Staged,
    needs: Needs,
    /// Estimated heap of `devices` and `groups`.
    bytes: usize,
    ieees: Vec<u64>,
    groups: Vec<J>,
    counts: Counts,
    opts: Opts,
    at: Instant,
}

/// Another session's staging (`owner`) stays: refused to `sid`.
pub(super) fn elsewhere(owner: Option<SessionId>, sid: SessionId, what: &str) -> Option<ApiError> {
    owner.filter(|o| *o != sid)?;
    let text = format!("another session is staging {what} (it ends with its last request, when that session closes, or after 10 minutes)");
    Some(ApiError::new("busy", text))
}

/// Clears [`Admin::import_hold`] when the apply ends, however it ends.
struct Hold(Arc<AtomicBool>);

impl Drop for Hold {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// The NCP's network as the backend reports it.
fn running(st: &CoordStatus) -> Option<&NetworkIdentity> {
    match &st.ownership {
        NetworkOwnership::Owned(i) | NetworkOwnership::Observed(i) => Some(i),
        NetworkOwnership::Mismatch { found: Some(i), .. } => Some(i),
        _ => None,
    }
}

/// Whether the NCP runs the network of the import (extended PAN ID and
/// key): no restore then. A backend that does not report the key (ZRHP)
/// runs the network of the ownership tag `tag` when the records are its.
fn same_network(
    st: &CoordStatus,
    tag: Option<&NetworkIdentity>,
    owned: bool,
    r: &ocb::Restore,
) -> bool {
    let Some(i) =
        running(st).filter(|i| st.network_state == NetState::Up && i.ext_pan_id == r.ext_pan_id)
    else {
        return false;
    };
    match i.key_id {
        Some(k) => k == r.key_id,
        None => {
            owned && tag.is_some_and(|t| t.ext_pan_id == r.ext_pan_id && t.key_id == Some(r.key_id))
        }
    }
}

/// The ownership tag's network.
pub(super) fn tag(ctx: &Ctx<'_>) -> (Option<NetworkIdentity>, bool) {
    let t = kv::with(&**ctx.records, |s| {
        s.get(OWNER_KEY).and_then(|t| OwnerTag::decode(&t))
    })
    .and_then(|t| t.identity);
    (t, ctx.records.registry() == RegistryState::Owned)
}

fn too_large_bytes() -> ApiError {
    ApiError::new(
        "too_large",
        format!(
            "the records of the devices and groups exceed {} KiB",
            migrate::MAX_STAGED_BYTES / 1024
        ),
    )
}

/// Whether the network-scoped records may be written (`network/registry`).
fn registry_writable(records: &dyn crate::Records) -> bool {
    matches!(
        records.registry(),
        RegistryState::Untagged | RegistryState::Owned
    ) && kv::with(records, |s| s.gate()) == hub_store::Gate::Open
}

/// After a restore: until the records may be written.
pub(super) fn wait_writable(records: &dyn crate::Records, otherwise: &str) -> Result<(), ApiError> {
    let t0 = Instant::now();
    while !registry_writable(records) {
        if t0.elapsed() >= REGISTRY_WAIT {
            let state = records.registry();
            return Err(ApiError::new(
                "registry_read_only",
                format!("the network was restored, but the device registry ({}) did not become writable: {otherwise}", state.as_str()),
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

fn margins(r: &ocb::Restore) -> (u32, u32) {
    (
        migrate::NWK_MARGIN,
        if r.tclk_counter_known {
            migrate::APS_MARGIN_KNOWN
        } else {
            ocb::UNKNOWN_APS_MARGIN
        },
    )
}

impl Stage {
    /// The network part as the preview and the apply describe it (no keys).
    fn network_json(&self, st: &CoordStatus, same: bool, may_restore: bool) -> J {
        let r = &self.restore;
        let coord_now = st.ncp.as_ref().and_then(|n| n.ieee);
        let mut needs = Vec::new();
        if !same && st.network_state != NetState::None && !self.opts.force {
            needs.push("force");
        }
        if !same && !may_restore && !self.opts.confirm {
            needs.push("confirm");
        }
        let (nwk_margin, aps_margin) = margins(r);
        let backend = st.caps.as_ref().map(|c| c.backend.as_str());
        json!({
            "ext_pan_id": be_hex(&r.ext_pan_id),
            "pan_id": r.pan_id,
            "channel": r.channel,
            "coordinator_ieee": be_hex(&r.coordinator_ieee),
            "network_key": true,
            "nwk_frame_counter": self.facts.nwk_counter,
            "tclk_frame_counter": self.facts.tclk_counter,
            "nwk_margin": nwk_margin,
            "aps_margin": aps_margin,
            "devices": r.devices.len(),
            "link_keys": self.link_keys,
            "hashed_tclk": self.facts.hashed_tclk,
            "stack": self.facts.stacks,
            "created": self.facts.created,
            "made_by": self.facts.source,
            "action": if same { "same" } else { "restore" },
            "running": running(st).map(|i| json!({"ext_pan_id": be_hex(&i.ext_pan_id), "up": st.network_state == NetState::Up})),
            "coordinator": match coord_now {
                Some(i) if i == r.coordinator_ieee => "same",
                Some(_) => "differs",
                None => "unknown",
            },
            "backend": backend,
            "needs": needs,
        })
    }

    /// One batch: `network_devices`, `devices` and `groups` of `v` (the
    /// `document` or a following request), each device's entry dropped once
    /// it is staged (`preview` resolves its definition); the rows of its
    /// devices, unless nobody gets them (`told`).
    fn batch(
        &mut self,
        v: &mut J,
        preview: &dyn Fn(&ImportedDevice) -> ImportPreview,
        told: bool,
        free: Option<usize>,
    ) -> Result<Vec<J>, ApiError> {
        if let Some(nd) = field(v, "network_devices") {
            ocb::add_devices(&mut self.restore, nd).map_err(bad)?;
            self.link_keys += migrate::link_keys(nd);
            migrate::ocb_addresses(nd, &mut self.addresses);
            if self.restore.devices.len() > super::MAX_RESTORE_DEVICES {
                return Err(ApiError::new(
                    "too_large",
                    format!("more than {} network devices", super::MAX_RESTORE_DEVICES),
                ));
            }
        }
        let mut rows = Vec::new();
        if let Some(list) = v.get_mut("devices").filter(|l| !l.is_null()) {
            let list = list.as_array_mut().ok_or_else(|| bad("devices: a list"))?;
            for d in list {
                let mut d = d.take();
                let mut e = migrate::entry(&d);
                // A device entry without a short address takes the network part's.
                if let Entry::Skip {
                    ieee: Some(i),
                    reason: "no_nwk",
                    ..
                } = e
                    && let Some(&(_, n)) = self.addresses.iter().rev().find(|(x, _)| *x == i)
                    && let Some(o) = d.as_object_mut()
                {
                    o.insert("nwk".into(), n.into());
                    e = migrate::entry(&d);
                }
                drop(d);
                match e {
                    Entry::Skip {
                        ieee,
                        name,
                        reason,
                        detail,
                    } => {
                        self.counts.skip += 1;
                        rows.push(migrate::skip_row(ieee, &name, reason, &detail));
                    }
                    Entry::Device(d) => {
                        if self.ieees.contains(&d.ieee) {
                            self.counts.skip += 1;
                            rows.push(migrate::skip_row(
                                Some(d.ieee),
                                &d.name,
                                "duplicate",
                                "listed before",
                            ));
                            continue;
                        }
                        if d.fp.logical_type == Some(hub_devices::zdo::LogicalType::Router) {
                            self.restore.routers.insert(d.ieee.to_le_bytes());
                        }
                        // Before its definition is resolved, which takes
                        // the most of a device of many endpoints.
                        let clusters: usize = d.fp.endpoints.iter().map(|e| e.in_clusters.len()).sum();
                        let need = PREVIEW_HEAP + PREVIEW_HEAP_CLUSTER * clusters;
                        if let Some(free) = free.filter(|f| *f < need) {
                            return Err(ApiError::new(
                                "busy",
                                format!(
                                    "low memory ({} KB free, device {:016x} with {} endpoints needs about {} KB): nothing was changed; close other clients and import again, or leave it out",
                                    free / 1024,
                                    d.ieee,
                                    d.fp.endpoints.len(),
                                    need / 1024
                                ),
                            ));
                        }
                        let p = preview(&d);
                        if told {
                            self.counts.add(p.action);
                            rows.push(migrate::row(&d, &p));
                        }
                        self.ieees.push(d.ieee);
                        if !self.dry_run {
                            self.needs.add(&d, &p);
                            self.bytes += migrate::cost(&d);
                            self.devices.push(d);
                        }
                    }
                }
            }
            if self.ieees.len() > migrate::MAX_DEVICES {
                return Err(ApiError::new(
                    "too_large",
                    format!("more than {} devices", migrate::MAX_DEVICES),
                ));
            }
            if self.bytes > migrate::MAX_STAGED_BYTES {
                return Err(too_large_bytes());
            }
        }
        if let Some(list) = field(v, "groups") {
            let list = list.as_array().ok_or_else(|| bad("groups: a list"))?;
            let coord = u64::from_le_bytes(self.restore.coordinator_ieee);
            for g in list {
                let g = migrate::group(g, Some(coord)).map_err(bad)?;
                if let Some(i) = self.groups.iter().position(|x| x["id"] == g["id"]) {
                    let old = self.groups.remove(i);
                    self.bytes = self.bytes.saturating_sub(migrate::group_cost(&old));
                }
                self.bytes += migrate::group_cost(&g);
                self.groups.push(g);
            }
            if self.groups.len() > migrate::MAX_GROUPS {
                return Err(ApiError::new(
                    "too_large",
                    format!("more than {} groups", migrate::MAX_GROUPS),
                ));
            }
            if self.bytes > migrate::MAX_STAGED_BYTES {
                return Err(too_large_bytes());
            }
        }
        Ok(rows)
    }
}

impl Admin {
    /// Whether an import is being applied: the app does not import the
    /// NCP's devices meanwhile (they would all be interviewed).
    pub fn import_holds(&self) -> bool {
        self.import_hold.load(Ordering::SeqCst)
    }

    /// The heap an import's data come from, free now.
    fn import_heap_free(&self) -> Option<usize> {
        let p = self.platform.as_ref()?;
        p.data_heap_free().or_else(|| p.heap().map(|h| h.0))
    }

    /// Once a second: a staging (an import's, a restore's) idle for
    /// [`STAGE_TTL`] is dropped.
    pub fn import_tick(&mut self) {
        if self
            .import_stage
            .as_ref()
            .is_some_and(|s| s.at.elapsed() >= STAGE_TTL)
        {
            info!("admin: an import staging expired");
            self.import_stage = None;
        }
        if self.staged.as_ref().is_some_and(|s| s.at.elapsed() >= STAGE_TTL) {
            info!("admin: a restore staging expired");
            self.staged = None;
        }
    }

    /// The session `sid` closed: its staging is dropped.
    pub fn session_closed(&mut self, sid: SessionId) {
        if self.import_stage.as_ref().is_some_and(|s| s.sid == sid) {
            self.import_stage = None;
        }
        if self.staged.as_ref().is_some_and(|s| s.sid == sid) {
            self.staged = None;
        }
    }

    /// `network/import/preview` (`dry_run`) and `network/import`.
    pub(super) fn import(
        &mut self,
        ctx: Ctx<'_>,
        sid: SessionId,
        id: u64,
        mut v: J,
        dry_run: bool,
    ) -> Vec<String> {
        let fail = |e: ApiError| vec![frame(id, Err(e))];
        if !keys_may_leave(ctx.api) {
            return fail(ApiError::new(
                "unauthorized",
                "an import restores network keys: the hub needs an API token (hub/token/rotate)",
            ));
        }
        let more = match flag(&v, "more", false) {
            Ok(m) => m,
            Err(e) => return fail(e),
        };
        // One staging at a time: another session's stays.
        if let Some(e) = elsewhere(self.import_stage.as_ref().map(|s| s.sid), sid, "an import") {
            return fail(e);
        }
        let mut first = v.get_mut("document").map(J::take).filter(|d| !d.is_null());
        if let Some(doc) = &mut first {
            self.import_stage = None;
            match self.new_stage(&ctx, sid, &v, doc, dry_run) {
                Ok(s) => self.import_stage = Some(Box::new(s)),
                Err(e) => return fail(e),
            }
            if let Some(network) = doc.get_mut("network") {
                *network = J::Null;
            }
        }
        let free = self.import_heap_free();
        let Some(stage) = self.import_stage.as_mut().filter(|s| s.dry_run == dry_run) else {
            return fail(bad(
                "no import staged in this session: send the document first",
            ));
        };
        stage.at = Instant::now();
        if let Some(free) = free
            && free < STAGE_HEAP_RESERVE
        {
            self.import_stage = None;
            return fail(ApiError::new(
                "busy",
                format!(
                    "low memory ({} KB free): the import is dropped, try again later",
                    free / 1024
                ),
            ));
        }
        // The document's arrays, then the request's own (`network_devices`,
        // `devices`, `groups`): the first request may carry either.
        let started = first.is_some();
        let told = dry_run || more;
        let mut rows = Vec::new();
        for mut part in first.into_iter().chain(Some(v)) {
            match stage.batch(&mut part, ctx.preview, told, free) {
                Ok(r) => rows.extend(r),
                Err(e) => {
                    self.import_stage = None;
                    return fail(e);
                }
            }
        }
        let may_restore = ctx.records.may_restore(stage.restore.ext_pan_id);
        let (t, owned) = tag(&ctx);
        // After an interrupted restore the radio may hold a part of it
        // only, whatever its identity says: restored again.
        let interrupted = super::restoring::get(&**ctx.records);
        let same = interrupted.is_none() && same_network(ctx.status, t.as_ref(), owned, &stage.restore);
        if more {
            let mut r = json!({"staged_devices": stage.ieees.len(), "devices": rows});
            if started {
                r["network"] = stage.network_json(ctx.status, same, may_restore);
            }
            return vec![frame(id, Ok(r))];
        }
        let Some(mut stage) = self.import_stage.take() else {
            return fail(bad("no import staged"));
        };
        // Every device type is known now: write the network devices.
        if let Err(e) = stage.restore.flush_devices() {
            return fail(bad(e));
        }
        // The document's own devices: the network part may not list them.
        let named = stage.ieees.iter().map(|i| (i.to_le_bytes(), None));
        if let Err(e) = super::backup::name_rooted(ctx.status, &mut stage.restore, named) {
            return fail(e);
        }
        if dry_run {
            self.import_preview(ctx, sid, id, *stage, rows, same, may_restore)
        } else {
            self.import_apply(ctx, sid, id, *stage, same, may_restore)
        }
    }

    fn new_stage(
        &self,
        ctx: &Ctx<'_>,
        sid: SessionId,
        v: &J,
        doc: &J,
        dry_run: bool,
    ) -> Result<Stage, ApiError> {
        let header = migrate::header(doc).map_err(bad)?;
        let opts = Opts::from(v)?;
        let network = doc.get("network").filter(|n| n.is_object()).ok_or_else(|| {
            ApiError::new("network_required", "the document has no network part (coordinator_backup.json, the ZHA backup): devices cannot be imported without their network")
        })?;
        let encoder = ctx
            .net
            .restore_encoder()
            .map_err(|e| ncp_error("import", e))?;
        // The device items wait for the document's device types (later
        // requests may carry them): a router gets no child entry, whatever
        // the network part's `is_child` says. The registry's routers count
        // too.
        let policy = ocb::DevicePolicy {
            routers: super::known_routers(&(ctx.known)()),
            defer: true,
        };
        let restore = ocb::to_restore(network, encoder, policy)
            .map_err(|e| ApiError::new("invalid_value", format!("network: {e}")))?;
        let mut addresses = Vec::new();
        let nd = network.get("devices").unwrap_or(&J::Null);
        migrate::ocb_addresses(nd, &mut addresses);
        Ok(Stage {
            sid,
            dry_run,
            header,
            facts: migrate::network_facts(network),
            link_keys: migrate::link_keys(nd),
            addresses,
            restore,
            devices: Vec::new(),
            needs: Needs::default(),
            bytes: 0,
            ieees: Vec::new(),
            groups: Vec::new(),
            counts: Counts::default(),
            opts,
            at: Instant::now(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn import_preview(
        &mut self,
        ctx: Ctx<'_>,
        sid: SessionId,
        id: u64,
        st: Stage,
        rows: Vec<J>,
        same: bool,
        may_restore: bool,
    ) -> Vec<String> {
        let network = st.network_json(ctx.status, same, may_restore);
        let known = (ctx.known)();
        let missing: Vec<J> = known
            .iter()
            .filter(|k| !st.ieees.contains(&k.ieee))
            .take(100)
            .map(|k| json!({"id": k.id, "name": k.name}))
            .collect();
        let missing_n = known.iter().filter(|k| !st.ieees.contains(&k.ieee)).count();
        let mut r = json!({
            "source": {"kind": st.header.kind, "name": st.header.name},
            "network": network,
            "devices": rows,
            "staged_devices": st.ieees.len(),
            "summary": st.counts.json(),
            "groups": st.groups.len(),
            "not_imported": {"count": missing_n, "devices": missing, "removed": st.opts.remove_missing},
            "restore_check": J::Null,
        });
        if same {
            r["restore_check"] = json!("not_needed");
            return vec![frame(id, Ok(r))];
        }
        if !ctx.status.caps.as_ref().is_some_and(|c| c.backup.restore) {
            r["restore_check"] =
                json!({"code": "unsupported", "message": "the NCP has no BACKUP_RESTORE"});
            return vec![frame(id, Ok(r))];
        }
        let net = ctx.net.clone();
        let (nwk_margin, aps_margin) = margins(&st.restore);
        let opts = RestoreOptions {
            allow_ieee_change: st.opts.allow_ieee_change,
            ieee_write_once: st.opts.ieee_write_once,
            nwk_margin,
            aps_margin,
            ..RestoreOptions::default()
        };
        let fewer_keys = st.opts.fewer_keys;
        let encoder = st.restore.encoder;
        self.spawn("import preview", ctx.out.clone(), sid, id, move |_| {
            let blob = encoder.finish();
            let checked = net.restore_check(&blob, opts).map_err(restore_error);
            r["restore_check"] = match checked.and_then(|()| check_key_room(&*net, &blob, fewer_keys)) {
                Ok(()) => json!("ok"),
                Err(e) => json!({"code": e.code, "message": e.message}),
            };
            Ok(Reply::Json(r))
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn import_apply(
        &mut self,
        ctx: Ctx<'_>,
        sid: SessionId,
        id: u64,
        st: Stage,
        same: bool,
        may_restore: bool,
    ) -> Vec<String> {
        let fail = |e: ApiError| vec![frame(id, Err(e))];
        let s = ctx.status;
        if let Some(e) = crate::transport::fault_refusal(s) {
            return fail(e);
        }
        if !same {
            if !s.caps.as_ref().is_some_and(|c| c.backup.restore) {
                return fail(ApiError::new(
                    "unsupported",
                    "the NCP has no BACKUP_RESTORE: the network cannot be imported",
                ));
            }
            if s.network_state != NetState::None && !st.opts.force {
                let pan = s
                    .network
                    .map_or(String::from("?"), |n| format!("0x{:04X}", n.pan_id));
                return fail(bad(format!(
                    "the NCP runs another network (PAN {pan}); set force to replace it with the imported one (it is backed up first unless skip_backup)"
                )));
            }
            if !may_restore && !st.opts.confirm {
                return fail(ApiError::new(
                    "registry_read_only",
                    format!(
                        "the device registry ({}) holds the records of another network: the import re-tags them as the imported network's; set confirm to do so",
                        ctx.records.registry().as_str()
                    ),
                ));
            }
        } else {
            if st.devices.is_empty() && st.groups.is_empty() {
                return fail(bad(
                    "nothing to import: the hub runs this network already and the document has no devices",
                ));
            }
            // No restore re-tags the records here: the devices would stay
            // in the engine only, lost at the next restart.
            if !matches!(
                ctx.records.registry(),
                RegistryState::Untagged | RegistryState::Owned
            ) {
                let state = ctx.records.registry();
                let hint = match ctx.records.adopt_refused() {
                    Some(h) => format!("the device registry ({}) is not this network's: {h}", state.as_str()),
                    None => format!(
                        "the device registry ({}) is not this network's: adopt it (network/registry/adopt) or clear it (network/registry/clear), then import again",
                        state.as_str()
                    ),
                };
                return fail(ApiError::new("registry_read_only", hint));
            }
        }
        // Before the radio leaves its network: a hub that runs out of memory,
        // devices or store later is left on the imported one without them.
        let host = (ctx.host)();
        let known = &host.known;
        // Records of another network, which would load with the import: what
        // they take is not known before.
        let hidden = ctx.records.hidden_devices().len();
        if ctx.max_devices.is_some() && hidden > 0 {
            return fail(ApiError::new(
                "registry_read_only",
                format!(
                    "the device registry holds {hidden} devices of another network, and this hub (no PSRAM) cannot tell whether they fit next to the imported ones: \
                     nothing was changed; clear them first (network/registry/clear), then import again"
                ),
            ));
        }
        let mut p = st.needs.projected(known, hidden, st.groups.len(), !same);
        for g in &st.groups {
            p.records += g.to_string().len() + RECORD_OVERHEAD;
        }
        if !same && s.network_state == NetState::Up && !st.opts.skip_backup {
            p.records += BACKUP_RECORD + BACKUP_RECORD_DEVICE * known.len();
        }
        let devices = ctx.live + p.new;
        if let Some(max) = ctx.max_devices.filter(|m| devices > *m) {
            return fail(ApiError::new(
                "device_limit",
                format!(
                    "the hub holds {max} devices at most (no PSRAM), with this import it would have {devices}: nothing was changed; \
                     remove devices first (network/registry/clear: all of them) or import fewer{}",
                    if st.opts.remove_missing { " (remove_missing removes only once every device is in)" } else { "" }
                ),
            ));
        }
        let store = ctx.records.stats();
        let room = store.capacity_bytes.saturating_sub(store.used_bytes) as usize;
        if store.unavailable.is_none() && p.records > room {
            return fail(ApiError::new(
                "store_full",
                format!(
                    "the host store has {} KB left, these devices need about {} KB: nothing was changed; import fewer devices",
                    room / 1024,
                    p.records.div_ceil(1024)
                ),
            ));
        }
        if let Some(free) = self.import_heap_free()
            && free < p.heap
        {
            return fail(ApiError::new(
                "busy",
                format!(
                    "low memory ({} KB free, these devices need about {} KB): nothing was changed; close other clients and import again, or import fewer devices",
                    free / 1024,
                    p.heap / 1024
                ),
            ));
        }
        let hold = self.import_hold.clone();
        if hold.swap(true, Ordering::SeqCst) {
            return fail(ApiError::new("busy", "an import is being applied"));
        }
        let records = ctx.records.clone();
        let net = ctx.net.clone();
        let ncp_nv = s
            .caps
            .as_ref()
            .is_some_and(|c| c.ownership == OwnershipModel::NcpNv);
        let epoch = net.admin_generation();
        // The network `force` was decided on: the job goes on only while the
        // radio's is that one (same token).
        let boot_id = self.boot_id();
        let before = super::backup::network_before(&ctx);
        let admitted = super::network_token(boot_id, s, epoch, ctx.records.held_identity().as_deref());
        let source = self.source.clone();
        let now_s = ctx.now_s;
        let Stage {
            restore,
            devices,
            groups,
            opts: o,
            counts: staged,
            header,
            ..
        } = st;
        let skipped = staged.skip;
        let interrupted = super::restoring::get(&**ctx.records);
        let (nwk_margin, aps_margin) = margins(&restore);
        let ropts = super::restoring::options(
            interrupted.as_ref(),
            RestoreOptions {
                allow_ieee_change: o.allow_ieee_change,
                ieee_write_once: o.ieee_write_once,
                nwk_margin,
                aps_margin,
                ..RestoreOptions::default()
            },
        );
        info!(
            "admin: import from {} ({}): {} devices, {} groups, about {} KB, network {}",
            header.kind,
            header.name,
            devices.len(),
            groups.len(),
            p.heap / 1024,
            if same { "running" } else { "restored" }
        );
        let started = self.spawn("import", ctx.out.clone(), sid, id, move |out| {
            let _hold = Hold(hold);
            let ocb::Restore { encoder, ext_pan_id, key_id, coordinator_ieee, pan_id, channel, devices: net_devices, nwk_counter, aps_counter, .. } = restore;
            let mut previous = None;
            let mut report = None;
            // The document's addresses, then those of the network part alone.
            let network_devices = net_devices.len();
            let mut named = net_devices;
            named.try_reserve(devices.len()).map_err(|_| crate::jw::oom())?;
            named.splice(0..0, devices.iter().map(|d| (d.ieee.to_le_bytes(), Some(d.nwk))));
            let addresses = Addresses { named, other: before.is_some_and(|b| b != ext_pan_id) };
            if same {
                super::backup::hand_over(out, addresses);
            } else {
                let blob = encoder.finish();
                let Some(epoch) = epoch else {
                    return Err(ApiError::new("invalid_state", "the radio's session is not ready: nothing was changed; ask again"));
                };
                // A refusal (e.g. an IEEE the NCP cannot take) changes nothing.
                let starts = net.restore_check_starts(&blob, ropts).map_err(restore_error)?;
                check_key_room(&*net, &blob, o.fewer_keys)?;
                // One snapshot decides the backup and what the erase expects:
                // the network the request was admitted on, still.
                let snap = net.status();
                if snap.as_ref().and_then(|s| super::network_token(boot_id, s, net.admin_generation(), records.held_identity().as_deref())) != admitted {
                    return Err(super::backup::network_changed());
                }
                let snap_state = snap.as_ref().map_or(NetState::None, |s| s.network_state);
                let Some(expect) = snap.as_ref().map(hub_coord::Expected::of) else {
                    return Err(super::backup::network_changed());
                };
                if snap_state == NetState::Up && !o.skip_backup {
                    let mut b = take_backup(&*net, &*records, true, &host, &source, now_s, id).map_err(|e| {
                        ApiError::new(&e.code, format!("automatic backup before the import failed ({}); set skip_backup to import anyway", e.message))
                    })?;
                    b.kept = keep_or_last(&*records, &b, ext_pan_id, key_id)?;
                    previous = Some(b);
                }
                out(JobOut::Replacing);
                let replaced = replace(&*net, &*records, || {
                    let radio = super::restoring::Radio {
                        net: &*net,
                        records: &*records,
                        generation: epoch,
                        erase: ncp_nv && snap_state != NetState::None,
                        expect,
                        kind: "import",
                        ext_pan_id,
                        before,
                        backup: (nwk_counter, aps_counter),
                        now_s,
                    };
                    super::restoring::restore(&radio, blob, ropts, starts).map(|r| {
                        // The imported network, as the backend left the radio.
                        let made = r.made.filter(|m| m.network.network.is_some_and(|(e, p, c)| (e, p, c) == (ext_pan_id, pan_id, channel)));
                        (r, made)
                    })
                });
                match replaced {
                    Ok(r) => report = Some(r),
                    Err(e) => return failed_with_backup(id, e, previous.as_ref()),
                }
                if let Err(e) = super::restoring::finish(&*net, &*records, ext_pan_id, out, addresses) {
                    return failed_with_backup(id, e, previous.as_ref());
                }
                // The devices go in once their records can be stored (the
                // backend's report of the restored network re-tags them).
                if let Err(e) = wait_writable(&*records, "no device was imported; import again (the restore is not repeated)") {
                    return failed_with_backup(id, e, previous.as_ref());
                }
            }
            // Binds and the IAS CIE address name the coordinator the devices
            // knew: configured again only when the hub's is another.
            let ieee_now = net.status().and_then(|s| s.ncp.and_then(|n| n.ieee));
            let kept = report.as_ref().is_some_and(|r| r.notes.iter().any(|(_, n)| *n == restore_note::IEEE_KEPT));
            let changed = kept || ieee_now != Some(coordinator_ieee);
            let mode = o.reconfigure.mode(changed);
            // Named as in the document: the hub may not know them before.
            let left = report.as_ref().map_or(&[][..], |r| &r.without_key);
            let named = |i: &[u8; 8]| Some((*i, devices.iter().find(|d| d.ieee.to_le_bytes() == *i)?.name.clone()?));
            let named: Vec<_> = left.iter().take(100).filter_map(named).collect();
            let (tx, rx) = hub_coord::mpsc::channel();
            out(JobOut::Import(Box::new(migrate::Batch { devices, groups, mode, remove_missing: o.remove_missing, replaces: !same, done: tx })));
            let Ok(applied) = rx.recv_timeout(APPLY_WAIT) else {
                let e = ApiError::new("timeout", if same {
                    "the devices were not taken in time: import again"
                } else {
                    "the network was restored, but the devices were not taken in time: import again to finish (the restore is not repeated)"
                });
                return failed_with_backup(id, e, previous.as_ref());
            };
            if !same {
                out(JobOut::Reimport);
            }
            out(JobOut::Event(json!({"topic": "network_updated", "reason": "imported"})));
            let prev = previous_backup(previous.as_ref())?;
            let mut c = applied.counts;
            c.skip += skipped;
            let mut result = json!({
                "network": {
                    "action": if same { "same" } else { "restored" },
                    "pan_id": pan_id,
                    "channel": channel,
                    "ext_pan_id": be_hex(&ext_pan_id),
                    "coordinator_ieee": be_hex(&coordinator_ieee),
                    "devices": network_devices,
                },
                "coordinator_changed": changed,
                "reconfigure": mode == IMPORT_RECONFIGURE,
                "devices": c.json(),
                "failed": applied.failed,
                "removed": applied.removed,
                "groups": applied.groups,
                "stored": applied.stored,
                "pending_verification": applied.pending,
                "previous_network_backed_up": previous.is_some(),
            });
            if let Some(r) = &report {
                let n = &mut result["network"];
                n["nwk_fc_start"] = r.nwk_fc_start.into();
                n["aps_fc_start"] = r.aps_fc_start.into();
                n["link_keys_on_ncp"] = r.link_keys_on_ncp.into();
                n["link_keys_host_backed"] = r.link_keys_host_backed.into();
                n["children"] = r.children.into();
                n["notes"] = r.notes.iter().map(|(i, n)| json!({"index": i, "note": super::note_name(*n)})).collect();
            }
            info!("admin: import done: {}", result["devices"]);
            drop(previous);
            let network = result["network"].take().to_string();
            let mut w = Jw::result(id, 700 + network.len() + prev.len() + 80 * named.len())?;
            w.obj().key("network");
            if report.is_some() {
                w.obj().raw(&network[1..network.len() - 1]);
                without_key(&mut w, left, &named, &host.known);
                w.end_obj();
            } else {
                w.raw(&network);
            }
            for (k, v) in result.as_object().into_iter().flatten().filter(|(k, _)| *k != "network") {
                w.key(k).raw(&v.to_string());
            }
            w.key("previous_backup").raw(&prev).end_obj();
            Ok(Reply::Frame(w.finish()?))
        });
        // Frames now: the job did not start (busy, low memory); the hold
        // was this call's.
        if !started.is_empty() {
            self.import_hold.store(false, Ordering::SeqCst);
        }
        started
    }
}
