//! Key/value access to the hub's own records (device registry, last
//! values, groups, automations, settings), independent of the coordinator
//! backend that owns the journal.
//!
//! A ZRHP image shares one journal and one lock with the NCP lifecycle
//! (`hub_ncp::Hub` implements [`KvStore`]); other backends use
//! `Mutex<Store>`.
//!
//! Records are classified by key ([`scope`], `docs/coordinator-boundary.md`
//! §2.7). Network-scoped records belong to the network named by the
//! ownership tag ([`OWNER_KEY`]); while they belong to another backend or
//! network, the store's [`Gate`] hides them and refuses their writes
//! ([`Guarded`]), so nothing (a registry sweep included) deletes them.

use std::io;
use std::sync::Mutex;

use crate::{JournalStats, Store};

/// Key of the ownership tag: which backend and network the network-scoped
/// records belong to.
pub const OWNER_KEY: &str = "hub/owner";
/// What a record belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// The network of the ownership tag: `dev/`, `st/`, `grp/`, `bnd/`,
    /// `gpb/` (Green Power bindings), `auto/` (rules name device IDs), `ota/d/`, `bkp/last`, `removed`
    /// (devices the operator removed).
    Network,
    /// The hub, whatever the network: everything else (`udef/`, `usrc/`,
    /// `cfg/tz`, `cfg/tz_name`, `cfg/ntp`, `cfg/catalog`, `cfg/report`, `ota/cfg`,
    /// [`OWNER_KEY`], `hub/restoring` (an interrupted restore's marker),
    /// `bkp/replaced/` and `bkp/replaced`: the backups of networks the
    /// operator replaced and their order, written whatever the gate).
    Hub,
    /// The coordinator backend: `cfg/tx_power`, `zrhp/`, `ezsp/`, `znp/`.
    Backend,
}

/// Network-scoped prefixes (a trailing `/`) and keys (`bkp/last/`: the
/// parts of a large last backup, [`put_large`]).
const NETWORK: &[&str] = &["dev/", "st/", "grp/", "bnd/", "gpb/", "auto/", "ota/d/", "bkp/last", "bkp/last/", "bkp/fuller", "bkp/fuller/", "removed"];
const BACKEND: &[&str] = &["cfg/tx_power", "zrhp/", "ezsp/", "znp/"];

fn listed(key: &str, list: &[&str]) -> bool {
    list.iter().any(|p| if p.ends_with('/') { key.starts_with(p) } else { key == *p })
}

/// The scope of `key`.
pub fn scope(key: &str) -> Scope {
    if listed(key, NETWORK) {
        Scope::Network
    } else if listed(key, BACKEND) {
        Scope::Backend
    } else {
        Scope::Hub
    }
}

/// Whether `kv` holds network-scoped records.
pub fn has_network_records(kv: &dyn Kv) -> bool {
    NETWORK.iter().any(|p| kv.keys(p).iter().any(|k| scope(k) == Scope::Network))
}

/// Access to the network-scoped records.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Gate {
    /// Readable and writable.
    #[default]
    Open,
    /// Readable, not writable (an NCP-held network not verified yet).
    ReadOnly,
    /// Neither visible nor writable (another backend's or network's).
    Closed,
}

/// Records under one lock. Values are read from the store when asked for
/// (a store keeps only short ones in RAM): read one at a time, and compare
/// with [`Kv::holds`].
pub trait Kv {
    /// The value of `key`; `None` too when it cannot be read.
    fn get(&self, key: &str) -> Option<Vec<u8>>;
    /// The value of `key`, or that it cannot be read. For whoever writes
    /// something else if there is none.
    fn read(&self, key: &str) -> io::Result<Option<Vec<u8>>> {
        Ok(self.get(key))
    }
    /// Keys starting with `prefix`, ascending.
    fn keys(&self, prefix: &str) -> Vec<String>;
    /// Whether `key` holds `value` (a store answers without reading it).
    fn holds(&self, key: &str, value: &[u8]) -> bool {
        self.get(key).as_deref() == Some(value)
    }
    /// Store `value` under `key` (skipped when identical).
    fn put(&mut self, key: &str, value: &[u8]) -> io::Result<()>;
    /// [`Kv::put`] of a value whose write frees `freed` bytes of other
    /// values deleted right after it (the previous parts of a value in
    /// parts, [`put_large`]): a full store takes it as if it replaced them.
    fn put_freeing(&mut self, key: &str, value: &[u8], freed: usize) -> io::Result<()> {
        let _ = freed;
        self.put(key, value)
    }
    /// Remove `key`.
    fn delete(&mut self, key: &str) -> io::Result<()>;
    /// Access to the network-scoped records.
    fn gate(&self) -> Gate {
        Gate::Open
    }
}

