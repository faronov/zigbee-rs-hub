//! Backups (Open Coordinator Backup): taken, kept as the last and the
//! replaced ones, exported with keys only where allowed; restore, reset
//! and form, which replace the NCP's network.

use std::time::Instant;

use hub_devices::gp::stored::check_bindings;
use hub_devices::record;

use super::*;

/// Groups of a restored backup.
const MAX_RESTORE_GROUPS: usize = 256;

/// [`ncp_error`] that keeps the backend's own explanation (a restore's
/// refusal says what to set).
pub(super) fn restore_error(e: CoordError) -> ApiError {
    let mut a = ncp_error("restore", e.clone());
    if let CoordError::Described(d) = &e {
        a.message = format!("restore: {}", d.text);
    }
    a
}

pub(super) struct BackupReq {
    pub(super) keys: bool,
    /// Also keep it as `bkp/replaced/<ext_pan_id>` (hub-scoped: it
    /// survives a backend change, e.g. before the NCP's firmware is
    /// replaced).
    pub(super) keep: bool,
}

/// A restore being staged: the network's records and the device batches
/// received so far, with the first request's options.
pub(super) struct Staged {
    /// Whose it is, and its last request.
    pub(super) sid: SessionId,
    pub(super) at: Instant,
    restore: ocb::Restore,
    groups: Option<Vec<J>>,
    gp_bindings: Option<Vec<GpBindingRecord>>,
    allow_ieee_change: bool,
    ieee_write_once: bool,
    force: bool,
    confirm: bool,
    skip_backup: bool,
    fewer_keys: bool,
}

/// What `network/reset`, `network/form` and `network/adopt` do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Replace {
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
    /// API 1.17: `network/info` `token` of the network the client decided
    /// on ([`crate::admin::network_token`]).
    token: Option<String>,
    /// The coordinator announces its leave (an explicit "leave network").
    leave: bool,
}

impl BackupReq {
    pub(super) fn from(v: &J) -> Result<Self, ApiError> {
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
            token: text(v, "token")?.map(str::to_string),
            leave: flag(v, "leave", false)?,
        })
    }
}

