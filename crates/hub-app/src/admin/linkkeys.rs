//! The link keys a restore left behind (`bkp/keys`).
//!
//! A radio may take fewer link keys with a restore than the backup has: the
//! zigbee-rs NCPs up to 0.1.13 stage 64, EmberZNet and Z-Stack fill their
//! key table. Those left ([`hub_coord::RestoreReport::keys_left`]) are kept
//! here from before the restore counts as done, so none is lost:
//!
//! - where the backend writes single keys ([`NetworkAdmin::link_key_batch`])
//!   a background job writes them, with a pause after each write (the NCP
//!   hears nothing while it stores its table), and reads the table back.
//!   What is missing is found in the NCP's table every time: a restart of
//!   the hub or the radio goes on with what is not there yet;
//! - every backup gets the keys the radio does not have
//!   ([`super::ocb::Export::add_link_keys`]): it is never poorer than the
//!   one that was restored;
//! - a device that joins anew, leaves or is removed drops its old key.
//!
//! An NCP that takes one key at a time stores it as "given by the host",
//! whatever it was: the entry stays, and with it the origin a backup states
//! (`provisioned_link_keys`).

use std::time::Instant;

use hub_coord::{BackupLinkKey, LeftKey, LinkKeyTable};

use super::*;

/// The record: network-scoped, in parts ([`kv::put_large`]).
pub(crate) const KEY: &str = "bkp/keys";
/// The job's kind.
pub(crate) const KIND: &str = "link_keys";
/// Format of the record.
const VERSION: u8 = 1;
/// Version, whether the radio has them all, extended PAN ID.
const HEAD: usize = 1 + 1 + 8;
/// IEEE, key, key sequence, state, origin, incoming frame counter.
const ENTRY: usize = 8 + 16 + 3 + 4;
/// Between two writes: the NCP misses polls while it stores its table (up
/// to 0.5 s on an ESP32-H2), with this pause two in a row at most.
const PAUSE: Duration = Duration::from_millis(if cfg!(test) { 2 } else { 1000 });
/// After a failure (the link, the NCP's flash).
const RETRY: Duration = Duration::from_millis(if cfg!(test) { 50 } else { 30_000 });
/// After the operator stopped the job, to have the radio for something else.
const STOPPED: Duration = Duration::from_secs(600);
/// How long keys to be written hold other jobs before the job runs.
const HOLD: Duration = Duration::from_secs(10);
/// Devices named in `network/info` at most.
const NAMED: usize = 50;
/// A key the radio refused in this many runs of the job is lost.
const REFUSALS: u8 = 3;
/// Keys refused in one run before it ends: the fault is the radio's.
const FAILURES: usize = 3;

struct Entry {
    left: LeftKey,
    /// The NCP has a key of the device.
    on_radio: bool,
    /// The NCP has no room for it, or takes no keys.
    lost: bool,
    /// The device was heard: next.
    first: bool,
    /// Runs of the job in which the radio refused it, other than for room.
    refused: u8,
    /// Refused in this run.
    skip: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Nothing to write.
    Idle,
    /// To be written since then.
    Due(Instant),
    /// The job runs.
    Writing,
    /// Tried again then.
    Later(Instant),
}

/// The keys of the running network, on the app thread, its jobs' and in
/// `network/info`.
pub struct LinkKeys {
    loaded: bool,
    ext_pan_id: [u8; 8],
    entries: Vec<Entry>,
    phase: Phase,
    names: Vec<([u8; 8], String)>,
}

/// Shared between them.
pub type Shared = Arc<Mutex<LinkKeys>>;

impl Default for LinkKeys {
    fn default() -> Self {
        Self { loaded: false, ext_pan_id: [0; 8], entries: Vec::new(), phase: Phase::Idle, names: Vec::new() }
    }
}

/// The API's ID of a device.
fn id_of(ieee: &[u8; 8]) -> String {
    hub_devices::hub::zigbee_id(u64::from_le_bytes(*ieee))
}

