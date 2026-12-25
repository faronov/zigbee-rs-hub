//! Device registry persistence in the host store (spec device-support
//! 16.1: the registry lives in the 128 KiB host store journal in
//! `hubdata`).
//!
//! Keys: `dev/<device id>` → the compact record of its [`DeviceSnapshot`]
//! (`hub_devices::record`, ~250 B where its JSON took ~2 KB). A record in
//! the JSON of a build before 0.5.0 is read and stored compact by the
//! first sweep, [`SWEEP_MS`] after the start; one that cannot be read or
//! decoded is kept as it is and listed ([`Registry::unreadable`]), never
//! deleted by the hub itself: `devices/remove` with `force` deletes a
//! device's ([`Registry::forget`]). A device record not loaded (that, or
//! beyond the engine's limit) is not replaced by a device the engine made
//! otherwise (the NCP device import, a rejoin), only once the device was
//! paired again ([`Registry::release`]). A device that leaves by itself
//! ([`Registry::depart`]) has its record rewritten to what the user typed
//! about it: not loaded, not counted, given back when the device is made
//! again ([`kept`]), whose new record replaces it. `udef/<definition id>` → zdef CBOR of a user definition, `usrc/<id>` →
//! its source text for the editor (`{"format", "text"}`). A device is
//! written when the engine reports it added or changed, and in a sweep
//! every [`SWEEP_MS`]; the store skips identical values, and a snapshot
//! holds no measured values, so reports alone never write flash.
//! Groups and binding records (device-support 14.9): `grp/<4 hex>`,
//! `bnd/<device id>`, Green Power bindings under `gpb/<id>` (JSON), written
//! when the engine reports a change.
//! The edited reporting defaults (device-support 5.2): `cfg/report`
//! (JSON), read before the devices, written when they change and removed
//! when nothing is edited; a write or delete that fails is tried again
//! (from [`FLUSH_MS`] on, doubling up to [`RETRY_MAX_MS`]; a forced flush
//! at once) until the store takes it, whether or not they change again.
//! Records whose last write or delete failed are counted
//! ([`Registry::pending`], `hub/system` `app.registry_pending`); the
//! others are written again by the sweep.
//!
//! Devices, groups and bindings are network-scoped (design §2.7): while
//! they belong to another backend or network the store hides them, and
//! they are loaded ([`Registry::load_network`]) once they are adopted.
//! They are written, and the sweep deletes stored ones the engine lacks,
//! only once they were loaded and while they are this hub's.

use hub_devices::device::{DeviceKind, Millis};
#[cfg(not(feature = "green-power"))]
use hub_devices::gp::bindings::GpBindingRecord;
use hub_devices::gp::stored::{GP_BIND_KEY, GP_CONFIG_KEY, GP_MARK_KEY};
use hub_devices::hub::zgroups::{BIND_KEY, GROUP_KEY};
use hub_devices::hub::{Hub as Engine, HubEvent, device_of_uid};
use hub_devices::model::LayerSource;
use hub_devices::persist::{DeviceSnapshot, GpPairing};
use hub_devices::record;
use hub_devices::reporting::DEFAULTS_KEY;
use hub_devices::transport::ZigbeeTransport;
use hub_devices::zdef_adapter::{ZdefSchemaDecoder, load_cbor};
use hub_store::{Gate, KvStore, Scope, kv};
use hub_vecmap::{VecMap, VecSet};
use log::{info, warn};

/// Device key prefix.
pub const DEV: &str = "dev/";
/// User definition key prefix.
pub const UDEF: &str = "udef/";
/// Source text of a user definition (`{"format", "text"}`).
pub const USRC: &str = "usrc/";
/// Full sweep period.
pub const SWEEP_MS: Millis = 30_000;
/// Coalescing delay of event-driven writes.
pub const FLUSH_MS: Millis = 2_000;
/// Longest wait before the reporting defaults' write is tried again.
pub const RETRY_MAX_MS: Millis = 5 * 60_000;

/// The device records the engine reads the knowledge of the devices it
/// does not keep in RAM from (`hub_devices::know`; `Resources::cold_cache`).
#[cfg(feature = "cold-data")]
pub struct StoreRecords(pub std::sync::Arc<dyn KvStore>);

#[cfg(feature = "cold-data")]
impl hub_devices::know::DeviceRecords for StoreRecords {
    // Never while this thread holds the store (the engine is not asked
    // for a record then: it would wait for itself).
    fn read(&self, id: &str) -> Option<Vec<u8>> {
        if kv::held_here() {
            debug_assert!(false, "{DEV}{id} read with the store held");
            warn!("registry: {DEV}{id} asked for with the store held");
            return None;
        }
        kv::get(&*self.0, &format!("{DEV}{id}"))
    }
    fn holds(&self, id: &str, bytes: &[u8]) -> bool {
        !kv::held_here() && kv::with(&*self.0, |s| s.holds(&format!("{DEV}{id}"), bytes))
    }
    fn readable(&self) -> bool {
        !kv::held_here() && kv::with(&*self.0, |s| s.gate()) != Gate::Closed
    }
}

/// Snapshot bytes as stored: its compact record.
pub fn encode(s: &DeviceSnapshot) -> Vec<u8> {
    record::encode(s)
}

/// Stored bytes → snapshot: a compact record, or the JSON of a build
/// before 0.5.0 (feature `json-migration`; without it such a record is
/// kept unread).
pub fn decode(b: &[u8]) -> Result<DeviceSnapshot, String> {
    match b.first() {
        #[cfg(feature = "json-migration")]
        Some(b'{') => DeviceSnapshot::from_bytes(b),
        #[cfg(not(feature = "json-migration"))]
        Some(b'{') => Err("the JSON of a release before 0.5.0: this image reads compact records only (an image with the JSON reader, such as 0.5.0 on the 4 MB Thread BR board, stores it compact; else pair the device again)".into()),
        _ => record::decode(b).map_err(|e| format!("compact record: {e}")),
    }
}

/// What is kept of device `id`, which left the network `epid` by itself
/// ([`Registry::depart`]); what it left another with is nothing here. Never
/// while this thread holds the store.
pub fn kept(kv: &dyn KvStore, id: &str, epid: [u8; 8]) -> Option<DeviceSnapshot> {
    let key = format!("{DEV}{id}");
    let bytes = kv::with(kv, |s| {
        let b = s.get(&key);
        if b.is_none() && !s.keys(&key).is_empty() {
            warn!("registry: {key} could not be read: the device starts anew");
        }
        b
    })?;
    let (_, left, plain) = record::departed(&bytes)?;
    if left != epid {
        info!("registry: {id} had left another network: it starts anew");
        return None;
    }
    match decode(plain) {
        Ok(s) => {
            info!("registry: {id} is back: it has its name and settings again");
            Some(s)
        }
        Err(e) => {
            warn!("registry: {key}: {e}: the device starts anew");
            None
        }
    }
}

type Records = Vec<(String, Vec<u8>)>;

/// The Green Power bindings are read and written; an image without Green
/// Power leaves the stored ones as they are, for backups and for the image
/// that has it ([`stored_gp`]).
const GP: bool = cfg!(feature = "green-power");

/// The stored bindings as a JSON array, for a backup by an image that does
/// not read them; empty: none to rely on.
#[cfg(not(feature = "green-power"))]
pub fn stored_gp(kv: &dyn KvStore) -> String {
    kv::with(kv, |s| {
        if s.get(GP_MARK_KEY).is_none() {
            return String::new();
        }
        let keys = s.keys(GP_BIND_KEY).into_iter().filter(|k| k != GP_CONFIG_KEY);
        let l: Vec<String> = keys.filter_map(|k| String::from_utf8(s.get(&k)?).ok()).collect();
        format!("[{}]", l.join(","))
    })
}

/// A record of the Green Power bindings.
fn is_gp(key: &str) -> bool {
    key == GP_MARK_KEY || key.starts_with(GP_BIND_KEY)
}

/// Registry bookkeeping.
#[derive(Debug, Default)]
pub struct Registry {
    dirty: VecSet<String>,
    removed: VecSet<String>,
    dirty_since: Option<Millis>,
    /// The next flush does not wait ([`Self::hurry`]).
    hurried: bool,
    /// Groups or bindings changed.
    zg_dirty: bool,
    /// Generation of the reporting defaults in the store.
    report_gen: u64,
    /// Their write failed: when it is tried again, and the wait before.
    report_retry: Option<(Millis, Millis)>,
    /// Generation of the alarm panel in the store, and when its write
    /// failed last.
    #[cfg(not(feature = "no-ias-ace"))]
    alarm_gen: (u32, Option<Millis>),
    /// Keys whose last write or delete failed (the sweep starts the list
    /// again: it writes and deletes everything).
    failed: VecSet<String>,
    last_sweep: Millis,
    /// Devices restored at start.
    pub restored: usize,
    /// Store write failures.
    pub errors: u64,
    /// Values written.
    pub writes: u64,
    /// The network-scoped records were loaded (they were readable).
    pub loaded: bool,
    /// Stored records not loaded, kept in the store as they are (the sweep
    /// does not delete them): devices beyond the engine's limit
    /// (`max_devices`; an image with more memory loads them), and records
    /// that could not be read or decoded (a write of the record replaces
    /// them).
    unloaded: VecSet<String>,
    /// Those that could not be read or decoded, and why.
    bad: VecMap<String, String>,
    /// Records of devices that left by themselves, and their numbers.
    departed: VecMap<String, u32>,
    /// Device records not loaded that the device's new record may replace
    /// (it was paired again).
    released: VecSet<String>,
    /// Devices whose record the store refused (`storage full`): logged
    /// once, written again at every flush and sweep until it is taken.
    unsaved: VecSet<String>,
    /// Devices the radio's own Green Power sink has paired: what their
    /// record holds of the hub's own is out of date.
    repaired: VecSet<String>,
    /// Devices that became unsaved (`true`) or saved again since the last
    /// [`Registry::take_unsaved`].
    unsaved_news: Vec<(String, bool)>,
}

/// The device record `key`; an error if there is one that cannot be read.
fn stored_record(s: &dyn kv::Kv, key: &str) -> Result<Option<DeviceSnapshot>, String> {
    s.read(key).map_err(|e| e.to_string())?.map(|b| decode(&b)).transpose()
}

impl Registry {
    /// Restores user definitions, then devices, from the store.
    pub fn load<T: ZigbeeTransport>(&mut self, kv: &dyn KvStore, engine: &mut Engine<T>, now: Millis) {
        // Before the devices: their resolution uses the defaults.
        if let Some(b) = kv::get(kv, DEFAULTS_KEY)
            && let Err(e) = engine.load_reporting_defaults(&b)
        {
            warn!("registry: {DEFAULTS_KEY}: {e}");
        }
        self.report_gen = engine.reporting_defaults().generation;
        #[cfg(not(feature = "no-ias-ace"))]
        {
            use hub_devices::hub::ace::ALARM_KEY;
            if let Some(b) = kv::get(kv, ALARM_KEY)
                && let Err(e) = engine.alarm_load(&b)
            {
                warn!("registry: {ALARM_KEY}: {e}");
            }
            self.alarm_gen = (engine.alarm_panel().generation, None);
        }
        let (udefs, srcs) = kv::with(kv, |s| (s.keys(UDEF), s.keys(USRC)));
        // `<format>\n<text>`.
        for key in srcs {
            let Some(v) = kv::get(kv, &key) else {
                self.keep_unreadable(key, "could not be read");
                continue;
            };
            if let Ok(v) = String::from_utf8(v)
                && let Some((f, t)) = v.split_once('\n')
            {
                engine.user_sources.insert(key[USRC.len()..].to_string(), (f.to_string(), t.to_string()));
            }
        }
        for key in udefs {
            let Some(cbor) = kv::get(kv, &key) else {
                self.keep_unreadable(key, "could not be read");
                continue;
            };
            match load_cbor(&cbor, LayerSource::User) {
                Ok(d) => {
                    if let Err(e) = engine.upload_user_definition(d, now) {
                        warn!("registry: {key}: {}", e.message);
                    }
                }
                Err(e) => warn!("registry: {key}: {e:?}"),
            }
        }
        self.load_network(kv, engine, now);
        self.last_sweep = now;
        info!("registry: restored {} devices, {} groups", self.restored, engine.zg.groups.len());
    }

