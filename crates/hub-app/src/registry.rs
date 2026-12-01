//! Device registry persistence in the host store (spec device-support
//! 16.1: the registry lives in the 128 KiB host store journal in
//! `hubdata`).
//!
//! Keys: `dev/<device id>` → JSON [`DeviceSnapshot`] (plain: a deflate
//! compressor needs ~250 KB of RAM, which a hub without PSRAM does not
//! have; deflated values written by earlier builds are still read);
//! `udef/<definition id>` → zdef CBOR of a user definition, `usrc/<id>` →
//! its source text for the editor (`{"format", "text"}`). A device is
//! written when the engine reports it added or changed, and in a sweep
//! every [`SWEEP_MS`]; the store skips identical values, and a snapshot
//! holds no measured values, so reports alone never write flash.
//! Groups and binding records (device-support 14.9): `grp/<4 hex>`,
//! `bnd/<device id>` (JSON), written when the engine reports a change.
//! The edited reporting defaults (device-support 5.2): `cfg/report`
//! (JSON), read before the devices, written when they change and removed
//! when nothing is edited.
//!
//! Devices, groups and bindings are network-scoped (design §2.7): while
//! they belong to another backend or network the store hides them, and
//! they are loaded ([`Registry::load_network`]) once they are adopted.
//! They are written, and the sweep deletes stored ones the engine lacks,
//! only once they were loaded and while they are this hub's.

use hub_devices::device::Millis;
use hub_devices::hub::zgroups::{BIND_KEY, GROUP_KEY};
use hub_devices::hub::{Hub as Engine, HubEvent, device_of_uid};
use hub_devices::model::LayerSource;
use hub_devices::persist::DeviceSnapshot;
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

/// Snapshot bytes as stored.
pub fn encode(s: &DeviceSnapshot) -> Vec<u8> {
    s.to_bytes()
}

/// Stored bytes → snapshot (plain JSON, or raw deflate from earlier builds).
pub fn decode(b: &[u8]) -> Result<DeviceSnapshot, String> {
    if b.first() == Some(&b'{') {
        return DeviceSnapshot::from_bytes(b);
    }
    let json =
        miniz_oxide::inflate::decompress_to_vec_with_limit(b, 256 * 1024).map_err(|e| format!("inflate: {e:?}"))?;
    DeviceSnapshot::from_bytes(&json)
}

type Records = Vec<(String, Vec<u8>)>;

