//! The last known values of every device (entity states, `last_seen`,
//! LQI, RSSI) in the host store, so that a restart does not blank the
//! dashboard: `st/<device id>` → the engine's
//! [`last_values`](hub_devices::hub::Hub::last_values), compact
//! ([`hub_devices::record::last`], ~70 B where their JSON took ~360 B).
//! The JSON of a release before 0.5.0 is read, and stored compact by the
//! next save; a value that cannot be decoded is left as it is.
//!
//! Wear: a device whose states changed is written at most once per
//! [`SAVE_MS`]; one whose only news is diagnostic (`last_seen`, LQI, RSSI:
//! every frame changes them) once per [`SLOW_MS`]; everything on a clean
//! reboot or stop. The store skips identical values and its journal spreads
//! the writes over the `hubdata` sectors. A write is one journal record, so
//! a crash leaves the previous one. A write or delete that fails is tried
//! again with the next save (telemetry, best effort: never sooner).

use hub_devices::device::Millis;
use hub_devices::hub::{Hub as Engine, HubEvent, device_of_uid};
use hub_devices::model::Category;
use hub_devices::record::last;
use hub_devices::transport::ZigbeeTransport;
use hub_store::{Gate, KvStore, kv};
use hub_vecmap::VecSet;
use log::{info, warn};
use serde_json::Value as J;

/// Key prefix.
pub const KEY: &str = "st/";
/// A device whose states changed is written at most this often.
pub const SAVE_MS: Millis = 15 * 60_000;
/// A device with only diagnostic news (`last_seen`, LQI, RSSI).
pub const SLOW_MS: Millis = hub_devices::last_values::STALE_MS;

/// Stored bytes → last values: compact, or the JSON of a release before
/// 0.5.0.
pub fn decode(b: &[u8]) -> Result<J, String> {
    match b.first() {
        Some(b'{') => serde_json::from_slice(b).map_err(|e| e.to_string()),
        _ => last::decode(b).map_err(|e| e.to_string()),
    }
}

/// Bookkeeping of the kept values.
#[derive(Debug, Default)]
pub struct LastValues {
    dirty: VecSet<String>,
    slow: VecSet<String>,
    removed: VecSet<String>,
    last_save: Millis,
    last_slow: Millis,
    /// States restored at start.
    pub restored: usize,
    /// Records written, bytes written, store errors.
    pub writes: u64,
    /// See `writes`.
    pub bytes: u64,
    /// See `writes`.
    pub errors: u64,
    /// The kept values were read (the store's gate did not hide them).
    pub loaded: bool,
}

impl LastValues {
    /// Puts the kept values back (after the registry restored the devices),
    /// unless the gate hides them (they are network records): at the start,
    /// or when the app loads the network's records later.
    #[inline(never)]
    pub fn load<T: ZigbeeTransport>(&mut self, kv: &dyn KvStore, engine: &mut Engine<T>, now: Millis) {
        // Under one lock with the gate, one record at a time.
        let gate = kv::with(kv, |s| {
            for key in s.keys(KEY) {
                let Some(b) = s.get(&key) else { continue };
                let id = &key[KEY.len()..];
                match decode(&b) {
                    Ok(v) => self.restored += engine.restore_last_values(id, &v, now),
                    Err(e) => warn!("last values: {key}: {e}; kept as it is"),
                }
                // JSON: stored compact by the next save.
                if b.first() == Some(&b'{') {
                    self.dirty.insert(id.to_string());
                }
            }
            s.gate()
        });
        self.loaded = gate != Gate::Closed;
        self.last_save = now;
        self.last_slow = now;
        if self.restored > 0 {
            info!("last values: {} states restored", self.restored);
        }
    }

    /// A load made, changed or removed (`gone`) device `id`.
    pub fn touched(&mut self, id: &str, gone: bool) {
        if gone {
            self.dirty.remove(id);
            self.slow.remove(id);
            self.removed.insert(id.to_string());
        } else {
            self.removed.remove(id);
            self.slow.insert(id.to_string());
        }
    }

    /// The silence of devices `ids` counts anew: written with the next save,
    /// or a restart before that would count from what is stored.
    pub fn counted_anew(&mut self, ids: Vec<String>) {
        for id in ids {
            self.dirty.insert(id);
        }
    }