    /// Restores the devices, then groups and bindings, from the store (at
    /// start, and once they are adopted: a stored device replaces the one
    /// the engine made meanwhile); how many devices. All of them are read
    /// under one lock with the gate, so [`loaded`](Self::loaded) holds for
    /// each; one record at a time, restored as it is read (no copy of every
    /// record at once).
    pub fn load_network<T: ZigbeeTransport>(&mut self, kv: &dyn KvStore, engine: &mut Engine<T>, now: Millis) -> usize {
        let (mut n, mut beyond, mut json) = (0, 0, 0);
        let gate = kv::with(kv, |s| {
            for key in s.keys(DEV) {
                let bytes = s.get(&key);
                if let Some((seq, ..)) = bytes.as_deref().and_then(record::departed) {
                    self.departed.insert(key, seq);
                    continue;
                }
                if engine.full() && engine.device(&key[DEV.len()..]).is_none() {
                    self.unloaded.insert(key);
                    beyond += 1;
                    continue;
                }
                let Some(bytes) = bytes else {
                    self.keep_unreadable(key, "could not be read");
                    continue;
                };
                let mut snapshot = match decode(&bytes) {
                    Ok(snapshot) => snapshot,
                    Err(e) => {
                        self.keep_unreadable(key, &e);
                        continue;
                    }
                };
                json += usize::from(bytes.first() == Some(&b'{'));
                // Hubs up to 0.7.4 kept a Green Power device's key in its
                // record: written again without it.
                if snapshot.gp.as_ref().and_then(|g| g.sink.as_ref()).is_some_and(|s| s.key.is_some()) {
                    self.dirty.insert(snapshot.id.clone());
                    self.dirty_since.get_or_insert(now);
                }
                let pairing = snapshot.gp.as_mut().and_then(|g| g.pairing.take());
                #[cfg(feature = "green-power")]
                let gpd = match snapshot.kind {
                    DeviceKind::Gp { gpd_id } => Some(gpd_id),
                    _ => None,
                };
                match engine.restore_device(snapshot, Some(&ZdefSchemaDecoder), now) {
                    Ok(()) => {
                        n += 1;
                        let stored = pairing.is_some();
                        if pairing.is_some_and(|p| !engine.transport.gp_restore(&p.0)) {
                            warn!("registry: {key}: its Green Power pairing cannot be used");
                        }
                        // Paired in the other kind of sink: this radio has
                        // its own, or the hub has.
                        #[cfg(feature = "green-power")]
                        if let Some(g) = gpd {
                            let again = engine.transport.gp_pairing(&g).map_or(stored, |p| p.is_none());
                            engine.set_warning(&key[DEV.len()..], hub_devices::gp::GP_COMMISSION_AGAIN, again);
                            // The pairing decides, not what was known when
                            // the rest was written.
                            if let Some(r) = engine.transport.gp_record(&g) {
                                engine.gp_loaded(r, now);
                            }
                        }
                        #[cfg(not(feature = "green-power"))]
                        let _ = stored;
                    }
                    Err(e) => {
                        warn!("registry: {key}: {e}; kept");
                        self.unloaded.insert(key);
                    }
                }
                // Beyond the engine's knowledge cache (no PSRAM): what the
                // record holds leaves RAM again at once (not every device's
                // at the start).
                #[cfg(feature = "cold-data")]
                if engine.cold_over() {
                    let s = &*s;
                    engine.trim_cold_with(&|id, b| s.holds(&format!("{DEV}{id}"), b));
                }
            }
            let mut zg = s.keys(GROUP_KEY);
            zg.extend(s.keys(BIND_KEY));
            let marked = zg.iter().any(|k| k == GP_MARK_KEY);
            let gp = if GP { s.keys(GP_BIND_KEY) } else { Vec::new() };
            if !GP {
                zg.retain(|k| !is_gp(k));
            } else if marked {
                // With the settings ([`GP_CONFIG_KEY`]).
                zg.extend(gp.iter().cloned());
            } else if !gp.is_empty() {
                // The sweep deletes them ([`hub_devices::gp::stored`]).
                warn!("registry: an older hub ran on these records: its {} Green Power bindings are not restored, create them again", gp.len());
            }
            for key in zg {
                if is_gp(&key) && key != GP_CONFIG_KEY {
                    engine.gp_reserve(&key, &s.get(GP_MARK_KEY).unwrap_or_default());
                    if key == GP_MARK_KEY {
                        continue;
                    }
                }
                let Some(v) = s.get(&key) else {
                    self.keep_unreadable(key, "could not be read");
                    continue;
                };
                let r = if is_gp(&key) { engine.gp_import(&key, &v) } else { engine.zg_import(&key, &v) };
                if let Err(e) = r {
                    self.keep_unreadable(key, &e);
                }
            }
            s.gate()
        });
        // IAS zones of records without zone IDs get theirs now that every
        // stored ID is known.
        engine.assign_zones();
        if json > 0 {
            info!("registry: {json} device records in the JSON of a release before 0.5.0: stored compact by the first sweep");
        }
        if beyond > 0 {
            warn!(
                "registry: {beyond} stored devices not loaded: the hub holds its limit of {} devices (no PSRAM); they stay stored",
                engine.cfg.max_devices.unwrap_or(0)
            );
        }
        self.restored += n;
        self.loaded = gate != Gate::Closed;
        n
    }

    /// A load made, changed or removed (`gone`) device `id`, or group
    /// `grp:…`.
    pub fn touched(&mut self, id: &str, gone: bool, now: Millis) {
        self.dirty_since.get_or_insert(now);
        if id.starts_with("grp:") {
            self.zg_dirty = true;
        } else if gone {
            self.dirty.remove(id);
            self.unsaved.remove(id);
            self.repaired.remove(id);
            self.removed.insert(id.to_string());
        } else {
            self.removed.remove(id);
            self.dirty.insert(id.to_string());
        }
    }

    /// Notes engine events (before they go to the API).
    pub fn note(&mut self, events: &[HubEvent], now: Millis) {
        for ev in events {
            let id = match ev {
                HubEvent::DeviceAdded(id) | HubEvent::DeviceUpdated(id) => id.clone(),
                HubEvent::ResolutionChanged { device, .. } | HubEvent::InterviewProgress { device, .. } => {
                    device.clone()
                }
                HubEvent::EntityAdded(uid) | HubEvent::EntityUpdated(uid) => device_of_uid(uid).to_string(),
                // An entity of a kept device (re-resolution, `entities/delete`);
                // a removed device's entities go with it.
                HubEvent::EntityRemoved(uid) if !self.removed.contains(device_of_uid(uid)) => {
                    device_of_uid(uid).to_string()
                }
                HubEvent::GroupUpdated(_) | HubEvent::BindingsUpdated(_) => {
                    self.zg_dirty = true;
                    self.dirty_since.get_or_insert(now);
                    continue;
                }
                HubEvent::Groups { kind, .. } if kind == "group_removed" => {
                    self.zg_dirty = true;
                    self.dirty_since.get_or_insert(now);
                    continue;
                }
                HubEvent::GpBinding(_) => {
                    self.zg_dirty = true;
                    self.dirty_since.get_or_insert(now);
                    continue;
                }
                HubEvent::Gp { kind, body } if kind == "gp/commissioned" => {
                    let Some(id) = body["device"]["id"].as_str() else { continue };
                    self.repaired.insert(id.to_string());
                    id.to_string()
                }
                HubEvent::Gp { kind, .. } if kind == "gp/binding" || kind == "gp/config" => {
                    self.zg_dirty = true;
                    self.dirty_since.get_or_insert(now);
                    continue;
                }
                // Group devices are not stored as devices.
                HubEvent::DeviceRemoved(id, _) if id.starts_with("grp:") => continue,
                HubEvent::DeviceRemoved(id, _) => {
                    self.touched(id, true, now);
                    if id.starts_with("gp:") {
                        // With its bindings.
                        self.zg_dirty = true;
                        self.hurried = true;
                    }
                    continue;
                }
                _ => continue,
            };
            self.removed.remove(&id);
            self.dirty.insert(id);
            self.dirty_since.get_or_insert(now);
        }
    }

    /// The alarm panel (`cfg/alarm`) when it changed; a failed write is
    /// tried again after [`FLUSH_MS`].
    #[cfg(not(feature = "no-ias-ace"))]
    fn flush_alarm<T: ZigbeeTransport>(&mut self, kv: &dyn KvStore, engine: &Engine<T>, now: Millis) {
        use hub_devices::hub::ace::ALARM_KEY;
        let p = engine.alarm_panel();
        if p.generation == self.alarm_gen.0 || self.alarm_gen.1.is_some_and(|t| now < t + FLUSH_MS) {
            return;
        }
        match kv::with(kv, |s| s.put(ALARM_KEY, &p.to_bytes())) {
            Ok(()) => {
                self.alarm_gen = (p.generation, None);
                self.failed.remove(ALARM_KEY);
                self.writes += 1;
            }
            Err(e) => {
                self.alarm_gen.1 = Some(now);
                self.failed.insert(ALARM_KEY.to_string());
                self.errors += 1;
                warn!("registry: {ALARM_KEY}: {e}");
            }
        }
    }

    /// What changed is written with the next flush, at the end of the
    /// input being handled.
    pub fn hurry(&mut self) {
        self.hurried = true;
    }

    /// User definitions changed (upload, delete): written with the next
    /// flush, [`FLUSH_MS`] from now, instead of at the sweep (a reboot
    /// right after an upload lost it on the BR board).
    pub fn definitions_changed(&mut self, now: Millis) {
        self.last_sweep = self.last_sweep.min(now.saturating_sub(SWEEP_MS - FLUSH_MS));
    }

    /// Device `id`'s record is to be written with the next flush (the
    /// engine keeps its knowledge until then).
    #[cfg(feature = "cold-data")]
    pub fn mark(&mut self, id: String, now: Millis) {
        self.removed.remove(&id);
        self.dirty.insert(id);
        self.dirty_since.get_or_insert(now);
    }

    /// Writes device `id`'s record, unless the store holds it. Whether the
    /// store has it now (the engine's knowledge of it may leave RAM).
    pub fn store_device<T: ZigbeeTransport>(&mut self, kv: &dyn KvStore, engine: &mut Engine<T>, id: &str) -> bool {
        // Not before what is stored of its life before is gone ([`Self::back`]).
        !self.is_departed(id) && self.store(kv, engine, id)
    }

    fn store<T: ZigbeeTransport>(&mut self, kv: &dyn KvStore, engine: &mut Engine<T>, id: &str) -> bool {
        let Some(mut snapshot) = engine.snapshot_device(id) else { return false };
        let key = format!("{DEV}{id}");
        let stored = kv::with(kv, |s| {
            if let (DeviceKind::Gp { gpd_id }, Some(gp)) = (&snapshot.kind, &mut snapshot.gp) {
                gp.pairing = match engine.transport.gp_pairing(gpd_id) {
                    Some(p) => p.map(GpPairing),
                    // This radio has the sink: the pairing of the hub's own
                    // stays for one that has none, until the radio pairs the
                    // device itself.
                    None if self.repaired.contains(id) => None,
                    None => match stored_record(&*s, &key) {
                        Ok(r) => r.and_then(|r| r.gp?.pairing),
                        // It may hold one: written once it can be read.
                        Err(e) => return self.refused(&key, &e),
                    },
                };
            }
            self.put(s, &key, &encode(&snapshot))
        });
        if stored {
            self.repaired.remove(id);
        }
        #[cfg(feature = "cold-data")]
        if stored {
            engine.record_stored(id);
        }
        stored
    }

    /// The pairing of `gpd` in the hub's own sink, written into the record of
    /// its device; `new`: it was paired just now, and has this record if there
    /// is none. Whether the store took it. A record that cannot be read is
    /// not written over: the engine's is, by the sweep.
    #[cfg(feature = "host-gp")]
    #[inline(never)]
    pub fn store_pairing(&mut self, kv: &dyn KvStore, gpd: &hub_coord::gp::GpdId, pairing: &[u8], new: Option<&dyn Fn() -> DeviceSnapshot>) -> bool {
        let id = gpd.device_id();
        let key = format!("{DEV}{id}");
        if new.is_some() {
            self.release(&id);
        }
        let stored = kv::with(kv, |s| {
            let known = match (stored_record(&*s, &key), new) {
                (Ok(Some(r)), _) => r,
                (Ok(None), Some(new)) => new(),
                // Not the device's any more: it is paired again.
                (Err(_), Some(new)) if s.read(&key).is_ok() => new(),
                (Err(e), _) => return self.refused(&key, &e),
                (Ok(None), None) => return self.refused(&key, "it is missing"),
            };
            let mut snapshot = known;
            snapshot.gp.get_or_insert_with(hub_devices::persist::GpSnap::default).pairing = Some(GpPairing(pairing.to_vec()));
            self.put(s, &key, &encode(&snapshot))
        });
        if new.is_some() && !stored {
            // It did not happen: nothing is to be written again.
            self.failed.remove(&key);
            if self.unsaved.remove(&id) {
                self.unsaved_news.retain(|(x, _)| *x != id);
            }
        }
        stored
    }

