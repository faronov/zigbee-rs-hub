//! The pairings of an NCP's own sink (zigbee-rs) in the hub's store, in the
//! records of the hub's sink ([`crate::store`]), so that a change of the
//! radio takes them along: to a radio without a sink the hub's own one goes
//! on with them, to another zigbee-rs NCP they are written into its table.
//!
//! An NCP whose key export is locked does not give the keys: a secured
//! device then has no record, and asks for a new commissioning after the
//! change. It is never kept without its key.

use std::io;

use hub_coord::GpEvent;
use hub_coord::gp::{GpSinkRecord, GpdId};
use hub_store::Kv;
use zigbee_gp::sink::{DEFAULT_SINK_COUNTER_PERSIST_STRIDE as STRIDE, SinkEntry};

use crate::{convert, store};

/// Whose sink the records were last those of: [`HUB`] or an NCP's IEEE
/// address.
pub const OWNER: &str = "gp/owner";
/// [`OWNER`]: the hub's own sink.
pub const HUB: &str = "hub";

/// The records of [`OWNER`] for the NCP `ieee`.
fn owner(ieee: u64) -> String {
    format!("{ieee:016x}")
}

/// The stored pairings, and whether they are of another sink than the NCP
/// `ieee`'s: those it lacks are to be written into its table
/// ([`hub_coord::NetworkAdmin::gp_sink_put`]). With the same NCP a missing
/// device was removed there. `None`: the records are hidden.
pub fn to_hand_over(kv: &dyn Kv, ieee: u64) -> Option<Vec<GpSinkRecord>> {
    let entries = store::load(kv)?.entries;
    let same = kv.get(OWNER).is_some_and(|v| v == owner(ieee).as_bytes());
    Some(if same { Vec::new() } else { entries.iter().map(convert::keyed_record).collect() })
}

/// What the hub knows of the NCP's sink.
#[derive(Default)]
pub struct Mirror {
    entries: Vec<SinkEntry>,
    /// Records that could not be read: kept.
    unread: Vec<String>,
    /// Devices of the table without their key.
    keyless: Vec<GpdId>,
    owner: String,
    dirty: bool,
    ready: bool,
}

impl Mirror {
    /// The NCP's table as it is now. Keys the hub has for the same entries
    /// stay when the NCP does not give them.
    pub fn table(&mut self, kv: &dyn Kv, ieee: u64, table: &[GpSinkRecord]) {
        let Some(l) = store::load(kv) else { return };
        let mut known = l.entries;
        let same = kv.get(OWNER).is_some_and(|v| v == owner(ieee).as_bytes());
        self.unread = l.unread;
        self.owner = owner(ieee);
        self.entries.clear();
        self.keyless.clear();
        for r in table {
            let gpd = convert::sink_gpd_id(&r.gpd_id);
            let old = known.iter().position(|e| e.gpd_id.matches(&gpd)).map(|i| known.swap_remove(i));
            match (convert::entry(r), old) {
                (Some(e), _) => self.entries.push(e),
                (None, Some(old)) if convert::same_security(&old, r) => {
                    self.entries.extend(convert::entry(&GpSinkRecord { key: old.key, ..r.clone() }));
                }
                _ => self.keyless.push(r.gpd_id),
            }
        }
        // Not taken by the NCP (its table is full): kept for another one.
        if !same {
            self.unread.extend(known.iter().map(store::key));
        }
        self.dirty = true;
        self.ready = true;
    }

    /// Follows what the NCP's sink reports.
    pub fn event(&mut self, e: &GpEvent) {
        if !self.ready {
            return;
        }
        match e {
            GpEvent::Frame(f) => {
                // The counter as stored: it follows in steps.
                if f.security_level != 0
                    && let Some(e) = self.find(&f.gpd_id)
                    && f.frame_counter >= e.frame_counter.saturating_add(STRIDE)
                {
                    e.frame_counter = f.frame_counter;
                    self.dirty = true;
                }
            }
            GpEvent::Commissioned { record, .. } => {
                self.forget(&record.gpd_id);
                match convert::entry(record) {
                    Some(e) => self.entries.push(e),
                    None => self.keyless.push(record.gpd_id),
                }
            }
            GpEvent::Decommissioned { gpd_id } => self.forget(gpd_id),
            _ => {}
        }
    }

    fn find(&mut self, gpd: &GpdId) -> Option<&mut SinkEntry> {
        let gpd = convert::sink_gpd_id(gpd);
        self.entries.iter_mut().find(|e| e.gpd_id.matches(&gpd))
    }

