//! The last known values of every device (entity states, `last_seen`,
//! LQI, RSSI) in the host store, so that a restart does not blank the
//! dashboard: `st/<device id>` → the engine's
//! [`last_values`](hub_devices::hub::Hub::last_values) text.
//!
//! Wear: a device whose states changed is written at most once per
//! [`SAVE_MS`]; one whose only news is diagnostic (`last_seen`, LQI, RSSI:
//! every frame changes them) once per [`SLOW_MS`]; everything on a clean
//! reboot or stop. The store skips identical values and its journal spreads
//! the writes over the `hubdata` sectors. A write is one journal record, so
//! a crash leaves the previous one.

use hub_devices::device::Millis;
use hub_devices::hub::{Hub as Engine, HubEvent, device_of_uid};
use hub_devices::model::Category;
use hub_devices::transport::ZigbeeTransport;
use hub_store::{Gate, KvStore, kv};
use hub_vecmap::VecSet;
use log::{info, warn};

/// Key prefix.
pub const KEY: &str = "st/";
/// A device whose states changed is written at most this often.
pub const SAVE_MS: Millis = 15 * 60_000;
/// A device with only diagnostic news (`last_seen`, LQI, RSSI).
pub const SLOW_MS: Millis = 6 * 3_600_000;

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
            let keys: Vec<String> = s.keys(KEY).map(str::to_string).collect();
            for key in keys {
                if let Some(v) = s.get(&key)
                    && let Ok(t) = std::str::from_utf8(&v)
                {
                    self.restored += engine.restore_last_values(&key[KEY.len()..], t, now);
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
                HubEvent::DeviceRemoved(id) => {
                    self.dirty.remove(id);
                    self.slow.remove(id);
                    self.removed.insert(id.clone());
                }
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
        let dels: Vec<String> = self.removed.iter().map(|id| format!("{KEY}{id}")).collect();
        let (mut w, mut b, mut e) = (0, 0, 0);
        if kv::with(kv, |s| s.gate()) != Gate::Open {
            // Kept for the first flush with the gate open.
            self.dirty = ids;
            return;
        }
        // One device at a time: no copy of every text at once.
        for id in &ids {
            let Some(t) = engine.last_values(id) else { continue };
            let k = format!("{KEY}{id}");
            let open = kv::with(kv, |s| {
                if s.gate() != Gate::Open {
                    return false;
                }
                if !s.holds(&k, t.as_bytes()) {
                    match s.put(&k, t.as_bytes()) {
                        Ok(()) => {
                            w += 1;
                            b += (k.len() + t.len()) as u64;
                        }
                        Err(_) => e += 1,
                    }
                }
                true
            });
            if !open {
                // The gate closed meanwhile: this one waits for it.
                self.dirty.insert(id.clone());
            }
        }
        let open = kv::with(kv, |s| {
            if s.gate() != Gate::Open {
                return false;
            }
            for k in &dels {
                if s.keys(k).next() == Some(k.as_str()) && s.delete(k).is_err() {
                    e += 1;
                }
            }
            true
        });
        // Removals wait for the gate open.
        if open {
            self.removed.clear();
        }
        self.writes += w;
        self.bytes += b;
        if e > 0 {
            self.errors += e;
            warn!("last values: {e} store writes failed");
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
        let (removed, added) = (HubEvent::DeviceRemoved("zb:1".into()), HubEvent::DeviceAdded("zb:1".into()));
        let mut lv = LastValues::default();
        lv.load(&kv, &mut e, 0);
        lv.note(&[removed.clone(), added], &e);
        lv.flush(&kv, &e, 1, true);
        assert!(kv::with(&kv, |s| s.get("st/zb:1").is_some()));
        lv.note(&[removed], &e);
        lv.flush(&kv, &e, 2, true);
        assert!(kv::with(&kv, |s| s.get("st/zb:1").is_none()), "removed for good");
    }
}