    /// `key` is not written now: tried again by the sweep.
    fn refused(&mut self, key: &str, why: &str) -> bool {
        warn!("registry: {key}: {why}: not written");
        self.errors += 1;
        self.failed.insert(key.to_string());
        false
    }

    /// Deletes the stored bindings of the GPD `id`: the IDs of those that
    /// are gone, and whether all are. Those that could not be read at the
    /// start are nobody's here: they do not hold up a removal for good.
    pub fn forget_bindings(&mut self, kv: &dyn KvStore, id: &str) -> (Vec<u32>, Result<(), String>) {
        let mut gone = Vec::new();
        let r = kv::with(kv, |s| {
            if !self.loaded || s.gate() != Gate::Open {
                return Err("the records are not this hub's now".to_string());
            }
            for key in s.keys(GP_BIND_KEY).into_iter().filter(|k| k != GP_CONFIG_KEY && !self.unloaded.contains(k)) {
                let v = s.read(&key).map_err(|e| format!("{key}: {e}"))?.unwrap_or_default();
                let v: serde_json::Value = serde_json::from_slice(&v).unwrap_or_default();
                if v["gpd"] == id {
                    s.delete(&key).map_err(|e| format!("{key}: {e}"))?;
                    self.failed.remove(&key);
                    gone.extend(u32::from_str_radix(&key[GP_BIND_KEY.len()..], 16));
                }
            }
            Ok(())
        });
        (gone, r)
    }

    /// Device `id` leaves network `epid` by itself: its record becomes, in
    /// one write, what the user typed about it. Whether the store took it
    /// (else nothing changed). Of more than `max` such records the oldest
    /// goes.
    pub fn depart<T: ZigbeeTransport>(&mut self, kv: &dyn KvStore, engine: &Engine<T>, id: &str, epid: [u8; 8], max: usize) -> bool {
        let key = format!("{DEV}{id}");
        let Some(mut s) = engine.snapshot_device(id) else { return false };
        s.keep_what_the_user_typed();
        let seq = self.departed.values().max().map_or(0, |n| n.wrapping_add(1));
        let bytes = record::encode_departed(seq, epid, &s);
        if !kv::with(kv, |s| self.put(s, &key, &bytes)) {
            return false;
        }
        self.departed.insert(key, seq);
        while self.departed.len() > max
            && let Some(oldest) = self.departed.iter().min_by_key(|(_, n)| **n).map(|(k, _)| k.clone())
        {
            info!("registry: {oldest}: more than {max} devices left, forgotten");
            self.forget_departed(kv, &oldest[DEV.len()..]);
        }
        true
    }

    /// The devices that left but are in the engine: they came back while
    /// the records were hidden.
    pub fn departed_here<T: ZigbeeTransport>(&self, engine: &Engine<T>) -> Vec<u64> {
        self.departed.iter().filter_map(|(k, _)| engine.device(&k[DEV.len()..])?.ieee()).collect()
    }

    /// Whether device `id` left by itself and is not back.
    pub fn is_departed(&self, id: &str) -> bool {
        self.departed.contains_key(&format!("{DEV}{id}"))
    }

    /// Device `id` was made while the store has a record of its life
    /// before: it had left by itself (or the record could not be read).
    /// What else is stored of that life goes first, then its record is
    /// written: one of a device on the hub from here on. Whether that is
    /// done.
    pub fn back<T: ZigbeeTransport>(&mut self, kv: &dyn KvStore, engine: &mut Engine<T>, id: &str) -> bool {
        let key = format!("{DEV}{id}");
        if !self.departed.contains_key(&key) && !self.released.contains(&key) {
            return true;
        }
        let gone = kv::with(kv, |s| {
            for prefix in [crate::laststate::KEY, "ota/d/"] {
                let k = format!("{prefix}{id}");
                if !s.keys(&k).is_empty() {
                    s.delete(&k)?;
                }
            }
            Ok::<_, std::io::Error>(())
        });
        if let Err(e) = &gone {
            warn!("registry: what is stored of {id} from before: {e}");
        }
        gone.is_ok() && self.store(kv, engine, id)
    }

    /// What is kept of device `id`, if it left by itself, goes; if the store
    /// does not delete it now, with the sweep.
    pub fn forget_departed(&mut self, kv: &dyn KvStore, id: &str) {
        let key = format!("{DEV}{id}");
        if self.departed.remove(&key).is_some()
            && let Err(e) = kv::with(kv, |s| s.delete(&key))
        {
            warn!("registry: delete {key}: {e}");
        }
    }

    /// The network was replaced: the same for every device that left the one
    /// before.
    pub fn forget_all_departed(&mut self, kv: &dyn KvStore) {
        let keys: Vec<String> = self.departed.iter().map(|(k, _)| k.clone()).collect();
        for k in keys {
            self.forget_departed(kv, &k[DEV.len()..]);
        }
    }

    /// Something must be stored before anybody is told of it.
    pub fn hurried(&self) -> bool {
        self.hurried
    }

    /// Writes what changed: coalesced event-driven writes, and a sweep of
    /// every device and user definition every [`SWEEP_MS`]. Whether a
    /// device record was written or found stored (the engine's knowledge
    /// of such a device may leave RAM).
    pub fn flush<T: ZigbeeTransport>(&mut self, kv: &dyn KvStore, engine: &mut Engine<T>, now: Millis, force: bool) -> bool {
        let sweep = force || now.saturating_sub(self.last_sweep) >= SWEEP_MS;
        let due = std::mem::take(&mut self.hurried) || force || self.dirty_since.is_some_and(|t| now.saturating_sub(t) >= FLUSH_MS);
        let defaults = engine.reporting_defaults();
        if defaults.generation != self.report_gen && (force || self.report_retry.is_none_or(|(at, _)| now >= at)) {
            let r = kv::with(kv, |s| {
                if defaults.is_empty() { s.delete(DEFAULTS_KEY) } else { s.put(DEFAULTS_KEY, &defaults.to_bytes()) }
            });
            match r {
                // Their generation is the store's only once it took them.
                Ok(()) => {
                    self.report_gen = defaults.generation;
                    self.report_retry = None;
                    self.failed.remove(DEFAULTS_KEY);
                    self.writes += 1;
                }
                Err(e) => {
                    self.errors += 1;
                    let wait = self.report_retry.map_or(FLUSH_MS, |(_, w)| (w * 2).min(RETRY_MAX_MS));
                    self.report_retry = Some((now + wait, wait));
                    self.failed.insert(DEFAULTS_KEY.to_string());
                    warn!("registry: {DEFAULTS_KEY}: {e}; tried again in {} s", wait / 1000);
                }
            }
        }
        #[cfg(not(feature = "no-ias-ace"))]
        self.flush_alarm(kv, engine, now);
        if !sweep && !due {
            return false;
        }
        if sweep {
            self.failed.retain(|k| k == DEFAULTS_KEY);
        }
        let ids: Vec<String> = if sweep {
            engine.devices().map(|d| d.id.clone()).collect()
        } else {
            std::mem::take(&mut self.dirty).into_iter().collect()
        };
        // One device at a time (no copy of every record at once): its
        // record is made, compared with the stored one by length and hash,
        // and written if it changed. A device whose knowledge is out of RAM
        // and whose record holds the rest unchanged is not read back.
        let mut stored = false;
        for id in &ids {
            #[cfg(feature = "cold-data")]
            if engine.record_current(id) {
                continue;
            }
            stored |= self.store_device(kv, engine, id);
        }
        let mut puts: Records = Vec::new();
        // Not of a device made again since (an import right after the one
        // that removed it): its record may just have been written.
        let mut dels: Vec<String> = std::mem::take(&mut self.removed)
            .into_iter()
            .filter(|id| engine.device(id).is_none())
            .map(|id| format!("{DEV}{id}"))
            .collect();
        // The records of removed switches wait for their bindings, till the
        // next sweep: none is left without its device.
        #[cfg_attr(not(feature = "green-power"), allow(unused_mut))]
        let mut bound = false;
        if sweep || std::mem::take(&mut self.zg_dirty) {
            kv::with(kv, |s| {
                // One at a time, as the devices.
                let mut kept = Vec::new();
                for (k, v) in engine.zg_export() {
                    self.put(s, &k, &v);
                    kept.push(k);
                }
                let stored = [GROUP_KEY, BIND_KEY].into_iter().flat_map(|p| s.keys(p));
                dels.extend(stored.filter(|k| !is_gp(k) && !kept.contains(k)));
                #[cfg(feature = "green-power")]
                {
                    bound = !self.write_gp(s, engine.gp_export());
                }
            });
        }
        if sweep {
            self.dirty.clear();
            self.last_sweep = now;
            let defs: VecMap<String, Vec<u8>> = engine
                .user_definitions()
                .defs
                .iter()
                .filter_map(|d| Some((format!("{UDEF}{}", d.id), d.zdef.as_ref()?.encode().ok()?)))
                .collect();
            let live: VecSet<String> = engine.devices().map(|d| format!("{DEV}{}", d.id)).collect();
            // Sources of the user definitions still stored, `<format>\n<text>`
            // (ascending ids, as the map iterates).
            let srcs: Records = engine
                .user_sources
                .iter()
                .filter(|(id, _)| defs.contains_key(&format!("{UDEF}{id}")))
                .map(|(id, (f, t))| (format!("{USRC}{id}"), format!("{f}\n{t}").into_bytes()))
                .collect();
            kv::with(kv, |s| {
                dels.extend(
                    s.keys(USRC)
                        .into_iter()
                        .filter(|k| srcs.binary_search_by(|(x, _)| x.as_str().cmp(k)).is_err()),
                );
                dels.extend(s.keys(UDEF).into_iter().filter(|k| !defs.contains_key(k)));
                dels.extend(s.keys(DEV).into_iter().filter(|k| !live.contains(k)));
            });
            puts.extend(defs);
            puts.extend(srcs);
        }
        self.dirty_since = None;
        kv::with(kv, |s| {
            for (k, v) in &puts {
                self.put(s, k, v);
            }
            // What was not loaded stays (devices beyond the limit, records
            // that could not be read, devices that left by themselves).
            let network = self.loaded && s.gate() == Gate::Open;
            let skip = |k: &String| (!network && kv::scope(k) == Scope::Network) || self.unloaded.contains(k) || self.departed.contains_key(k);
            for k in dels.iter().filter(|k| !skip(k)) {
                if bound && k[..].strip_prefix(DEV).is_some_and(|id| id.starts_with("gp:")) {
                    self.failed.insert(k.clone());
                } else if let Err(e) = s.delete(k) {
                    self.errors += 1;
                    self.failed.insert(k.clone());
                    warn!("registry: delete {k}: {e}");
                } else {
                    self.failed.remove(k);
                }
            }
        });
        stored
    }

    /// The Green Power bindings and their mark, now: before the answer to
    /// the request that changed them. Whether the store has them so.
    #[cfg(feature = "green-power")]
    pub fn store_gp<T: ZigbeeTransport>(&mut self, kv: &dyn KvStore, engine: &Engine<T>) -> bool {
        kv::with(kv, |s| self.write_gp(s, engine.gp_export()))
    }

    /// `records`: the mark first, as [`Engine::gp_export`] has them. The
    /// others stored are deleted.
    #[cfg(feature = "green-power")]
    #[inline(never)]
    fn write_gp(&mut self, s: &mut dyn kv::Kv, records: impl Iterator<Item = (String, Vec<u8>)>) -> bool {
        // What an older hub left without a mark has to be gone, before a
        // new mark says that it is right.
        if s.get(GP_MARK_KEY).is_none() && !self.drop_gp(s, &[]) {
            return false;
        }
        let mut kept = Vec::new();
        for (k, v) in records {
            if !self.put(s, &k, &v) {
                return false;
            }
            kept.push(k);
        }
        self.drop_gp(s, &kept)
    }