    fn forget(&mut self, gpd: &GpdId) {
        let id = convert::sink_gpd_id(gpd);
        self.entries.retain(|e| !e.gpd_id.matches(&id));
        self.keyless.retain(|g| g != gpd);
        self.dirty = true;
    }

    /// Whether the NCP's sink has `gpd`. `None`: the table was not read yet.
    pub fn has(&self, gpd: &GpdId) -> Option<bool> {
        let id = convert::sink_gpd_id(gpd);
        let kept = self.entries.iter().any(|e| e.gpd_id.matches(&id));
        self.ready.then(|| kept || self.keyless.contains(gpd))
    }

    /// Whether [`Self::save`] has something to write.
    pub fn dirty(&self) -> bool {
        self.dirty
    }

    /// Writes what changed; counters every [`STRIDE`] frames.
    pub fn save(&mut self, kv: &mut dyn Kv) -> io::Result<()> {
        store::save(kv, &self.entries, &self.unread)?;
        if kv.get(OWNER).is_none_or(|v| v != self.owner.as_bytes()) {
            kv.put(OWNER, self.owner.as_bytes())?;
        }
        self.dirty = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::Mem as MemKv;

    const NCP: u64 = 0x1122;

    fn record(src: u32, level: u8, key: Option<[u8; 16]>, frame_counter: u32) -> GpSinkRecord {
        GpSinkRecord {
            gpd_id: GpdId::SrcId(src),
            device_id: 2,
            communication_mode: 2,
            group: 0x0B84,
            assigned_alias: 0xFFFF,
            flags: 1,
            security_level: level,
            key_type: if level == 0 { 0 } else { 4 },
            key,
            frame_counter,
            groupcast_radius: 0,
        }
    }

    fn stored(kv: &MemKv) -> Vec<(GpdId, Option<[u8; 16]>, u32)> {
        let e = store::load(kv).unwrap().entries;
        e.iter().map(|e| (convert::gpd_id(&e.gpd_id), e.key, e.frame_counter)).collect()
    }

    #[test]
    fn the_ncps_pairings_are_kept_for_the_next_radio() {
        let key = Some([7; 16]);
        let mut kv = MemKv::default();
        let mut m = Mirror::default();
        assert_eq!(m.has(&GpdId::SrcId(1)), None);
        m.table(&kv, NCP, &[record(1, 3, key, 100), record(2, 0, None, 9), record(3, 3, None, 5)]);
        m.save(&mut kv).unwrap();
        // Unsecured, and secured with its key; never without it.
        assert_eq!(stored(&kv), [(GpdId::SrcId(1), key, 100), (GpdId::SrcId(2), None, 0)]);
        assert_eq!(m.has(&GpdId::SrcId(3)), Some(true));
        assert_eq!(m.has(&GpdId::SrcId(4)), Some(false));
        // The same NCP lacks one: it was removed there.
        assert!(to_hand_over(&kv, NCP).unwrap().is_empty());
        // Another one gets them, with room for the counters not written.
        let over = to_hand_over(&kv, 0x3344).unwrap();
        assert_eq!((over.len(), over[0].key), (2, key));
        assert!(over[0].frame_counter >= 100 + STRIDE);
        // Presses: written every 64 frames, which the room above covers.
        let press = |frame_counter| {
            GpEvent::Frame(hub_coord::gp::GpFrame {
                origin: 1,
                result: 1,
                gpd_id: GpdId::SrcId(1),
                device_id: 2,
                command_id: 0x22,
                frame_counter,
                security_level: 3,
                key_type: 4,
                flags: 0,
                proxy_nwk: 0xFFFF,
                gpp_gpd_link: 0,
                rssi: 0,
                lqi: 0,
                payload: vec![],
            })
        };
        m.event(&press(99 + STRIDE));
        assert!(!m.dirty());
        m.event(&press(100 + STRIDE));
        m.save(&mut kv).unwrap();
        assert_eq!(stored(&kv)[0].2, 100 + STRIDE);
        // A locked export keeps what is known of the same key.
        m.table(&kv, NCP, &[record(1, 3, None, 164)]);
        m.save(&mut kv).unwrap();
        assert_eq!(stored(&kv), [(GpdId::SrcId(1), key, 164)]);
        // Commissioned again behind the lock: the old key is no longer it.
        let again = GpEvent::Commissioned {
            gpd_id: GpdId::SrcId(1),
            device_id: 2,
            flags: 0,
            record: record(1, 3, None, 1),
        };
        m.event(&again);
        m.save(&mut kv).unwrap();
        assert!(stored(&kv).is_empty());
    }
}