impl LinkKeys {
    fn set(&mut self, r: Record) {
        self.loaded = true;
        self.ext_pan_id = r.ext_pan_id;
        self.entries = r.keys.into_iter().map(|left| Entry { left, on_radio: r.done, lost: false, first: false, refused: 0, skip: false }).collect();
        self.names.clear();
        self.phase = Phase::Idle;
    }

    /// `(keys the radio has, all of them)`.
    fn count(&self) -> (usize, usize) {
        (self.entries.iter().filter(|e| e.on_radio).count(), self.entries.len())
    }

    /// The keys are being written, or are about to: the radio takes no
    /// other job meanwhile. `(written, all)`.
    pub fn holds(&self) -> Option<(usize, usize)> {
        match self.phase {
            Phase::Writing => Some(self.count()),
            Phase::Due(t) if t.elapsed() < HOLD => Some(self.count()),
            _ => None,
        }
    }

    /// The devices whose key is lost on this radio.
    pub fn lost(&self) -> Vec<[u8; 8]> {
        self.entries.iter().filter(|e| e.lost).map(|e| e.left.ieee).collect()
    }

    /// What the hub calls the devices of [`lost`](Self::lost).
    pub fn name(&mut self, names: Vec<([u8; 8], String)>) {
        self.names = names;
    }

    /// `link_keys` of `network/info` and of the restore's answer; `None`
    /// when the radio has every key, as its table says once more at the end.
    pub fn json(&self) -> Option<J> {
        let (written, total) = self.count();
        if total == 0 || (written == total && self.phase == Phase::Idle) {
            return None;
        }
        let lost = self.entries.iter().filter(|e| e.lost).count();
        let state = match self.phase {
            Phase::Due(_) | Phase::Writing => "writing",
            Phase::Later(_) => "waiting",
            Phase::Idle => "incomplete",
        };
        let devices: Vec<J> = self
            .entries
            .iter()
            .filter(|e| e.lost)
            .take(NAMED)
            .map(|e| {
                let mut d = json!({"id": id_of(&e.left.ieee)});
                if let Some((_, n)) = self.names.iter().find(|(i, _)| *i == e.left.ieee) {
                    d["name"] = n.as_str().into();
                }
                d
            })
            .collect();
        Some(json!({"state": state, "written": written, "total": total, "lost": lost, "lost_devices": devices}))
    }

    /// `ieee` was heard (a rejoin, an announcement, a poll): its key next.
    pub fn heard(&mut self, ieee: u64) {
        if self.phase == Phase::Idle {
            return;
        }
        let ieee = ieee.to_le_bytes();
        if let Some(e) = self.entries.iter_mut().find(|e| e.left.ieee == ieee) {
            e.first = true;
        }
    }

    /// `ieee` joined anew, left for good or was removed: the kept key is
    /// not its key any more. Its place in the NCP's table may be free.
    pub fn gone(&mut self, kv: &dyn KvStore, ieee: u64) {
        let ieee = ieee.to_le_bytes();
        // Before the first look at the record (the radio is not up yet).
        if !self.loaded {
            if let Some(mut r) = read(kv)
                && r.keys.iter().any(|k| k.ieee == ieee)
            {
                r.keys.retain(|k| k.ieee != ieee);
                store(kv, &r);
            }
            return;
        }
        let before = self.entries.len();
        self.entries.retain(|e| e.left.ieee != ieee);
        if self.entries.len() != before {
            self.save(kv);
        }
        // The NCP forgets a removed device a moment later.
        if self.phase == Phase::Idle && self.entries.iter().any(|e| e.lost) {
            self.phase = Phase::Later(Instant::now() + RETRY);
        }
    }

    fn save(&self, kv: &dyn KvStore) {
        let (written, total) = self.count();
        store(kv, &Record { ext_pan_id: self.ext_pan_id, done: written == total, keys: self.entries.iter().map(|e| e.left).collect() });
    }

    fn next(&self) -> Option<LeftKey> {
        let open = || self.entries.iter().filter(|e| !e.on_radio && !e.lost && !e.skip);
        open().find(|e| e.first).or_else(|| open().next()).map(|e| e.left)
    }