    /// Deletes the stored bindings but `kept` and those that could not be
    /// read. Whether they are gone.
    fn drop_gp(&mut self, s: &mut dyn kv::Kv, kept: &[String]) -> bool {
        let gone = |r: &Self, k: &String| !kept.contains(k) && !r.unloaded.contains(k);
        let stale: Vec<String> = s.keys(GP_BIND_KEY).into_iter().filter(|k| gone(self, k)).collect();
        if stale.is_empty() {
            return true;
        }
        if !self.loaded || s.gate() != Gate::Open {
            return false;
        }
        for k in &stale {
            match s.delete(k) {
                Ok(()) => drop(self.failed.remove(k)),
                Err(e) => {
                    self.errors += 1;
                    self.failed.insert(k.clone());
                    warn!("registry: delete {k}: {e}");
                }
            }
        }
        !s.keys(GP_BIND_KEY).iter().any(|k| gone(self, k))
    }

    /// An image without Green Power: a restored backup's bindings, kept for
    /// one that has it. Whether the store has them.
    #[cfg(not(feature = "green-power"))]
    #[inline(never)]
    pub fn keep_gp(&mut self, kv: &dyn KvStore, list: Vec<GpBindingRecord>) -> bool {
        self.replaced(GP_BIND_KEY);
        kv::with(kv, |s| {
            let last = list.iter().map(|b| b.id).max().unwrap_or(0);
            let mark = format!("{{\"last_id\":{last}}}");
            self.drop_gp(s, &[GP_CONFIG_KEY.to_string()])
                && self.put(s, GP_MARK_KEY, mark.as_bytes())
                && list.iter().all(|b| self.put(s, &format!("{GP_BIND_KEY}{:08x}", b.id), b.text.as_bytes()))
        })
    }

    /// Records whose last write or delete failed: tried again (the
    /// reporting defaults with a growing wait, the others by the sweep).
    pub fn pending(&self) -> usize {
        self.failed.len()
    }
}

impl Registry {
    /// A stored record that could not be read or decoded (logged why):
    /// kept as it is.
    fn keep_unreadable(&mut self, key: String, why: &str) {
        warn!("registry: {key}: {why}; kept as it is");
        self.bad.insert(key.clone(), why.to_string());
        self.unloaded.insert(key);
    }

    /// A restored backup replaces the records under `prefix`: those that
    /// could not be read go too.
    pub fn replaced(&mut self, prefix: &str) {
        self.unloaded.retain(|k| !k.starts_with(prefix));
        self.bad.retain(|k, _| !k.starts_with(prefix));
    }

    /// Every network record was deleted (`network/registry/clear`): nothing
    /// is left to keep, write or delete.
    pub fn cleared(&mut self) {
        let hub = |k: &String| kv::scope(k) != Scope::Network;
        self.unloaded.retain(hub);
        self.failed.retain(hub);
        self.bad.retain(|k, _| hub(k));
        self.released.clear();
        self.departed.clear();
        self.unsaved.clear();
        self.unsaved_news.clear();
        self.repaired.clear();
        self.loaded = true;
    }

    /// Green Power devices whose stored record was not loaded.
    pub fn unloaded_gp(&self) -> impl Iterator<Item = &str> {
        self.unloaded.iter().filter_map(|k| k.strip_prefix(DEV)).filter(|id| id.starts_with("gp:"))
    }

    /// Stored records kept because they could not be read or decoded, and
    /// why (`hub/system` `app.registry_unreadable`).
    pub fn unreadable(&self) -> impl Iterator<Item = (&str, &str)> {
        self.bad.iter().map(|(k, why)| (k.as_str(), why.as_str()))
    }

    /// How many [`Registry::unreadable`].
    pub fn unreadable_count(&self) -> usize {
        self.bad.len()
    }

    /// Why the stored record of device `id` is not loaded (it could not be
    /// read or decoded, the engine holds its limit), if so.
    pub fn unloaded_device(&self, id: &str) -> Option<&str> {
        let key = format!("{DEV}{id}");
        self.unloaded.contains(&key).then(|| self.bad.get(&key).map_or("not loaded", String::as_str))
    }

    /// Deletes the stored record of device `id` that is not loaded, and its
    /// last values (`devices/remove` with `force`, or of a device that left
    /// by itself). Only while the records are this hub's.
    pub fn forget(&mut self, kv: &dyn KvStore, id: &str) -> Result<(), String> {
        let key = format!("{DEV}{id}");
        kv::with(kv, |s| {
            if !self.loaded || s.gate() != Gate::Open {
                return Err("the device records are not this hub's now".to_string());
            }
            s.delete(&key).map_err(|e| format!("{key}: {e}"))?;
            if let Err(e) = s.delete(&format!("{}{id}", crate::laststate::KEY)) {
                warn!("registry: last values of {id}: {e}");
            }
            Ok(())
        })?;
        self.unloaded.remove(&key);
        self.bad.remove(&key);
        self.released.remove(&key);
        self.failed.remove(&key);
        self.departed.remove(&key);
        Ok(())
    }

    /// Device `id` was paired again (a new join, or a rejoin or
    /// announcement while joining is open): its new record replaces the
    /// stored one not loaded. Whether there was one.
    pub fn release(&mut self, id: &str) -> bool {
        let key = format!("{DEV}{id}");
        self.unloaded.contains(&key) && self.released.insert(key)
    }

    /// Writes `v` under `k` unless the store holds it already (one that
    /// could not be read is written again). Network records are written
    /// (and swept) once they are in the engine, and only while they are
    /// this hub's. Whether the store holds `v` under `k` now.
    fn put(&mut self, s: &mut dyn kv::Kv, k: &str, v: &[u8]) -> bool {
        let network = self.loaded && s.gate() == Gate::Open;
        let unreadable = self.unloaded.contains(k);
        let kept = unreadable && k.starts_with(DEV) && !self.released.contains(k);
        if (!network && kv::scope(k) == Scope::Network) || kept {
            return false;
        }
        if !unreadable && s.holds(k, v) {
            self.failed.remove(k);
            return true;
        }
        // The store would take the same value for the one it holds. One that
        // can be read by now is not deleted before the new one is there.
        if unreadable && s.get(k).is_none() {
            let _ = s.delete(k);
        }
        let device = k.strip_prefix(DEV);
        match s.put(k, v) {
            Ok(()) => {
                self.writes += 1;
                self.failed.remove(k);
                self.unloaded.remove(k);
                self.bad.remove(k);
                self.released.remove(k);
                self.departed.remove(k);
                if let Some(id) = device
                    && self.unsaved.remove(id)
                {
                    self.unsaved_news.push((id.to_string(), false));
                }
                true
            }
            Err(e) => {
                self.errors += 1;
                self.failed.insert(k.to_string());
                match device {
                    Some(id) if e.kind() == std::io::ErrorKind::StorageFull || id.starts_with("gp:") => {
                        if self.unsaved.insert(id.to_string()) {
                            warn!("registry: {k}: {e}; the device is not saved");
                            self.unsaved_news.push((id.to_string(), true));
                        }
                    }
                    _ => warn!("registry: {k}: {e}"),
                }
                false
            }
        }
    }