/// `kv` behind a [`Gate`]: network-scoped records are hidden when it is
/// closed, and their writes and deletes fail unless it is open.
pub struct Guarded<'a> {
    kv: &'a mut dyn Kv,
    gate: Gate,
}

impl<'a> Guarded<'a> {
    /// `kv` behind `gate`.
    pub fn new(kv: &'a mut dyn Kv, gate: Gate) -> Self {
        Self { kv, gate }
    }

    fn hidden(&self, key: &str) -> bool {
        self.gate == Gate::Closed && scope(key) == Scope::Network
    }

    fn writable(&self, key: &str) -> io::Result<()> {
        if self.gate != Gate::Open && scope(key) == Scope::Network {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "read-only network record"));
        }
        Ok(())
    }
}

impl Kv for Guarded<'_> {
    fn get(&self, key: &str) -> Option<Vec<u8>> {
        if self.hidden(key) { None } else { self.kv.get(key) }
    }
    fn read(&self, key: &str) -> io::Result<Option<Vec<u8>>> {
        if self.hidden(key) { Ok(None) } else { self.kv.read(key) }
    }
    fn keys(&self, prefix: &str) -> Vec<String> {
        let mut keys = self.kv.keys(prefix);
        keys.retain(|k| !self.hidden(k));
        keys
    }
    fn holds(&self, key: &str, value: &[u8]) -> bool {
        !self.hidden(key) && self.kv.holds(key, value)
    }
    fn put(&mut self, key: &str, value: &[u8]) -> io::Result<()> {
        self.writable(key)?;
        self.kv.put(key, value)
    }
    fn put_freeing(&mut self, key: &str, value: &[u8], freed: usize) -> io::Result<()> {
        self.writable(key)?;
        self.kv.put_freeing(key, value, freed)
    }
    fn delete(&mut self, key: &str) -> io::Result<()> {
        self.writable(key)?;
        self.kv.delete(key)
    }
    fn gate(&self) -> Gate {
        self.gate
    }
}

/// A shared store: every call holds its lock once.
pub trait KvStore: Send + Sync {
    /// Run `f` with the records locked.
    fn with_kv(&self, f: &mut dyn FnMut(&mut dyn Kv));
    /// Journal occupancy.
    fn stats(&self) -> JournalStats;
}

/// The value of `key` in `store` (one lock).
#[inline(never)]
pub fn get(store: &dyn KvStore, key: &str) -> Option<Vec<u8>> {
    with(store, |s| s.get(key))
}

/// The keys starting with `prefix`, ascending, with their values (all of
/// them read at once).
#[inline(never)]
pub fn records(kv: &dyn Kv, prefix: &str) -> Vec<(String, Vec<u8>)> {
    kv.keys(prefix).into_iter().filter_map(|k| Some((k.clone(), kv.get(&k)?))).collect()
}