    /// What the NCP's table says.
    fn compare(&mut self, t: &LinkKeyTable) {
        for e in &mut self.entries {
            e.on_radio = t.known.contains(&e.left.ieee);
            // A key for a device the table has already needs no room.
            e.lost = !e.on_radio && (e.refused >= REFUSALS || (t.free == 0 && !t.unknown.contains(&e.left.ieee)));
        }
    }
}

/// The record.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Record {
    pub(crate) ext_pan_id: [u8; 8],
    /// The radio has every key: they stay for what the backups say.
    done: bool,
    pub(crate) keys: Vec<LeftKey>,
}

pub(crate) fn read(kv: &dyn KvStore) -> Option<Record> {
    let b = kv::with(kv, |s| kv::get_large(s, KEY))?;
    let Some((head, body)) = b.split_at_checked(HEAD).filter(|(h, b)| h[0] == VERSION && b.len() % ENTRY == 0) else {
        warn!("admin: the link keys a restore left ({} B) are unreadable", b.len());
        return None;
    };
    let keys = body.chunks_exact(ENTRY).filter_map(|e| {
        Some(LeftKey {
            ieee: e[..8].try_into().ok()?,
            link: BackupLinkKey {
                key: e[8..24].try_into().ok()?,
                key_seq: e[24],
                attrs: e[25],
                origin: e[26],
                tx_counter: 0,
                rx_floor: u32::from_le_bytes(e[27..31].try_into().ok()?),
            },
        })
    });
    Some(Record { ext_pan_id: head[2..].try_into().ok()?, done: head[1] != 0, keys: keys.collect() })
}

fn store(kv: &dyn KvStore, r: &Record) {
    let mut b = Vec::with_capacity(HEAD + ENTRY * r.keys.len());
    b.extend_from_slice(&[VERSION, u8::from(r.done)]);
    b.extend_from_slice(&r.ext_pan_id);
    for k in &r.keys {
        b.extend_from_slice(&k.ieee);
        b.extend_from_slice(&k.link.key);
        b.extend_from_slice(&[k.link.key_seq, k.link.attrs, k.link.origin]);
        b.extend_from_slice(&k.link.rx_floor.to_le_bytes());
    }
    let stored = kv::with(kv, |s| if r.keys.is_empty() { kv::delete_large(s, KEY) } else { kv::put_large(s, KEY, &b) });
    if let Err(e) = stored {
        warn!("admin: the link keys the radio does not have were not stored, a restart loses them: {e}");
    }
}

/// A restore of the network `ext_pan_id` left `keys`: kept, routers first
/// (`routers`, wire order), and written by the job that follows where the
/// backend can. The keys an earlier restore left are its no longer.
pub(crate) fn begin(shared: &Shared, net: &dyn NetworkAdmin, kv: &dyn KvStore, ext_pan_id: [u8; 8], mut keys: Vec<LeftKey>, routers: &hub_vecmap::VecSet<[u8; 8]>) {
    keys.sort_by_key(|k| !routers.contains(&k.ieee));
    let mut s = shared.lock().unwrap();
    s.set(Record { ext_pan_id, done: false, keys });
    s.save(kv);
    if s.entries.is_empty() {
        return;
    }
    if net.link_key_batch() == 0 {
        s.entries.iter_mut().for_each(|e| e.lost = true);
        warn!("admin: the radio took no link key of {} devices: they are kept for the backups", s.entries.len());
    } else {
        s.phase = Phase::Due(Instant::now());
        info!("admin: {} link keys left by the restore are written to the radio now", s.entries.len());
    }
}

/// The refusal of what needs the radio to itself while keys are written.
pub(crate) fn busy(shared: &Shared) -> Option<ApiError> {
    let (n, m) = shared.lock().unwrap().holds()?;
    Some(ApiError::new(
        "busy",
        format!("the restored link keys are being written to the radio: {n} of {m} keys written; ask again when they are, or stop the job link_keys (network/job/cancel)"),
    ))
}

