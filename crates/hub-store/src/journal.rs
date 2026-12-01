//! Log-structured host store journal (spec 3.4, 8.8).
//!
//! The region is a ring of sectors (128 KiB = 32 × 4 KiB in `hubdata`).
//! Every sector starts with a header `{magic "ZHJ1", u32 seq, u32 reserved,
//! u32 crc32c}`; records follow back to back:
//!
//! ```text
//! u16 len | u8 type | u8 commit | payload[len] | u32 crc32c(len, type, payload) | pad to 4
//! ```
//!
//! A record is programmed with `commit = 0xFF`, read back and checked, and
//! only then committed by clearing the commit byte to `0x00` (a NOR write
//! can only clear bits). A power cut leaves either no record, an
//! uncommitted one or one with a bad CRC; recovery ignores it and the next
//! append opens a fresh sector.
//!
//! State = the newest complete snapshot (`SNAP_BEGIN{snap_gen}` … `SNAP_END{snap_gen,
//! count}`) plus the delta records after it. When more than half of the ring
//! is live, a new snapshot is written into fresh sectors; the previous one
//! stays valid until the new `SNAP_END` is committed, and only sectors older
//! than the newest complete snapshot are erased (lazily, when reused). This
//! is the two-generation snapshot + append discipline of the NCP journals.
//!
//! Key/value values are not kept in RAM (but short ones): the state holds
//! where each value's parts are in live sectors, with its length and hash,
//! and [`Journal::kv_read`] reads it back. A compaction reads the values
//! back one at a time (checked against their hash) into the new snapshot;
//! the old locations stay valid until its `SNAP_END` is committed (live
//! sectors are never erased). A value that cannot be read is left out of
//! the snapshot (and logged) instead of stopping it.
//!
//! A snapshot that fails gives its sectors back at once: their headers are
//! cleared and the ring goes on after the sector before them. Those found
//! incomplete at open (a power cut, or a release before this one whose
//! snapshot did not fit) are read as records like any others: they restate
//! what the sectors before them hold, and the records written after them
//! (an earlier release went on writing into the last sector: frame-counter
//! checkpoints, values) count. Their beginnings are then made unreadable
//! (plain records from then on); the sectors of the one that runs to the
//! head are given back but its last, and the state is read again without
//! them. When that one had filled the ring and its last sector (an earlier
//! release's, which could not write any more), the frame-counter
//! checkpoints are raised by [`FC_MARGIN`]. A committed record damaged
//! later (its CRC) is skipped; the records after it are read, but the
//! sector is not written into any more.

use std::cell::RefCell;
use std::io;

use log::warn;

use crate::crc::{Crc32c, crc32c};
use crate::flash::Flash;
use crate::state::{Change, FcRecord, HostState, KV_INLINE, KvData, kv_hash, rec};

const MAGIC: u32 = u32::from_le_bytes(*b"ZHJ1");
/// How far the frame-counter checkpoints are raised when an incomplete
/// snapshot that filled the ring and its own last sector is found at open:
/// 2^24 frames. A release before this one whose snapshot did not fit went
/// on writing into that sector, then could not write any more, its
/// checkpoints included (it logged every 4th, and `NWK_INIT` takes the last
/// logged plus 9 strides of 0x400): the NCP may have used counters beyond
/// the last one logged for as long as that lasted. 2^24 covers some 19
/// days at 10 frames a second and costs 0.4 % of the 32-bit counter space;
/// a counter that jumps ahead is accepted by every device. (A power cut in
/// a compaction loses no checkpoint: they are committed before it.)
pub const FC_MARGIN: u32 = 1 << 24;
const SECTOR_HEADER: u32 = 16;
const RECORD_OVERHEAD: u32 = 8;
const COMMITTED: u8 = 0x00;

impl Flash for Box<dyn Flash> {
    fn sector_size(&self) -> u32 {
        (**self).sector_size()
    }
    fn sectors(&self) -> u32 {
        (**self).sectors()
    }
    fn read(&mut self, offset: u32, buf: &mut [u8]) -> io::Result<()> {
        (**self).read(offset, buf)
    }
    fn write(&mut self, offset: u32, data: &[u8]) -> io::Result<()> {
        (**self).write(offset, data)
    }
    fn erase(&mut self, sector: u32) -> io::Result<()> {
        (**self).erase(sector)
    }
}

/// Journal occupancy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JournalStats {
    /// Sectors in the ring.
    pub sectors: u32,
    /// Sectors from the newest complete snapshot to the head.
    pub live_sectors: u32,
    /// Snapshot generation.
    pub generation: u32,
    /// Records appended since open.
    pub appended: u32,
    /// Torn or corrupt records skipped at open.
    pub torn: u32,
}

/// The journal and the state it holds.
pub struct Journal<F: Flash> {
    /// The region (a cell: reading a value takes `&self`).
    flash: RefCell<F>,
    n: u32,
    size: u32,
    seqs: Vec<Option<u32>>,
    head: Option<(u32, u32)>,
    head_seq: u32,
    live_from: u32,
    generation: u32,
    state: HostState,
    appended: u32,
    torn: u32,
    /// After a compaction that failed, the next one waits for this sector
    /// sequence (no attempt at every commit).
    compact_from: u32,
}

fn pad4(n: u32) -> u32 {
    (n + 3) & !3
}

fn header_bytes(seq: u32) -> [u8; 16] {
    let mut h = [0xFFu8; 16];
    h[0..4].copy_from_slice(&MAGIC.to_le_bytes());
    h[4..8].copy_from_slice(&seq.to_le_bytes());
    let crc = crc32c(&h[0..12]);
    h[12..16].copy_from_slice(&crc.to_le_bytes());
    h
}