    /// Device `id` was removed: its values go now, not with the next save
    /// (it may be made again before that). Not deleted, they go then.
    pub fn forget(&mut self, kv: &dyn KvStore, id: &str) {
        self.touched(id, true);
        let _ = kv::with(kv, |s| s.delete(&format!("{KEY}{id}")));
    }

    /// Notes engine events (before they go to the API).
    #[inline(never)]
    pub fn note<T: ZigbeeTransport>(&mut self, events: &[HubEvent], engine: &Engine<T>) {
        for ev in events {
            match ev {
                HubEvent::EntityState(s) => {
                    let Some(uid) = s.get("uid").and_then(|u| u.as_str()) else { continue };
                    let diag = engine.entity(uid).is_some_and(|(_, e)| e.r.def.category == Some(Category::Diagnostic));
                    let id = device_of_uid(uid).to_string();
                    if diag {
                        self.slow.insert(id);
                    } else {
                        self.dirty.insert(id);
                    }
                }
                HubEvent::DeviceUpdated(id) => {
                    self.slow.insert(id.clone());
                }
                HubEvent::DeviceRemoved(id, _) => self.touched(id, true),
                // Removed and added again before the flush: its values stay.
                HubEvent::DeviceAdded(id) => {
                    self.removed.remove(id);
                }
                _ => {}
            }
        }
    }