/// A backup: the result frame of request `id` holding the OCB file, and
/// where the file is inside it.
pub(super) struct Backup {
    pub(super) frame: String,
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
    pub(super) kept: &'static str,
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
pub(super) fn keys_may_leave(api: &ApiServer) -> bool {
    !api.token().is_empty()
}

/// The automatic backup before a network is replaced is made durable
/// before the network is left (`bkp/replaced/<ext_pan_id>`, one per
/// network, the last [`REPLACED_KEPT`]): neither a failure after the leave
/// nor a lost session (a long restore's answer goes to its session only)
/// loses the network's keys and frame counters, and replacing another
/// network keeps them. Without the network key nothing is kept, nor
/// replaced: refused.
pub(super) fn keep_replaced(kv: &dyn KvStore, b: &Backup) -> Result<(), ApiError> {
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
        // A store that takes no writes refuses what follows, too.
        let way_out = match crate::backend::store_error(&kv.stats()) {
            Some(why) => format!(". The hub's store: {why}"),
            None => "; set skip_backup to go on without it".into(),
        };
        ApiError::new("failed", format!("the running network's automatic backup could not be kept ({e}); nothing was changed{way_out}"))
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
pub(super) fn keep_or_last(kv: &dyn KvStore, b: &Backup, ext_pan_id: [u8; 8], key_id: [u8; 8]) -> Result<&'static str, ApiError> {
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
pub(super) fn kept_backup(kv: &dyn KvStore, api: &ApiServer, id: u64, key: &str) -> String {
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
pub(super) fn replaced_backup(kv: &dyn KvStore, api: &ApiServer, id: u64, v: &J) -> String {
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
pub(super) fn previous_backup(b: Option<&Backup>) -> Result<String, ApiError> {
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
pub(super) fn failed_with_backup(id: u64, e: ApiError, b: Option<&Backup>) -> Result<Reply, ApiError> {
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

pub(super) fn take_backup(net: &dyn NetworkAdmin, kv: &dyn KvStore, keys: bool, host: &HostRecords, source: &str, now_s: f64, id: u64) -> Result<Backup, ApiError> {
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
        host_devices: host
            .known
            .iter()
            .map(|k| ocb::HostDevice {
                ieee: k.ieee.to_le_bytes(),
                nwk: k.nwk,
                end_device: (k.router || k.end_device).then_some(k.end_device),
                rx_on: k.rx_on,
            })
            .collect(),
        // Device-support 14.9, 13.8.
        groups: &host.groups,
        gp_bindings: &host.gp_bindings,
        gp_devices: &host.gp_devices,
        unreadable: &host.unreadable,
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
    info!(
        "admin: backup taken ({} devices, {} link keys, {} end devices made the coordinator's children, complete {})",
        summary.devices, summary.link_keys, summary.adopted, summary.complete
    );
    let mut b = Backup { frame, file: start..end, ext_pan_id, summary, stored: false, kept: "" };
    if b.summary.complete {
        // A kept backup of another network (registry foreign) stays; one
        // the store cannot take (full) is still returned.
        b.stored = kv::with(kv, |s| {
            s.gate() == hub_store::Gate::Open
                && keep_last(s, &ocb::pack(b.file()), &be_hex(&ext_pan_id), &host.known).inspect_err(|e| warn!("admin: backup not stored: {e}")).is_ok()
        });
    }
    Ok(b)
}

/// Keeps `new` as the last backup. The one before stays beside it
/// ([`FULLER_BACKUP_KEY`]) while it has the link key of a device the hub
/// knows and `new` lacks it (a restore onto a radio that took only a part of
/// the keys): of two such the one with more. It goes only once `new` is
/// stored; one that cannot be read now leaves both as they are.
fn keep_last(s: &mut dyn kv::Kv, new: &[u8], ext_pan_id: &str, known: &[Known]) -> std::io::Result<()> {
    let have = ocb::Held::of(new, ext_pan_id);
    // Also a device whose record the hub had no memory for at start.
    let recorded = |s: &dyn kv::Kv, i: &[u8; 8]| match s.read(&format!("{}zb:{}", crate::registry::DEV, be_hex(i))) {
        Ok(r) => r.is_some_and(|b| record::departed(&b).is_none()),
        Err(_) => true,
    };
    let more = |s: &dyn kv::Kv, old: &[u8]| {
        let lost = have.lacks(old, ext_pan_id);
        lost.iter().filter(|i| known.iter().any(|k| k.ieee.to_le_bytes() == **i) || recorded(s, i)).count()
    };
    let fuller = read_kept(s, FULLER_BACKUP_KEY)?.map(|b| more(s, &b));
    if let Some(last) = read_kept(s, LAST_BACKUP_KEY)?.filter(|b| more(s, b) > fuller.unwrap_or(0)) {
        kv::put_large(s, FULLER_BACKUP_KEY, &last)?;
        return kv::put_large(s, LAST_BACKUP_KEY, new);
    }
    kv::put_large(s, LAST_BACKUP_KEY, new)?;
    if fuller == Some(0)
        && let Err(e) = kv::delete_large(s, FULLER_BACKUP_KEY)
    {
        warn!("admin: an older backup not deleted: {e}");
    }
    Ok(())
}

/// The network the devices' records are of, or the radio's. A restore that
/// did not end has tagged them already: the one before it.
pub(super) fn network_before(ctx: &Ctx<'_>) -> Option<[u8; 8]> {
    let tag = super::import::tag(ctx).0.map(|n| n.ext_pan_id);
    match restoring::get(&**ctx.records) {
        Some(m) if tag.is_none_or(|t| be_hex(&t) == m.ext_pan_id) => m.of,
        _ => tag.or(ctx.status.network.as_ref().map(|n| n.ext_pan_id)),
    }
}

/// Every job that replaced or completed the radio's network tells the app
/// the addresses it knows, and goes on once they are stored.
pub(super) fn hand_over(out: &Out, a: Addresses) {
    let (done, rx) = hub_coord::mpsc::channel();
    out(JobOut::Addresses(a, done));
    let _ = rx.recv_timeout(super::import::APPLY_WAIT);
}

/// A kept backup; none too when it is damaged (reads so twice): it is lost.
fn read_kept(s: &dyn kv::Kv, key: &str) -> std::io::Result<Option<Vec<u8>>> {
    let damaged = |e: &std::io::Error| e.kind() == std::io::ErrorKind::InvalidData;
    match kv::read_large(s, key) {
        Err(e) if damaged(&e) => kv::read_large(s, key).or_else(|e| if damaged(&e) { Ok(None) } else { Err(e) }),
        r => r,
    }
}

/// Adds the devices the hub knows (`known`: wire order, short address) to a
/// restore onto Z-Stack ([`ocb::Restore::add_rooted`]); other radios use the
/// root key.
pub(super) fn name_rooted(st: &CoordStatus, r: &mut ocb::Restore, known: impl IntoIterator<Item = ([u8; 8], Option<u16>)>) -> Result<(), ApiError> {
    if st.caps.as_ref().is_some_and(|c| c.backend == BackendKind::Znp) {
        r.add_rooted(known).map_err(bad)?;
    }
    Ok(())
}

/// Refuses a restore onto a radio that keeps only a part of its link keys,
/// or does not say how many, until the operator accepts it.
pub(super) fn check_key_room(net: &dyn NetworkAdmin, blob: &RestoreBlob, accepted: bool) -> Result<(), ApiError> {
    if accepted {
        return Ok(());
    }
    let Some(r) = net.restore_key_room(blob).map_err(restore_error)?.filter(|r| r.unnamed || r.keys > r.fit.unwrap_or(0)) else {
        return Ok(());
    };
    const ROOT: &str = "a key made from the root key of an EmberZNet radio, which this radio cannot use";
    const KEEP: &str = "would keep working, but may have to be paired again when they lose the network";
    if r.unnamed {
        return Err(bad(format!(
            "the devices of the backup's network have {ROOT}, and the backup does not name them. They {KEEP}. \
             Nothing was changed; set confirm_fewer_keys to go on without these keys"
        )));
    }
    let why = match r.rooted {
        0 => String::new(),
        n => format!("Up to {n} devices have {ROOT}. "),
    };
    let Some(fit) = r.fit else {
        return Err(bad(format!(
            "the hub cannot find out how many link keys this radio keeps, and the backup has those of {} devices. {why}Devices whose key does not fit {KEEP}. \
             Nothing was changed; set confirm_fewer_keys to go on",
            r.keys
        )));
    };
    let update = if r.update {
        "Update the radio first (web page: Zigbee radio firmware): from NCP 0.1.14 on it keeps up to 256, on a CC2652P7 128. "
    } else {
        ""
    };
    Err(bad(format!(
        "this radio keeps the link keys of only {} of the backup's {} devices. {why}The others {KEEP}. {update}Nothing was changed; set confirm_fewer_keys to go on without them",
        fit, r.keys
    )))
}

/// `devices_without_key` of a restore's or an import's answer: the devices
/// whose link key the radio did not take, the first hundred named: as
/// `imported` names them, else as the hub knows them.
pub(super) fn without_key(w: &mut Jw, ieees: &[[u8; 8]], imported: &[([u8; 8], String)], known: &[Known]) {
    w.key("devices_without_key").obj().key("count").num(ieees.len()).key("devices").arr();
    for i in ieees.iter().take(100) {
        let new = imported.iter().find(|(d, _)| d == i).map(|(_, n)| n.as_str());
        let name = new.or_else(|| known.iter().find(|k| k.ieee.to_le_bytes() == *i)?.name.as_deref());
        w.obj().key("id").str(&format!("zb:{}", be_hex(i))).opt_str("name", name).end_obj();
    }
    w.end_arr().end_obj();
}

/// The API name of a [`hub_coord::restore_note`].
pub(super) fn note_name(n: u8) -> &'static str {
    ["", "host_backed", "child_demoted", "ignored", "floor_raised", "ieee_kept", "ieee_written_once", "ieee_rewritten", "tclk_root_generated", "update_id_not_restored", "counters_unknown"]
        .get(usize::from(n))
        .copied()
        .unwrap_or("unknown")
}

/// `f` replaces the NCP's network: meanwhile the records decide nothing
/// on what the NCP reports, then the network `f` made becomes theirs, and
/// only that one: the backend's report of what its mutation made
/// ([`Made`]: the session, the coordinator's IEEE, the network up with its
/// identity). A radio that runs another network, is another radio or is in
/// another session by then (a reconnect, a swap) is not bound to the records,
/// nor later through the tag `forming` left (they hold until the operator
/// decides), and the job answers `in_doubt`; so is a result without that
/// report. Fails when the ownership could not be saved
/// (the next session would not bring it up as the hub's).
pub(super) fn replace<T>(net: &dyn NetworkAdmin, records: &dyn Records, f: impl FnOnce() -> Result<(T, Option<Made>), ApiError>) -> Result<T, ApiError> {
    records.replacing();
    let r = f();
    let now = r.as_ref().ok().and_then(|(_, made)| {
        let made = (*made)?;
        let g = net.admin_generation();
        let st = net.status()?;
        (made.network.state == NetState::Up && made.is(g, &st) && net.admin_generation() == g).then_some((st.ownership, st.epoch?))
    });
    let saved = match (&r, &now) {
        (Ok(_), None) => {
            records.replaced_in_doubt();
            Ok(())
        }
        _ => records.replaced(now.as_ref().map(|(o, e)| (o, *e))),
    };
    let (v, _) = r?;
    if now.is_none() {
        return Err(ApiError::new(
            "in_doubt",
            "the network was made on the radio, but the radio no longer runs it (another network, another radio, or a reconnect in between): \
             nothing was bound to the radio's network now; check network/info before anything else",
        ));
    }
    saved.map_err(|e| ApiError::new("failed", format!("the hub's ownership record of the network could not be saved: {e}")))?;
    Ok(v)
}

/// Groups of a backup file, added as they arrive in pieces.
fn add_groups(groups: &mut Option<Vec<J>>, piece: &J) -> Result<(), String> {
    let piece = piece.as_array().ok_or("groups is not a list")?;
    let l = groups.get_or_insert_default();
    if l.len() + piece.len() > MAX_RESTORE_GROUPS {
        return Err(format!("more than {MAX_RESTORE_GROUPS} groups"));
    }
    l.extend(piece.iter().cloned());
    Ok(())
}

impl Admin {
    /// `network/restore`: `backup` (OCB, its `devices` optional), then any
    /// number of batches (`devices`, and since API 1.17 the `groups` and
    /// `gp_bindings` of `metadata.internal.zigbee_rs`) while `more` is true;
    /// the last request starts the restore. Each request is one small JSON value: a large
    /// backup never has to be in RAM at once. Replacing a network the NCP
    /// stores needs `force`; re-tagging records of another network
    /// (`NcpNv`), `confirm`; a coordinator IEEE the NCP can store only once
    /// (EZSP), `confirm_ieee_write_once`. The backend checks first
    /// (`restore_check`): a refusal changes nothing.
    pub(super) fn restore(&mut self, ctx: Ctx<'_>, sid: SessionId, id: u64, v: &J) -> Vec<String> {
        let fail = |e: ApiError| vec![frame(id, Err(e))];
        let more = match flag(v, "more", false) {
            Ok(m) => m,
            Err(e) => return fail(e),
        };
        if let Some(e) = super::import::elsewhere(self.staged.as_ref().map(|s| s.sid), sid, "a restore") {
            return fail(e);
        }
        if let Some(b) = field(v, "backup") {
            let opts = (
                flag(v, "allow_ieee_change", true),
                flag(v, "force", false),
                flag(v, "confirm", false),
                flag(v, "skip_backup", false),
                flag(v, "confirm_ieee_write_once", false),
                flag(v, "confirm_fewer_keys", false),
            );
            let (Ok(allow_ieee_change), Ok(force), Ok(confirm), Ok(skip_backup), Ok(ieee_write_once), Ok(fewer_keys)) = opts else {
                return fail(bad("allow_ieee_change, force, confirm, skip_backup, confirm_ieee_write_once, confirm_fewer_keys: true or false"));
            };
            self.staged = None;
            let list = |k: &str| b.pointer("/metadata/internal/zigbee_rs")?.get(k);
            let (mut groups, mut gp_bindings) = (None, None);
            if let Err(e) = list("groups").map_or(Ok(()), |l| add_groups(&mut groups, l)).and_then(|()| {
                list("gp_bindings").map_or(Ok(()), |l| check_bindings(l, gp_bindings.get_or_insert_default()))
            }) {
                return fail(bad(e));
            }
            let encoder = match ctx.net.restore_encoder() {
                Ok(e) => e,
                Err(e) => return fail(ncp_error("restore", e)),
            };
            // Routers the registry knows (node descriptor) get no child
            // entry, whatever an older backup's `is_child` says.
            let policy = ocb::DevicePolicy { routers: known_routers(&(ctx.known)()), defer: false };
            match ocb::to_restore(b, encoder, policy) {
                Ok(restore) => self.staged = Some(Staged { sid, at: Instant::now(), restore, groups, gp_bindings, allow_ieee_change, ieee_write_once, force, confirm, skip_backup, fewer_keys }),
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
        } else if let Some((l, gp)) = field(v, "gp_bindings").map(|l| (l, true)).or(field(v, "groups").map(|l| (l, false))) {
            let Some(st) = self.staged.as_mut() else {
                return fail(bad("no restore staged: send the backup first"));
            };
            let r = if gp { check_bindings(l, st.gp_bindings.get_or_insert_default()) } else { add_groups(&mut st.groups, l) };
            if let Err(e) = r {
                self.staged = None;
                return fail(bad(e));
            }
        } else {
            return fail(bad("backup (OCB object) or devices, groups or gp_bindings (batches after the backup)"));
        }
        let staged = self.staged.as_mut().map_or(0, |s| {
            s.at = Instant::now();
            s.restore.devices.len()
        });
        if staged > MAX_RESTORE_DEVICES {
            self.staged = None;
            return fail(bad(format!("more than {MAX_RESTORE_DEVICES} devices")));
        }
        if more {
            return vec![frame(id, Ok(json!({"staged_devices": staged})))];
        }
        let Some(Staged { mut restore, groups, gp_bindings, allow_ieee_change, ieee_write_once, force, confirm, skip_backup, fewer_keys, .. }) = self.staged.take() else {
            return fail(bad("no restore staged"));
        };
        let records = ctx.records.clone();
        let net = ctx.net.clone();
        if !ctx.status.caps.as_ref().is_some_and(|c| c.backup.restore) {
            return fail(ApiError::new("unsupported", "the NCP has no BACKUP_RESTORE"));
        }
        let st = ctx.status;
        if let Some(e) = crate::transport::fault_refusal(st) {
            return fail(e);
        }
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
        let before = network_before(&ctx);
        // The registry's devices, when it is this network's (closed records
        // too: those of the hub's radio before this one).
        if before.is_none_or(|n| n == restore.ext_pan_id) {
            let hidden = ctx.records.hidden_devices();
            let hidden = hidden.iter().filter_map(|k| u64::from_str_radix(k.split_once("zb:")?.1, 16).ok());
            let known = (ctx.known)();
            // Without an address: of a network before this one.
            let known = known.iter().filter(|k| k.nwk.is_some()).map(|k| (k.ieee, k.nwk)).chain(hidden.map(|i| (i, None)));
            if let Err(e) = name_rooted(st, &mut restore, known.map(|(i, n)| (i.to_le_bytes(), n))) {
                return fail(e);
            }
        }
        let ncp_nv = st.caps.as_ref().is_some_and(|c| c.ownership == OwnershipModel::NcpNv);
        // Bound to this session: the erase and the restore run in it, or
        // after the backend's own reset of the same radio.
        let Some(epoch) = ctx.net.admin_generation() else {
            return fail(ApiError::new("invalid_state", "the radio's session is not ready: nothing was changed; ask again"));
        };
        // The network `force` was decided on: the job goes on only while the
        // radio's is that one (same token).
        let boot_id = self.boot_id();
        let admitted = network_token(boot_id, st, Some(epoch), ctx.records.held_identity().as_deref());
        let host = (ctx.host)();
        let source = self.source.clone();
        let now_s = ctx.now_s;
        // After an interrupted restore the counters start above those it
        // may have used.
        let opts = restoring::options(
            restoring::get(&**ctx.records).as_ref(),
            RestoreOptions {
                allow_ieee_change,
                ieee_write_once,
                nwk_margin: 10_000,
                aps_margin: if restore.tclk_counter_known { 10_000 } else { ocb::UNKNOWN_APS_MARGIN },
                ..RestoreOptions::default()
            },
        );
        self.spawn("restore", ctx.out.clone(), sid, id, move |out| {
            let named = std::mem::take(&mut restore.devices);
            let devices = named.len();
            let ocb::Restore { encoder, ext_pan_id, key_id, nwk_counter, aps_counter, pan_id, channel, .. } = restore;
            let blob = encoder.finish();
            // A refusal (e.g. an IEEE the NCP cannot take) changes nothing.
            let starts = net.restore_check_starts(&blob, opts).map_err(restore_error)?;
            check_key_room(&*net, &blob, fewer_keys)?;
            let mut previous = None;
            // One snapshot decides the backup and what the erase expects:
            // the network the request was admitted on, still.
            let snap = net.status();
            if snap.as_ref().and_then(|s| network_token(boot_id, s, net.admin_generation(), records.held_identity().as_deref())) != admitted {
                return Err(network_changed());
            }
            let snap_state = snap.as_ref().map_or(NetState::None, |s| s.network_state);
            let Some(expect) = snap.as_ref().map(Expected::of) else {
                return Err(network_changed());
            };
            if snap_state == NetState::Up && !skip_backup {
                let mut b = take_backup(&*net, &*records, true, &host, &source, now_s, id).map_err(|e| {
                    ApiError::new(&e.code, format!("automatic backup before the restore failed ({}); set skip_backup to restore anyway", e.message))
                })?;
                b.kept = keep_or_last(&*records, &b, ext_pan_id, key_id)?;
                previous = Some(b);
            }
            out(JobOut::Replacing);
            let replaced = replace(&*net, &*records, || {
                // NcpNv: the network the NCP stores goes first, then the
                // records are tagged with the backup's network (as for
                // network/reset), so that an interrupted restore leaves
                // them the restored network's (refusals came before, in
                // restore_check, and changed nothing).
                let radio = restoring::Radio {
                    net: &*net,
                    records: &*records,
                    generation: epoch,
                    erase: ncp_nv && snap_state != NetState::None,
                    expect,
                    kind: "restore",
                    ext_pan_id,
                    before,
                    backup: (nwk_counter, aps_counter),
                    now_s,
                };
                restoring::restore(&radio, blob, opts, starts).map(|r| {
                    // The restored network, as the backend left the radio.
                    let made = r.made.filter(|m| m.network.network.is_some_and(|(e, p, c)| (e, p, c) == (ext_pan_id, pan_id, channel)));
                    (r, made)
                })
            });
            let report = match replaced {
                Ok(r) => r,
                Err(e) => return failed_with_backup(id, e, previous.as_ref()),
            };
            // Verified by the backend and the hub's: no longer in progress.
            let addresses = Addresses { named, other: before.is_some_and(|b| b != ext_pan_id) };
            if let Err(e) = restoring::finish(&*net, &*records, ext_pan_id, out, addresses) {
                return failed_with_backup(id, e, previous.as_ref());
            }
            // The operator's TX power: this hub's, else the one a backup of
            // a hub carries (this hub's from now on); neither: the NCP's own.
            if let Some(p) = net.tx_power_setting().or(restore.tx_power_set) {
                match net.set_tx_power(p) {
                    Ok(_) => records.tx_power_set(p),
                    Err(e) => warn!("admin: TX power after the restore: {e}"),
                }
            }
            out(JobOut::Reimport);
            // Confirmed: the answer says they are stored.
            let stored = if groups.is_none() && gp_bindings.is_none() {
                Ok(())
            } else {
                super::import::wait_writable(&*records, "the Green Power bindings and groups of the backup were not restored; restore again").and_then(|()| {
                    let (done, rx) = hub_coord::mpsc::channel();
                    out(JobOut::Groups { groups, gp_bindings, done });
                    match rx.recv_timeout(super::import::APPLY_WAIT) {
                        Ok(true) => Ok(()),
                        Ok(false) => Err(ApiError::new("failed", "the network was restored, but the Green Power bindings and groups of the backup could not be stored; restore again")),
                        Err(_) => Err(ApiError::new("timeout", "the network was restored, but the Green Power bindings and groups of the backup were not taken in time; restore again")),
                    }
                })
            };
            out(JobOut::Event(json!({"topic": "network_updated", "reason": "restored"})));
            if let Err(e) = stored {
                return failed_with_backup(id, e, previous.as_ref());
            }
            let note = note_name;
            // The previous network's backup (kept as bkp/replaced/<epid>
            // unless it is the backup's network, and as bkp/last unless the
            // records were another network's), as network/reset answers it.
            let prev = previous_backup(previous.as_ref())?;
            let left = 80 * report.without_key.len().min(100);
            let mut w = Jw::result(id, 430 + 40 * report.notes.len() + left + prev.len())?;
            w.obj().key("pan_id").num(restore.pan_id).key("channel").num(restore.channel);
            w.key("coordinator_ieee").str(&be_hex(&restore.coordinator_ieee)).key("devices").num(devices);
            w.key("nwk_fc_start").num(report.nwk_fc_start).key("aps_fc_start").num(report.aps_fc_start);
            w.key("link_keys_on_ncp").num(report.link_keys_on_ncp).key("link_keys_host_backed").num(report.link_keys_host_backed);
            without_key(&mut w, &report.without_key, &[], &host.known);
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
    pub(super) fn reset(&mut self, ctx: Ctx<'_>, sid: SessionId, id: u64, v: &J, mode: Replace) -> Vec<String> {
        let fail = |e: ApiError| vec![frame(id, Err(e))];
        let q = match ResetReq::from(v) {
            Ok(q) => q,
            Err(e) => return fail(e),
        };
        // A radio without a Zigbee stack forms or adopts nothing; a reset
        // would back up, leave and then fail.
        if let Some(e) = crate::transport::fault_refusal(ctx.status) {
            return fail(e);
        }
        // While the session negotiates, its capabilities, network and
        // ownership are not known yet: nothing is decided on them.
        let (SessionState::Ready, Some(_), Some(epoch)) = (ctx.status.session, ctx.status.caps.as_ref(), ctx.net.admin_generation()) else {
            return fail(ApiError::new(
                "invalid_state",
                "the radio's session is not ready (negotiating or down): nothing was changed; ask again when network/info shows it ready",
            ));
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
        // Refused here, before anything is erased: the backend's form
        // would refuse it after the reset.
        if q.pan_id.is_some() && ctx.status.caps.as_ref().is_some_and(|c| !c.radio.form_ids) {
            return fail(bad("pan_id: this radio picks the PAN ID itself; leave pan_id out"));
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
        let host = (ctx.host)();
        let source = self.source.clone();
        let now_s = ctx.now_s;
        let skip_backup = q.skip_backup;
        let tx_power = q.tx_power;
        let boot_id = self.boot_id();
        let before = network_before(&ctx);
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
            // The session the request was checked against, still: another
            // one (a restart, a reconnect) is checked again by a new request.
            let same_session = || {
                net.status().is_some_and(|s| s.session == SessionState::Ready && s.caps.is_some()) && net.admin_generation() == Some(epoch)
            };
            if !same_session() {
                return Err(ApiError::new("invalid_state", "the radio's session changed since the request: nothing was changed; ask again"));
            }
            // One snapshot decides the state, the ownership and what the
            // erase expects, and gives the network token the client's
            // confirmation is compared with: the network it was shown, still
            // (this app's start, this radio and session, this network in
            // this state and revision). The backend compares the token's
            // network again right before it sends the erase.
            let Some(snap) = net.status() else {
                return Err(ApiError::new("invalid_state", "the radio's session changed since the request: nothing was changed; ask again"));
            };
            let token_of = |st: &CoordStatus| network_token(boot_id, st, net.admin_generation(), records.held_identity().as_deref());
            let token = token_of(&snap);
            if q.token.is_some() && q.token != token {
                return Err(network_changed());
            }
            let expect = Expected::of(&snap);
            let state = if mode == Replace::Reset { snap.network_state } else { NetState::None };
            // An NCP whose stored network is unknown (an EZSP session that
            // held it down: the records do not own it) or not the
            // records' (mismatch: another radio's records) is left too:
            // the reset replaces whatever it stores.
            let stored = mode == Replace::Reset && matches!(snap.ownership, NetworkOwnership::Unknown | NetworkOwnership::Mismatch { .. });
            let erase = state != NetState::None || stored;
            // An erase is confirmed only for the network the client saw.
            if mode == Replace::Reset && erase && q.token.is_none() {
                return Err(ApiError::new(
                    "token_required",
                    "network/reset erases the radio's network: send `token` from network/info, the network you confirm (API 1.17); nothing was changed",
                ));
            }
            // A stored network that is not up cannot be backed up: it is
            // replaced only with skip_backup, the token confirming it.
            if let Some(condition) = if mode == Replace::Reset { not_up(&snap, &*records) } else { None }
                && !skip_backup
            {
                return Err(ApiError::new(
                    "stored_network_not_up",
                    format!(
                        "the radio stores a network that is not up ({condition}), so no backup can be taken of it: nothing was changed; \
                         to replace it without one, send skip_backup with the same token"
                    ),
                ));
            }
            if state == NetState::Up && !skip_backup {
                let mut b = take_backup(&*net, &*records, true, &host, &source, now_s, id).map_err(|e| {
                    ApiError::new(&e.code, format!("automatic backup failed ({}); nothing was changed; set skip_backup to reset anyway", e.message))
                })?;
                keep_replaced(&*records, &b)?;
                b.kept = KEPT_REPLACED;
                backup = Some(b);
            }
            out(JobOut::Replacing);
            let formed = replace(&*net, &*records, || {
                // The mutations are bound to the session the request was
                // checked in: the backend compares it right before it sends
                // them (a reconnect in between refuses them).
                if adopt {
                    net.bring_up_stored_in(epoch).map_err(|e| ncp_error("adopt", e))?;
                    let st = net.status().ok_or_else(|| ApiError::new("failed", "adopt: no network"))?;
                    let n = st.network.ok_or_else(|| ApiError::new("failed", "adopt: no network"))?;
                    // The stored network brought up, on the radio of the
                    // request (its coordinator).
                    let mut made = Made::of(epoch, &st);
                    made.network.ieee = snap.ncp.as_ref().and_then(|n| n.ieee);
                    return Ok((n, Some(made)));
                }
                // Checked again right before the erase: the backup took time.
                if !same_session() {
                    return Err(ApiError::new("invalid_state", "the radio's session changed during the backup: nothing was erased; ask again"));
                }
                // And the network the request was decided on.
                if net.status().and_then(|s| token_of(&s)) != token {
                    return Err(network_changed());
                }
                if erase && backup.is_none() {
                    warn!("admin: network reset without a backup (skip_backup)");
                }
                // The formation binds to the session the radio is in after
                // the erase: the same, or the backend's own reset of the
                // same radio.
                let mut generation = epoch;
                if erase {
                    generation = net.leave_reset_in(epoch, announce, Some(expect)).map_err(|e| ncp_error("leave/reset", e))?.generation;
                }
                let req = FormParams {
                    channel_mask: mask,
                    pan_id: q.pan_id,
                    ext_pan_id: records.forming(epid),
                    network_key: None,
                    tx_power: tx_power.or(net.tx_power_setting()).unwrap_or(0),
                };
                let (n, made) = net.form_made_in(generation, req).map_err(|e| ncp_error("form", e))?;
                // Formed by the radio of the request (its coordinator).
                let made = Some(made).filter(|m| m.network.ieee.is_some() && m.network.ieee == snap.ncp.as_ref().and_then(|n| n.ieee));
                Ok((n, made))
            });
            let formed = match formed {
                Ok(f) => f,
                Err(e) => return failed_with_backup(id, e, backup.as_ref()),
            };
            // A new network, whatever its ID; an adopted one may be the
            // records'.
            let other = !adopt || before.is_some_and(|b| b != formed.ext_pan_id);
            hand_over(out, Addresses { named: Vec::new(), other });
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

/// Why the radio's stored network is not up (`formed_down`, `held`,
/// `unknown`, `mismatch`), which no backup can be taken of; `None`: up, or
/// none.
fn not_up(st: &CoordStatus, records: &dyn Records) -> Option<&'static str> {
    Some(match (&st.network_state, &st.ownership) {
        (NetState::Up, _) => return None,
        (NetState::FormedDown, _) => "formed_down",
        (_, NetworkOwnership::Mismatch { .. }) => "mismatch",
        (_, NetworkOwnership::Unknown) if records.held().is_some() => "held",
        (_, NetworkOwnership::Unknown) => "unknown",
        _ => return None,
    })
}

/// The refusal of a destructive request whose network is no longer the
/// one the client confirmed (API 1.17 `network_changed`).
pub(crate) fn network_changed() -> ApiError {
    ApiError::new(
        "network_changed",
        "the radio's network is not the one you confirmed (it came up, went down or changed, or the radio or the hub restarted): \
         nothing was changed; look at network/info again and decide anew",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const NET: &str = "00112233aabbccdd";

    fn file(net: &str, keyed: &[u8]) -> Vec<u8> {
        let devices: Vec<String> = (1..=4u8)
            .map(|d| {
                let link = if keyed.contains(&d) { format!(",\"link_key\":{{\"key\":\"{}\",\"tx_counter\":1,\"rx_counter\":2}}", "42".repeat(16)) } else { String::new() };
                format!("{{\"ieee_address\":\"{}\",\"nwk_address\":null,\"is_child\":false{link}}}", format!("00158d00000000{d:02x}"))
            })
            .collect();
        ocb::pack(&format!("{{\"extended_pan_id\":\"{net}\",\"devices\":[{}]}}", devices.join(",")))
    }

    fn known(ids: &[u8]) -> Vec<Known> {
        let device = |d: &u8| Known {
            ieee: 0x0015_8D00_0000_0000 + u64::from(*d),
            nwk: None,
            id: String::new(),
            name: None,
            router: false,
            end_device: false,
            rx_on: None,
            entities: 0,
        };
        ids.iter().map(device).collect()
    }

    /// The newest backup is always kept, and one older beside it as long as
    /// that has keys the newest lacks of devices the hub knows.
    #[test]
    fn a_fuller_backup_stays_beside_the_last_one() {
        let mut s = hub_store::Store::volatile();
        let mut keep = |new: &[u8], ids: &[u8]| {
            keep_last(&mut s, new, NET, &known(ids)).unwrap();
            assert_eq!(kv::get_large(&s, LAST_BACKUP_KEY).as_deref(), Some(new));
            kv::get_large(&s, FULLER_BACKUP_KEY)
        };
        let all = [1, 2, 3, 4];
        let full = file(NET, &all);
        assert_eq!(keep(&full, &all), None);
        assert_eq!(keep(&file(NET, &[1, 2]), &all), Some(full.clone()));
        // A device paired again; one the hub no longer knows.
        assert_eq!(keep(&file(NET, &[1, 2, 3]), &all), Some(full.clone()));
        // Poorer again: the one with the most keys stays, not the newer one.
        assert_eq!(keep(&file(NET, &[1]), &all), Some(full.clone()));
        assert_eq!(keep(&file(NET, &[1, 2, 3]), &[1, 2, 3]), None);
        assert_eq!(keep(&file(NET, &[3]), &[1, 2, 3]), Some(file(NET, &[1, 2, 3])));
        assert_eq!(keep(&full, &all), None);
        // Another network's keys are no use here.
        assert_eq!(keep(&file("ffeeddccbbaa0099", &all), &all), Some(full.clone()));
        assert_eq!(keep(&file(NET, &[1]), &all), Some(full));
    }

    /// The root key of an EmberZNet radio stands for the keys it makes: the
    /// last file with it stays until the devices have others; a file that
    /// lists such keys, or the well-known one, has no more than one with the
    /// root.
    #[test]
    fn the_root_key_counts_as_the_keys_made_from_it() {
        let root = [0x5B; 16];
        let ids = [1u8, 2, 3];
        let device = |d: u8, key: Option<[u8; 16]>| {
            let link = key.map_or(String::new(), |k| format!(",\"link_key\":{{\"key\":\"{}\",\"tx_counter\":1,\"rx_counter\":2}}", hex(&k)));
            format!("{{\"ieee_address\":\"00158d00000000{d:02x}\",\"nwk_address\":null,\"is_child\":false{link}}}")
        };
        let file = |root: Option<[u8; 16]>, key: &dyn Fn(u8) -> Option<[u8; 16]>| {
            let ss = root.map_or(String::new(), |r| format!("\"ezsp\":{{\"hashed_tclk\":\"{}\"}}", hex(&r)));
            let devices: Vec<String> = ids.iter().map(|d| device(*d, key(*d))).collect();
            ocb::pack(&format!("{{\"stack_specific\":{{{ss}}},\"extended_pan_id\":\"{NET}\",\"devices\":[{}]}}", devices.join(",")))
        };
        let made = |d: u8| Some(hub_coord::install_code::ember_hashed_key(&root, &(0x0015_8D00_0000_0000 + u64::from(d)).to_le_bytes()));
        let fuller = |files: &[&Vec<u8>]| {
            let mut s = hub_store::Store::volatile();
            files.iter().for_each(|f| keep_last(&mut s, f, NET, &known(&ids)).unwrap());
            kv::get_large(&s, FULLER_BACKUP_KEY)
        };
        let ember = file(Some(root), &|_| None);
        // Onto Z-Stack, and there two devices, then all paired again.
        let lost = file(None, &|_| None);
        let paired = |n: u8| file(None, &move |d| (d <= n).then_some([d; 16]));
        assert_eq!(fuller(&[&ember, &lost]), Some(ember.clone()));
        assert_eq!(fuller(&[&ember, &lost, &paired(2)]), Some(ember.clone()));
        assert_eq!(fuller(&[&ember, &lost, &paired(3)]), None);
        // From a zigbee-rs radio, which lists them, onto EmberZNet.
        assert_eq!(fuller(&[&file(Some(root), &made), &ember]), None);
        assert_eq!(fuller(&[&file(None, &|_| Some(*b"ZigBeeAlliance09")), &ember]), None);
        // Another root, and a key of a device's own.
        assert!(fuller(&[&ember, &file(Some([1; 16]), &|_| None)]).is_some());
        assert!(fuller(&[&file(Some(root), &|d| if d == 2 { Some([9; 16]) } else { made(d) }), &ember]).is_some());
    }

    /// A radio that does not say how many keys it keeps is asked about too,
    /// when there are any.
    #[test]
    fn an_unknown_room_for_link_keys_is_asked_about() {
        struct Radio(usize, usize, Option<usize>, bool);
        impl NetworkAdmin for Radio {
            fn restore_key_room(&self, _: &RestoreBlob) -> Result<Option<hub_coord::KeyRoom>, CoordError> {
                Ok(Some(hub_coord::KeyRoom { keys: self.0, rooted: self.1, unnamed: self.3, fit: self.2, update: false }))
            }
        }
        let blob = RestoreBlob(Vec::new());
        let e = check_key_room(&Radio(3, 0, None, false), &blob, false).unwrap_err().message;
        assert!(e.contains("cannot find out") && e.contains("those of 3 devices") && e.contains("set confirm_fewer_keys "), "{e}");
        assert!(check_key_room(&Radio(3, 0, None, false), &blob, true).is_ok() && check_key_room(&Radio(0, 0, None, false), &blob, false).is_ok());
        // Home Assistant reads the two numbers.
        for (fit, says) in [(Some(2), "only 2 of the backup's 9 devices"), (None, "those of 9 devices")] {
            let e = check_key_room(&Radio(9, 7, fit, false), &blob, false).unwrap_err().message;
            assert!(e.contains(says) && e.contains("Up to 7 devices"), "{e}");
        }
        let e = check_key_room(&Radio(0, 0, Some(0), true), &blob, false).unwrap_err().message;
        assert!(e.contains("does not name them") && e.contains("set confirm_fewer_keys "), "{e}");
    }

    /// A store that cannot read or write the values under one prefix.
    struct Faulty {
        kv: hub_store::Store,
        read: Option<(&'static str, std::io::ErrorKind)>,
        write: &'static str,
    }

    impl kv::Kv for Faulty {
        fn get(&self, key: &str) -> Option<Vec<u8>> {
            self.read(key).ok().flatten()
        }
        fn read(&self, key: &str) -> std::io::Result<Option<Vec<u8>>> {
            match self.read {
                Some((k, e)) if key.starts_with(k) => Err(e.into()),
                _ => self.kv.kv_read(key),
            }
        }
        fn keys(&self, prefix: &str) -> Vec<String> {
            self.kv.kv_keys(prefix)
        }
        fn put(&mut self, key: &str, value: &[u8]) -> std::io::Result<()> {
            if !self.write.is_empty() && key.starts_with(self.write) {
                return Err(std::io::ErrorKind::StorageFull.into());
            }
            self.kv.kv_put(key, value)
        }
        fn delete(&mut self, key: &str) -> std::io::Result<()> {
            self.kv.kv_delete(key)
        }
    }

    /// A store with the last backup of `last` and the fuller one of `fuller`.
    fn faulty(last: &[u8], fuller: &[u8]) -> Faulty {
        let mut s = Faulty { kv: hub_store::Store::volatile(), read: None, write: "" };
        kv::put_large(&mut s, LAST_BACKUP_KEY, &file(NET, last)).unwrap();
        kv::put_large(&mut s, FULLER_BACKUP_KEY, &file(NET, fuller)).unwrap();
        s
    }

    fn kept(s: &Faulty) -> [Option<Vec<u8>>; 2] {
        [LAST_BACKUP_KEY, FULLER_BACKUP_KEY].map(|k| kv::get_large(&s.kv, k))
    }

    /// The fuller backup goes only once the new one is stored.
    #[test]
    fn a_backup_that_cannot_be_stored_costs_no_older_one() {
        let mut s = faulty(&[1], &[1, 2]);
        s.write = LAST_BACKUP_KEY;
        keep_last(&mut s, &file(NET, &[1, 2, 3]), NET, &known(&[1, 2, 3])).unwrap_err();
        assert_eq!(kept(&s), [Some(file(NET, &[1])), Some(file(NET, &[1, 2]))]);
        s.write = "";
        keep_last(&mut s, &file(NET, &[1, 2, 3]), NET, &known(&[1, 2, 3])).unwrap();
        assert_eq!(kept(&s), [Some(file(NET, &[1, 2, 3])), None]);
    }

    /// A kept backup that cannot be read now is not taken for none; one that
    /// is damaged is lost and does not stop the next.
    #[test]
    fn a_kept_backup_that_cannot_be_read_stays() {
        use std::io::ErrorKind::{InvalidData, Other};
        for key in [LAST_BACKUP_KEY, FULLER_BACKUP_KEY] {
            let mut s = faulty(&[1, 2, 3], &[1, 2, 3, 4]);
            let before = kept(&s);
            s.read = Some((key, Other));
            keep_last(&mut s, &file(NET, &[1]), NET, &known(&[1, 2, 3, 4])).unwrap_err();
            assert_eq!(kept(&s), before, "{key}");
            s.read = Some((key, InvalidData));
            keep_last(&mut s, &file(NET, &[1]), NET, &known(&[1, 2, 3, 4])).unwrap();
            assert_eq!(kept(&s)[0], Some(file(NET, &[1])), "{key}");
        }
    }

    /// A device with a record that is not loaded (no memory for it) is known;
    /// one that left is not.
    #[test]
    fn devices_the_hub_did_not_load_count_as_known() {
        let mut s = faulty(&[1, 2], &[1]);
        let id = "dev/zb:00158d0000000002";
        s.kv.kv_put(id, b"a record").unwrap();
        keep_last(&mut s, &file(NET, &[1]), NET, &known(&[1])).unwrap();
        assert_eq!(kept(&s), [Some(file(NET, &[1])), Some(file(NET, &[1, 2]))]);
        // `encode_departed` of a number, a network and nothing kept.
        let left = [&[record::MAGIC, record::FORMAT, 0x80, 0x80, 0x80, 0x04][..], &[0; 12]].concat();
        assert!(record::departed(&left).is_some());
        s.kv.kv_put(id, &left).unwrap();
        keep_last(&mut s, &file(NET, &[1]), NET, &known(&[1])).unwrap();
        assert_eq!(kept(&s), [Some(file(NET, &[1])), None]);
    }
}
