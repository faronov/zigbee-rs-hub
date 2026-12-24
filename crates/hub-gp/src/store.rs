//! The sink's records in the hub's store, network-scoped as the devices':
//! one per GPD and the shared GPD key.
//!
//! | Key | Value |
//! |---|---|
//! | `gp/s/<device id>` | version, flags, the Sink Table entry (with the GPD's key and its frame counter) |
//! | `gp/key` | the network's shared GPD group key ([`SHARED_KEY`]) |
//!
//! `bnd/gps` ([`GP_SINK_MARK`]) is written with the first of them: without
//! it an older hub ran on the store since, and they are deleted unused.
//!
//! They hold keys: nothing here is logged, and the device records and the
//! API never carry them.
//!
//! A GPD's frame counter is written as the sink's counter policy says
//! (`zigbee_gp::counter`): exactly for the presses of a switch, within a
//! budget, and every 64 frames for reports; the sink skips ahead
//! by as much when it is restored, so nothing is accepted twice.

use std::io;

use hub_store::kv::GP_SINK_MARK;
use hub_store::{Gate, Kv};
use log::warn;
use zigbee_gp::sink::{MAX_SINK_ENTRY_ENCODED_LEN, SinkEntry};

use crate::convert;

/// Records of the paired GPDs.
pub const ENTRIES: &str = "gp/s/";
/// The shared GPD group key.
pub const SHARED_KEY: &str = "gp/key";

const VERSION: u8 = 1;
/// The counter was written exactly.
const EXACT: u8 = 0x01;

/// The record of `e`.
pub fn key(e: &SinkEntry) -> String {
    format!("{ENTRIES}{}", convert::gpd_id(&e.gpd_id).device_id())
}

/// The record of `e`: the frame counter is the one the sink last asked to
/// be stored, not the live one (an unsecured GPD's MAC sequence number is
/// not kept).
fn encode(e: &SinkEntry) -> Option<Vec<u8>> {
    let mut v = vec![0; 2 + MAX_SINK_ENTRY_ENCODED_LEN];
    v[0] = VERSION;
    v[1] = u8::from(e.counter_exact()) * EXACT;
    let n = if e.security_level.is_protected() {
        e.encode_stored(&mut v[2..])
    } else {
        let mut e = e.clone();
        e.frame_counter = 0;
        e.encode(&mut v[2..])
    }
    .ok()?;
    v.truncate(2 + n);
    Some(v)
}

fn decode(v: &[u8]) -> Option<SinkEntry> {
    let [VERSION, flags, entry @ ..] = v else {
        return None;
    };
    let (e, n) = SinkEntry::decode(entry).ok()?;
    (n == entry.len()).then(|| e.with_counter_exact(flags & EXACT != 0))
}

/// What is stored.
#[derive(Default)]
pub struct Loaded {
    /// The GPDs.
    pub entries: Vec<SinkEntry>,
    /// Keys of the records that could not be read (kept as they are).
    pub unread: Vec<String>,
    /// The shared GPD group key.
    pub shared: Option<[u8; 16]>,
    /// Records an older hub left behind: the next [`save`] deletes them.
    pub stale: bool,
}

/// Marks the records as this hub's.
pub fn mark(kv: &mut dyn Kv) -> io::Result<()> {
    kv.put(GP_SINK_MARK, b"{}")
}

/// Reads the records. `None`: they are hidden.
pub fn load(kv: &dyn Kv) -> Option<Loaded> {
    if kv.gate() == Gate::Closed {
        return None;
    }
    let mut l = Loaded::default();
    let keys = kv.keys(ENTRIES);
    let shared = kv.get(SHARED_KEY);
    if kv.get(GP_SINK_MARK).is_none() {
        l.stale = !keys.is_empty() || shared.is_some();
        if l.stale {
            warn!("gp: an older hub ran on these records: {} paired devices are not restored, pair them again", keys.len());
        }
        return Some(l);
    }
    l.shared = shared.and_then(|k| k.try_into().ok());
    for k in keys {
        match kv.get(&k).as_deref().and_then(decode) {
            Some(e) => l.entries.push(e),
            None => {
                warn!("gp: the stored record {k} cannot be read: kept, its device is not paired");
                l.unread.push(k);
            }
        }
    }
    Some(l)
}

/// Writes what changed of `entries` and deletes the records of the GPDs
/// that are gone, except those in `unread`.
pub fn save(kv: &mut dyn Kv, entries: &[SinkEntry], unread: &[String]) -> io::Result<()> {
    if kv.get(GP_SINK_MARK).is_none() {
        // An older hub's leftovers go before the mark that would make them
        // valid.
        for k in kv.keys(ENTRIES) {
            kv.delete(&k)?;
        }
        if kv.get(SHARED_KEY).is_some() {
            kv.delete(SHARED_KEY)?;
        }
        if !entries.is_empty() {
            mark(kv)?;
        }
    }
    let mut gone = kv.keys(ENTRIES);
    gone.retain(|k| !unread.contains(k));
    let mut result = Ok(());
    for e in entries {
        let k = key(e);
        gone.retain(|g| *g != k);
        let Some(v) = encode(e) else { continue };
        if kv.get(&k).is_none_or(|old| old != v) {
            result = result.and(kv.put(&k, &v));
        }
    }
    for k in gone {
        result = result.and(kv.delete(&k));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use zigbee_gp::types::{GpdId, KeyType, SecurityLevel};

    fn entry(level: SecurityLevel, counter: u32, exact: bool) -> SinkEntry {
        let mut e = SinkEntry::new(GpdId::SrcId(0x1234_5678));
        if level.is_protected() {
            e.security_level = level;
            e.key_type = KeyType::IndividualKey;
            e.key = Some([0xC0; 16]);
        } else {
            e.mac_seq_cap = true;
        }
        e.frame_counter = counter;
        e.with_counter_exact(exact)
    }

    /// The sink skips a report's counter ahead at every start. That is not
    /// what it accepted, so the record stays as it was: else a quiet device
    /// would fall behind with every restart.
    #[test]
    fn a_restart_does_not_move_a_stored_counter() {
        let mut v = encode(&entry(SecurityLevel::Encrypted, 1000, false)).unwrap();
        for _ in 0..3 {
            let mut sink = zigbee_gp::sink::Sink::<1, 4>::new(convert::sink_config(0x0B84));
            sink.restore(decode(&v).unwrap()).unwrap();
            assert!(sink.entries()[0].frame_counter > 1000);
            let again = encode(&sink.entries()[0]).unwrap();
            assert!(again == v);
            v = again;
        }
    }

    #[test]
    fn a_record_reads_back() {
        let e = entry(SecurityLevel::FullCounterMic, 77, true);
        let v = encode(&e).unwrap();
        let d = decode(&v).unwrap();
        assert_eq!((d.gpd_id, d.key, d.frame_counter, d.counter_exact()), (e.gpd_id, e.key, 77, true));
        assert!(decode(&v[..v.len() - 1]).is_none(), "cut short");
        assert!(decode(&[]).is_none());
    }
}