/// The job: every key the NCP's table lacks, then the table once more.
fn write_missing(bg: &jobs::Bg, net: &dyn NetworkAdmin, shared: &Shared) -> Result<(), ApiError> {
    let Some(session) = net.admin_generation() else {
        return Err(ApiError::new("device_unavailable", "the radio's session is not ready"));
    };
    let failed = |e| ncp_error("link keys", e);
    let batch = net.link_key_batch();
    let mut failures = 0;
    shared.lock().unwrap().entries.iter_mut().for_each(|e| e.skip = false);
    // Written, but not in the table after it: once more, then later.
    for _ in 0..2 {
        shared.lock().unwrap().compare(&net.link_keys(session).map_err(failed)?);
        let mut wrote = false;
        loop {
            if bg.cancelled() {
                return Ok(());
            }
            let mut keys: Vec<LeftKey> = Vec::new();
            let more = {
                let mut s = shared.lock().unwrap();
                // Taken as written until the table is read again.
                while keys.len() < batch.max(1) {
                    let Some(k) = s.next() else { break };
                    if let Some(e) = s.entries.iter_mut().find(|e| e.left.ieee == k.ieee) {
                        e.on_radio = true;
                    }
                    keys.push(k);
                }
                s.next().is_some()
            };
            if keys.is_empty() {
                break;
            }
            wrote = true;
            let r = net.write_link_keys(session, &keys);
            let mut s = shared.lock().unwrap();
            let results = match r {
                Ok(r) => r,
                Err(e) => {
                    s.entries.iter_mut().filter(|e| keys.contains(&e.left)).for_each(|e| e.on_radio = false);
                    return Err(failed(e));
                }
            };
            // Before one of them ends the loop.
            for (k, r) in keys.iter().zip(&results) {
                if r.is_err()
                    && let Some(e) = s.entries.iter_mut().find(|e| e.left == *k)
                {
                    e.on_radio = false;
                }
            }
            for (k, r) in keys.iter().zip(results) {
                let Err(e) = r else { continue };
                // The older NCPs answer every failure as a full table: its
                // free places decide.
                if matches!(e.meaning(), CoordError::Backend { kind: Kind::TableFull, .. }) {
                    drop(s);
                    let t = net.link_keys(session).map_err(failed)?;
                    s = shared.lock().unwrap();
                    s.compare(&t);
                    if t.free == 0 {
                        break;
                    }
                }
                // The others first; this one again in the next run.
                if let Some(x) = s.entries.iter_mut().find(|x| x.left == *k) {
                    (x.skip, x.refused) = (true, x.refused.saturating_add(1));
                }
                failures += 1;
                if failures == FAILURES {
                    return Err(failed(e));
                }
            }
            let (n, m) = s.count();
            drop(s);
            bg.fraction((n * 1000 / m.max(1)) as u32);
            if more {
                std::thread::sleep(PAUSE);
            }
        }
        if !wrote {
            break;
        }
    }
    let t = net.link_keys(session).map_err(failed)?;
    let mut s = shared.lock().unwrap();
    s.compare(&t);
    if s.entries.iter().any(|e| !e.on_radio && !e.lost) {
        return Err(ApiError::new("failed", "the radio did not keep every link key"));
    }
    Ok(())
}