fn record_crc(len: u16, t: u8, payload: &[u8]) -> u32 {
    let mut c = Crc32c::new();
    c.update(&len.to_le_bytes());
    c.update_byte(t);
    c.update(payload);
    c.finish()
}

/// Where a key/value part's data starts in its record: record header, key
/// length, key, part, parts.
fn kv_skip(key_len: usize) -> u32 {
    4 + 1 + key_len as u32 + 4
}

/// Where the data of a key/value part in the record at `record` is.
fn data_at(c: &Change, record: u32) -> Option<u32> {
    match c {
        Change::KvPut { key, .. } => Some(record + kv_skip(key.len())),
        _ => None,
    }
}

impl<F: Flash> Journal<F> {
    /// Open (and recover) the journal in `flash`.
    pub fn open(mut flash: F) -> io::Result<Self> {
        let n = flash.sectors();
        let size = flash.sector_size();
        if n < 4 || size < 256 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "journal needs ≥ 4 sectors of ≥ 256 B"));
        }
        let mut seqs = vec![None; n as usize];
        for (i, slot) in seqs.iter_mut().enumerate() {
            let mut h = [0u8; 16];
            flash.read(i as u32 * size, &mut h)?;
            let magic = u32::from_le_bytes(h[0..4].try_into().unwrap());
            let crc = u32::from_le_bytes(h[12..16].try_into().unwrap());
            if magic == MAGIC && crc == crc32c(&h[0..12]) {
                *slot = Some(u32::from_le_bytes(h[4..8].try_into().unwrap()));
            }
        }
        let mut j = Self {
            flash: RefCell::new(flash),
            n,
            size,
            seqs,
            head: None,
            head_seq: 0,
            live_from: 0,
            generation: 0,
            state: HostState::default(),
            appended: 0,
            torn: 0,
            compact_from: 0,
        };
        let (begins, open) = j.recover()?;
        if !begins.is_empty() {
            j.drop_incomplete(&begins, open)?;
        }
        Ok(j)
    }

    /// Reads the state from the valid sectors; where the snapshots that
    /// never completed begin (oldest first), and the first sequence of the
    /// one still open at the head, if any.
    fn recover(&mut self) -> io::Result<(Vec<u32>, Option<u32>)> {
        let mut order: Vec<(u32, u32)> =
            self.seqs.iter().enumerate().filter_map(|(i, s)| s.map(|s| (s, i as u32))).collect();
        hub_vecmap::sort::sort(&mut order);
        // A ring without a snapshot is valid only from its oldest sector on.
        self.live_from = order.first().map_or(0, |(s, _)| *s);
        let flash = self.flash.get_mut();
        let mut current = HostState::default();
        let mut building: Option<(u32, HostState, u32, u32, u32)> = None;
        let mut begins = Vec::new();
        for (seq, sector) in order.iter().copied() {
            let base = sector * self.size;
            let mut off = SECTOR_HEADER;
            let mut open_at = None;
            // After a damaged record what looks erased may be the rest of
            // it: the sector is not written into any more.
            let mut damaged = false;
            loop {
                if off + RECORD_OVERHEAD > self.size {
                    break;
                }
                let mut h = [0u8; 4];
                flash.read(base + off, &mut h)?;
                let len = u16::from_le_bytes([h[0], h[1]]);
                if len == 0xFFFF && h[2] == 0xFF && h[3] == 0xFF {
                    open_at = (!damaged).then_some(off);
                    break;
                }
                let total = pad4(RECORD_OVERHEAD + u32::from(len));
                if off + total > self.size {
                    self.torn += 1;
                    break;
                }
                let mut body = vec![0u8; len as usize + 4];
                flash.read(base + off + 4, &mut body)?;
                let (payload, crc) = body.split_at(len as usize);
                let crc = u32::from_le_bytes(crc.try_into().unwrap());
                if h[3] != COMMITTED {
                    self.torn += 1;
                    break;
                }
                // Committed, then damaged: the records after it are good.
                if crc != record_crc(len, h[2], payload) {
                    self.torn += 1;
                    damaged = true;
                    off += total;
                    continue;
                }
                let mut r = payload;
                let u32_at = |r: &mut &[u8]| -> Option<u32> {
                    let (a, b) = r.split_at_checked(4)?;
                    *r = b;
                    Some(u32::from_le_bytes(a.try_into().unwrap()))
                };
                match h[2] {
                    rec::SNAP_BEGIN => {
                        if let Some(snap_gen) = u32_at(&mut r) {
                            begins.extend(building.replace((snap_gen, HostState::default(), 0, seq, base + off)).map(|b| b.4));
                        }
                    }
                    rec::SNAP_END => {
                        let snap_gen = u32_at(&mut r);
                        let count = u32_at(&mut r);
                        if let Some((bgen, state, bcount, bseq, at)) = building.take() {
                            if Some(bgen) == snap_gen && Some(bcount) == count {
                                current = state;
                                self.live_from = bseq;
                                self.generation = bgen;
                            } else {
                                begins.push(at);
                            }
                        }
                    }
                    t => {
                        if let Some(change) = Change::decode(t, payload) {
                            let at = data_at(&change, base + off);
                            if let Some((_, state, count, ..)) = building.as_mut() {
                                state.apply_at(&change, at);
                                *count += 1;
                            }
                            // Also to the state before it: a snapshot's records
                            // restate it, and those after an incomplete one count.
                            current.apply_at(&change, at);
                        }
                    }
                }
                off += total;
            }
            self.head_seq = seq;
            self.head = open_at.map(|o| (sector, o));
        }
        self.state = current;
        if order.is_empty() {
            self.open_sector(0, 1)?;
            self.live_from = 1;
        }
        let open = building.map(|(.., bseq, at)| {
            begins.push(at);
            bseq
        });
        Ok((begins, open))
    }

    /// Snapshots that never completed (beginning at `begins`, oldest
    /// first; `open`: the first sequence of the one that runs to the head):
    /// their records restate what the sectors before them hold, and those
    /// after them count (`recover` applied them all). Only the open one's
    /// sectors are given back (a snapshot always begins a sector, and a
    /// release that could not finish one wrote only into its last).
    fn drop_incomplete(&mut self, begins: &[u32], open: Option<u32>) -> io::Result<()> {
        // It filled the ring, and its last sector too (or ends torn): a
        // release that could not write a checkpoint any more. (While there
        // was room in it, they were written there.)
        let fc_total = pad4(RECORD_OVERHEAD + 10); // a frame-counter record
        let full = open.is_some()
            && !self.seqs.iter().any(|s| s.is_none_or(|q| q < self.live_from))
            && self.head.is_none_or(|(_, off)| off + fc_total > self.size);
        warn!("host store: {} incomplete snapshot(s) found{}", begins.len(), if full { " in a full journal: frame counters raised" } else { "" });
        // Plain records from now on: their beginnings' payload and CRC
        // cleared (as a NOR write can), the open one last (cut short here,
        // the next open finds it as it was). One that cannot be cleared
        // fails the open, the hub runs without its store: what it wrote
        // would be taken for that snapshot's records and given back.
        for &at in begins {
            self.flash.get_mut().write(at + 4, &[0; 8])?;
        }
        let Some(from) = open else { return Ok(()) };
        // Its sectors but the last given back.
        self.give_back(from, self.head_seq);
        // Read again: the values' places in the sectors given back. Then the
        // checkpoints raised (that sector has no room for them: in one
        // given back; a power cut before leaves them as they were).
        self.torn = 0;
        self.recover()?;
        for d in 0..2 {
            let Some(f) = self.state.fc[d].filter(|_| full) else { continue };
            let c = Change::Fc(d as u8 + 1, FcRecord { limit: f.limit.saturating_add(FC_MARGIN), ..f });
            if let Err(e) = self.commit_many(std::slice::from_ref(&c)) {
                warn!("host store: a frame counter raised in RAM only: {e}");
                self.state.apply_at(&c, None);
            }
        }
        Ok(())
    }

    /// Drops the sectors of a snapshot that did not complete, from sequence
    /// `from` to the head, and the ring goes on after the sector before
    /// them, as if the snapshot had not begun.
    fn abandon(&mut self, from: u32) {
        if self.head_seq < from {
            return;
        }
        self.give_back(from, u32::MAX);
        self.head_seq = from.saturating_sub(1);
        self.head = None;
    }

    /// Clears the headers of the sectors of sequence `from` up to `to`
    /// (recovery ignores them; erased when reused).
    fn give_back(&mut self, from: u32, to: u32) {
        let flash = self.flash.get_mut();
        for (i, seq) in self.seqs.iter_mut().enumerate() {
            if seq.is_some_and(|s| s >= from && s < to) {
                if let Err(e) = flash.write(i as u32 * self.size, &[0; 4]) {
                    warn!("host store: sector {i}: {e}");
                }
                *seq = None;
            }
        }
    }

    fn open_sector(&mut self, sector: u32, seq: u32) -> io::Result<()> {
        let flash = self.flash.get_mut();
        flash.erase(sector)?;
        flash.write(sector * self.size, &header_bytes(seq))?;
        self.seqs[sector as usize] = Some(seq);
        self.head_seq = seq;
        self.head = Some((sector, SECTOR_HEADER));
        Ok(())
    }

    /// The sectors in use (those given back may lie anywhere).
    fn live(&self) -> u32 {
        self.seqs.iter().filter(|s| s.is_some_and(|q| q >= self.live_from)).count() as u32
    }

    /// Opens the next free sector of the ring after the head's (sectors
    /// given back may lie anywhere).
    fn next_sector(&mut self) -> io::Result<()> {
        let cur = self.seqs.iter().position(|s| *s == Some(self.head_seq)).map_or(self.n - 1, |p| p as u32);
        for i in 1..=self.n {
            let s = (cur + i) % self.n;
            if self.seqs[s as usize].is_none_or(|q| q < self.live_from) {
                return self.open_sector(s, self.head_seq + 1);
            }
        }
        Err(io::Error::other("host store journal full"))
    }

    /// Appends one record; returns its offset.
    fn write_record(&mut self, t: u8, payload: &[u8]) -> io::Result<u32> {
        let len = u16::try_from(payload.len()).map_err(|_| io::ErrorKind::InvalidInput)?;
        let total = pad4(RECORD_OVERHEAD + u32::from(len));
        if total > self.size - SECTOR_HEADER {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "journal record larger than a sector"));
        }
        match self.head {
            Some((_, off)) if off + total <= self.size => {}
            _ => self.next_sector()?,
        }
        let (sector, off) = self.head.unwrap();
        let at = sector * self.size + off;
        let mut bytes = Vec::with_capacity(total as usize);
        bytes.extend_from_slice(&len.to_le_bytes());
        bytes.push(t);
        bytes.push(0xFF);
        bytes.extend_from_slice(payload);
        bytes.extend_from_slice(&record_crc(len, t, payload).to_le_bytes());
        bytes.resize(total as usize, 0xFF);
        // Whatever happens below, the space is used: never write it twice.
        self.head = if off + total + RECORD_OVERHEAD <= self.size { Some((sector, off + total)) } else { None };
        let flash = self.flash.get_mut();
        let result = (|| {
            flash.write(at, &bytes)?;
            let mut back = vec![0u8; bytes.len()];
            flash.read(at, &mut back)?;
            if back != bytes {
                return Err(io::Error::other("journal read-back mismatch"));
            }
            flash.write(at + 3, &[COMMITTED])?;
            let mut c = [0u8; 1];
            flash.read(at + 3, &mut c)?;
            if c[0] != COMMITTED {
                return Err(io::Error::other("journal commit marker not written"));
            }
            Ok(())
        })();
        if result.is_err() {
            self.head = None;
        }
        result.map(|()| at)
    }

    /// Durably append one change, then apply it.
    pub fn commit(&mut self, change: Change) -> io::Result<()> {
        self.commit_many(std::slice::from_ref(&change))
    }

    /// Durably append changes in order, applying each after its record is
    /// committed; compaction only runs after the last one (a multi-part
    /// key/value put is never split by a snapshot).
    pub fn commit_many(&mut self, changes: &[Change]) -> io::Result<()> {
        for change in changes {
            let (t, payload) = change.encode();
            let at = self.write_record(t, &payload)?;
            self.state.apply_at(change, data_at(change, at));
            self.appended += 1;
        }
        // The changes are durable whatever the compaction does.
        if self.live() > self.n / 2
            && self.head_seq >= self.compact_from
            && let Err(e) = self.compact()
        {
            warn!("host store: compaction: {e}");
        }
        Ok(())
    }

    /// Write a new snapshot generation into fresh sectors. If it fails, its
    /// sectors are given back and the state stays as it was.
    pub fn compact(&mut self) -> io::Result<()> {
        let from = self.head_seq + 1;
        let snap_gen = self.generation.wrapping_add(1);
        match self.write_snapshot(snap_gen) {
            Ok((begin, places, dropped)) => {
                self.live_from = begin;
                self.generation = snap_gen;
                for (e, at) in self.state.kv.values_mut().zip(places) {
                    if let Some(at) = at {
                        e.data = KvData::Flash(at);
                    }
                }
                for key in dropped {
                    self.state.kv.remove(&key);
                }
                Ok(())
            }
            Err(e) => {
                self.abandon(from);
                self.compact_from = self.head_seq + 1;
                Err(e)
            }
        }
    }

    /// Writes the snapshot: its first sector, the new places of the values
    /// read from flash (by key, `None`: in RAM) and the keys left out.
    #[allow(clippy::type_complexity)]
    fn write_snapshot(&mut self, snap_gen: u32) -> io::Result<(u32, Vec<Option<Box<[(u32, u16)]>>>, Vec<String>)> {
        self.next_sector()?;
        let begin = self.head_seq;
        self.write_record(rec::SNAP_BEGIN, &snap_gen.to_le_bytes())?;
        let mut count = 0;
        self.write_changes(&self.state.snapshot_without_kv(), &mut count)?;
        let n = self.state.kv.len();
        let mut places = Vec::with_capacity(n);
        let mut dropped = Vec::new();
        // One value at a time, read back (checked against its hash).
        for i in 0..n {
            let Some(key) = self.state.kv.keys().nth(i).cloned() else { break };
            places.push(match self.kv_read(&key) {
                Ok(v) => {
                    let v = v.unwrap_or_default();
                    let at = self.write_changes(&HostState::kv_changes(&key, &v), &mut count)?;
                    (v.len() > KV_INLINE).then(|| at.into_boxed_slice())
                }
                Err(e) => {
                    warn!("host store: {key}: {e}; left out of the snapshot");
                    dropped.push(key);
                    None
                }
            });
        }
        let mut end = snap_gen.to_le_bytes().to_vec();
        end.extend_from_slice(&count.to_le_bytes());
        self.write_record(rec::SNAP_END, &end)?;
        Ok((begin, places, dropped))
    }

    /// Appends `changes` (counted); where their key/value parts' data are.
    fn write_changes(&mut self, changes: &[Change], count: &mut u32) -> io::Result<Vec<(u32, u16)>> {
        let mut at = Vec::new();
        for change in changes {
            let (t, payload) = change.encode();
            let rec_at = self.write_record(t, &payload)?;
            if let Change::KvPut { key, data, .. } = change {
                at.push((rec_at + kv_skip(key.len()), data.len() as u16));
            }
            *count += 1;
        }
        Ok(at)
    }

    /// The value of `key`: from RAM if short, else read from the journal
    /// (and checked against its hash).
    #[inline(never)]
    pub fn kv_read(&self, key: &str) -> io::Result<Option<Vec<u8>>> {
        let Some(e) = self.state.kv.get(key) else {
            return Ok(None);
        };
        let at = match &e.data {
            KvData::Inline(v) => return Ok(Some(v.to_vec())),
            KvData::Flash(at) => at,
        };
        let mut v = vec![0u8; e.len as usize];
        let mut flash = self.flash.borrow_mut();
        let mut o = 0;
        for &(off, len) in at.iter() {
            let len = usize::from(len);
            let part = v.get_mut(o..o + len).ok_or(io::ErrorKind::InvalidData)?;
            flash.read(off, part)?;
            o += len;
        }
        if o != v.len() || kv_hash(&v) != e.hash {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "the value does not match its hash"));
        }
        Ok(Some(v))
    }

    /// Current state.
    pub fn state(&self) -> &HostState {
        &self.state
    }

    /// Occupancy.
    pub fn stats(&self) -> JournalStats {
        JournalStats {
            sectors: self.n,
            live_sectors: self.live(),
            generation: self.generation,
            appended: self.appended,
            torn: self.torn,
        }
    }

    /// The underlying flash.
    pub fn into_flash(self) -> F {
        self.flash.into_inner()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flash::MemFlash;
    use crate::state::{DeviceRecord, Meta};

    fn dev(i: u8) -> DeviceRecord {
        DeviceRecord { ieee: [i; 8], nwk: u16::from(i) << 8, capability: 0x8E, flags: 0, last_seen: u32::from(i) }
    }

    #[test]
    fn survives_reopen_and_compaction() {
        let mut j = Journal::open(MemFlash::new(8, 512)).unwrap();
        for round in 0..120u32 {
            j.commit(Change::Fc(1, FcRecord { key_seq: 0, limit: round * 1024, generation: round })).unwrap();
            j.commit(Change::Device(dev(round as u8 % 7))).unwrap();
        }
        assert!(j.stats().generation > 1, "compacted: {:?}", j.stats());
        let want = j.state().clone();
        let j = Journal::open(j.into_flash()).unwrap();
        assert_eq!(j.state(), &want);
        assert_eq!(j.state().fc[0].unwrap().limit, 119 * 1024);
        assert_eq!(j.state().devices.len(), 7);
    }

    #[test]
    fn power_cut_at_every_byte_keeps_a_prefix() {
        // Reference: the state after each successful commit.
        let changes: Vec<Change> = (0..30u32)
            .map(|i| match i % 3 {
                0 => Change::Device(dev(i as u8)),
                1 => Change::Fc(2, FcRecord { key_seq: 1, limit: i, generation: i }),
                _ => Change::Meta(Meta { table_epoch: i, ..Meta::default() }),
            })
            .collect();
        let mut states = vec![HostState::default()];
        for c in &changes {
            let mut s = states.last().unwrap().clone();
            s.apply(c);
            states.push(s);
        }
        let mut probe = MemFlash::new(6, 256);
        probe.budget = Some(usize::MAX);
        for budget in (0..4000).step_by(7) {
            let mut flash = MemFlash::new(6, 256);
            flash.budget = Some(budget);
            let mut done = 0;
            if let Ok(mut j) = Journal::open(flash.clone()) {
                for c in &changes {
                    if j.commit(c.clone()).is_err() {
                        break;
                    }
                    done += 1;
                }
                flash = j.into_flash();
            }
            flash.budget = None;
            let j = Journal::open(flash).unwrap();
            // Either the last commit landed (marker written just before the
            // cut was noticed) or it did not: never anything else. (A cut in
            // a compaction that filled the ring raises the checkpoint.)
            let mut got = j.state().clone();
            if let Some(f) = got.fc[1].as_mut()
                && f.limit >= FC_MARGIN
            {
                f.limit -= FC_MARGIN;
            }
            assert!(got == states[done] || got == states[(done + 1).min(changes.len())], "budget {budget}: {done} commits");
            if done == changes.len() {
                break;
            }
        }
    }

    fn big(seed: u8, n: usize) -> Vec<u8> {
        (0..n).map(|i| seed.wrapping_add((i * 7) as u8)).collect()
    }

    #[test]
    fn multi_part_values_survive_compaction_and_torn_puts() {
        let mut j = Journal::open(MemFlash::new(32, 4096)).unwrap();
        for round in 0..12u8 {
            for dev in 0..4u8 {
                let v = big(round ^ dev, 5000 + usize::from(dev) * 900);
                j.commit_many(&HostState::kv_changes(&format!("dev/{dev}"), &v)).unwrap();
            }
        }
        assert!(j.stats().generation > 0, "{:?}", j.stats());
        let want = j.state().kv.clone();
        let mut flash = j.into_flash();
        let j = Journal::open(flash.clone()).unwrap();
        assert_eq!(j.state().kv, want);
        // A put cut after its first part keeps the previous value.
        flash.budget = Some(4000);
        let mut j = Journal::open(flash).unwrap();
        assert!(j.commit_many(&HostState::kv_changes("dev/1", &big(0xEE, 9000))).is_err());
        let mut flash = j.into_flash();
        flash.budget = None;
        let mut j = Journal::open(flash).unwrap();
        assert_eq!(j.state().kv, want);
        assert!(j.state().kv_pending.is_none() || j.state().kv_pending.as_ref().unwrap().key == "dev/1");
        // And the next put of the same key works.
        j.commit_many(&HostState::kv_changes("dev/1", &big(0x11, 9000))).unwrap();
        let j = Journal::open(j.into_flash()).unwrap();
        assert_eq!(j.kv_read("dev/1").unwrap(), Some(big(0x11, 9000)));
    }

    /// Values are read back from flash, not kept in RAM (but short ones),
    /// across reopening and compactions; every value read is the last put.
    #[test]
    fn values_are_read_from_flash_across_compactions() {
        use crate::state::{KV_INLINE, KvData};
        let mut j = Journal::open(MemFlash::new(16, 4096)).unwrap();
        let mut last: Vec<Vec<u8>> = vec![Vec::new(); 6];
        for round in 0..40u8 {
            for (k, slot) in last.iter_mut().enumerate() {
                // Short (kept in RAM), one part, several parts.
                let n = [16, KV_INLINE, KV_INLINE + 1, 1500, 2500, 4100][k];
                let v = big(round.wrapping_mul(3) ^ k as u8, n);
                j.commit_many(&HostState::kv_changes(&format!("k/{k}"), &v)).unwrap();
                *slot = v;
            }
            for (k, v) in last.iter().enumerate() {
                assert_eq!(j.kv_read(&format!("k/{k}")).unwrap().as_ref(), Some(v), "round {round} k/{k}");
            }
        }
        assert!(j.stats().generation > 2, "{:?}", j.stats());
        for (k, v) in last.iter().enumerate() {
            let e = &j.state().kv[format!("k/{k}").as_str()];
            assert!(e.holds(v));
            assert_eq!(matches!(e.data, KvData::Inline(_)), v.len() <= KV_INLINE, "k/{k}");
        }
        let j = Journal::open(j.into_flash()).unwrap();
        for (k, v) in last.iter().enumerate() {
            assert_eq!(j.kv_read(&format!("k/{k}")).unwrap().as_ref(), Some(v));
        }
        assert_eq!(j.kv_read("k/none").unwrap(), None);
    }

    /// A value whose flash no longer holds it is an error, not other bytes.
    #[test]
    fn a_damaged_value_is_refused() {
        let mut j = Journal::open(MemFlash::new(8, 4096)).unwrap();
        j.commit_many(&HostState::kv_changes("dev/x", &big(7, 1000))).unwrap();
        let crate::state::KvData::Flash(at) = &j.state().kv["dev/x"].data else { panic!("in RAM") };
        let at = at[0].0;
        // Bits of the value cleared after it was committed (as a NOR write can).
        j.flash.get_mut().write(at + 10, &[0x00]).unwrap();
        assert!(j.kv_read("dev/x").is_err());
    }

    /// The state as the store's users see it: the records and every value.
    fn logical(j: &Journal<MemFlash>) -> (Vec<Change>, Vec<(String, Vec<u8>)>) {
        let kv = j.state().kv.keys().map(|k| (k.clone(), j.kv_read(k).unwrap().unwrap())).collect();
        (j.state().snapshot_without_kv(), kv)
    }

    fn put(j: &mut Journal<MemFlash>, key: &str, v: &[u8]) {
        j.commit_many(&HostState::kv_changes(key, v)).unwrap();
    }

    fn fc(limit: u32) -> Change {
        Change::Fc(1, FcRecord { key_seq: 0, limit, generation: limit })
    }

    fn damage(j: &mut Journal<MemFlash>, key: &str, part: usize) {
        let KvData::Flash(at) = &j.state().kv[key].data else { panic!("{key} in RAM") };
        let at = at[part].0 + 3;
        // Bits of a committed value cleared (as a NOR write can).
        j.flash.get_mut().write(at, &[0x00]).unwrap();
        assert!(j.kv_read(key).is_err(), "{key} damaged");
    }

    /// One value that cannot be read any more is left out of the next
    /// snapshot; the compactions go on, and so do the frame counters and the
    /// other values (one bad value used to stop every compaction: the
    /// journal filled up for good).
    #[test]
    fn a_damaged_value_is_left_out_at_compaction() {
        let mut j = Journal::open(MemFlash::new(32, 4096)).unwrap();
        let mut last: Vec<Vec<u8>> = (0..10u8).map(|k| big(k, 1500 + usize::from(k) * 300)).collect();
        for (k, v) in last.iter().enumerate() {
            put(&mut j, &format!("dev/{k}"), v);
        }
        damage(&mut j, "dev/3", 0);
        // A value of 3 parts damaged in its second: none of it is copied.
        last[7] = big(0x77, 5000);
        put(&mut j, "dev/7", &last[7]);
        damage(&mut j, "dev/7", 1);
        let generation = j.stats().generation;
        for round in 0..400u32 {
            j.commit(fc(round)).unwrap();
            let k = [0, 1, 2, 4, 5, 6, 8, 9][round as usize % 8];
            last[k] = big(round as u8 ^ k as u8, 1500 + k * 300);
            put(&mut j, &format!("dev/{k}"), &last[k]);
        }
        let st = j.stats();
        assert!(st.generation > generation + 5, "{st:?}");
        assert!(st.live_sectors <= 17, "{st:?}");
        let check = |j: &Journal<MemFlash>| {
            assert_eq!(j.state().fc[0].unwrap().limit, 399);
            assert_eq!(j.kv_read("dev/3").unwrap(), None);
            assert_eq!(j.kv_read("dev/7").unwrap(), None);
            for k in [0, 1, 2, 4, 5, 6, 8, 9] {
                assert_eq!(j.kv_read(&format!("dev/{k}")).unwrap().as_ref(), Some(&last[k]), "dev/{k}");
            }
        };
        check(&j);
        let want = logical(&j);
        let j = Journal::open(j.into_flash()).unwrap();
        check(&j);
        assert_eq!(logical(&j), want);
        assert!(j.state().kv_pending.is_none());
    }

    /// A committed record damaged later is skipped at the next open; the
    /// records after it in its sector still count.
    #[test]
    fn a_damaged_record_does_not_hide_the_records_after_it() {
        let mut j = Journal::open(MemFlash::new(8, 4096)).unwrap();
        put(&mut j, "dev/a", &big(1, 1000));
        put(&mut j, "dev/b", &big(2, 600));
        j.commit(fc(7)).unwrap();
        put(&mut j, "dev/c", &big(3, 700));
        damage(&mut j, "dev/b", 0);
        let mut j = Journal::open(j.into_flash()).unwrap();
        assert_eq!(j.stats().torn, 1);
        assert_eq!(j.state().fc[0].unwrap().limit, 7);
        assert_eq!(j.kv_read("dev/a").unwrap(), Some(big(1, 1000)));
        assert_eq!(j.kv_read("dev/b").unwrap(), None);
        assert_eq!(j.kv_read("dev/c").unwrap(), Some(big(3, 700)));
        // Not written into any more (what looks erased after a damaged
        // record may be the rest of it): the next records go to a new sector.
        let sector = j.head_seq;
        put(&mut j, "dev/d", &big(4, 100));
        assert!(j.head_seq > sector);
        let j = Journal::open(j.into_flash()).unwrap();
        assert_eq!(j.kv_read("dev/c").unwrap(), Some(big(3, 700)));
        assert_eq!(j.kv_read("dev/d").unwrap(), Some(big(4, 100)));
    }

    /// A power cut anywhere in a compaction keeps the state; the sectors of
    /// the snapshot cut short are given back, and what is committed after
    /// the restart survives the next one (it used to be taken for the rest
    /// of the snapshot cut short, and lost).
    #[test]
    fn a_power_cut_during_compaction_keeps_the_values_and_what_follows() {
        let mut j = Journal::open(MemFlash::new(16, 4096)).unwrap();
        for k in 0..6u8 {
            let n = [16, 100, 900, 2000, 2500, 4500][usize::from(k)];
            put(&mut j, &format!("k/{k}"), &big(k, n));
        }
        j.commit(fc(1)).unwrap();
        j.commit(Change::Device(dev(1))).unwrap();
        let want = logical(&j);
        let live = j.stats().live_sectors;
        let flash = j.into_flash();
        let mut cut_at = Vec::new();
        for budget in (0..40_000).step_by(211) {
            let mut f = flash.clone();
            f.budget = Some(budget);
            let mut j = Journal::open(f).unwrap();
            let done = j.compact().is_ok();
            let mut f = j.into_flash();
            f.budget = None;
            let mut j = Journal::open(f).unwrap();
            assert_eq!(logical(&j), want, "budget {budget}");
            if !done {
                cut_at.push(budget);
                assert!(j.stats().live_sectors <= live + 1, "budget {budget}: {:?}", j.stats());
            }
            j.commit(fc(2)).unwrap();
            put(&mut j, "k/new", &big(9, 3000));
            let mut j = Journal::open(j.into_flash()).unwrap();
            assert_eq!(j.state().fc[0].unwrap().limit, 2, "budget {budget}");
            assert_eq!(j.kv_read("k/new").unwrap(), Some(big(9, 3000)), "budget {budget}");
            for (k, v) in &want.1 {
                assert_eq!(j.kv_read(k).unwrap().as_ref(), Some(v), "budget {budget}: {k}");
            }
            // Sectors more after it: none taken for the snapshot cut short.
            for i in 0..4u8 {
                put(&mut j, &format!("k/more{i}"), &big(i, 3000));
            }
            let j = Journal::open(j.into_flash()).unwrap();
            assert_eq!(j.state().fc[0].unwrap().limit, 2, "budget {budget}");
            for i in 0..4u8 {
                assert_eq!(j.kv_read(&format!("k/more{i}")).unwrap(), Some(big(i, 3000)), "budget {budget}");
            }
            assert_eq!(j.kv_read("k/new").unwrap(), Some(big(9, 3000)), "budget {budget}");
            if done {
                break;
            }
        }
        assert!(cut_at.len() > 20, "{cut_at:?}");
    }

    /// A release before this one left its snapshot cut short when the ring
    /// filled up, then went on writing into its last sector (frame-counter
    /// checkpoints, values, devices), maybe until that filled too. Those
    /// records count; the snapshot's other sectors are given back, the
    /// frame counters raised once if that sector was full (checkpoints may
    /// have been lost), and the journal goes on.
    #[test]
    fn the_records_after_an_earlier_releases_full_snapshot_count() {
        full_snapshot_then(false);
        full_snapshot_then(true);
    }

    /// Two snapshots an earlier release left incomplete: the first cut by
    /// a power cut (it went on writing after it), the second when the ring
    /// filled up. Both become plain records at the first open; what is
    /// written after it stays through the next opens (the older one, found
    /// at the next open, used to give back everything written since).
    #[test]
    fn two_incomplete_snapshots_keep_what_follows() {
        let mut j = Journal::open(MemFlash::new(16, 4096)).unwrap();
        let values: Vec<(String, Vec<u8>)> = (0..6u8).map(|k| (format!("dev/{k}"), big(k, 2500))).collect();
        for (k, v) in &values {
            put(&mut j, k, v);
        }
        j.commit(fc(3)).unwrap();
        let raw = |j: &mut Journal<MemFlash>, c: &Change| {
            let (t, p) = c.encode();
            j.write_record(t, &p)
        };
        // The first, cut after two values; then that release's records.
        j.next_sector().unwrap();
        j.write_record(rec::SNAP_BEGIN, &2u32.to_le_bytes()).unwrap();
        for c in HostState::kv_changes(&values[0].0, &values[0].1) {
            raw(&mut j, &c).unwrap();
        }
        raw(&mut j, &fc(500)).unwrap();
        // The second, until the ring is full; then a checkpoint.
        j.next_sector().unwrap();
        j.write_record(rec::SNAP_BEGIN, &3u32.to_le_bytes()).unwrap();
        'full: for (k, v) in values.iter().cycle() {
            for c in HostState::kv_changes(k, v) {
                if raw(&mut j, &c).is_err() {
                    break 'full;
                }
            }
        }
        raw(&mut j, &fc(600)).unwrap();
        let mut j = Journal::open(j.into_flash()).unwrap();
        assert_eq!(j.state().fc[0].unwrap().limit, 600);
        // Sectors more, no compaction (one that does not fit).
        j.compact_from = u32::MAX;
        j.commit(fc(700)).unwrap();
        j.commit(Change::Device(dev(7))).unwrap();
        for i in 0..3u8 {
            put(&mut j, &format!("dev/new{i}"), &big(9 + i, 3000));
        }
        for _ in 0..2 {
            j = Journal::open(j.into_flash()).unwrap();
            for i in 0..3u8 {
                assert_eq!(j.kv_read(&format!("dev/new{i}")).unwrap(), Some(big(9 + i, 3000)));
            }
            assert_eq!(j.state().fc[0].unwrap().limit, 700);
            assert!(j.state().devices.contains_key(&[7; 8]));
            for (k, v) in &values {
                assert_eq!(j.kv_read(k).unwrap().as_ref(), Some(v), "{k}");
            }
        }
    }

    /// A beginning that cannot be made unreadable fails the open (the hub
    /// runs without its store): nothing written after it can be taken for
    /// that snapshot's records.
    #[test]
    fn a_snapshot_that_cannot_be_closed_fails_the_open() {
        let mut j = Journal::open(MemFlash::new(16, 4096)).unwrap();
        put(&mut j, "dev/a", &big(1, 2500));
        j.next_sector().unwrap();
        j.write_record(rec::SNAP_BEGIN, &2u32.to_le_bytes()).unwrap();
        let mut f = j.into_flash();
        f.budget = Some(0);
        assert!(Journal::open(f.clone()).is_err());
        f.budget = None;
        let j = Journal::open(f).unwrap();
        assert_eq!(j.kv_read("dev/a").unwrap(), Some(big(1, 2500)));
    }

    fn full_snapshot_then(fill_last: bool) {
        assert_eq!(fc(1).encode().1.len(), 10, "the size open counts with");
        let mut j = Journal::open(MemFlash::new(16, 4096)).unwrap();
        let values: Vec<(String, Vec<u8>)> = (0..6u8).map(|k| (format!("dev/{k}"), big(k, 2500))).collect();
        for (k, v) in &values {
            put(&mut j, k, v);
        }
        j.commit(Change::Device(dev(1))).unwrap();
        j.commit(fc(3)).unwrap();
        let live = j.stats().live_sectors;
        assert!(live <= 8, "no compaction yet: {:?}", j.stats());
        // That release's compaction: restating the state until the ring is full.
        j.next_sector().unwrap();
        j.write_record(rec::SNAP_BEGIN, &2u32.to_le_bytes()).unwrap();
        'full: for (k, v) in values.iter().cycle() {
            for c in HostState::kv_changes(k, v) {
                let (t, payload) = c.encode();
                if j.write_record(t, &payload).is_err() {
                    break 'full;
                }
            }
        }
        assert!(j.head.is_some(), "room left in the last sector");
        // Then what it went on writing (each commit's compaction failed).
        j.commit(fc(500)).unwrap();
        put(&mut j, "st/x", b"after");
        j.commit(Change::Device(dev(2))).unwrap();
        let mut limit = 500;
        while fill_last && j.commit(fc(limit + 1)).is_ok() {
            limit += 1;
        }
        let limit = if fill_last { limit + FC_MARGIN } else { limit };
        let check = |j: &Journal<MemFlash>, limit: u32| {
            assert_eq!(j.state().fc[0].unwrap().limit, limit);
            assert_eq!(j.kv_read("st/x").unwrap().as_deref(), Some(&b"after"[..]));
            assert!(j.state().devices.contains_key(&[2; 8]) && j.state().devices.contains_key(&[1; 8]));
            for (k, v) in &values {
                assert_eq!(j.kv_read(k).unwrap().as_ref(), Some(v), "{k}");
            }
        };
        let mut j = Journal::open(j.into_flash()).unwrap();
        check(&j, limit);
        // Its last sector kept, and one opened for the raised checkpoint.
        assert!(j.stats().live_sectors <= live + 2, "given back: {:?}", j.stats());
        // Raised once: the next opens find no snapshot cut short.
        let j2 = Journal::open(j.flash.borrow().clone()).unwrap();
        check(&j2, limit);
        // And the journal goes on, compactions included.
        let generation = j.stats().generation;
        for round in 1..=60u32 {
            j.commit(fc(limit + round)).unwrap();
            put(&mut j, &values[round as usize % 6].0, &values[round as usize % 6].1);
        }
        assert!(j.stats().generation > generation, "{:?}", j.stats());
        let j = Journal::open(j.into_flash()).unwrap();
        check(&j, limit + 60);
    }

    #[test]
    fn appends_continue_after_a_torn_record() {
        let mut flash = MemFlash::new(8, 512);
        flash.budget = Some(16 + 20);
        let mut j = Journal::open(flash).unwrap();
        assert!(j.commit(Change::Device(dev(1))).is_err());
        let mut flash = j.into_flash();
        flash.budget = None;
        let mut j = Journal::open(flash).unwrap();
        assert!(j.state().devices.is_empty());
        assert_eq!(j.stats().torn, 1);
        j.commit(Change::Device(dev(2))).unwrap();
        let j = Journal::open(j.into_flash()).unwrap();
        assert_eq!(j.state().devices.keys().copied().collect::<Vec<_>>(), vec![[2; 8]]);
    }
}