    /// Devices whose record the store refused (`true`) or took after all
    /// since the last call.
    pub fn take_unsaved(&mut self) -> Vec<(String, bool)> {
        std::mem::take(&mut self.unsaved_news)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Mutex;

    use hub_devices::hub::HubConfig;
    use hub_devices::resolve::MemoryCatalog;
    use hub_devices::transport::MockTransport;
    use hub_store::Store;
    use hub_devices::json;

    use super::*;

    fn engine() -> Engine<MockTransport> {
        Engine::new(MockTransport::default(), HubConfig::default(), Box::new(MemoryCatalog::default()))
    }

    fn stored(kv: &Mutex<Store>) -> Option<Vec<u8>> {
        kv::get(kv, DEFAULTS_KEY)
    }

    /// A Green Power device's record of an older hub holds its key: it is
    /// written again without it, with the first flush.
    #[test]
    #[cfg(feature = "green-power")]
    fn a_stored_green_power_key_is_removed() {
        use hub_coord::gp::{GpEvent, GpSinkRecord, GpdId};
        let gpd_id = GpdId::SrcId(0x00F4_0002);
        let record = GpSinkRecord {
            gpd_id,
            device_id: 2,
            communication_mode: 2,
            group: 0x0B84,
            assigned_alias: 0xFFFF,
            flags: 0,
            security_level: 3,
            key_type: 4,
            key: Some([0xA7; 16]),
            frame_counter: 1,
            groupcast_radius: 0,
        };
        let kv = Mutex::new(Store::volatile());
        let (mut e, mut reg) = (engine(), Registry::default());
        reg.load(&kv, &mut e, 0);
        e.on_gp_event(GpEvent::Commissioned { gpd_id, device_id: 2, flags: 2, record }, 1);
        reg.flush(&kv, &mut e, 1, true);
        let key = format!("{DEV}{}", gpd_id.device_id());
        let now = kv::get(&kv, &key).unwrap();
        // The sink part as an older hub wrote it: marked 2, the key after
        // the key type.
        let part = [2, 2, 0x84, 0x0B, 0xFF, 0xFF, 0, 3, 4];
        let at = now.windows(part.len()).position(|w| w == part).unwrap();
        let mut old = now.clone();
        old.splice(at + part.len()..at + part.len(), [0xA7; 16]);
        let mark = (0..at).rev().find(|i| old[*i] == 1).unwrap();
        old[mark] = 2;
        kv::with(&kv, |s| s.put(&key, &old)).unwrap();
        assert!(decode(&old).unwrap().gp.unwrap().sink.unwrap().key.is_some());

        let (mut e, mut reg) = (engine(), Registry::default());
        reg.load(&kv, &mut e, 0);
        reg.flush(&kv, &mut e, FLUSH_MS, false);
        assert_eq!(kv::get(&kv, &key).unwrap(), now);
    }

    #[test]
    fn reporting_defaults_round_trip_through_the_store() {
        let kv = Mutex::new(Store::volatile());
        let (mut e, mut reg) = (engine(), Registry::default());
        reg.load(&kv, &mut e, 0);
        reg.flush(&kv, &mut e, 1, true);
        // Nothing edited: nothing written (stores of earlier builds stay as they were).
        assert_eq!(stored(&kv), None);
        e.set_reporting_defaults(&json!({"temperature": [60, 3600, 20]}), 2).unwrap();
        // Written with the next flush, not only at the sweep.
        reg.flush(&kv, &mut e, 3, false);
        assert_eq!(stored(&kv).as_deref(), Some(&br#"{"temperature":[60,3600,20]}"#[..]));
        // A restart reads them before the devices.
        let (mut e2, mut reg2) = (engine(), Registry::default());
        reg2.load(&kv, &mut e2, 10);
        assert_eq!(e2.reporting_defaults().record(), e.reporting_defaults().record());
        reg2.flush(&kv, &mut e2, 11, true);
        assert_eq!(reg2.writes, 0);
        // Back to the built-in table: the key goes.
        e2.set_reporting_defaults(&json!({"temperature": "default"}), 12).unwrap();
        reg2.flush(&kv, &mut e2, 13, false);
        assert_eq!(stored(&kv), None);
    }

    /// A write of the reporting defaults that fails is tried again, with
    /// no other edit, after [`FLUSH_MS`] and then twice as long each time;
    /// they count as stored only once the store took them, so they survive
    /// a restart. The same for the delete back to the built-in table. (The
    /// generation moved on before the write: one that failed was never
    /// tried again and the edit was lost at the next restart.)
    #[test]
    fn reporting_defaults_whose_write_failed_are_written_later() {
        let flash = Shared::new();
        let open = || Mutex::new(Store::open(Box::new(flash.clone())).unwrap());
        let kv = open();
        let (mut e, mut reg) = (engine(), Registry::default());
        reg.load(&kv, &mut e, 0);
        e.set_reporting_defaults(&json!({"temperature": [60, 3600, 20]}), 1).unwrap();
        flash.fail_writes(true);
        reg.flush(&kv, &mut e, 10, false);
        assert_eq!((reg.errors, reg.pending()), (1, 1));
        flash.fail_writes(false);
        reg.flush(&kv, &mut e, 10 + FLUSH_MS - 1, false);
        assert_eq!((stored(&kv), reg.pending()), (None, 1), "not before the wait");
        reg.flush(&kv, &mut e, 10 + FLUSH_MS, false);
        assert_eq!((reg.errors, reg.pending()), (1, 0));
        let want = e.reporting_defaults().record();
        drop(kv);
        let kv = open();
        let (mut e, mut reg) = (engine(), Registry::default());
        reg.load(&kv, &mut e, 0);
        assert_eq!(e.reporting_defaults().record(), want, "after a restart");

        e.set_reporting_defaults(&json!({"temperature": "default"}), 1).unwrap();
        flash.fail_writes(true);
        reg.flush(&kv, &mut e, 100, false);
        reg.flush(&kv, &mut e, 100 + FLUSH_MS, false);
        assert_eq!((reg.errors, reg.pending()), (2, 1));
        flash.fail_writes(false);
        reg.flush(&kv, &mut e, 100 + 3 * FLUSH_MS - 1, false);
        assert!(stored(&kv).is_some(), "the second wait is twice as long");
        reg.flush(&kv, &mut e, 100 + 3 * FLUSH_MS, false);
        assert_eq!((stored(&kv), reg.pending()), (None, 0));
        drop(kv);
        let kv = open();
        let (mut e, mut reg) = (engine(), Registry::default());
        reg.load(&kv, &mut e, 0);
        assert!(e.reporting_defaults().is_empty(), "after a restart");
        // A forced flush (before a reboot) does not wait.
        e.set_reporting_defaults(&json!({"humidity": [30, 600, 100]}), 1).unwrap();
        flash.fail_writes(true);
        reg.flush(&kv, &mut e, 10, false);
        flash.fail_writes(false);
        reg.flush(&kv, &mut e, 11, true);
        assert_eq!((stored(&kv).is_some(), reg.pending()), (true, 0));
    }

    /// The store's region, shared with the test (which damages it).
    #[derive(Clone)]
    pub(crate) struct Shared(pub(crate) std::sync::Arc<Mutex<hub_store::MemFlash>>);

    impl Shared {
        pub(crate) fn new() -> Self {
            Shared(std::sync::Arc::new(Mutex::new(hub_store::MemFlash::new(32, 4096))))
        }

        /// Writes fail (`true`) or pass again.
        pub(crate) fn fail_writes(&self, fail: bool) {
            self.0.lock().unwrap().budget = fail.then_some(0);
        }
    }

    impl hub_store::Flash for Shared {
        fn sector_size(&self) -> u32 {
            self.0.lock().unwrap().sector_size()
        }
        fn sectors(&self) -> u32 {
            self.0.lock().unwrap().sectors()
        }
        fn read(&mut self, offset: u32, buf: &mut [u8]) -> std::io::Result<()> {
            self.0.lock().unwrap().read(offset, buf)
        }
        fn write(&mut self, offset: u32, data: &[u8]) -> std::io::Result<()> {
            self.0.lock().unwrap().write(offset, data)
        }
        fn erase(&mut self, sector: u32) -> std::io::Result<()> {
            self.0.lock().unwrap().erase(sector)
        }
    }

    /// Devices that left have a record of what is kept: not loaded and not
    /// counted, not swept, refused by a build that does not know it, the
    /// oldest gone first, also over a restart.
    #[test]
    fn devices_that_left_keep_a_small_record() {
        const NET: [u8; 8] = [7; 8];
        let flash = Shared::new();
        let open = || Mutex::new(Store::open(Box::new(flash.clone())).unwrap());
        let id = |i: u64| hub_devices::hub::zigbee_id(i);
        let nwk = |i: u64| 0x1000 + i as u16;
        let leave = |kv: &Mutex<Store>, e: &mut Engine<MockTransport>, reg: &mut Registry, i: u64| {
            assert!(reg.depart(kv, e, &id(i), NET, 3));
            e.leave_for_good(i, nwk(i), 5);
            reg.note(&e.drain_events(), 5);
            reg.flush(kv, e, 6, true);
        };
        let left = |reg: &Registry| (1..=5).filter(|i| reg.is_departed(&id(*i))).collect::<Vec<_>>();
        let kv = open();
        let (mut e, mut reg) = (engine(), Registry::default());
        reg.load(&kv, &mut e, 0);
        for i in 1..=5 {
            e.on_device_joined(i, nwk(i), 1);
        }
        for i in [4, 3, 2, 1] {
            leave(&kv, &mut e, &mut reg, i);
        }
        assert_eq!(left(&reg), [1, 2, 3], "4 left first");
        let has = |i: u64, net| kept(&kv, &id(i), net).is_some();
        assert!(has(1, NET) && !has(4, NET) && !has(5, NET));
        assert!(!has(1, [8; 8]), "another network");
        let old = kv::get(&kv, &format!("{DEV}{}", id(1))).unwrap();
        assert!(decode(&old).unwrap_err().contains("record flags"));

        drop(kv);
        let kv = open();
        let cfg = HubConfig { max_devices: Some(1), ..HubConfig::default() };
        let mut e = Engine::new(MockTransport::default(), cfg, Box::new(MemoryCatalog::default()));
        let mut reg = Registry::default();
        reg.load(&kv, &mut e, 0);
        reg.flush(&kv, &mut e, SWEEP_MS, true);
        assert_eq!((reg.restored, reg.unloaded.len(), left(&reg)), (1, 0, vec![1, 2, 3]));

        let (mut e, mut reg) = (engine(), Registry::default());
        reg.load(&kv, &mut e, 0);
        e.on_device_joined(3, nwk(3), 1);
        assert_eq!(reg.departed_here(&e), [3]);
        reg.flush(&kv, &mut e, 2, true);
        assert_eq!(left(&reg), [1, 2, 3], "first what else is stored of it goes");
        assert!(reg.back(&kv, &mut e, &id(3)));
        assert_eq!(left(&reg), [1, 2]);
        leave(&kv, &mut e, &mut reg, 5);
        leave(&kv, &mut e, &mut reg, 3);
        assert_eq!(left(&reg), [1, 3, 5], "2 left before 1");
        assert_eq!(kv::with(&kv, |s| s.keys(DEV)).len(), 3);
        flash.fail_writes(true);
        e.on_device_joined(4, nwk(4), 7);
        assert!(!reg.depart(&kv, &e, &id(4), NET, 3));
        assert_eq!(left(&reg), [1, 3, 5]);
        flash.fail_writes(false);

        // 1 cannot be read at the start, but once it is paired again: its
        // new record replaces the old, never without either.
        let key = format!("{DEV}{}", id(1));
        let at = kv.lock().unwrap().state().kv[&key].data.places().expect("in RAM")[0].0;
        flash.0.lock().unwrap().read_faults = Some((at..at + 1, usize::MAX));
        let (mut e, mut reg) = (engine(), Registry::default());
        reg.load(&kv, &mut e, 0);
        assert!(reg.unloaded_device(&id(1)).is_some());
        flash.0.lock().unwrap().read_faults = None;
        assert!(reg.release(&id(1)) && kept(&kv, &id(1), NET).is_some());
        e.on_device_joined(1, nwk(1), 1);
        let done = (0..4000).step_by(40).any(|bytes| {
            flash.0.lock().unwrap().budget = Some(bytes);
            let done = reg.back(&kv, &mut e, &id(1));
            assert!(done || kept(&kv, &id(1), NET).is_some(), "cut after {bytes} B");
            done
        });
        assert!(done && decode(&kv::get(&kv, &key).unwrap()).is_ok());
    }

    /// A device record the store cannot read is neither restored nor
    /// deleted by the sweep (it used to be deleted 30 s after the start, as
    /// a device the engine does not know); the device's next record
    /// replaces it.
    #[test]
    fn a_record_that_cannot_be_read_is_kept() {
        let flash = Shared(std::sync::Arc::new(Mutex::new(hub_store::MemFlash::new(32, 4096))));
        let kv = Mutex::new(Store::open(Box::new(flash.clone())).unwrap());
        let (mut e, mut reg) = (engine(), Registry::default());
        reg.load(&kv, &mut e, 0);
        e.on_device_joined(0x00124B0000000001, 0x1001, 1);
        e.on_device_joined(0x00124B0000000002, 0x1002, 1);
        reg.flush(&kv, &mut e, 2, true);
        let (good, bad) = ("dev/zb:00124b0000000001", "dev/zb:00124b0000000002");
        let at = kv.lock().unwrap().state().kv[bad].data.places().unwrap_or_else(|| panic!("{bad} in RAM"))[0].0;
        hub_store::Flash::write(&mut flash.clone(), at + 3, &[0]).unwrap();
        assert!(kv.lock().unwrap().kv_read(bad).is_err());

        let (mut e, mut reg) = (engine(), Registry::default());
        reg.load(&kv, &mut e, 10);
        assert_eq!(reg.restored, 1);
        assert!(e.device("zb:00124b0000000002").is_none());
        reg.flush(&kv, &mut e, SWEEP_MS + 20, true);
        let keys = kv::with(&kv, |s| s.keys(DEV));
        assert_eq!(keys, [good, bad], "swept");
        // Made again (a rejoin, the NCP's tables) it does not replace the
        // damaged record; paired again, its new record does.
        e.on_device_joined(0x00124B0000000002, 0x1002, SWEEP_MS + 30);
        reg.flush(&kv, &mut e, SWEEP_MS + 40, true);
        assert!(kv.lock().unwrap().kv_read(bad).is_err(), "kept");
        assert!(reg.release("zb:00124b0000000002"));
        reg.flush(&kv, &mut e, SWEEP_MS + 45, true);
        assert!(kv.lock().unwrap().kv_read(bad).unwrap().is_some());
        e.forget_device("zb:00124b0000000002");
        reg.note(&e.drain_events(), SWEEP_MS + 50);
        reg.flush(&kv, &mut e, 2 * SWEEP_MS + 60, true);
        assert_eq!(kv::with(&kv, |s| s.keys(DEV)), [good], "removed");
    }

    /// A device removed and made again before its record was deleted (two
    /// imports within [`FLUSH_MS`], the first with `remove_missing`): the
    /// forced flush of the second keeps the record it writes.
    #[test]
    fn a_device_made_again_before_the_flush_keeps_its_record() {
        let kv = Mutex::new(Store::volatile());
        let (mut e, mut reg) = (engine(), Registry::default());
        reg.load(&kv, &mut e, 0);
        let ieee = 0x00124B0000000001;
        let id = hub_devices::hub::zigbee_id(ieee);
        let key = format!("{DEV}{id}");
        let nwk = |kv: &Mutex<Store>| kv::get(kv, &key).map(|b| decode(&b).unwrap().kind);
        e.on_device_joined(ieee, 0x1001, 1);
        reg.note(&e.drain_events(), 1);
        reg.flush(&kv, &mut e, 2, true);
        e.forget_device(&id);
        reg.note(&e.drain_events(), 3);
        e.on_device_joined(ieee, 0x1002, 4);
        reg.flush(&kv, &mut e, 4, true);
        let kind = hub_devices::device::DeviceKind::Zigbee { ieee, nwk: 0x1002 };
        assert_eq!(nwk(&kv), Some(kind.clone()), "right after the forced flush");
        reg.note(&e.drain_events(), 5);
        reg.flush(&kv, &mut e, 5 + FLUSH_MS, false);
        assert_eq!(nwk(&kv), Some(kind), "and after the next one");
        // Removed for good, it goes.
        e.forget_device(&id);
        reg.note(&e.drain_events(), 6 + FLUSH_MS);
        reg.flush(&kv, &mut e, 6 + 2 * FLUSH_MS, false);
        assert_eq!(nwk(&kv), None);
    }

    /// A device record the store refuses (storage full) is reported once,
    /// written again at each flush, and reported saved once it is taken (it
    /// was only logged: the device looked fine and was gone after a
    /// restart).
    #[test]
    fn a_record_the_store_refuses_is_reported() {
        let kv = Mutex::new(Store::open(Box::new(hub_store::MemFlash::new(6, 1024))).unwrap());
        let (mut e, mut reg) = (engine(), Registry::default());
        reg.load(&kv, &mut e, 0);
        let mut ieee = 0x00124B0000000000u64;
        let refused = loop {
            ieee += 1;
            assert!(ieee < 0x00124B0000000040, "never refused");
            e.on_device_joined(ieee, ieee as u16, 1);
            reg.flush(&kv, &mut e, 2, true);
            let news = reg.take_unsaved();
            if !news.is_empty() {
                break news;
            }
        };
        let id = format!("zb:{ieee:016x}");
        assert_eq!(refused, [(id.clone(), true)]);
        assert!(kv.lock().unwrap().stats().refusing);
        // Shown with the device (as the app does), once.
        let not_saved = hub_devices::persist::NOT_SAVED;
        e.drain_events();
        assert!(e.set_warning(&id, not_saved, true) && !e.set_warning(&id, not_saved, true));
        assert_eq!(e.device(&id).unwrap().cold.warnings, [not_saved]);
        assert!(matches!(&e.drain_events()[..], [HubEvent::DeviceUpdated(d)] if *d == id));
        let errors = reg.errors;
        reg.flush(&kv, &mut e, 3, true);
        assert!(reg.take_unsaved().is_empty(), "reported once");
        assert_eq!(reg.errors, errors + 1, "written again");
        // Room again (two devices removed): saved, and room for one more.
        e.forget_device("zb:00124b0000000001");
        e.forget_device("zb:00124b0000000002");
        reg.note(&e.drain_events(), 4);
        reg.flush(&kv, &mut e, 5, true);
        reg.flush(&kv, &mut e, 6, true);
        assert_eq!(reg.take_unsaved(), [(id.clone(), false)]);
        let stored = kv.lock().unwrap().kv_read(&format!("{DEV}{id}")).unwrap().unwrap();
        assert!(decode(&stored).unwrap().warnings.is_empty(), "not_saved is not stored");
        assert!(!kv.lock().unwrap().stats().refusing);
        assert!(e.set_warning(&id, not_saved, false));
        assert!(e.device(&id).unwrap().cold.warnings.is_empty());
    }

    /// A store whose compactions are stuck at a read error refuses a
    /// device's record as a full store does: the device is reported unsaved
    /// (it was only logged), and the store's state is `error` with why.
    #[test]
    fn a_record_refused_while_the_store_is_stuck_is_reported() {
        let flash = Shared::new();
        let kv = Mutex::new(Store::open(Box::new(flash.clone())).unwrap());
        // A value of three parts in the oldest sectors; its first part's
        // bytes cannot be read from now on, and the store fills.
        kv::with(&kv, |s| s.put("udef/big", &vec![7; 9000])).unwrap();
        let at = kv.lock().unwrap().state().kv["udef/big"].data.places().unwrap()[0];
        flash.0.lock().unwrap().read_faults = Some((at.0..at.0 + u32::from(at.1), usize::MAX));
        let mut i = 0;
        let e = loop {
            if let Err(e) = kv::with(&kv, |s| s.put(&format!("cfg/fill{}", i % 16), &vec![i as u8; 1500])) {
                break e;
            }
            i += 1;
            assert!(i < 2000, "never refused");
        };
        assert_eq!(e.kind(), std::io::ErrorKind::StorageFull, "{e}");
        let st = kv.lock().unwrap().stats();
        assert_eq!(st.compaction_error, Some("a value could not be read"), "{st:?}");
        assert_eq!(crate::backend::store_state(&st, Some("ok")), "error");
        let facts = crate::backend::store_facts(false, &st);
        assert_eq!(facts["error"], "compaction stuck at a flash error: a value could not be read", "{facts}");
        // A device joins: its record is refused and reported.
        let (mut e, mut reg) = (engine(), Registry::default());
        reg.load(&kv, &mut e, 0);
        e.on_device_joined(0x00124B0000000001, 0x1001, 1);
        reg.flush(&kv, &mut e, 2, true);
        assert_eq!(reg.take_unsaved(), [("zb:00124b0000000001".to_string(), true)]);
        assert!(reg.pending() >= 1);
    }

    /// The JSON records of builds before 0.5.0: the analysis set of
    /// hub-devices (lab hubs, goldens, engine-made records), by key.
    fn json_records() -> Vec<(String, Vec<u8>)> {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../hub-devices/tests/records");
        let mut v: Vec<(String, Vec<u8>)> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .map(|p| std::fs::read(p).unwrap())
            .map(|b| (format!("{DEV}{}", DeviceSnapshot::from_bytes(&b).unwrap().id), b))
            .collect();
        v.sort();
        // The same device with user settings: another address.
        for i in 1..v.len() {
            if v[i].0 == v[i - 1].0 {
                let mut s = DeviceSnapshot::from_bytes(&v[i].1).unwrap();
                let hub_devices::device::DeviceKind::Zigbee { ieee, .. } = &mut s.kind else { panic!("{}", s.id) };
                *ieee += 1;
                let id = format!("zb:{ieee:016x}");
                for e in &mut s.entities {
                    e.uid = e.uid.replacen(&s.id, &id, 1);
                }
                s.id = id;
                v[i] = (format!("{DEV}{}", s.id), s.to_bytes());
            }
        }
        v.sort();
        v
    }

    /// The devices as the API shows them and as they are stored.
    #[cfg(feature = "json-migration")]
    fn devices(e: &Engine<MockTransport>) -> Vec<(serde_json::Value, DeviceSnapshot)> {
        e.devices().map(|d| (d.record(), DeviceSnapshot::of(d))).collect()
    }

    fn records(kv: &Mutex<Store>) -> Vec<(String, Vec<u8>)> {
        kv::with(kv, |s| s.keys(DEV).into_iter().map(|k| (k.clone(), s.get(&k).unwrap())).collect())
    }

    fn with_records(recs: &[(String, Vec<u8>)]) -> (Shared, Mutex<Store>) {
        let flash = Shared(std::sync::Arc::new(Mutex::new(hub_store::MemFlash::new(32, 4096))));
        let kv = Mutex::new(Store::open(Box::new(flash.clone())).unwrap());
        kv::with(&kv, |s| recs.iter().for_each(|(k, v)| s.put(k, v).unwrap()));
        (flash, kv)
    }

    /// A hub of a build before 0.5.0 (JSON records): its devices are
    /// restored, the first sweep stores them compact (each record once),
    /// and a restart reads the same devices from them.
    #[test]
    #[cfg(feature = "json-migration")]
    fn json_records_are_stored_compact_by_the_first_sweep() {
        let recs = json_records();
        assert_eq!(recs.len(), 24);
        let (_, kv) = with_records(&recs);
        let (mut e, mut reg) = (engine(), Registry::default());
        reg.load(&kv, &mut e, 0);
        assert_eq!((reg.restored, reg.unreadable().count()), (recs.len(), 0));
        let before = devices(&e);
        reg.flush(&kv, &mut e, SWEEP_MS - 1, false);
        assert_eq!(records(&kv), recs, "nothing before the sweep");
        reg.flush(&kv, &mut e, SWEEP_MS, false);
        assert_eq!(reg.writes as usize, recs.len());
        let after = records(&kv);
        assert!(after.iter().all(|(_, v)| v[0] == record::MAGIC));
        let (json, compact): (usize, usize) =
            (recs.iter().map(|r| r.1.len()).sum(), after.iter().map(|r| r.1.len()).sum());
        assert!(compact * 6 < json, "{json} B of JSON, {compact} B compact");
        // A restart: the same devices, nothing written again.
        let (mut e2, mut reg2) = (engine(), Registry::default());
        reg2.load(&kv, &mut e2, 0);
        assert!(devices(&e2) == before);
        reg2.flush(&kv, &mut e2, 2 * SWEEP_MS, true);
        assert_eq!(reg2.writes, 0);
    }

    /// A power cut in the middle of that sweep leaves every record readable
    /// (compact or still JSON, each write a journal record of its own): the
    /// next start restores every device and its sweep stores the rest.
    #[test]
    #[cfg(feature = "json-migration")]
    fn a_power_cut_in_the_migration_loses_no_device() {
        let recs = json_records();
        let mut mixed = 0;
        for budget in [0, 150, 700, 1800, 3300, 5000] {
            let (flash, kv) = with_records(&recs);
            let (mut e, mut reg) = (engine(), Registry::default());
            reg.load(&kv, &mut e, 0);
            let before = devices(&e);
            flash.0.lock().unwrap().budget = Some(budget);
            reg.flush(&kv, &mut e, SWEEP_MS, false);
            flash.0.lock().unwrap().budget = None;
            drop(kv);
            let kv = Mutex::new(Store::open(Box::new(flash.clone())).unwrap());
            let compact = records(&kv).iter().filter(|(_, v)| v[0] == record::MAGIC).count();
            mixed += usize::from(compact > 0 && compact < recs.len());
            let (mut e2, mut reg2) = (engine(), Registry::default());
            reg2.load(&kv, &mut e2, 0);
            assert_eq!(reg2.restored, recs.len(), "cut after {budget} B: {compact} compact");
            assert!(devices(&e2) == before, "cut after {budget} B");
            reg2.flush(&kv, &mut e2, SWEEP_MS, false);
            assert_eq!(reg2.errors, 0);
            assert!(records(&kv).iter().all(|(_, v)| v[0] == record::MAGIC), "cut after {budget} B");
        }
        assert!(mixed >= 3, "cuts within the sweep: {mixed}");
    }

    /// Without the JSON reader (the lite edition) the records of builds
    /// before 0.5.0 are kept as they are and listed: neither deleted by the
    /// sweep nor replaced by the device made again, only once it is paired
    /// again.
    #[test]
    #[cfg(not(feature = "json-migration"))]
    fn without_the_json_reader_json_records_are_kept() {
        let recs = json_records();
        let (_, kv) = with_records(&recs);
        let (mut e, mut reg) = (engine(), Registry::default());
        reg.load(&kv, &mut e, 0);
        assert_eq!((reg.restored, reg.unreadable_count()), (0, recs.len()));
        // `hub/system` says why, and what reads them.
        assert!(reg.unreadable().all(|(_, why)| why.contains("JSON of a release before 0.5.0") && why.contains("JSON reader")));
        let i = recs.iter().position(|(k, _)| k.starts_with("dev/zb:")).unwrap();
        let id = &recs[i].0[DEV.len()..];
        e.on_device_joined(u64::from_str_radix(&id[3..], 16).unwrap(), 0x1001, 1);
        reg.note(&e.drain_events(), 1);
        reg.flush(&kv, &mut e, SWEEP_MS + 10, true);
        assert!(records(&kv) == recs, "kept");
        assert!(reg.release(id));
        reg.flush(&kv, &mut e, SWEEP_MS + 20, true);
        let after = records(&kv);
        assert_eq!(after[i].1[0], record::MAGIC, "replaced");
        assert!(after.iter().enumerate().all(|(j, r)| j == i || *r == recs[j]));
        assert_eq!(reg.unreadable_count(), recs.len() - 1);
    }

    /// A store with one key that cannot be read, and one that cannot be
    /// deleted.
    #[cfg(feature = "green-power")]
    struct Faulty {
        kv: Mutex<Store>,
        unreadable: Mutex<&'static str>,
        stuck: Mutex<&'static str>,
    }

    #[cfg(feature = "green-power")]
    impl Faulty {
        fn new() -> Self {
            Self { kv: Mutex::new(Store::volatile()), unreadable: Mutex::new(""), stuck: Mutex::new("") }
        }
        fn put(&self, key: &str, value: &[u8]) {
            kv::with(self, |s| s.put(key, value)).unwrap();
        }
        fn raw(&self, key: &str) -> Option<Vec<u8>> {
            self.kv.lock().unwrap().kv_get(key)
        }
        fn keys(&self, prefix: &str) -> Vec<String> {
            self.kv.lock().unwrap().kv_keys(prefix)
        }
    }

    #[cfg(feature = "green-power")]
    impl kv::KvStore for Faulty {
        fn with_kv(&self, f: &mut dyn FnMut(&mut dyn kv::Kv)) {
            struct Fault<'a>(&'a mut Store, &'static str, &'static str);
            impl kv::Kv for Fault<'_> {
                fn get(&self, key: &str) -> Option<Vec<u8>> {
                    self.read(key).ok().flatten()
                }
                fn read(&self, key: &str) -> std::io::Result<Option<Vec<u8>>> {
                    if key == self.1 {
                        return Err(std::io::Error::other("read error"));
                    }
                    self.0.kv_read(key)
                }
                fn keys(&self, prefix: &str) -> Vec<String> {
                    self.0.kv_keys(prefix)
                }
                fn put(&mut self, key: &str, value: &[u8]) -> std::io::Result<()> {
                    self.0.kv_put(key, value)
                }
                fn delete(&mut self, key: &str) -> std::io::Result<()> {
                    if key == self.2 {
                        return Err(std::io::Error::other("stuck"));
                    }
                    self.0.kv_delete(key)
                }
            }
            let (unreadable, stuck) = (*self.unreadable.lock().unwrap(), *self.stuck.lock().unwrap());
            f(&mut Fault(&mut self.kv.lock().unwrap(), unreadable, stuck));
        }
        fn stats(&self) -> hub_store::JournalStats {
            self.kv.lock().unwrap().stats()
        }
    }

    #[cfg(feature = "green-power")]
    const SWITCH: &str = "dev/gp:00f40002";

    /// A switch paired in the hub's own sink, as stored, with a name.
    #[cfg(feature = "green-power")]
    fn switch() -> DeviceSnapshot {
        let record = hub_coord::gp::GpSinkRecord {
            gpd_id: hub_coord::gp::GpdId::SrcId(0x00F4_0002),
            device_id: 2,
            communication_mode: 2,
            group: 0x0B84,
            assigned_alias: 0xFFFF,
            flags: 1,
            security_level: 3,
            key_type: 4,
            key: None,
            frame_counter: 10,
            groupcast_radius: 0,
        };
        let mut s = engine().gp_first_record(&record, None);
        s.user_name = Some("Hall".into());
        s.gp.as_mut().unwrap().pairing = Some(GpPairing(b"pairing".to_vec()));
        s
    }

    /// A record that cannot be read just now is not taken for a missing
    /// one: neither the pairing nor the rest of it is written over.
    #[test]
    #[cfg(feature = "green-power")]
    fn a_record_that_cannot_be_read_is_not_written_over() {
        let kv = Faulty::new();
        kv.put(SWITCH, &encode(&switch()));
        let (mut e, mut reg) = (engine(), Registry::default());
        reg.load(&kv, &mut e, 0);
        let before = kv.raw(SWITCH).unwrap();
        *kv.unreadable.lock().unwrap() = SWITCH;
        // The radio has the sink: what the hub's own had is kept.
        e.set_warning("gp:00f40002", "changed", true);
        assert!(!reg.store_device(&kv, &mut e, "gp:00f40002"));
        assert_eq!((kv.raw(SWITCH).as_ref(), reg.pending()), (Some(&before), 1));
        #[cfg(feature = "host-gp")]
        {
            let gpd = hub_coord::gp::GpdId::SrcId(0x00F4_0002);
            let new = || switch();
            for new in [None, Some(&new as &dyn Fn() -> DeviceSnapshot)] {
                assert!(!reg.store_pairing(&kv, &gpd, b"newer", new));
                assert_eq!(kv.raw(SWITCH).as_ref(), Some(&before));
            }
            *kv.unreadable.lock().unwrap() = "";
            assert!(reg.store_pairing(&kv, &gpd, b"newer", None));
            let now = decode(&kv.raw(SWITCH).unwrap()).unwrap();
            assert_eq!((now.user_name.as_deref(), now.gp.unwrap().pairing.unwrap().0), (Some("Hall"), b"newer".to_vec()));
        }
        *kv.unreadable.lock().unwrap() = "";
        assert!(reg.store_device(&kv, &mut e, "gp:00f40002"));
        let now = decode(&kv.raw(SWITCH).unwrap()).unwrap();
        assert!(now.warnings.contains(&"changed".to_string()));
        assert!(now.gp.unwrap().pairing.is_some());
    }

    /// The bindings of a switch go before its record, and it waits for
    /// them: with a radio that has the sink too, where the switch is gone
    /// already.
    #[test]
    #[cfg(feature = "green-power")]
    fn a_switchs_record_waits_for_its_bindings() {
        let binding = |id: u32, gpd: &str| {
            json!({"id": id, "gpd": gpd, "trigger": {"command_id": 0x22}, "target": {"group": 9, "members": []},
                "action": {"profile": 260, "cluster": 6, "command": 2, "payload": {"mode": "fixed", "bytes": []}},
                "choice": "auto", "executor": "hub", "state": "active", "targets": []})
            .to_string()
        };
        let kv = Faulty::new();
        kv.put(SWITCH, &encode(&switch()));
        kv.put(GP_MARK_KEY, br#"{"last_id":3}"#);
        for (id, gpd) in [(1, "gp:00f40002"), (2, "gp:00f40002"), (3, "gp:00f40003")] {
            kv.put(&format!("gpb/{id:08x}"), binding(id, gpd).as_bytes());
        }
        // Damaged for good: it holds up nothing.
        kv.put("gpb/00000004", b"damaged");
        *kv.unreadable.lock().unwrap() = "gpb/00000004";
        let (mut e, mut reg) = (engine(), Registry::default());
        reg.load(&kv, &mut e, 0);
        *kv.stuck.lock().unwrap() = "gpb/00000002";
        // One that cannot be read just now may be the switch's.
        *kv.unreadable.lock().unwrap() = "gpb/00000001";
        assert!(reg.forget_bindings(&kv, "gp:00f40002").1.is_err());
        *kv.unreadable.lock().unwrap() = "gpb/00000004";
        let (gone, r) = reg.forget_bindings(&kv, "gp:00f40002");
        assert!(gone == [1] && r.is_err());
        assert_eq!(kv.keys(GP_BIND_KEY), ["gpb/00000002", "gpb/00000003", "gpb/00000004"]);
        // Its radio took the switch off: the hub forgets it.
        e.forget_device("gp:00f40002");
        reg.note(&e.drain_events(), 1);
        reg.flush(&kv, &mut e, 2, false);
        assert!(kv.raw(SWITCH).is_some() && reg.pending() > 0, "it waits for its binding, visibly");
        reg.flush(&kv, &mut e, SWEEP_MS + 10, false);
        assert!(kv.raw(SWITCH).is_some());
        *kv.stuck.lock().unwrap() = "";
        reg.flush(&kv, &mut e, 2 * SWEEP_MS + 20, false);
        assert_eq!((kv.raw(SWITCH), kv.keys(GP_BIND_KEY), reg.pending()), (None, vec!["gpb/00000003".to_string(), "gpb/00000004".to_string()], 0));
    }

    /// What is noted of a switch that the radio's own sink paired goes with
    /// it, and with the network.
    #[test]
    #[cfg(feature = "green-power")]
    fn notes_about_paired_switches_do_not_pile_up() {
        let (mut e, mut reg) = (engine(), Registry::default());
        for i in 0..20 {
            let id = format!("gp:{i:08x}");
            let paired = HubEvent::Gp { kind: "gp/commissioned".into(), body: json!({"device": {"id": &id}}) };
            reg.note(&[paired], 1);
            reg.note(&[HubEvent::DeviceRemoved(id, None)], 2);
        }
        assert_eq!(reg.repaired.len(), 0);
        let paired = HubEvent::Gp { kind: "gp/commissioned".into(), body: json!({"device": {"id": "gp:00000001"}}) };
        reg.note(&[paired], 1);
        reg.cleared();
        assert_eq!(reg.repaired.len(), 0);
        e.drain_events();
    }

    /// The settings are a record that 0.7.6 deletes with the network, and
    /// one without the mark (an older hub ran here) is not valid.
    #[test]
    #[cfg(feature = "green-power")]
    fn settings_go_with_the_network_on_older_hubs_too() {
        assert!(GP_CONFIG_KEY.starts_with("gpb/"), "network-scoped in 0.7.6");
        assert_eq!(kv::scope(GP_CONFIG_KEY), Scope::Network);
        let level = |kv: &Mutex<Store>| {
            let (mut e, mut reg) = (engine(), Registry::default());
            reg.load(kv, &mut e, 0);
            assert_eq!(reg.unreadable_count(), 0);
            e.gp_config()["security_level"].clone()
        };
        let kv = Mutex::new(Store::volatile());
        let (mut e, mut reg) = (engine(), Registry::default());
        reg.load(&kv, &mut e, 0);
        e.gp_set_config(Some(2), None).unwrap();
        assert!(reg.store_gp(&kv, &e));
        assert_eq!(level(&kv), 2);
        // 0.7.4 deletes the mark only.
        kv::with(&kv, |s| s.delete(GP_MARK_KEY)).unwrap();
        assert_eq!(level(&kv), 0);
    }

    /// Bindings without a mark are an older hub's leftovers: a new mark
    /// would vouch for them, so it is written only once they are gone.
    #[test]
    #[cfg(feature = "green-power")]
    fn a_new_mark_waits_until_the_unmarked_bindings_are_gone() {
        /// Deletes fail while `stuck`.
        struct Stuck {
            kv: Store,
            stuck: bool,
        }
        impl kv::Kv for Stuck {
            fn get(&self, key: &str) -> Option<Vec<u8>> {
                kv::Kv::get(&self.kv, key)
            }
            fn keys(&self, prefix: &str) -> Vec<String> {
                kv::Kv::keys(&self.kv, prefix)
            }
            fn put(&mut self, key: &str, value: &[u8]) -> std::io::Result<()> {
                kv::Kv::put(&mut self.kv, key, value)
            }
            fn delete(&mut self, key: &str) -> std::io::Result<()> {
                if self.stuck {
                    return Err(std::io::Error::other("stuck"));
                }
                kv::Kv::delete(&mut self.kv, key)
            }
        }
        let old = "gpb/00000001";
        let mut s = Stuck { kv: Store::volatile(), stuck: true };
        kv::Kv::put(&mut s, old, b"{}").unwrap();
        let mut reg = Registry { loaded: true, ..Registry::default() };
        let new = || [(GP_MARK_KEY.to_string(), b"mark".to_vec()), ("gpb/00000002".to_string(), b"{}".to_vec())].into_iter();
        assert!(!reg.write_gp(&mut s, new()));
        assert_eq!(kv::Kv::get(&s, GP_MARK_KEY), None);
        s.stuck = false;
        assert!(reg.write_gp(&mut s, new()));
        assert_eq!(kv::Kv::keys(&s, GP_BIND_KEY), ["gpb/00000002"]);
        assert!(kv::Kv::get(&s, GP_MARK_KEY).is_some());
    }

    /// An image without Green Power neither reads nor deletes the bindings
    /// another image stored, but has them in its backups and takes a
    /// backup's: they are back with an image that runs them.
    #[test]
    #[cfg(not(feature = "green-power"))]
    fn without_green_power_its_records_stay() {
        use hub_devices::gp::stored::check_bindings;
        let (mut e, mut reg) = (engine(), Registry::default());
        let kv = Mutex::new(Store::volatile());
        let binding = json!({"id": 3, "gpd": "gp:00f40002"});
        let recs = [(GP_MARK_KEY, r#"{"last_id":3}"#.to_string()), ("gpb/00000003", binding.to_string())];
        kv::with(&kv, |s| recs[1..].iter().try_for_each(|(k, v)| s.put(k, v.as_bytes()))).unwrap();
        assert_eq!(stored_gp(&kv), "", "an older hub's");
        kv::with(&kv, |s| s.put(recs[0].0, recs[0].1.as_bytes())).unwrap();
        reg.load(&kv, &mut e, 0);
        assert_eq!(reg.unreadable_count(), 0);
        reg.touched("grp:", false, 1);
        reg.flush(&kv, &mut e, SWEEP_MS + 10, true);
        for (k, v) in &recs {
            assert_eq!(kv::with(&kv, |s| s.get(k)).as_deref(), Some(v.as_bytes()), "{k}");
        }
        let file: serde_json::Value = serde_json::from_str(&stored_gp(&kv)).unwrap();
        assert_eq!(file, json!([binding]));

        let mut list = Vec::new();
        check_bindings(&json!([{"id": 5}, {"id": 6}]), &mut list).unwrap();
        assert!(check_bindings(&json!([{"id": 5}]), &mut list).is_err());
        assert!(reg.keep_gp(&kv, list));
        let now: serde_json::Value = serde_json::from_str(&stored_gp(&kv)).unwrap();
        assert_eq!(now, json!([{"id": 5, "restored": true}, {"id": 6, "restored": true}]));
    }

    /// A device record that cannot be decoded (a format of a later build,
    /// damaged JSON) is neither restored nor deleted: it is listed, kept
    /// through the sweeps, and replaced by the device's next record, or
    /// deleted with its last values when the operator forgets it.
    #[test]
    fn a_record_that_cannot_be_decoded_is_kept_and_listed() {
        let (mut e, mut reg) = (engine(), Registry::default());
        let kv = Mutex::new(Store::volatile());
        reg.load(&kv, &mut e, 0);
        e.on_device_joined(0x00124B0000000001, 0x1001, 1);
        reg.flush(&kv, &mut e, 2, true);
        let later = [record::MAGIC, record::FORMAT + 1, 0, 1, 2];
        let (b, c) = ("dev/zb:00124b0000000002", "dev/zb:00124b0000000003");
        kv::with(&kv, |s| s.put(b, &later).and_then(|()| s.put(c, br#"{"v":1,"id":"#))).unwrap();
        let (mut e, mut reg) = (engine(), Registry::default());
        reg.load(&kv, &mut e, 10);
        let listed: Vec<(&str, &str)> = reg.unreadable().collect();
        assert_eq!(listed.iter().map(|l| l.0).collect::<Vec<_>>(), [b, c]);
        assert!(listed.iter().all(|l| !l.1.is_empty()), "{listed:?}");
        assert_eq!((reg.restored, reg.unloaded_device("zb:00124b0000000003")), (1, Some(listed[1].1)));
        assert_eq!(reg.unloaded_device("zb:00124b0000000001"), None, "loaded");
        for t in [SWEEP_MS + 10, 2 * SWEEP_MS + 10] {
            reg.flush(&kv, &mut e, t, true);
            assert_eq!(kv::with(&kv, |s| s.get(b)).as_deref(), Some(&later[..]), "kept");
            assert!(kv::with(&kv, |s| s.get(c)).is_some(), "kept");
        }
        e.on_device_joined(0x00124B0000000002, 0x1002, 3 * SWEEP_MS);
        reg.note(&e.drain_events(), 3 * SWEEP_MS);
        reg.flush(&kv, &mut e, 3 * SWEEP_MS + FLUSH_MS, false);
        assert_eq!(kv::with(&kv, |s| s.get(b)).as_deref(), Some(&later[..]), "kept: not paired again");
        assert!(reg.release("zb:00124b0000000002") && !reg.release("zb:00124b0000000001"));
        reg.flush(&kv, &mut e, 3 * SWEEP_MS + 2 * FLUSH_MS, true);
        assert!(decode(&kv::with(&kv, |s| s.get(b)).unwrap()).is_ok(), "replaced");
        assert_eq!(reg.unreadable().count(), 1);
        kv::with(&kv, |s| s.put("st/zb:00124b0000000003", b"{}")).unwrap();
        reg.forget(&kv, "zb:00124b0000000003").unwrap();
        assert_eq!(kv::with(&kv, |s| s.keys("dev/").len() + s.keys("st/zb:00124b0000000003").len()), 2, "deleted");
        assert_eq!((reg.unreadable().count(), reg.unloaded_device("zb:00124b0000000003")), (0, None));
    }
}

/// The engine's knowledge out of RAM with the host store as its records
/// (`hub_devices::know`, `Resources::cold_cache`).
#[cfg(all(test, feature = "cold-data"))]
mod cold_tests {
    use std::sync::{Arc, Mutex};

    use hub_devices::hub::HubConfig;
    use hub_devices::resolve::MemoryCatalog;
    use hub_devices::testutil::sim::{Sim, SimDevice};
    use hub_devices::transport::MockTransport;
    use hub_devices::zcl::{TypedValue, ZclType, ZclValue};
    use hub_devices::zdo::LogicalType;
    use hub_store::{MemFlash, Store};

    use super::*;

    const T0: Millis = 1_795_089_600_000;
    const TH: u64 = 0x5A52_5300_0001_0003;

    fn sensors(n: u64) -> Vec<SimDevice> {
        (0..n)
            .map(|i| {
                SimDevice::new(
                    TH + i,
                    0x1003 + i as u16,
                    LogicalType::EndDevice,
                    true,
                    0x1234,
                )
                .endpoint(
                    1,
                    0x0104,
                    0x0302,
                    &[0x0000, 0x0001, 0x0003, 0x0402, 0x0405],
                    &[],
                )
                .basic("zigbee-rs", "SIM-TH", 3)
                .attr(
                    1,
                    0x0000,
                    0x4000,
                    TypedValue::new(ZclType::CHAR_STR, ZclValue::String("1.0".into())),
                )
                .attr(
                    1,
                    0x0402,
                    0x0000,
                    TypedValue::new(ZclType::I16, ZclValue::Int(2150)),
                )
            })
            .collect()
    }

    /// The store's region, shared with the test (which cuts its power).
    #[derive(Clone)]
    struct Shared(Arc<Mutex<MemFlash>>);

    impl hub_store::Flash for Shared {
        fn sector_size(&self) -> u32 {
            self.0.lock().unwrap().sector_size()
        }
        fn sectors(&self) -> u32 {
            self.0.lock().unwrap().sectors()
        }
        fn read(&mut self, offset: u32, buf: &mut [u8]) -> std::io::Result<()> {
            self.0.lock().unwrap().read(offset, buf)
        }
        fn write(&mut self, offset: u32, data: &[u8]) -> std::io::Result<()> {
            self.0.lock().unwrap().write(offset, data)
        }
        fn erase(&mut self, sector: u32) -> std::io::Result<()> {
            self.0.lock().unwrap().erase(sector)
        }
    }

    /// An engine keeping `cache` devices' knowledge, reading the others'
    /// from `kv`, with the registry loaded from it.
    fn start(
        kv: &Arc<Mutex<Store>>,
        cache: usize,
        now: Millis,
    ) -> (Engine<MockTransport>, Registry) {
        let cfg = HubConfig {
            cold_cache: Some(cache),
            ..HubConfig::default()
        };
        let mut e = Engine::new(
            MockTransport::default(),
            cfg,
            Box::new(MemoryCatalog::default()),
        );
        let store: Arc<dyn KvStore> = kv.clone();
        e.set_device_records(Box::new(StoreRecords(store)));
        let mut reg = Registry::default();
        reg.load(&**kv, &mut e, now);
        (e, reg)
    }

    /// The app's round: events to the registry, its flush, the cache trim.
    fn settle(kv: &Mutex<Store>, e: &mut Engine<MockTransport>, reg: &mut Registry, now: Millis) {
        reg.note(&e.drain_events(), now);
        if reg.flush(kv, e, now, true) && e.cold_over() {
            for id in e.trim_cold() {
                reg.mark(id, now);
            }
        }
    }

    fn joined(kv: &Arc<Mutex<Store>>, n: u64) -> (Engine<MockTransport>, Registry, Sim) {
        let (mut e, mut reg) = start(kv, 1, T0);
        let mut sim = Sim {
            devices: sensors(n),
            ..Sim::default()
        };
        for i in 0..n {
            sim.join(&mut e, TH + i, T0 + i * 100);
            settle(kv, &mut e, &mut reg, T0 + i * 100 + 50);
        }
        (e, reg, sim)
    }

    #[test]
    fn knowledge_leaves_ram_once_stored_and_comes_back_from_the_record() {
        let kv = Arc::new(Mutex::new(
            Store::open(Box::new(MemFlash::new(64, 4096))).unwrap(),
        ));
        let (mut e, mut reg, sim) = joined(&kv, 4);
        let st = e.cold_stats();
        assert!(st.resident <= 1 && st.evictions >= 3, "{st:?}");
        // Sweeps, reports: nothing read back, nothing written again.
        let writes = reg.writes;
        for k in 1..4 {
            let ind = sim.devices[1].report(
                1,
                0x0402,
                None,
                &[(
                    0x0000,
                    TypedValue::new(ZclType::I16, ZclValue::Int(2000 + k)),
                )],
            );
            e.on_aps_indication(ind, T0 + k as u64 * SWEEP_MS);
            settle(&kv, &mut e, &mut reg, T0 + k as u64 * SWEEP_MS + 10);
        }
        assert_eq!(reg.writes, writes, "{:?}", e.cold_stats());
        assert_eq!(
            (e.cold_stats().loads, e.cold_stats().reads),
            (st.loads, st.reads)
        );
        // A rename (the record's other part) while its knowledge is out:
        // written, the knowledge read back for it.
        let id = hub_devices::hub::zigbee_id(TH + 2);
        assert!(!e.device(&id).unwrap().know.resident());
        e.device_mut(&id).unwrap().user_name = Some("Hall".into());
        settle(&kv, &mut e, &mut reg, T0 + 5 * SWEEP_MS);
        assert_eq!(reg.writes, writes + 1);
        let stored = decode(&kv::get(&*kv, &format!("{DEV}{id}")).unwrap()).unwrap();
        assert_eq!(stored.user_name.as_deref(), Some("Hall"));
        assert!(
            stored.fp.endpoints[0].in_clusters.contains(&0x0402),
            "knowledge kept"
        );
        // And not again at the next sweep.
        settle(&kv, &mut e, &mut reg, T0 + 6 * SWEEP_MS);
        assert_eq!(reg.writes, writes + 1);

        // A restart: one record at a time, the knowledge out again at once.
        let (e2, reg2) = start(&kv, 1, T0 + 7 * SWEEP_MS);
        assert_eq!(reg2.restored, 4);
        assert!(e2.cold_stats().resident <= 1, "{:?}", e2.cold_stats());
        // As before the restart, but what a restart does not keep.
        let record = |d: &hub_devices::device::Device| {
            let mut r = d.record();
            for k in ["last_seen", "lqi", "rssi"] {
                r[k] = serde_json::Value::Null;
            }
            r
        };
        for d in e.devices() {
            let d2 = e2.device(&d.id).unwrap();
            assert_eq!(record(d2), record(d));
            assert_eq!(DeviceSnapshot::of(d2), DeviceSnapshot::of(d));
        }
    }

    /// A power cut while a device's record is written: the knowledge stays
    /// in RAM (the store does not hold it), and after the restart the
    /// device is back from its previous record or its new one.
    #[test]
    fn a_power_cut_while_a_record_is_rewritten_loses_neither() {
        let flash = Shared(Arc::new(Mutex::new(MemFlash::new(16, 4096))));
        let kv = Arc::new(Mutex::new(Store::open(Box::new(flash.clone())).unwrap()));
        let (e, mut reg, _) = joined(&kv, 2);
        reg.flush(&*kv, &mut { e }, T0 + SWEEP_MS, true);
        drop(kv);
        let base = flash.0.lock().unwrap().clone();
        let id = hub_devices::hub::zigbee_id(TH);
        let mut outcomes = (0, 0);
        for budget in (0..1200).step_by(11) {
            let flash = Shared(Arc::new(Mutex::new(base.clone())));
            let kv = Arc::new(Mutex::new(Store::open(Box::new(flash.clone())).unwrap()));
            let (mut e, mut reg) = start(&kv, 0, T0 + 2 * SWEEP_MS);
            assert!(!e.device(&id).unwrap().know.resident());
            // A firmware update of the device: its record changes.
            let mut sim = Sim {
                devices: sensors(2),
                ..Sim::default()
            };
            sim.devices[0].attrs.insert(
                (1, 0, 0x4000, None),
                TypedValue::new(ZclType::CHAR_STR, ZclValue::String("2.0".into())),
            );
            e.refresh_identity(&id, true, T0 + 2 * SWEEP_MS);
            sim.run(&mut e, T0 + 2 * SWEEP_MS);
            assert_eq!(
                e.device(&id).unwrap().k().fp.sw_build_id.as_deref(),
                Some("2.0")
            );
            flash.0.lock().unwrap().budget = Some(budget);
            settle(&kv, &mut e, &mut reg, T0 + 2 * SWEEP_MS + 10);
            let cut = flash.0.lock().unwrap().budget == Some(0);
            if cut {
                // Not stored: kept in RAM.
                assert!(e.device(&id).unwrap().know.resident(), "budget {budget}");
                assert!(e.trim_cold().contains(&id), "budget {budget}");
            }
            // Power back.
            flash.0.lock().unwrap().budget = None;
            let bytes = flash.0.lock().unwrap().clone();
            let kv = Arc::new(Mutex::new(
                Store::open(Box::new(Shared(Arc::new(Mutex::new(bytes))))).unwrap(),
            ));
            let (mut e2, reg2) = start(&kv, 0, T0 + 3 * SWEEP_MS);
            assert_eq!(reg2.restored, 2, "budget {budget}");
            assert_eq!(reg2.unreadable_count(), 0, "budget {budget}");
            let sw = e2.device(&id).unwrap().k().fp.sw_build_id.clone();
            match sw.as_deref() {
                Some("1.0") => outcomes.0 += 1,
                Some("2.0") => outcomes.1 += 1,
                other => panic!("budget {budget}: {other:?}"),
            }
            assert_eq!(e2.cold_stats().failed, 0);
            // It works: its report updates its state.
            let ind = sim.devices[0].report(
                1,
                0x0402,
                None,
                &[(0x0000, TypedValue::new(ZclType::I16, ZclValue::Int(1999)))],
            );
            e2.on_aps_indication(ind, T0 + 3 * SWEEP_MS + 10);
            let uid = format!("{id}:1:temperature");
            assert_eq!(
                e2.state_of(&uid).unwrap()["state"],
                hub_devices::json!(19.99),
                "budget {budget}"
            );
            if !cut {
                break;
            }
        }
        assert!(outcomes.0 > 3, "{outcomes:?}");
        assert!(outcomes.1 >= 1, "{outcomes:?}");
    }
}