impl Admin {
    /// Once a second: starts the job that writes the keys a restore left,
    /// once the radio runs `network` (extended PAN ID, wire order) as the
    /// hub's own. After a start of the hub the record tells what a restore
    /// left; the job then finds out what the radio has.
    pub fn link_keys_tick(&mut self, net: &Arc<dyn NetworkAdmin>, records: &Arc<dyn Records>, network: Option<[u8; 8]>, out: Out) {
        let Some(network) = network else { return };
        {
            let mut s = self.link_keys.lock().unwrap();
            if !s.loaded {
                let r = read(&**records).unwrap_or_default();
                let done = r.done;
                s.set(r);
                if !done {
                    s.phase = Phase::Later(Instant::now());
                }
            }
            if s.entries.is_empty() {
                return;
            }
            // Another network runs now (formed, reset, adopted): the
            // backup of the one it replaced has its keys.
            if s.ext_pan_id != network {
                s.set(Record { ext_pan_id: network, ..Record::default() });
                s.save(&**records);
                return;
            }
            match s.phase {
                Phase::Due(_) => {}
                Phase::Later(t) if Instant::now() >= t => {}
                _ => return,
            }
            if net.link_key_batch() == 0 {
                s.entries.iter_mut().for_each(|e| e.lost = true);
                s.phase = Phase::Idle;
                return;
            }
        }
        let writes = self.link_keys.lock().unwrap().entries.len().div_ceil(net.link_key_batch()) as u32;
        let (shared, net, records) = (self.link_keys.clone(), net.clone(), records.clone());
        // A heavy job runs, or too little memory: the next tick.
        self.start_bg(
            KIND,
            1,
            (PAUSE + PAUSE / 3) * writes,
            out,
            INTERNAL_SESSION,
            0,
            Box::new(move |bg| {
                shared.lock().unwrap().phase = Phase::Writing;
                (bg.out())(JobOut::LinkKeys);
                let r = write_missing(bg, &*net, &shared);
                let mut s = shared.lock().unwrap();
                let (written, total) = s.count();
                // Its table has them, and it keeps their origin: nothing left
                // to remember.
                if net.link_key_batch() > 1 && r.is_ok() && !bg.cancelled() {
                    s.entries.retain(|e| !e.on_radio);
                }
                s.save(&*records);
                let lost = s.lost().len();
                s.phase = match &r {
                    Ok(()) if bg.cancelled() => Phase::Later(Instant::now() + STOPPED),
                    Ok(()) => Phase::Idle,
                    Err(_) => Phase::Later(Instant::now() + RETRY),
                };
                drop(s);
                (bg.out())(JobOut::LinkKeys);
                r?;
                if lost > 0 {
                    warn!("admin: the radio has no room for the link keys of {lost} devices: pair them again");
                }
                info!("admin: link keys of the restore: {written} of {total} on the radio");
                Ok(json!({"written": written, "total": total, "lost": lost}).to_string())
            }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hub_store::Store;

    fn key(n: u8) -> LeftKey {
        LeftKey {
            ieee: [n, 0, 0, 0, 0, 0, 0, 1],
            link: BackupLinkKey { key: [n; 16], key_seq: 1, attrs: 2, origin: 2, tx_counter: 0, rx_floor: 7 + u32::from(n) },
        }
    }

    #[test]
    fn the_record_keeps_every_field_and_goes_when_empty() {
        let kv = Mutex::new(Store::volatile());
        let r = Record { ext_pan_id: [9; 8], done: true, keys: (0..200).map(key).collect() };
        store(&kv, &r);
        assert_eq!(read(&kv), Some(r));
        store(&kv, &Record::default());
        assert_eq!(read(&kv), None);
        assert!(kv::with(&kv, |s| s.keys(KEY)).is_empty(), "no parts left");
    }

    /// Routers first, then the backup's order; a device that is heard goes
    /// before all of them; one that left is not written.
    #[test]
    fn the_order_of_the_keys() {
        struct Net;
        impl NetworkAdmin for Net {
            fn link_key_batch(&self) -> usize {
                1
            }
        }
        let kv = Mutex::new(Store::volatile());
        let shared = Shared::default();
        let routers = [key(3).ieee].into_iter().collect();
        begin(&shared, &Net, &kv, [9; 8], (0..5).map(key).collect(), &routers);
        let mut s = shared.lock().unwrap();
        assert_eq!(s.holds(), Some((0, 5)));
        s.heard(u64::from_le_bytes(key(4).ieee));
        s.gone(&kv, u64::from_le_bytes(key(0).ieee));
        let mut order = Vec::new();
        while let Some(k) = s.next() {
            order.push(k.ieee[0]);
            s.entries.iter_mut().find(|e| e.left == k).unwrap().on_radio = true;
        }
        assert_eq!(order, [4, 3, 1, 2]);
        assert_eq!(read(&kv).unwrap().keys.len(), 4, "the record without the one that left");
    }
}
