//! The last known values of a device (entity states, `last_seen`, LQI,
//! RSSI) as a small JSON value, for the app to keep in the host store
//! (compact: [`crate::record::last`]) and hand back after a restart. Restored states are marked: the API shows
//! them with `restored: true` until the device reports again, restored
//! LQI and RSSI with the device's `link_stale: true` until its next frame.
//!
//! Times are kept as Unix milliseconds, and only while the hub knows the
//! time ([`crate::device::time_synced`]): the engine's own clock restarts
//! with the hub. `last_seen` stays as it was kept until the device's next
//! frame, also while the hub does not know the time.
//!
//! `{"seen": ms, "lqi": n, "rssi": n, "e": {"<uid after the device id>":
//! {"v": value, "p": {part: value}, "c": changed ms, "r": reported ms}}}`.

use serde_json::{Map, Value as J};

use crate::device::{Device, Millis, Stamp, time_synced, wall_ms};
use crate::expr::Value;
use crate::hub::Hub;
use crate::transport::ZigbeeTransport;

/// What a device reports is kept at the latest after this time: one with
/// only diagnostic news (`last_seen`, LQI, RSSI) is written this often.
pub const STALE_MS: Millis = 6 * 3_600_000;

impl Device {
    /// Whether it was heard since the hub started.
    pub fn heard(&self) -> bool {
        self.last_seen_published.is_some()
    }

    /// The last frame before the restart, Unix ms, of a device not heard
    /// since. Not one of the future, once the hub knows the time: the clock
    /// was wrong when it was kept.
    fn kept_ms(&self) -> Option<i64> {
        let t = self.seen_kept.get().filter(|_| !self.heard())? as i64;
        let started = wall_ms(self.last_seen.get()?);
        (!time_synced() || t <= started).then_some(t)
    }

    /// When it was heard last, as the API shows it: Unix ms, a frame of
    /// this run on the hub's own clock until that is set.
    pub(crate) fn seen_ms(&self) -> Option<i64> {
        self.kept_ms().or(self.last_seen.get().map(wall_ms))
    }
}

/// Engine time of a Unix time, while the hub knows the time.
fn engine_ms(unix_ms: Option<&J>, now: Millis) -> Option<Millis> {
    let u = unix_ms?.as_i64()?;
    time_synced().then(|| (u - (wall_ms(0))).clamp(0, now as i64) as Millis)
}

impl<T: ZigbeeTransport> Hub<T> {
    /// A device's last values (None: unknown device or nothing to keep).
    pub fn last_values(&self, id: &str) -> Option<J> {
        let d = self.device(id)?;
        let synced = time_synced();
        let unix = |t: Option<Millis>| t.filter(|_| synced).map(|t| J::from(wall_ms(t)));
        let mut es = Map::new();
        for e in d.entities.iter().filter(|e| !e.orphaned) {
            let s = &e.state;
            let null = s.value_is(&Value::Null);
            if null && s.parts().is_empty() {
                continue;
            }
            let mut o = Map::new();
            if !null {
                o.insert("v".into(), s.value().to_json());
            }
            if !s.parts().is_empty() {
                // Inserted one by one: a collected map pulls a sort into the firmware.
                let mut p = Map::new();
                for (k, v) in s.parts().iter() {
                    p.insert(k.to_string(), v.to_json());
                }
                o.insert("p".into(), p.into());
            }
            for (k, t) in [
                ("c", s.last_changed().get()),
                ("r", s.last_reported().get()),
            ] {
                if let Some(t) = unix(t) {
                    o.insert(k.into(), t);
                }
            }
            // The uid after the device ID.
            es.insert(format!("{}:{}", e.r.ep, e.r.def.key), o.into());
        }
        let mut v = Map::new();
        if let Some(t) = d.kept_ms().map(J::from).or(unix(d.last_seen.get())) {
            v.insert("seen".into(), t);
        }
        if let Some(q) = d.lqi {
            v.insert("lqi".into(), q.into());
        }
        if let Some(r) = d.rssi {
            v.insert("rssi".into(), r.into());
        }
        if es.is_empty() && v.is_empty() {
            return None;
        }
        v.insert("e".into(), es.into());
        Some(v.into())
    }