#[cfg(feature = "held-here")]
std::thread_local! {
    /// [`with`] calls running on this thread.
    static HELD: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Counts a [`with`] call on this thread while it runs.
#[cfg(feature = "held-here")]
struct Held;

#[cfg(feature = "held-here")]
impl Held {
    fn enter() -> Self {
        HELD.with(|h| h.set(h.get() + 1));
        Self
    }
}

#[cfg(feature = "held-here")]
impl Drop for Held {
    fn drop(&mut self) {
        HELD.with(|h| h.set(h.get().saturating_sub(1)));
    }
}

/// Whether this thread is inside [`with`] (it holds a store's lock: a
/// second call would wait for itself).
#[cfg(feature = "held-here")]
pub fn held_here() -> bool {
    HELD.with(|h| h.get() > 0)
}

/// [`KvStore::with_kv`] returning a value.
pub fn with<S: KvStore + ?Sized, R>(store: &S, f: impl FnOnce(&mut dyn Kv) -> R) -> R {
    #[cfg(feature = "held-here")]
    let _held = Held::enter();
    let mut f = Some(f);
    let mut out = None;
    store.with_kv(&mut |kv| {
        if let Some(f) = f.take() {
            out = Some(f(kv));
        }
    });
    out.expect("KvStore::with_kv must call its closure")
}

/// Values longer than this are stored in parts ([`put_large`]).
pub const PART: usize = 3584;

/// First byte of the index of a value stored in parts (never `{`).
const PARTS: u8 = 0xBA;

/// A large value's index: `[PARTS, generation, parts u16, length u32,
/// FNV-1a u32]`.
fn parts_index(v: &[u8]) -> Option<(u8, usize, usize, u32)> {
    let [PARTS, g, n0, n1, l0, l1, l2, l3, h0, h1, h2, h3] = *v else { return None };
    Some((g, usize::from(u16::from_le_bytes([n0, n1])), u32::from_le_bytes([l0, l1, l2, l3]) as usize, u32::from_le_bytes([h0, h1, h2, h3])))
}

fn fnv32(b: &[u8]) -> u32 {
    b.iter().fold(0x811C_9DC5, |h, x| (h ^ u32::from(*x)).wrapping_mul(0x0100_0193))
}

fn part_key(key: &str, generation: u8, i: usize) -> String {
    format!("{key}/{generation}/{i}")
}

/// Stores `value` under `key`; one longer than [`PART`] as parts
/// `key/<generation>/<i>` and then, under `key`, an index naming them, so
/// that no value the journal holds is larger than a sector and its
/// reserve (twice its largest value) stays small however large the value
/// (a network backup grows ~100 B per device). The new parts are written
/// before the index that names them and the previous ones deleted after
/// it: a power cut leaves the old value or the new one. Parts no index
/// names are deleted.
#[inline(never)]
pub fn put_large(s: &mut dyn Kv, key: &str, value: &[u8]) -> io::Result<()> {
    let old_value = s.get(key);
    let old = old_value.as_deref().and_then(parts_index);
    // What the previous value frees under other keys once it is replaced
    // (the journal counts a value replaced under the same key): its parts,
    // or a whole value the index of new parts replaces. A full store takes
    // a value no larger, in parts or not.
    let (parts, whole) = match old {
        Some((_, _, len, _)) => (len, 0),
        None => (0, old_value.as_ref().map_or(0, Vec::len)),
    };
    drop(old_value);
    let mut generation = None;
    if value.len() <= PART {
        s.put_freeing(key, value, parts)?;
    } else {
        let hash = fnv32(value);
        let g = match old {
            Some((_, _, len, h)) if len == value.len() && h == hash => return Ok(()),
            Some((g, ..)) => g.wrapping_add(1),
            None => 0,
        };
        if let Err(e) = put_parts(s, key, g, value, hash, parts + whole) {
            // Refused part way (a full store): the parts written go too.
            for k in s.keys(&format!("{key}/{g}/")) {
                let _ = s.delete(&k);
            }
            return Err(e);
        }
        generation = Some(g);
    }
    let mine = generation.map(|g| format!("{key}/{g}/"));
    for k in s.keys(&format!("{key}/")) {
        if mine.as_deref().is_none_or(|m| !k.starts_with(m)) {
            s.delete(&k)?;
        }
    }
    Ok(())
}

/// The value of `key` stored by [`put_large`] (`None` also when a part is
/// missing or does not match the index).
pub fn get_large(s: &dyn Kv, key: &str) -> Option<Vec<u8>> {
    read_large(s, key).unwrap_or_else(|e| {
        log::warn!("host store: {key}: {e}");
        None
    })
}

/// [`get_large`], or that it cannot be read now ([`Kv::read`]).
#[inline(never)]
pub fn read_large(s: &dyn Kv, key: &str) -> io::Result<Option<Vec<u8>>> {
    let Some(v) = s.read(key)? else { return Ok(None) };
    let Some((generation, n, len, hash)) = parts_index(&v) else { return Ok(Some(v)) };
    let mut out = Vec::new();
    for i in 0..n {
        let Some(part) = s.read(&part_key(key, generation, i))? else { return Ok(None) };
        out.extend_from_slice(&part);
    }
    Ok((out.len() == len && fnv32(&out) == hash).then_some(out))
}

/// Deletes `key` and its parts ([`put_large`]).
/// The parts of `value` (generation `g`), then its index.
fn put_parts(s: &mut dyn Kv, key: &str, g: u8, value: &[u8], hash: u32, mut freed: usize) -> io::Result<()> {
    let mut n = 0u16;
    for part in value.chunks(PART) {
        s.put_freeing(&part_key(key, g, n.into()), part, freed)?;
        freed = freed.saturating_sub(part.len());
        n += 1;
    }
    let [n0, n1] = n.to_le_bytes();
    let [l0, l1, l2, l3] = (value.len() as u32).to_le_bytes();
    let [h0, h1, h2, h3] = hash.to_le_bytes();
    s.put(key, &[PARTS, g, n0, n1, l0, l1, l2, l3, h0, h1, h2, h3])
}

pub fn delete_large(s: &mut dyn Kv, key: &str) -> io::Result<()> {
    s.delete(key)?;
    for k in s.keys(&format!("{key}/")) {
        s.delete(&k)?;
    }
    Ok(())
}

impl Kv for Store {
    fn get(&self, key: &str) -> Option<Vec<u8>> {
        self.kv_get(key)
    }
    fn read(&self, key: &str) -> io::Result<Option<Vec<u8>>> {
        self.kv_read(key)
    }
    fn keys(&self, prefix: &str) -> Vec<String> {
        self.kv_keys(prefix)
    }
    fn holds(&self, key: &str, value: &[u8]) -> bool {
        self.kv_holds(key, value)
    }
    fn put(&mut self, key: &str, value: &[u8]) -> io::Result<()> {
        self.kv_put(key, value)
    }
    fn put_freeing(&mut self, key: &str, value: &[u8], freed: usize) -> io::Result<()> {
        self.kv_put_freeing(key, value, freed)
    }
    fn delete(&mut self, key: &str) -> io::Result<()> {
        self.kv_delete(key)
    }
}

impl KvStore for Mutex<Store> {
    fn with_kv(&self, f: &mut dyn FnMut(&mut dyn Kv)) {
        f(&mut *self.lock().unwrap_or_else(|p| p.into_inner()));
    }
    fn stats(&self) -> JournalStats {
        self.lock().unwrap_or_else(|p| p.into_inner()).stats()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutex_store_round_trip() {
        let store = Mutex::new(Store::volatile());
        with(&store, |kv| {
            kv.put("a/1", b"x").unwrap();
            kv.put("a/2", b"y").unwrap();
            kv.put("b/1", b"z").unwrap();
            kv.delete("a/1").unwrap();
        });
        let dyn_store: &dyn KvStore = &store;
        let keys: Vec<String> = with(dyn_store, |kv| kv.keys("a/"));
        assert_eq!(keys, ["a/2"]);
        assert_eq!(with(&store, |kv| kv.get("b/1")), Some(b"z".to_vec()));
    }

    /// A value larger than a part is stored in parts, read back whole,
    /// and replaced without leaving parts behind; a power cut before its
    /// index leaves the previous value.
    #[test]
    fn large_values_are_stored_in_parts() {
        let mut s = Store::volatile();
        let big = |n: usize, seed: u8| (0..n).map(|i| (i as u8).wrapping_mul(seed)).collect::<Vec<u8>>();
        let a = big(3 * PART + 10, 7);
        put_large(&mut s, "bkp/last", &a).unwrap();
        assert_eq!(s.kv_keys("bkp/last/"), ["bkp/last/0/0", "bkp/last/0/1", "bkp/last/0/2", "bkp/last/0/3"]);
        assert!(s.kv_keys("bkp/last").iter().all(|k| s.kv_get(k).unwrap().len() <= PART));
        assert_eq!(get_large(&s, "bkp/last"), Some(a.clone()));
        let writes = s.stats().appended;
        put_large(&mut s, "bkp/last", &a).unwrap();
        assert_eq!(s.stats().appended, writes, "unchanged: nothing written");
        let b = big(PART + 1, 11);
        put_large(&mut s, "bkp/last", &b).unwrap();
        assert_eq!(s.kv_keys("bkp/last/"), ["bkp/last/1/0", "bkp/last/1/1"]);
        assert_eq!(get_large(&s, "bkp/last"), Some(b.clone()));
        // Cut after the parts, before the index: the old value, and the
        // stray parts go with the next write.
        s.kv_put("bkp/last/2/0", &a[..PART]).unwrap();
        assert_eq!(get_large(&s, "bkp/last"), Some(b.clone()));
        put_large(&mut s, "bkp/last", b"{}").unwrap();
        assert_eq!((s.kv_keys("bkp/last/"), get_large(&s, "bkp/last")), (vec![], Some(b"{}".to_vec())));
        // A part that does not match: no value.
        put_large(&mut s, "bkp/last", &a).unwrap();
        s.kv_put("bkp/last/0/1", b"x").unwrap();
        assert_eq!(get_large(&s, "bkp/last"), None);
        delete_large(&mut s, "bkp/last").unwrap();
        assert!(s.kv_keys("bkp/last").is_empty());
        assert_eq!(scope("bkp/last/3/1"), Scope::Network);
    }

    /// On a full store a value in parts is rewritten as long as it is no
    /// larger than the one it replaces (its parts count as freed) and both
    /// fit outside the reserve until the old one goes; else it is refused,
    /// the previous one stays and no part of the new one is left.
    #[test]
    fn a_full_store_takes_a_large_value_no_larger_than_the_last() {
        let open = || Store::open(Box::new(crate::MemFlash::new(32, 4096))).unwrap();
        let mut s = open();
        let big = |n: usize, seed: u8| (0..n).map(|i| (i as u8).wrapping_mul(seed) ^ seed).collect::<Vec<u8>>();
        let fill = |s: &mut Store, from: u32| {
            let mut i = from;
            while s.kv_put(&format!("dev/{i:05}"), &big(260, i as u8)).is_ok() {
                i += 1;
                assert!(i < from + 1000, "never full");
            }
            assert!(s.stats().refusing, "full after {i} records");
            i
        };
        put_large(&mut s, "bkp/last", &big(9000, 3)).unwrap();
        let n = fill(&mut s, 0);
        for (len, seed) in [(9000, 5), (9000, 6), (6000, 7), (6000, 8)] {
            put_large(&mut s, "bkp/last", &big(len, seed)).unwrap_or_else(|e| panic!("{len} B: {e}"));
            assert_eq!(get_large(&s, "bkp/last"), Some(big(len, seed)), "{len} B");
        }
        fill(&mut s, n);
        let e = put_large(&mut s, "bkp/last", &big(9000, 9)).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::StorageFull, "larger than the last");
        assert_eq!(get_large(&s, "bkp/last"), Some(big(6000, 8)), "the last one stays");
        assert_eq!(s.keys("bkp/last/").len(), 2, "{:?}", s.keys("bkp/last/"));

        let mut s = open();
        put_large(&mut s, "bkp/last", &big(20_000, 3)).unwrap();
        fill(&mut s, 0);
        let e = put_large(&mut s, "bkp/last", &big(20_000, 4)).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::StorageFull, "both would take the reserve");
        assert_eq!(get_large(&s, "bkp/last"), Some(big(20_000, 3)));
        assert!(s.keys("bkp/last/").iter().all(|k| k.starts_with("bkp/last/0/")), "{:?}", s.keys("bkp/last/"));

        // A whole value replaced by one under the same key is counted once.
        let mut s = open();
        put_large(&mut s, "bkp/last", &big(1500, 3)).unwrap();
        fill(&mut s, 0);
        let e = put_large(&mut s, "bkp/last", &big(3000, 4)).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::StorageFull, "twice the last");
        put_large(&mut s, "bkp/last", &big(1500, 5)).unwrap();
        assert_eq!(get_large(&s, "bkp/last"), Some(big(1500, 5)));
        assert!(s.stats().fill_pct() <= 100, "{}", s.stats().fill_pct());
    }

    #[test]
    fn key_scopes_follow_the_design_table() {
        for k in ["dev/zb:1", "st/zb:1", "grp/0001", "bnd/zb:1", "gpb/00000001", "auto/r1", "ota/d/zb:1", "bkp/last", "removed"] {
            assert_eq!(scope(k), Scope::Network, "{k}");
        }
        for k in ["udef/a", "usrc/a", "cfg/tz", "cfg/tz_name", "cfg/ntp", "cfg/catalog", "cfg/report", "ota/cfg", OWNER_KEY, "bkp/lastx", "bkp/replaced", "bkp/replaced/eeeeeeeeeeeeeeee", "devx"] {
            assert_eq!(scope(k), Scope::Hub, "{k}");
        }
        for k in ["cfg/tx_power", "zrhp/x", "ezsp/x", "znp/x"] {
            assert_eq!(scope(k), Scope::Backend, "{k}");
        }
    }

    #[test]
    fn the_gate_hides_and_protects_network_records() {
        let mut store = Store::volatile();
        for k in ["bkp/lastx", "udef/a", "cfg/tx_power"] {
            store.kv_put(k, b"v").unwrap();
        }
        assert!(!has_network_records(&store));
        store.kv_delete("bkp/lastx").unwrap();
        for k in ["dev/zb:1", "st/zb:1"] {
            store.kv_put(k, b"v").unwrap();
            assert!(has_network_records(&store));
        }
        let before = store.state().clone();
        let keys = |kv: &dyn Kv, p: &str| records(kv, p).into_iter().map(|(k, _)| k).collect::<Vec<_>>();
        let denied = |r: io::Result<()>| r.is_err_and(|e| e.kind() == io::ErrorKind::PermissionDenied);

        let mut closed = Guarded::new(&mut store, Gate::Closed);
        assert_eq!(closed.gate(), Gate::Closed);
        assert_eq!(closed.get("dev/zb:1"), None);
        assert_eq!(keys(&closed, ""), ["cfg/tx_power", "udef/a"]);
        assert_eq!(keys(&closed, "dev/"), Vec::<String>::new());
        assert!(denied(closed.put("dev/zb:2", b"v")) && denied(closed.delete("st/zb:1")));
        closed.put(OWNER_KEY, b"x").unwrap();
        closed.delete(OWNER_KEY).unwrap();
        assert_eq!(store.state(), &before, "behind a closed gate only the hub's own records change");

        let mut ro = Guarded::new(&mut store, Gate::ReadOnly);
        assert_eq!(ro.get("dev/zb:1").as_deref(), Some(&b"v"[..]));
        assert_eq!(keys(&ro, "dev/"), ["dev/zb:1"]);
        assert!(denied(ro.put("dev/zb:1", b"w")) && denied(ro.delete("dev/zb:1")));
        ro.put("udef/b", b"v").unwrap();

        let mut open = Guarded::new(&mut store, Gate::Open);
        open.delete("dev/zb:1").unwrap();
        assert_eq!(store.kv_get("dev/zb:1"), None);
        assert_eq!(store.kv_get("udef/b").as_deref(), Some(&b"v"[..]));
    }

    #[test]
    fn a_small_volatile_store_keeps_records_until_it_compacts() {
        let mut store = Store::volatile_sectors(8);
        assert!(store.is_volatile());
        // More than its 32 KiB over time: compaction keeps the live records.
        for i in 0..200u32 {
            store.kv_put(&format!("st/zb:{}", i % 4), &[i as u8; 300]).unwrap();
        }
        assert_eq!(store.kv_get("st/zb:3"), Some(vec![199u8; 300]));
    }

}