    /// Writes the changed devices every [`SAVE_MS`] (`force`: now). They
    /// are network records: nothing is written before the kept values were
    /// loaded, nor while the gate is not open; what changed stays noted
    /// until then (no write is attempted, none counts as failed).
    #[inline(never)]
    pub fn flush<T: ZigbeeTransport>(&mut self, kv: &dyn KvStore, engine: &Engine<T>, now: Millis, force: bool) {
        if !self.loaded {
            return;
        }
        let slow = force || now.saturating_sub(self.last_slow) >= SLOW_MS;
        if !slow && now.saturating_sub(self.last_save) < SAVE_MS {
            return;
        }
        self.last_save = now;
        let mut ids = std::mem::take(&mut self.dirty);
        if slow {
            self.last_slow = now;
            for id in std::mem::take(&mut self.slow) {
                ids.insert(id);
            }
        } else {
            self.slow.retain(|id| !ids.contains(id));
        }
        if ids.is_empty() && self.removed.is_empty() {
            return;
        }
        let (mut w, mut b) = (0, 0);
        // Writes and deletes that failed: tried again with the next save
        // (no sooner: telemetry, best effort, not worth more wear).
        let (mut retry, mut undeleted) = (VecSet::new(), VecSet::new());
        // Under one lock, one device at a time: no copy of every text at once.
        let open = kv::with(kv, |s| {
            if s.gate() != Gate::Open {
                return false;
            }
            for id in &ids {
                let Some(v) = engine.last_values(id) else { continue };
                let (k, t) = (format!("{KEY}{id}"), last::encode(&v));
                if s.holds(&k, &t) {
                    continue;
                }
                match s.put(&k, &t) {
                    Ok(()) => {
                        w += 1;
                        b += (k.len() + t.len()) as u64;
                    }
                    Err(_) => {
                        retry.insert(id.clone());
                    }
                }
            }
            // A missing key's delete changes nothing.
            for id in &self.removed {
                if s.delete(&format!("{KEY}{id}")).is_err() {
                    undeleted.insert(id.clone());
                }
            }
            true
        });
        if !open {
            // Kept for the first flush with the gate open.
            self.dirty = ids;
            return;
        }
        let e = (retry.len() + undeleted.len()) as u64;
        self.removed = undeleted;
        for id in retry {
            self.dirty.insert(id);
        }
        self.writes += w;
        self.bytes += b;
        if e > 0 {
            self.errors += e;
            warn!("last values: {e} store writes failed; tried again with the next save");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use hub_devices::hub::HubConfig;
    use hub_devices::resolve::MemoryCatalog;
    use hub_devices::transport::MockTransport;
    use hub_store::Store;

    use super::*;

    #[test]
    fn a_device_removed_and_added_again_keeps_its_values() {
        let kv = Mutex::new(Store::volatile());
        kv::with(&kv, |s| s.put("st/zb:1", b"{}")).unwrap();
        let mut e = Engine::new(MockTransport::default(), HubConfig::default(), Box::new(MemoryCatalog::default()));
        let (removed, added) = (HubEvent::DeviceRemoved("zb:1".into(), None), HubEvent::DeviceAdded("zb:1".into()));
        let mut lv = LastValues::default();
        lv.load(&kv, &mut e, 0);
        lv.note(&[removed.clone(), added], &e);
        lv.flush(&kv, &e, 1, true);
        assert!(kv::with(&kv, |s| s.get("st/zb:1").is_some()));
        lv.note(&[removed], &e);
        lv.flush(&kv, &e, 2, true);
        assert!(kv::with(&kv, |s| s.get("st/zb:1").is_none()), "removed for good");
    }

    /// A write that fails is tried again with the next save, not dropped
    /// (the values stayed old in the store until the device's next change),
    /// and no sooner; a delete too.
    #[test]
    fn a_failed_write_is_tried_again_with_the_next_save() {
        let flash = crate::registry::tests::Shared::new();
        let kv = Mutex::new(Store::open(Box::new(flash.clone())).unwrap());
        let mut e = Engine::new(MockTransport::default(), HubConfig::default(), Box::new(MemoryCatalog::default()));
        e.on_device_joined(0x00124B0000000001, 0x1001, 1);
        // Its values in JSON (stored compact by the next save), another
        // device's to delete.
        let key = "st/zb:00124b0000000001";
        let json = br#"{"e":{},"lqi":201,"rssi":-40,"seen":1795829871268}"#;
        kv::with(&kv, |s| s.put(key, json).and_then(|()| s.put("st/zb:00124b0000000002", b"{}"))).unwrap();
        let mut lv = LastValues::default();
        lv.load(&kv, &mut e, 0);
        lv.note(&[HubEvent::DeviceRemoved("zb:00124b0000000002".into(), None)], &e);
        flash.fail_writes(true);
        lv.flush(&kv, &e, 10, true);
        assert_eq!(lv.errors, 2);
        flash.fail_writes(false);
        lv.flush(&kv, &e, 10 + SAVE_MS - 1, false);
        assert_eq!(kv::with(&kv, |s| s.get(key)).as_deref(), Some(&json[..]), "not before the next save");
        lv.flush(&kv, &e, 10 + SAVE_MS, false);
        assert_eq!(kv::with(&kv, |s| s.get(key)).unwrap()[0], last::MAGIC);
        assert!(kv::with(&kv, |s| s.get("st/zb:00124b0000000002")).is_none());
        assert_eq!((lv.writes, lv.errors), (1, 2));
    }

    /// Last values in the JSON of a release before 0.5.0 are restored and
    /// stored compact by the next save; values that cannot be decoded are
    /// left as they are.
    #[test]
    fn json_last_values_are_stored_compact_by_the_next_save() {
        let kv = Mutex::new(Store::volatile());
        let mut e = Engine::new(MockTransport::default(), HubConfig::default(), Box::new(MemoryCatalog::default()));
        e.on_device_joined(0x00124B0000000001, 0x1001, 1);
        let json = br#"{"e":{},"lqi":201,"rssi":-40,"seen":1795829871268}"#;
        let bad = [hub_devices::record::last::MAGIC, 9, 9];
        kv::with(&kv, |s| s.put("st/zb:00124b0000000001", json).and_then(|()| s.put("st/zb:00124b0000000002", &bad))).unwrap();
        let mut lv = LastValues::default();
        lv.load(&kv, &mut e, 10);
        assert_eq!(e.device("zb:00124b0000000001").unwrap().lqi, Some(201));
        lv.flush(&kv, &e, SAVE_MS + 10, false);
        let stored = kv::with(&kv, |s| s.get("st/zb:00124b0000000001")).unwrap();
        assert_eq!(stored[0], hub_devices::record::last::MAGIC);
        assert_eq!(decode(&stored).unwrap()["lqi"], 201);
        assert!(stored.len() < json.len() / 2, "{} B", stored.len());
        assert_eq!(kv::with(&kv, |s| s.get("st/zb:00124b0000000002")).as_deref(), Some(&bad[..]), "kept");
    }
}