/// Registry bookkeeping.
#[derive(Debug, Default)]
pub struct Registry {
    dirty: VecSet<String>,
    removed: VecSet<String>,
    dirty_since: Option<Millis>,
    /// Groups or bindings changed.
    zg_dirty: bool,
    /// Generation of the reporting defaults in the store.
    report_gen: u64,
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
    /// that could not be read (a write of the record replaces them).
    unloaded: VecSet<String>,
    /// Devices whose record the store refused (`storage full`): logged
    /// once, written again at every flush and sweep until it is taken.
    unsaved: VecSet<String>,
    /// Devices that became unsaved (`true`) or saved again since the last
    /// [`Registry::take_unsaved`].
    unsaved_news: Vec<(String, bool)>,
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
        let (udefs, srcs) = kv::with(kv, |s| (s.keys(UDEF), s.keys(USRC)));
        // `<format>\n<text>`.
        for key in srcs {
            let Some(v) = kv::get(kv, &key) else {
                self.unreadable(key);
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
                self.unreadable(key);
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
        let (mut n, mut beyond) = (0, 0);
        let gate = kv::with(kv, |s| {
            for key in s.keys(DEV) {
                if engine.full() && engine.device(&key[DEV.len()..]).is_none() {
                    self.unloaded.insert(key);
                    beyond += 1;
                    continue;
                }
                let Some(bytes) = s.get(&key) else {
                    self.unreadable(key);
                    continue;
                };
                match decode(&bytes).and_then(|s| engine.restore_device(s, Some(&ZdefSchemaDecoder), now)) {
                    Ok(()) => n += 1,
                    Err(e) => warn!("registry: {key}: {e}"),
                }
            }
            let mut zg = s.keys(GROUP_KEY);
            zg.extend(s.keys(BIND_KEY));
            for key in zg {
                let Some(v) = s.get(&key) else {
                    self.unreadable(key);
                    continue;
                };
                if let Err(e) = engine.zg_import(&key, &v) {
                    warn!("registry: {key}: {e}");
                }
            }
            s.gate()
        });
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
                HubEvent::Groups { kind, .. } if matches!(kind.as_str(), "group_updated" | "group_removed" | "bindings_updated") => {
                    self.zg_dirty = true;
                    self.dirty_since.get_or_insert(now);
                    continue;
                }
                // Group devices are not stored as devices.
                HubEvent::DeviceRemoved(id) if id.starts_with("grp:") => continue,
                HubEvent::DeviceRemoved(id) => {
                    self.dirty.remove(id);
                    self.unsaved.remove(id);
                    self.removed.insert(id.clone());
                    self.dirty_since.get_or_insert(now);
                    continue;
                }
                _ => continue,
            };
            self.removed.remove(&id);
            self.dirty.insert(id);
            self.dirty_since.get_or_insert(now);
        }
    }

    /// User definitions changed (upload, delete): written with the next
    /// flush, [`FLUSH_MS`] from now, instead of at the sweep (a reboot
    /// right after an upload lost it on the BR board).
    pub fn definitions_changed(&mut self, now: Millis) {
        self.last_sweep = self.last_sweep.min(now.saturating_sub(SWEEP_MS - FLUSH_MS));
    }

    /// Writes what changed: coalesced event-driven writes, and a sweep of
    /// every device and user definition every [`SWEEP_MS`].
    pub fn flush<T: ZigbeeTransport>(&mut self, kv: &dyn KvStore, engine: &Engine<T>, now: Millis, force: bool) {
        let sweep = force || now.saturating_sub(self.last_sweep) >= SWEEP_MS;
        let due = force || self.dirty_since.is_some_and(|t| now.saturating_sub(t) >= FLUSH_MS);
        let defaults = engine.reporting_defaults();
        if defaults.generation != self.report_gen {
            self.report_gen = defaults.generation;
            let r = kv::with(kv, |s| {
                if defaults.is_empty() { s.delete(DEFAULTS_KEY) } else { s.put(DEFAULTS_KEY, &defaults.to_bytes()) }
            });
            match r {
                Ok(()) => self.writes += 1,
                Err(e) => {
                    self.errors += 1;
                    warn!("registry: {DEFAULTS_KEY}: {e}");
                }
            }
        }
        if !sweep && !due {
            return;
        }
        let ids: Vec<String> = if sweep {
            engine.devices().map(|d| d.id.clone()).collect()
        } else {
            std::mem::take(&mut self.dirty).into_iter().collect()
        };
        // One device at a time (no copy of every record at once): its
        // record is made, compared with the stored one by length and hash,
        // and written if it changed.
        for id in &ids {
            let Some(bytes) = engine.snapshot_device(id).map(|s| encode(&s)) else { continue };
            kv::with(kv, |s| self.put(s, &format!("{DEV}{id}"), &bytes));
        }
        let mut puts: Records = Vec::new();
        let mut dels: Vec<String> =
            std::mem::take(&mut self.removed).into_iter().map(|id| format!("{DEV}{id}")).collect();
        if sweep || std::mem::take(&mut self.zg_dirty) {
            let zg = engine.zg_export();
            kv::with(kv, |s| {
                dels.extend(
                    s.keys(GROUP_KEY)
                        .into_iter()
                        .chain(s.keys(BIND_KEY))
                        .filter(|k| !zg.iter().any(|(x, _)| x == k)),
                );
            });
            puts.extend(zg);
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
            // that could not be read).
            let network = self.loaded && s.gate() == Gate::Open;
            let skip = |k: &String| (!network && kv::scope(k) == Scope::Network) || self.unloaded.contains(k);
            for k in dels.iter().filter(|k| !skip(k)) {
                if let Err(e) = s.delete(k) {
                    self.errors += 1;
                    warn!("registry: delete {k}: {e}");
                }
            }
        });
    }
}

impl Registry {
    /// A stored record that could not be read (the store logged why): kept.
    fn unreadable(&mut self, key: String) {
        warn!("registry: {key} could not be read: kept as it is");
        self.unloaded.insert(key);
    }