    /// Puts kept values back on a restored device: entity states not
    /// reported since start (marked `restored`), `last_seen`, LQI, RSSI
    /// (marked `link_stale`); `entity_state` and `device_updated` follow.
    /// Returns the number of states restored.
    pub fn restore_last_values(&mut self, id: &str, v: &J, now: Millis) -> usize {
        let J::Object(v) = v else {
            return 0;
        };
        self.touch(id);
        let Some(d) = self.device_mut(id) else {
            return 0;
        };
        let link = |d: &Device| (d.seen_ms(), d.lqi, d.rssi);
        let before = link(d);
        if !d.heard() {
            d.seen_kept = v.get("seen").and_then(J::as_u64).into();
        }
        if d.lqi.is_none() {
            d.lqi = v
                .get("lqi")
                .and_then(J::as_u64)
                .and_then(|q| u8::try_from(q).ok());
            d.link_stale = d.lqi.is_some();
        }
        if d.rssi.is_none() {
            d.rssi = v
                .get("rssi")
                .and_then(J::as_i64)
                .and_then(|r| i8::try_from(r).ok());
            d.link_stale |= d.rssi.is_some();
        }
        let updated = link(d) != before;
        let mut restored = Vec::new();
        let none = Map::new();
        let es = match v.get("e") {
            Some(J::Object(es)) => es,
            _ => &none,
        };
        for e in d.entities.iter_mut() {
            let s = &mut e.state;
            let Some(J::Object(o)) = es.get(&format!("{}:{}", e.r.ep, e.r.def.key)) else {
                continue;
            };
            if !s.value_is(&Value::Null) || !s.parts().is_empty() || s.last_reported().is_some() {
                continue;
            }
            s.set_value(o.get("v").map_or(Value::Null, Value::from_json));
            if let Some(J::Object(p)) = o.get("p") {
                for (k, v) in p {
                    s.parts_mut().insert(k.into(), Value::from_json(v));
                }
            }
            s.set_changed(engine_ms(o.get("c"), now).into());
            s.set_reported(engine_ms(o.get("r"), now).into());
            s.set_restored(true);
            restored.push(e.uid(id));
        }
        if updated {
            self.updated(id);
        }
        for uid in &restored {
            self.publish_state(uid);
        }
        self.kept_from = Stamp::at(now);
        restored.len()
    }

    /// Records were restored, imported or adopted: how long the hub did not
    /// hear their devices is not known. It counts from now, for those not
    /// heard since the start that have a kept time; which they are.
    pub fn count_silence_anew(&mut self, now: Millis) -> Vec<String> {
        let quiet = self.devices.values_mut();
        let ids: Vec<String> = quiet
            .filter(|d| !d.heard() && d.seen_kept.is_some())
            .map(|d| {
                (d.last_seen, d.seen_kept) = (Stamp::at(now), Stamp::NONE);
                d.id.clone()
            })
            .collect();
        for id in &ids {
            self.updated(id);
        }
        ids
    }

    /// How long `d`, not heard since the start, was certainly silent before
    /// it while the hub was on: from its kept time to the newest one of all
    /// devices (the hub was on until then), less [`STALE_MS`], within which
    /// a frame may not have been kept. For that reason the silence since the
    /// start is not added to it. Nothing until the hub knows the time: a
    /// time kept while its clock was wrong would make all others silent for
    /// long.
    pub(crate) fn silent_before(&self, d: &Device) -> Millis {
        let (true, Some(t), Some(from)) = (time_synced(), d.kept_ms(), self.kept_from.get()) else {
            return 0;
        };
        let started = wall_ms(from);
        let kept = self.devices.values().filter_map(|d| d.seen_kept.get());
        let newest = kept.map(|t| t as i64).filter(|t| *t <= started).max();
        let silent = newest.unwrap_or(t).saturating_sub(t);
        (silent.max(0) as Millis).saturating_sub(STALE_MS)
    }
}