    /// Writes `v` under `k` unless the store holds it already (one that
    /// could not be read is written again). Network records are written
    /// (and swept) once they are in the engine, and only while they are
    /// this hub's.
    fn put(&mut self, s: &mut dyn kv::Kv, k: &str, v: &[u8]) {
        let network = self.loaded && s.gate() == Gate::Open;
        let unreadable = self.unloaded.contains(k);
        if (!network && kv::scope(k) == Scope::Network) || (!unreadable && s.holds(k, v)) {
            return;
        }
        // The store would take the same value for the one it holds.
        if unreadable {
            let _ = s.delete(k);
        }
        let device = k.strip_prefix(DEV);
        match s.put(k, v) {
            Ok(()) => {
                self.writes += 1;
                self.unloaded.remove(k);
                if let Some(id) = device
                    && self.unsaved.remove(id)
                {
                    self.unsaved_news.push((id.to_string(), false));
                }
            }
            Err(e) => {
                self.errors += 1;
                match device {
                    Some(id) if e.kind() == std::io::ErrorKind::StorageFull => {
                        if self.unsaved.insert(id.to_string()) {
                            warn!("registry: {k}: {e}; the device is not saved");
                            self.unsaved_news.push((id.to_string(), true));
                        }
                    }
                    _ => warn!("registry: {k}: {e}"),
                }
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
mod tests {
    use std::sync::Mutex;

    use hub_devices::hub::HubConfig;
    use hub_devices::resolve::MemoryCatalog;
    use hub_devices::transport::MockTransport;
    use hub_store::Store;
    use serde_json::json;

    use super::*;

    fn engine() -> Engine<MockTransport> {
        Engine::new(MockTransport::default(), HubConfig::default(), Box::new(MemoryCatalog::default()))
    }

    fn stored(kv: &Mutex<Store>) -> Option<Vec<u8>> {
        kv::get(kv, DEFAULTS_KEY)
    }

    #[test]
    fn reporting_defaults_round_trip_through_the_store() {
        let kv = Mutex::new(Store::volatile());
        let (mut e, mut reg) = (engine(), Registry::default());
        reg.load(&kv, &mut e, 0);
        reg.flush(&kv, &e, 1, true);
        // Nothing edited: nothing written (stores of earlier builds stay as they were).
        assert_eq!(stored(&kv), None);
        e.set_reporting_defaults(&json!({"temperature": [60, 3600, 20]}), 2).unwrap();
        // Written with the next flush, not only at the sweep.
        reg.flush(&kv, &e, 3, false);
        assert_eq!(stored(&kv).as_deref(), Some(&br#"{"temperature":[60,3600,20]}"#[..]));
        // A restart reads them before the devices.
        let (mut e2, mut reg2) = (engine(), Registry::default());
        reg2.load(&kv, &mut e2, 10);
        assert_eq!(e2.reporting_defaults().record(), e.reporting_defaults().record());
        reg2.flush(&kv, &e2, 11, true);
        assert_eq!(reg2.writes, 0);
        // Back to the built-in table: the key goes.
        e2.set_reporting_defaults(&json!({"temperature": "default"}), 12).unwrap();
        reg2.flush(&kv, &e2, 13, false);
        assert_eq!(stored(&kv), None);
    }

    /// The store's region, shared with the test (which damages it).
    #[derive(Clone)]
    struct Shared(std::sync::Arc<Mutex<hub_store::MemFlash>>);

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
        reg.flush(&kv, &e, 2, true);
        let (good, bad) = ("dev/zb:00124b0000000001", "dev/zb:00124b0000000002");
        let at = match &kv.lock().unwrap().state().kv[bad].data {
            hub_store::KvData::Flash(at) => at[0].0,
            _ => panic!("{bad} in RAM"),
        };
        hub_store::Flash::write(&mut flash.clone(), at + 3, &[0]).unwrap();
        assert!(kv.lock().unwrap().kv_read(bad).is_err());

        let (mut e, mut reg) = (engine(), Registry::default());
        reg.load(&kv, &mut e, 10);
        assert_eq!(reg.restored, 1);
        assert!(e.device("zb:00124b0000000002").is_none());
        reg.flush(&kv, &e, SWEEP_MS + 20, true);
        let keys = kv::with(&kv, |s| s.keys(DEV));
        assert_eq!(keys, [good, bad], "swept");
        // It joins again: its new record replaces the damaged one.
        e.on_device_joined(0x00124B0000000002, 0x1002, SWEEP_MS + 30);
        reg.flush(&kv, &e, SWEEP_MS + 40, true);
        assert!(kv.lock().unwrap().kv_read(bad).unwrap().is_some());
        e.forget_device("zb:00124b0000000002");
        reg.note(&e.drain_events(), SWEEP_MS + 50);
        reg.flush(&kv, &e, 2 * SWEEP_MS + 60, true);
        assert_eq!(kv::with(&kv, |s| s.keys(DEV)), [good], "removed");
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
            reg.flush(&kv, &e, 2, true);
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
        reg.flush(&kv, &e, 3, true);
        assert!(reg.take_unsaved().is_empty(), "reported once");
        assert_eq!(reg.errors, errors + 1, "written again");
        // Room again (two devices removed): saved, and room for one more.
        e.forget_device("zb:00124b0000000001");
        e.forget_device("zb:00124b0000000002");
        reg.note(&e.drain_events(), 4);
        reg.flush(&kv, &e, 5, true);
        reg.flush(&kv, &e, 6, true);
        assert_eq!(reg.take_unsaved(), [(id.clone(), false)]);
        let stored = kv.lock().unwrap().kv_read(&format!("{DEV}{id}")).unwrap().unwrap();
        assert!(decode(&stored).unwrap().warnings.is_empty(), "not_saved is not stored");
        assert!(!kv.lock().unwrap().stats().refusing);
        assert!(e.set_warning(&id, not_saved, false));
        assert!(e.device(&id).unwrap().cold.warnings.is_empty());
    }
}
