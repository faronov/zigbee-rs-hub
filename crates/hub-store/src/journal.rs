//! Log-structured host store journal (spec 3.4, 8.8).
//!
//! The region is a ring of sectors (128 KiB = 32 × 4 KiB in `hubdata`;
//! where `hubdata` has room, more sectors once the records need them).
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
//! append opens a fresh sector. A committed record damaged later (its CRC)
//! is skipped; the records after it are read, but the sector is not
//! written into any more.
//!
//! State = the records of the live sectors in sequence order, from the
//! newest complete snapshot (`SNAP_BEGIN{snap_gen}` … `SNAP_END{snap_gen,
//! count}`, written by earlier releases) if there is one, else from the
//! oldest valid sector. The journal is compacted one sector at a time, the
//! oldest live one: the records of it still in force are appended again
//! at the head (a value read back and checked against its hash), then its
//! header is cleared. A power cut in between leaves both copies (the same
//! state). So the records may fill most of the ring instead of half of it
//! (a snapshot needed a free half), and earlier releases read the ring as
//! it is. Sectors older than a snapshot are cleared before its first
//! sector is compacted (recovery then replays from the oldest valid
//! sector).
//!
//! A compaction reads and checks every value it copies before it writes
//! anything, so one that stops programs nothing. A value (or the sector)
//! whose read fails is read again, three times (a few ms apart on the
//! ESP); a read error that outlasts that stops it: the sector stays as it
//! is (a failed read is no proof that the value's only copy is gone), and
//! the next compaction waits for the head's next sector, or for a put that
//! needs the room (only every 1st, 2nd, 4th … 32nd refused one tries
//! again). Meanwhile (`compaction_error` and `compactions_deferred` in
//! [`JournalStats`]) values are not written into the sectors kept free for
//! the compaction: they are refused as a full store is (`StorageFull`, the
//! error named). The frame counters and the other records the hub must
//! write are always taken: each that goes into those sectors tries the
//! compaction again first, and when the room left, less that record,
//! would no longer take the oldest sector's copies, a value that still
//! cannot be read is dropped (quarantined, logged as an error) and the
//! compactions go on. A record other than a value that cannot be read is
//! written again from RAM, which holds all of them. (A sector whose record
//! headers cannot be read still stops the compactions; the next open fails
//! on it too.)
//!
//! A value whose bytes do not match its hash, read twice, or whose parts do
//! not add up to its length is damaged for good: it is quarantined, that is
//! dropped from the state, logged with its key and counted (`quarantined`),
//! so that one bad record cannot stop every compaction and fill the
//! journal. A quarantined key then reads as absent (its records go with
//! the sector; parts left in later sectors without their first are ignored
//! at the next open), as a record damaged before an open does.
//!
//! Wear: [`JournalStats`] counts, since the open and in RAM only (nothing
//! is written for them), the bytes programmed (records with their commit
//! bytes, sector headers and their clearing), those of them that copied
//! records in force during compactions, and the sectors erased.
//! `programmed_bytes - copied_bytes` is what the callers' records took;
//! `programmed_bytes` over it, the write amplification of the workload.
//!
//! A value is written in parts that fill the head sector's room and then
//! whole sectors (any part size reads in earlier releases), so a 2.1 KB
//! record does not leave half a sector empty. A value that would take the
//! records beyond [`FILL_MAX`] % of the ring (less the sectors kept free to
//! compact the largest value) is refused (`StorageFull`): the room left is
//! for the records the hub must never lose (frame counters, the network),
//! which are always written, and for deletes. Where the region has more
//! sectors than the base ring ([`Journal::open_with_base`]), the ring
//! extends into them when the records need it (once; earlier releases read
//! only the base sectors).
//!
//! Key/value values are not kept in RAM (but short ones): the state holds
//! where each value's parts are in live sectors, with its length and hash,
//! and [`Journal::kv_read`] reads it back.
//!
//! Snapshots found incomplete at open (an earlier release's, cut short by
//! a power cut or because it did not fit) are read as records like any
//! others: they restate what the sectors before them hold, and the records
//! written after them (that release went on writing into the last sector:
//! frame-counter checkpoints, values) count. Their beginnings are then made
//! unreadable (plain records from then on); the sectors of the one that
//! runs to the head are given back but its last, and the state is read
//! again without them. When that one had filled the ring and its last
//! sector (that release could not write any more), the frame-counter
//! checkpoints are raised by [`FC_MARGIN`]. Without room for the raised
//! ones (that snapshot had one sector, and none can be freed) its beginning
//! stays, so every open raises them again, and the journal takes no more
//! writes ([`JournalStats::read_only`]).

use std::cell::RefCell;
use std::io;

use log::warn;

use crate::crc::{Crc32c, crc32c};
use crate::flash::Flash;
use crate::state::{Change, FcRecord, HostState, KvData, kv_hash, rec};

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
/// Values up to this many bytes are one record (in the next sector when
/// the head sector has no room for it).
const SPLIT_MIN: u32 = 512;
/// Bytes read at a time when the erased end of a sector is checked.
const SCAN_PIECE: usize = 256;
/// The share of the ring (less the sectors kept free) the records may fill,
/// in percent: compacting a fuller ring copies almost whole sectors to free
/// a little.
pub const FILL_MAX: u32 = 85;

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

/// Journal occupancy, wear and damage.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JournalStats {
    /// Sectors in the ring.
    pub sectors: u32,
    /// Live sectors (those in force).
    pub live_sectors: u32,
    /// Sectors compacted (and a snapshot's generation found at open).
    pub generation: u32,
    /// Records appended since open.
    pub appended: u32,
    /// Torn or corrupt records skipped at open.
    pub torn: u32,
    /// Bytes the records in force take.
    pub used_bytes: u32,
    /// Bytes they may take (with the sectors the ring can extend into).
    pub capacity_bytes: u32,
    /// The ring uses sectors beyond its base (earlier releases read only
    /// the base).
    pub extended: bool,
    /// Values refused since open (`StorageFull`; also while the
    /// compactions are stuck, [`compaction_error`](Self::compaction_error)).
    pub refused: u32,
    /// A value as large as the largest one refused would still be: the store
    /// is full for it, whatever `fill_pct` says (the room is kept for
    /// compacting and for what must be written).
    pub refusing: bool,
    /// The store could not be opened (why): its records stay in RAM this
    /// boot ([`crate::Store::unavailable`]).
    pub unavailable: Option<&'static str>,
    /// Values dropped while their sector was compacted, since open: found
    /// damaged for good (hash mismatch on two reads, or parts that do not
    /// add up to the length), or still unreadable when the room left would
    /// no longer take the sector's copies.
    pub quarantined: u32,
    /// Compactions stopped by an error (a read, a write, no room) since
    /// open: their sector kept, the next one later.
    pub compactions_deferred: u32,
    /// The compactions are stuck at an error (what could not be read or
    /// written; the log has the error): none succeeded since. Values that
    /// would take the room kept for them are refused meanwhile.
    pub compaction_error: Option<&'static str>,
    /// The raised frame counters of a snapshot an earlier release left in a
    /// full journal found no room: it takes no more writes, for good.
    pub read_only: bool,
    /// Bytes programmed since open (records, commit bytes, sector headers
    /// and their clearing).
    pub programmed_bytes: u64,
    /// Of [`programmed_bytes`](Self::programmed_bytes), those that copied
    /// records in force during compactions.
    pub copied_bytes: u64,
    /// Sectors erased since open.
    pub erased_sectors: u32,
}

impl JournalStats {
    /// `used_bytes` in percent of `capacity_bytes`.
    pub fn fill_pct(&self) -> u32 {
        (u64::from(self.used_bytes) * 100 / u64::from(self.capacity_bytes.max(1))) as u32
    }
}

/// The journal and the state it holds.
pub struct Journal<F: Flash> {
    /// The region (a cell: reading a value takes `&self`).
    flash: RefCell<F>,
    /// Sectors in use: the base, or all of them once extended.
    n: u32,
    /// Sectors of the base ring.
    base: u32,
    size: u32,
    /// Every sector of the region.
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
    refused: u32,
    /// Bytes of the largest value refused (0: none).
    refused_max: u32,
    /// The last compaction stopped at an error (not for want of room):
    /// where (`STUCK_*`) and the error; none succeeded since.
    stalled: Option<(&'static str, String)>,
    /// [`JournalStats::read_only`].
    read_only: bool,
    /// Where the compaction under way is (`STUCK_*`).
    stage: &'static str,
    /// Refusals for want of room since a put last tried a compaction again,
    /// and how many it waits for.
    waited: u32,
    wait_every: u32,
    /// [`JournalStats`] counters.
    quarantined: u32,
    deferred: u32,
    programmed: u64,
    copied: u64,
    erased: u32,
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

/// A value refused: no room left for it.
fn full() -> io::Error {
    io::Error::new(io::ErrorKind::StorageFull, "storage full: the hub's records fill its host store")
}

/// The records of a sector: `(offset, type, payload)`.
type Records = Vec<(u32, u8, Vec<u8>)>;

/// Records of a sector whose bytes could not be read: `(offset, type,
/// bytes, error)`.
type Unread = Vec<(u32, u8, u32, io::Error)>;

/// What a failed compaction stopped at ([`JournalStats::compaction_error`]).
const STUCK_SECTOR: &str = "a sector could not be read";
const STUCK_VALUE: &str = "a value could not be read";
const STUCK_WRITE: &str = "a record could not be written";

/// Refusals for want of room between two compactions tried again by a put
/// while one waits after an error (1, 2, 4 … up to this many).
const RETRY_EVERY_MAX: u32 = 32;

/// Times a compaction reads a value (or its sector) again after a read
/// error before it stops (a few ms apart on the ESP).
const READ_RETRIES: u32 = 3;

/// Before a value or its sector is read again (an ESP flash read error
/// is mostly a moment of contention).
fn read_pause() {
    if cfg!(target_os = "espidf") {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Why a value could not be read: the flash's error (it may read the next
/// time), or the value is damaged (why).
enum Unreadable {
    Io(io::Error),
    Damaged(&'static str),
}

const PARTS: &str = "the value's parts do not add up to its length";

impl<F: Flash> Journal<F> {
    /// Open (and recover) the journal in `flash`, all of it the ring.
    pub fn open(flash: F) -> io::Result<Self> {
        let n = flash.sectors();
        Self::open_with_base(flash, n)
    }

    /// Open (and recover) the journal in `flash`: a ring of its first
    /// `base` sectors, which extends into the others when the records need
    /// them (or has already).
    pub fn open_with_base(mut flash: F, base: u32) -> io::Result<Self> {
        let total = flash.sectors();
        let size = flash.sector_size();
        let base = base.min(total);
        if base < 4 || size < 256 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "journal needs ≥ 4 sectors of ≥ 256 B"));
        }
        let mut seqs = vec![None; total as usize];
        for (i, slot) in seqs.iter_mut().enumerate() {
            let mut h = [0u8; 16];
            flash.read(i as u32 * size, &mut h)?;
            let magic = u32::from_le_bytes(h[0..4].try_into().unwrap());
            let crc = u32::from_le_bytes(h[12..16].try_into().unwrap());
            if magic == MAGIC && crc == crc32c(&h[0..12]) {
                *slot = Some(u32::from_le_bytes(h[4..8].try_into().unwrap()));
            }
        }
        let n = if seqs[base as usize..].iter().any(Option::is_some) { total } else { base };
        let mut j = Self {
            flash: RefCell::new(flash),
            n,
            base,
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
            refused: 0,
            refused_max: 0,
            stalled: None,
            read_only: false,
            stage: STUCK_WRITE,
            waited: 0,
            wait_every: 1,
            quarantined: 0,
            deferred: 0,
            programmed: 0,
            copied: 0,
            erased: 0,
        };
        let (begins, open) = j.recover()?;
        if !begins.is_empty() {
            j.drop_incomplete(&begins, open)?;
        }
        Ok(j)
    }

    /// The committed records of `sector`, and where it is open (its erased
    /// end; `None`: full or torn). Torn and damaged records are counted.
    fn read_sector(&self, sector: u32, torn: &mut u32, unread: Option<&mut Unread>) -> io::Result<(Records, Option<u32>)> {
        let mut unread = unread;
        let mut flash = self.flash.borrow_mut();
        let base = sector * self.size;
        let mut off = SECTOR_HEADER;
        let mut out = Vec::new();
        // After a damaged record what looks erased may be the rest of it:
        // the sector is not written into any more.
        let mut damaged = false;
        while off + RECORD_OVERHEAD <= self.size {
            let mut h = [0u8; 4];
            flash.read(base + off, &mut h)?;
            let len = u16::from_le_bytes([h[0], h[1]]);
            if len == 0xFFFF && h[2] == 0xFF && h[3] == 0xFF {
                // Written into only if the rest is erased too: a bit a
                // write cannot set (an erase cut short, foreign data) under
                // a record's commit byte makes a record whose write failed
                // read as committed. Read in pieces (no buffer of the
                // sector's rest), up to the first byte not erased.
                let mut piece = [0u8; SCAN_PIECE];
                let mut at = off + 4;
                let mut erased = true;
                while erased && at < self.size {
                    let n = (self.size - at).min(SCAN_PIECE as u32) as usize;
                    flash.read(base + at, &mut piece[..n])?;
                    erased = piece[..n].iter().all(|b| *b == 0xFF);
                    at += n as u32;
                }
                return Ok((out, (!damaged && erased).then_some(off)));
            }
            let total = pad4(RECORD_OVERHEAD + u32::from(len));
            if off + total > self.size || h[3] != COMMITTED {
                *torn += 1;
                break;
            }
            let mut body = vec![0u8; len as usize + 4];
            if let Err(e) = flash.read(base + off + 4, &mut body) {
                // A compaction goes on past a record it cannot read (its
                // length is known): it decides what that record was.
                let Some(u) = unread.as_mut() else { return Err(e) };
                u.push((base + off, h[2], total, e));
                off += total;
                continue;
            }
            let crc = u32::from_le_bytes(body[len as usize..].try_into().unwrap());
            body.truncate(len as usize);
            // Committed, then damaged: skipped, the records after it are good.
            if crc == record_crc(len, h[2], &body) {
                out.push((base + off, h[2], body));
            } else {
                *torn += 1;
                damaged = true;
            }
            off += total;
        }
        Ok((out, None))
    }

    /// Reads the state from the valid sectors; where the snapshots that
    /// never completed begin (oldest first), and the first sequence of the
    /// one still open at the head, if any.
    fn recover(&mut self) -> io::Result<(Vec<u32>, Option<u32>)> {
        let mut order: Vec<(u32, u32)> =
            self.seqs.iter().enumerate().filter_map(|(i, s)| s.map(|s| (s, i as u32))).collect();
        hub_vecmap::sort::sort(&mut order);
        // A ring without a snapshot is valid from its oldest sector on.
        self.live_from = order.first().map_or(0, |(s, _)| *s);
        let mut current = HostState::default();
        let mut building: Option<(u32, HostState, u32, u32, u32)> = None;
        let mut begins = Vec::new();
        let mut torn = 0;
        for (seq, sector) in order.iter().copied() {
            let (records, open_at) = self.read_sector(sector, &mut torn, None)?;
            for (at, t, payload) in records {
                let mut r = &payload[..];
                let u32_at = |r: &mut &[u8]| -> Option<u32> {
                    let (a, b) = r.split_at_checked(4)?;
                    *r = b;
                    Some(u32::from_le_bytes(a.try_into().unwrap()))
                };
                match t {
                    rec::SNAP_BEGIN => {
                        if let Some(snap_gen) = u32_at(&mut r) {
                            begins.extend(building.replace((snap_gen, HostState::default(), 0, seq, at)).map(|b| b.4));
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
                        if let Some(change) = Change::decode(t, &payload) {
                            let at = data_at(&change, at);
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
            }
            self.head_seq = seq;
            self.head = open_at.map(|o| (sector, o));
        }
        self.torn += torn;
        // A value's parts are all written by one put: parts without the
        // rest at the end are a put that stopped (and that a later put
        // starts over), not one to go on with.
        current.kv_pending = None;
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

    /// Clears the header of `sector` (recovery ignores it; erased when
    /// reused).
    fn clear(&mut self, sector: usize) -> io::Result<()> {
        self.program(sector as u32 * self.size, &[0; 4])?;
        self.seqs[sector] = None;
        Ok(())
    }

    /// Programs `data` at `at` (counted, as attempted).
    fn program(&mut self, at: u32, data: &[u8]) -> io::Result<()> {
        self.programmed += data.len() as u64;
        self.flash.get_mut().write(at, data)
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
            && self.free_sectors() == 0
            && self.head.is_none_or(|(_, off)| off + fc_total > self.size);
        warn!("host store: {} incomplete snapshot(s) found{}", begins.len(), if full { " in a full journal: frame counters raised" } else { "" });
        // Plain records from now on: their beginnings' payload and CRC
        // cleared (as a NOR write can), the open one last (cut short here,
        // the next open finds it as it was). One that cannot be cleared
        // fails the open, the hub runs without its store: what it wrote
        // would be taken for that snapshot's records and given back.
        // (Nor can a sector be opened after the last sequence there is, which
        // only a damaged or foreign header has.)
        let exhausted = self.next_seq().is_err();
        let last = full && (exhausted || open == Some(self.head_seq));
        for &at in &begins[..begins.len() - usize::from(last)] {
            self.program(at + 4, &[0; 8])?;
        }
        if last {
            // No sector of its own to give back: room for the raised
            // checkpoints first (sectors the ring can extend into, or the
            // oldest ones), its beginning only then.
            self.n = self.seqs.len() as u32;
            while !exhausted && self.free_sectors() == 0 && matches!(self.reclaim(0), Ok(true)) {}
            if exhausted || self.free_sectors() == 0 {
                warn!("host store: no room for the raised frame counters: no more writes");
                for f in self.state.fc.iter_mut().flatten() {
                    f.limit = f.limit.saturating_add(FC_MARGIN);
                }
                self.read_only = true;
                return Ok(());
            }
            self.program(begins[begins.len() - 1] + 4, &[0; 8])?;
        }
        let Some(from) = open else { return Ok(()) };
        // Its sectors but the last given back.
        for i in 0..self.seqs.len() {
            if self.seqs[i].is_some_and(|s| s >= from && s < self.head_seq)
                && let Err(e) = self.clear(i)
            {
                warn!("host store: sector {i}: {e}");
            }
        }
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

    fn open_sector(&mut self, sector: u32, seq: u32) -> io::Result<()> {
        self.erased += 1;
        self.flash.get_mut().erase(sector)?;
        self.program(sector * self.size, &header_bytes(seq))?;
        self.seqs[sector as usize] = Some(seq);
        self.head_seq = seq;
        self.head = Some((sector, SECTOR_HEADER));
        Ok(())
    }

    /// Opens the next free sector of the ring after the head's.
    fn next_sector(&mut self) -> io::Result<()> {
        let seq = self.next_seq()?;
        let cur = self.seqs.iter().position(|s| *s == Some(self.head_seq)).map_or(self.n - 1, |p| p as u32);
        for i in 1..=self.n {
            let s = (cur + i) % self.n;
            if self.seqs[s as usize].is_none_or(|q| q < self.live_from) {
                return self.open_sector(s, seq);
            }
        }
        Err(io::Error::new(io::ErrorKind::StorageFull, "host store journal full"))
    }

    /// The sequence of the next sector. Only a damaged or foreign header
    /// (its CRC right) can bring the head's to the end of the range: the
    /// journal then takes no more writes (a sector numbered 0 would count
    /// as the oldest, and what it took would be lost at the next open).
    fn next_seq(&self) -> io::Result<u32> {
        self.head_seq.checked_add(1).ok_or_else(|| io::Error::other("host store journal sequence exhausted"))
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
        let programmed = &mut self.programmed;
        let result = (|| {
            *programmed += bytes.len() as u64;
            flash.write(at, &bytes)?;
            let mut back = vec![0u8; bytes.len()];
            flash.read(at, &mut back)?;
            if back != bytes {
                return Err(io::Error::other("journal read-back mismatch"));
            }
            *programmed += 1;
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

    fn writable(&self) -> io::Result<()> {
        if self.read_only {
            return Err(io::Error::new(io::ErrorKind::StorageFull, "the host store takes no more writes"));
        }
        Ok(())
    }

    /// Durably append one change, then apply it.
    pub fn commit(&mut self, change: Change) -> io::Result<()> {
        self.commit_many(std::slice::from_ref(&change))
    }

    /// Durably append changes in order, applying each after its record is
    /// committed; compaction only runs after the last one (a multi-part
    /// key/value put is never split by it).
    pub fn commit_many(&mut self, changes: &[Change]) -> io::Result<()> {
        self.writable()?;
        // No sector free and no room at the head (the reserve used up): a
        // sector compacted first, so a delete or a frame counter is not
        // refused for want of the room it would free.
        let mut compacted = Ok(());
        let need: u32 = changes.iter().map(|c| pad4(RECORD_OVERHEAD + c.encode().1.len() as u32)).sum();
        let usable = self.size - SECTOR_HEADER;
        let head_room = self.head.map_or(0, |(_, off)| self.size - off);
        if self.free_sectors() == 0 && need > head_room {
            self.compact_from = 0;
            compacted = self.maintain(1, need);
        } else if self.stalled.is_some() && need + self.reserve(self.biggest()) * usable > self.free_sectors() * usable + head_room {
            // Into the room kept for a compaction stuck at an error (only
            // what must be written goes there): it is tried again first,
            // this write counted, so that it never lacks the room to copy
            // its sector.
            self.compact_from = 0;
            compacted = self.maintain(need.div_ceil(usable), need);
        }
        if let Err(e) = self.append(changes) {
            // No room because the compaction failed: its error says why.
            return Err(match compacted {
                Err(c) if e.kind() == io::ErrorKind::StorageFull => c,
                _ => e,
            });
        }
        // Committed: a compaction that fails now is logged and tried later.
        let _ = self.maintain(0, 0);
        Ok(())
    }

    fn append(&mut self, changes: &[Change]) -> io::Result<()> {
        for change in changes {
            let (t, payload) = change.encode();
            let at = match self.write_record(t, &payload) {
                Ok(at) => at,
                Err(e) => {
                    // A put cut short: its parts so far stay as the old
                    // value's would (a compaction may drop them), none
                    // pending (as the next open reads it).
                    self.state.kv_pending = None;
                    return Err(e);
                }
            };
            self.state.apply_at(change, data_at(change, at));
            self.appended += 1;
        }
        Ok(())
    }

    /// Store `value` under `key` (parts that fill the head sector, then
    /// whole sectors). Refused (`StorageFull`) when it would take the
    /// records beyond their room and the ring cannot extend, unless
    /// `always` (a record the hub must not lose; the reserve has room for
    /// it); a value no larger than the one it replaces is always written.
    pub fn put(&mut self, key: &str, value: &[u8], always: bool) -> io::Result<()> {
        self.put_freeing(key, value, always, 0)
    }

    /// [`Journal::put`] of a value whose write frees `freed` bytes of other
    /// values (deleted right after it: the previous parts of a value
    /// stored in parts, `kv::put_large`): admitted as if it replaced them,
    /// so a value rewritten in parts of the same size is taken on a full
    /// store as a value rewritten in place is. Until they are deleted both
    /// take room: the records must then still fit outside the reserve.
    pub fn put_freeing(&mut self, key: &str, value: &[u8], always: bool, freed: u32) -> io::Result<()> {
        self.writable()?;
        let new = self.value_bytes(key.len(), value.len() as u32);
        let old = match (self.state.kv.get(key).map(|e| e.len), freed) {
            (None, 0) => 0,
            (len, freed) => self.value_bytes(key.len(), len.unwrap_or(0).saturating_add(freed)),
        };
        let usable = self.size - SECTOR_HEADER;
        if (new > old || freed > 0) && !always {
            let used = self.used_bytes();
            let biggest = self.biggest().max(new);
            let fits = |j: &Self, n: u32| {
                (new <= old || used.saturating_sub(old) + new <= j.capacity(n, biggest))
                    && (freed == 0 || used + new <= n.saturating_sub(j.reserve(biggest)) * usable)
            };
            if !fits(self, self.n) {
                let total = self.seqs.len() as u32;
                if !fits(self, total) {
                    return Err(self.refuse(new));
                }
                self.n = total;
                warn!(
                    "host store: the journal extends to {} KiB (releases before the extension read only its first {} KiB)",
                    total * self.size / 1024,
                    self.base * self.size / 1024
                );
            }
        }
        // Room first: the reserve stays free once the value is written.
        // Only a value that must be written may go into the room kept for
        // a stuck compaction, so only its bytes count against that room (a
        // value is never dropped to make room for one that may be refused).
        let incoming = if always { new } else { 0 };
        let _ = self.maintain(new.div_ceil(usable), incoming);
        // While compactions fail at an error, their reserve is kept (but for
        // what must be written): the first that succeeds again has room to
        // copy into.
        let kept = |j: &Self| if j.stalled.is_some() && !always { j.reserve(j.biggest().max(new)) * usable } else { 0 };
        let short = |j: &Self| new + kept(j) > j.free_sectors() * usable + j.head.map_or(0, |(_, off)| j.size - off);
        if short(self) && self.head_seq < self.compact_from {
            // Waiting after a compaction that failed, and the room is
            // needed now: tried again, but not at every refusal (1, 2, 4 …
            // apart; a failed one writes nothing).
            self.waited += 1;
            if self.waited >= self.wait_every {
                self.waited = 0;
                self.wait_every = (self.wait_every * 2).min(RETRY_EVERY_MAX);
                self.compact_from = 0;
                let _ = self.maintain(new.div_ceil(usable), incoming);
            }
        }
        if short(self) {
            if let Some((stage, why)) = &self.stalled {
                // No room while the compactions are stuck: refused as a
                // full store is, the error said.
                let e = io::Error::new(
                    io::ErrorKind::StorageFull,
                    format!("storage full: the host store's compaction is stuck ({stage}: {why}); tried again as records are written"),
                );
                self.refused += 1;
                return Err(e);
            }
            return Err(self.refuse(new));
        }
        let changes = self.plan(key, value);
        self.commit_many(&changes)
    }

    fn refuse(&mut self, bytes: u32) -> io::Error {
        self.refused += 1;
        self.refused_max = self.refused_max.max(bytes);
        full()
    }

    /// Whether a new value of `bytes` would be refused (by the room the
    /// records may take; the sectors free follow once compacted).
    fn refuses(&self, bytes: u32) -> bool {
        self.used_bytes() + bytes > self.capacity(self.seqs.len() as u32, self.biggest().max(bytes))
    }

    /// The records that store `value` under `key` from the head on: one
    /// record up to [`SPLIT_MIN`] bytes, else parts that fill the head
    /// sector's room (if it has some), then whole sectors.
    fn plan(&self, key: &str, value: &[u8]) -> Vec<Change> {
        let over = RECORD_OVERHEAD + 1 + key.len() as u32 + 4;
        let full = (self.size - SECTOR_HEADER - over) as usize;
        let room = self.head.map_or(0, |(_, off)| (self.size - off).saturating_sub(over)) as usize;
        let mut sizes = Vec::new();
        let mut left = value.len();
        if left > SPLIT_MIN as usize && room >= SPLIT_MIN as usize / 2 {
            sizes.push(room.min(left));
            left -= room.min(left);
        }
        while left > 0 || sizes.is_empty() {
            sizes.push(full.min(left));
            left -= full.min(left);
        }
        let parts = sizes.len() as u16;
        let mut at = 0;
        sizes
            .into_iter()
            .enumerate()
            .map(|(i, n)| {
                at += n;
                Change::KvPut { key: key.to_string(), part: i as u16, parts, data: value[at - n..at].to_vec() }
            })
            .collect()
    }

    /// Bytes a value of `len` bytes under a key of `key_len` takes.
    fn value_bytes(&self, key_len: usize, len: u32) -> u32 {
        let over = RECORD_OVERHEAD + 1 + key_len as u32 + 4;
        let full = self.size - SECTOR_HEADER - over;
        len + len.div_ceil(full).max(1) * (over + 3)
    }

    /// Bytes the records in force take (their payloads as
    /// [`Change::encode`] writes them).
    fn used_bytes(&self) -> u32 {
        let s = &self.state;
        let rec = |payload: u32| pad4(RECORD_OVERHEAD + payload);
        let kv: u32 = s.kv.iter().map(|(k, e)| self.value_bytes(k.len(), e.len)).sum();
        let endpoints: u32 =
            s.endpoints.values().map(|e| rec(8 + 2 * (e.in_clusters.len() + e.out_clusters.len()) as u32)).sum();
        kv + endpoints
            + rec(24)
            + s.network.map_or(0, |_| rec(36))
            + s.fc.iter().flatten().count() as u32 * rec(10)
            + s.devices.len() as u32 * rec(16)
            + s.fw_pending.map_or(0, |_| rec(38))
    }

    /// Bytes of the largest value.
    fn biggest(&self) -> u32 {
        self.state.kv.iter().map(|(k, e)| self.value_bytes(k.len(), e.len)).max().unwrap_or(0)
    }

    /// Sectors kept free: one for what must be written (frame counters,
    /// the network), one to compact into, and twice the largest value's (a
    /// sector compacted may start one, copied whole; the sectors of the old
    /// copy are freed only after it).
    fn reserve(&self, biggest: u32) -> u32 {
        2 + 2 * biggest.div_ceil(self.size - SECTOR_HEADER)
    }

    /// Bytes the records may take in a ring of `n` sectors.
    fn capacity(&self, n: u32, biggest: u32) -> u32 {
        let usable = u64::from(self.size - SECTOR_HEADER);
        (u64::from(n.saturating_sub(self.reserve(biggest))) * usable * u64::from(FILL_MAX) / 100) as u32
    }

    /// The sectors in use (those given back may lie anywhere).
    fn live(&self) -> u32 {
        self.seqs.iter().filter(|s| s.is_some_and(|q| q >= self.live_from)).count() as u32
    }

    fn free_sectors(&self) -> u32 {
        self.n.saturating_sub(self.live())
    }

    /// Keeps the reserve (and `extra` sectors) free: compacts the oldest
    /// live sectors. While the records fit well in half of a ring not
    /// extended, half of it stays free: an earlier release, which compacts
    /// into a free half, then takes the journal over as it always did.
    /// A compaction that fails (logged, counted) is the error; the next
    /// waits for the head's next sector. `incoming`: bytes that must be
    /// written once it returns, also into the room kept for a stuck
    /// compaction (see [`Journal::reclaim`]); 0 for a value that may be
    /// refused.
    fn maintain(&mut self, extra: u32, incoming: u32) -> io::Result<()> {
        if self.head_seq < self.compact_from {
            return Ok(());
        }
        let half = self.n / 2;
        let usable = self.size - SECTOR_HEADER;
        let mut want = self.reserve(self.biggest());
        if self.n == self.base && self.used_bytes() <= half.saturating_sub(want) * usable * FILL_MAX / 100 {
            want = want.max(self.n - half);
        }
        let want = want + extra;
        for _ in 0..self.n {
            if self.free_sectors() >= want {
                return Ok(());
            }
            match self.reclaim(incoming) {
                Ok(more) => {
                    self.stalled = None;
                    (self.waited, self.wait_every) = (0, 1);
                    if !more {
                        return Ok(());
                    }
                }
                Err(e) => {
                    warn!("host store: compaction: {e}");
                    self.deferred += 1;
                    self.compact_from = self.head_seq.saturating_add(1);
                    if e.kind() != io::ErrorKind::StorageFull {
                        self.stalled = Some((self.stage, e.to_string()));
                    }
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    /// Compacts every live sector but the head's once (tests, tools).
    pub fn compact(&mut self) -> io::Result<()> {
        self.writable()?;
        let head = self.head_seq;
        while self.live_from < head && self.reclaim(0)? {}
        Ok(())
    }

    /// Frees the oldest live sector: the records of it still in force are
    /// appended again at the head, then its header is cleared. Its values
    /// are read back and checked first, before anything is written: a
    /// compaction that stops at a read error programs nothing (it used to
    /// copy the sector's other records first, again at every try, until no
    /// room was left to compact at all). A value damaged for good is
    /// quarantined. A value that cannot be read stops it, with the sector
    /// kept, unless the room left, less what must be written next
    /// (`incoming`, counted twice for the room a record may leave at the
    /// end of a sector; never a value that may be refused), would no
    /// longer take this sector's copies: then the value is dropped
    /// (quarantined, logged as an error) so that the frame counters and
    /// the network can always be written. Before that, a value (or the
    /// sector) whose read fails is read again ([`READ_RETRIES`] times). A
    /// record other than a value that cannot be read is written again from
    /// RAM, which holds all of them. `false`: nothing to free (the head is
    /// the only live sector).
    fn reclaim(&mut self, incoming: u32) -> io::Result<bool> {
        if self.head_seq <= self.live_from {
            return Ok(false);
        }
        self.stage = STUCK_WRITE;
        // Once the oldest live sector is gone, recovery replays from the
        // oldest valid one: older sectors (a snapshot's predecessors) go
        // first.
        for i in 0..self.seqs.len() {
            if self.seqs[i].is_some_and(|s| s < self.live_from) {
                self.clear(i)?;
            }
        }
        let Some(sector) = self.seqs.iter().position(|s| *s == Some(self.live_from)) else {
            // A gap (sectors given back, or a damaged header far ahead):
            // on to the next sector there is, not one sequence at a time.
            let next = self.seqs.iter().flatten().copied().filter(|s| *s > self.live_from).min();
            self.live_from = next.unwrap_or(self.head_seq).min(self.head_seq);
            return Ok(true);
        };
        self.stage = STUCK_SECTOR;
        let (mut torn, mut unread) = (0, Unread::new());
        let mut tries = 0;
        let (records, _) = loop {
            match self.read_sector(sector as u32, &mut torn, Some(&mut unread)) {
                Err(_) if tries < READ_RETRIES => {
                    (tries, torn) = (tries + 1, 0);
                    unread.clear();
                    read_pause();
                }
                r => break r?,
            }
        };
        let (mut keep, mut keys): (Vec<Change>, Vec<String>) = (Vec::new(), Vec::new());
        for (at, t, payload) in records {
            let Some(c) = Change::decode(t, &payload) else { continue };
            let s = &self.state;
            let live = match &c {
                Change::Meta(m) => s.meta == *m,
                Change::Network(x) => s.network == Some(*x),
                Change::Fc(d, f) => s.fc.get(usize::from(d.wrapping_sub(1))).is_some_and(|x| *x == Some(*f)),
                Change::Device(d) => s.devices.get(&d.ieee) == Some(d),
                Change::FwPending(f) => s.fw_pending == Some(*f),
                Change::Endpoint(e) => s.endpoints.get(&e.ep) == Some(e),
                Change::KvPut { key, parts, data, .. } => {
                    let here = at + kv_skip(key.len());
                    let current = match s.kv.get(key.as_str()).map(|e| &e.data) {
                        Some(KvData::Inline(v)) => *parts == 1 && **v == **data,
                        Some(d) => d.places().is_some_and(|places| places.iter().any(|p| p.0 == here)),
                        None => false,
                    };
                    if current && !keys.contains(key) {
                        keys.push(key.clone());
                    }
                    false
                }
                // Deletes and snapshot markers: nothing older is left.
                _ => false,
            };
            if live && !keep.contains(&c) {
                keep.push(c);
            }
        }
        // Records it could not read: a value's part (the value whose data
        // are there: read below, and fails), or another record (what RAM
        // holds of its kind, all of it).
        for (at, t, total, e) in unread {
            if t == rec::KV_PUT {
                let within = |o: &u32| (at..at + total).contains(o);
                let key = self.state.kv.iter().find(|(_, v)| v.data.places().is_some_and(|p| p.iter().any(|(o, _)| within(o))));
                // No value's data there: a short value's record (RAM holds
                // them: all of them written again) or an old one.
                let found: Vec<String> = match key {
                    Some((k, _)) => vec![k.to_string()],
                    None => self.state.kv.iter().filter(|(_, v)| v.data.places().is_none()).map(|(k, _)| k.to_string()).collect(),
                };
                for k in found {
                    if !keys.contains(&k) {
                        keys.push(k);
                    }
                }
            } else {
                warn!("host store: a record of sector {sector} could not be read ({e}): written again from RAM");
                for c in self.state.snapshot_without_kv() {
                    if c.encode().0 == t && !keep.contains(&c) {
                        keep.push(c);
                    }
                }
            }
        }
        let bytes = |c: &Change| pad4(RECORD_OVERHEAD + c.encode().1.len() as u32);
        let kept: u32 = keep.iter().map(bytes).sum();
        let need = kept + keys.iter().map(|k| self.value_bytes(k.len(), self.state.kv[k.as_str()].len)).sum::<u32>();
        let usable = self.size - SECTOR_HEADER;
        let room = (self.free_sectors() * usable).saturating_sub(usable) + self.head.map_or(0, |(_, off)| self.size - off);
        if need > room {
            return Err(io::Error::new(io::ErrorKind::StorageFull, "no room to compact"));
        }
        // Every value read and checked before anything is written.
        self.stage = STUCK_VALUE;
        let (mut values, mut damaged, mut unreadable) = (Vec::new(), Vec::new(), Vec::new());
        for key in keys {
            match self.kv_load_again(&key) {
                Ok(v) => values.push((key, v.unwrap_or_default())),
                Err(Unreadable::Damaged(why)) => damaged.push((key, why)),
                Err(Unreadable::Io(e)) => unreadable.push((key, e)),
            }
        }
        if let Some((key, _)) = unreadable.first() {
            // The next write into the room kept for compacting tries again
            // first: room for this sector's copies even once what is about
            // to be written is (the sector waits, nothing is lost).
            if room >= need + 2 * incoming {
                let (key, e) = unreadable.swap_remove(0);
                warn!("host store: {key}: {e}; the compaction stops, the sector is kept");
                return Err(e);
            }
            log::error!(
                "host store: {key} and {} other value(s) cannot be read while the journal runs out of room: \
                 quarantined (dropped) so that the frame counters and the network can still be written",
                unreadable.len() - 1
            );
        }
        for (key, why) in damaged.iter().map(|(k, w)| (k, w.to_string())).chain(unreadable.iter().map(|(k, e)| (k, e.to_string()))) {
            warn!("host store: {key}: {why}; quarantined: dropped from the store");
            self.state.kv.remove(key.as_str());
            self.quarantined += 1;
        }
        self.stage = STUCK_WRITE;
        let before = self.programmed;
        let copied = self.copy(&keep, values);
        self.copied += self.programmed - before;
        copied?;
        self.clear(sector)?;
        // Another sector with the same sequence (a damaged or foreign
        // header) is still live: it goes next, before the sequence moves
        // on and leaves it for free.
        if !self.seqs.contains(&Some(self.live_from)) {
            self.live_from += 1;
        }
        self.generation += 1;
        Ok(true)
    }

    /// Appends the records in force of a sector being compacted, then its
    /// values, read already.
    fn copy(&mut self, keep: &[Change], values: Vec<(String, Vec<u8>)>) -> io::Result<()> {
        for c in keep {
            let (t, payload) = c.encode();
            self.write_record(t, &payload)?;
        }
        for (key, v) in values {
            let changes = self.plan(&key, &v);
            self.append(&changes)?;
        }
        Ok(())
    }

    /// The value of `key`: from RAM if short, else read from the journal
    /// (and checked against its hash). A value damaged is `InvalidData`.
    #[inline(never)]
    pub fn kv_read(&self, key: &str) -> io::Result<Option<Vec<u8>>> {
        self.kv_load(key).map_err(|e| match e {
            Unreadable::Io(e) => e,
            Unreadable::Damaged(why) => io::Error::new(io::ErrorKind::InvalidData, why),
        })
    }

    /// [`Journal::kv_load`] for a compaction: a read error is read again
    /// ([`READ_RETRIES`] times), a mismatch once (a read that returned other
    /// bytes without an error is not damage: damage reads the same twice).
    fn kv_load_again(&self, key: &str) -> Result<Option<Vec<u8>>, Unreadable> {
        let (mut errors, mut mismatch) = (0, false);
        loop {
            match self.kv_load(key) {
                Err(Unreadable::Io(e)) if errors >= READ_RETRIES => return Err(Unreadable::Io(e)),
                Err(Unreadable::Io(_)) => errors += 1,
                Err(Unreadable::Damaged(why)) if mismatch => return Err(Unreadable::Damaged(why)),
                Err(Unreadable::Damaged(_)) => mismatch = true,
                r => return r,
            }
            read_pause();
        }
    }

    /// [`Journal::kv_read`], telling a read error from damage.
    fn kv_load(&self, key: &str) -> Result<Option<Vec<u8>>, Unreadable> {
        let Some(e) = self.state.kv.get(key) else {
            return Ok(None);
        };
        let at = match &e.data {
            KvData::Inline(v) => return Ok(Some(v.to_vec())),
            KvData::Flash1(at) => &at[..],
            KvData::Flash(at) => at,
        };
        let mut v = vec![0u8; e.len as usize];
        let mut flash = self.flash.borrow_mut();
        let mut o = 0;
        for &(off, len) in at.iter() {
            let len = usize::from(len);
            let part = v.get_mut(o..o + len).ok_or(Unreadable::Damaged(PARTS))?;
            flash.read(off, part).map_err(Unreadable::Io)?;
            o += len;
        }
        if o != v.len() {
            return Err(Unreadable::Damaged(PARTS));
        }
        if kv_hash(&v) != e.hash {
            return Err(Unreadable::Damaged("the value does not match its hash"));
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
            used_bytes: self.used_bytes(),
            capacity_bytes: self.capacity(self.seqs.len() as u32, self.biggest()),
            extended: self.n > self.base,
            refused: self.refused,
            refusing: self.refused_max > 0 && self.refuses(self.refused_max),
            unavailable: None,
            quarantined: self.quarantined,
            compactions_deferred: self.deferred,
            compaction_error: self.stalled.as_ref().map(|(stage, _)| *stage),
            read_only: self.read_only,
            programmed_bytes: self.programmed,
            copied_bytes: self.copied,
            erased_sectors: self.erased,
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
    use crate::state::{DeviceRecord, FcRecord, Meta};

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
            // cut was noticed) or it did not: never anything else.
            let got = j.state();
            assert!(
                got == &states[done] || got == &states[(done + 1).min(changes.len())],
                "budget {budget}: {done} commits"
            );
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
        let at = j.state().kv["dev/x"].data.places().expect("in RAM")[0].0;
        // Bits of the value cleared after it was committed (as a NOR write can).
        j.flash.get_mut().write(at + 10, &[0x00]).unwrap();
        assert!(j.kv_read("dev/x").is_err());
    }

    /// The state as the store's users see it: the records and every value.
    fn logical(j: &Journal<MemFlash>) -> (Vec<Change>, Vec<(String, Vec<u8>)>) {
        let kv = j.state().kv.keys().map(|k| (k.to_string(), j.kv_read(&k.as_str()).unwrap().unwrap())).collect();
        (j.state().snapshot_without_kv(), kv)
    }

    fn put(j: &mut Journal<MemFlash>, key: &str, v: &[u8]) {
        j.commit_many(&HostState::kv_changes(key, v)).unwrap();
    }

    impl Journal<MemFlash> {
        fn kv_delete_for_test(&mut self, key: &str) {
            self.commit(Change::KvDel(key.to_string())).unwrap();
        }
    }

    fn fc(limit: u32) -> Change {
        Change::Fc(1, FcRecord { key_seq: 0, limit, generation: limit })
    }

    fn damage(j: &mut Journal<MemFlash>, key: &str, part: usize) {
        let at = j.state().kv[key].data.places().unwrap_or_else(|| panic!("{key} in RAM"))[part].0 + 3;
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
        assert!(st.live_sectors <= st.sectors - 2, "{st:?}");
        // Each quarantined once, counted; no compaction stopped.
        assert_eq!((st.quarantined, st.compactions_deferred), (2, 0), "{st:?}");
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

    /// The sector the oldest records are in, and where `key`'s parts are.
    fn places(j: &Journal<MemFlash>, key: &str) -> Vec<(u32, u16)> {
        j.state().kv[key].data.places().unwrap_or_else(|| panic!("{key} in RAM")).to_vec()
    }

    fn oldest(j: &Journal<MemFlash>) -> usize {
        j.seqs.iter().position(|s| *s == Some(j.live_from)).expect("a live sector")
    }

    /// A value of three parts, the first in the oldest sector after 60
    /// device records, and others.
    fn three_parts() -> (Journal<MemFlash>, Vec<(String, Vec<u8>)>) {
        let mut j = Journal::open(MemFlash::new(16, 4096)).unwrap();
        for i in 0..60 {
            j.commit(Change::Device(dev(i))).unwrap();
        }
        let values: Vec<(String, Vec<u8>)> =
            vec![("dev/a".into(), big(1, 1000)), ("dev/big".into(), big(2, 9000)), ("dev/c".into(), big(3, 700))];
        for (k, v) in &values {
            j.put(k, v, false).unwrap();
        }
        j.commit(fc(5)).unwrap();
        assert_eq!(places(&j, "dev/big").len(), 3);
        assert_eq!(places(&j, "dev/big")[0].0 / 4096, oldest(&j) as u32);
        (j, values)
    }

    /// Faults the reads of `key`'s part `part`, `n` times.
    fn fault(j: &mut Journal<MemFlash>, key: &str, part: usize, n: usize) {
        let (at, len) = places(j, key)[part];
        j.flash.get_mut().read_faults = Some((at..at + u32::from(len), n));
    }

    /// A read error while a value is copied (here, its last part, two
    /// sectors on) is read again; one that lasts beyond the retries stops
    /// the compaction before anything is written: the sector stays live,
    /// nothing is programmed, dropped or quarantined, and the next
    /// compaction, the error gone, copies the value. It used to be dropped
    /// (logged) and its sector given back: the only copy of a good value
    /// lost to one failed read.
    #[test]
    fn a_read_error_while_a_value_is_copied_keeps_its_sector() {
        let (mut j, values) = three_parts();
        // As many failed reads as retries: read again, copied.
        let mut again = Journal::open(j.flash.get_mut().clone()).unwrap();
        fault(&mut again, "dev/big", 2, READ_RETRIES as usize);
        assert!(again.reclaim(0).unwrap());
        assert_eq!((again.stats().compactions_deferred, again.kv_read("dev/big").unwrap()), (0, Some(big(2, 9000))));
        let want = logical(&j);
        let sector = oldest(&j);
        fault(&mut j, "dev/big", 2, READ_RETRIES as usize + 1);
        let (programmed, head) = (j.stats().programmed_bytes, j.head);
        let e = j.reclaim(0).unwrap_err();
        assert_eq!(e.to_string(), "read error (simulated)");
        assert!(j.seqs[sector].is_some(), "the sector is kept");
        assert_eq!(oldest(&j), sector);
        assert_eq!((j.stats().programmed_bytes, j.head), (programmed, head), "nothing written");
        assert_eq!((j.stats().quarantined, j.stats().generation), (0, 0));
        // What a reader sees did not change, now or after a restart.
        assert_eq!(logical(&j), want);
        let mut j = Journal::open(j.into_flash()).unwrap();
        assert_eq!(logical(&j), want);
        // The fault was transient: the next compaction copies the value.
        assert!(j.reclaim(0).unwrap());
        assert!(j.seqs[sector].is_none(), "given back");
        assert!(places(&j, "dev/big")[0].0 / 4096 != sector as u32);
        let j = Journal::open(j.into_flash()).unwrap();
        assert_eq!(logical(&j), want);
        for (k, v) in &values {
            assert_eq!(j.kv_read(k).unwrap().as_ref(), Some(v), "{k}");
        }
    }

    /// While a value cannot be read (here its first part, in the sector to
    /// compact: that record is skipped, the value read, and it fails), the
    /// compactions that would copy it stop: counted, reported
    /// (`compaction_error`), tried again as the head moves on, without a
    /// byte written. Values that would take the room kept for them are
    /// refused as a full store is, with the error said; the value is kept.
    /// Once it reads again, the compactions go on.
    #[test]
    fn compactions_wait_for_a_value_that_cannot_be_read() {
        let (mut j, values) = three_parts();
        fault(&mut j, "dev/big", 0, usize::MAX);
        let mut last = Vec::new();
        let mut refused = None;
        for round in 0..400u32 {
            j.commit(fc(100 + round)).unwrap();
            let v = big(round as u8, 1500);
            match j.put("dev/x", &v, false) {
                Ok(()) => last = v,
                Err(e) => {
                    refused = Some(e);
                    break;
                }
            }
        }
        let st = j.stats();
        assert!(st.compactions_deferred > 0, "{st:?}");
        assert_eq!(st.compaction_error, Some(STUCK_VALUE), "{st:?}");
        let e = refused.expect("the journal fills up");
        assert_eq!(e.kind(), io::ErrorKind::StorageFull);
        assert!(e.to_string().contains("compaction is stuck (a value could not be read: read error (simulated))"), "{e}");
        assert_eq!((st.quarantined, st.refused, st.copied_bytes), (0, 1, 0), "{st:?}");
        assert!(j.free_sectors() >= j.reserve(j.biggest()), "{st:?}");
        assert!(j.state().kv.contains_key("dev/big"));
        // The flash reads again: the next writes compact (the puts try
        // again after a few refusals), and every value is the last one
        // written, now and after a restart.
        j.flash.get_mut().read_faults = None;
        let mut taken = 0;
        for round in 0..100u32 {
            j.commit(fc(1000 + round)).unwrap();
            let v = big(round as u8 ^ 0x55, 1500);
            if j.put("dev/x", &v, false).is_ok() {
                (last, taken) = (v, taken + 1);
            }
            assert!(round < RETRY_EVERY_MAX + 2 || taken > 0, "round {round}: {:?}", j.stats());
        }
        assert!(taken > 60, "{taken}");
        assert!(j.stats().generation > 0);
        assert_eq!(j.stats().compaction_error, None);
        let mut want = values.clone();
        want.push(("dev/x".into(), last));
        let copy = j.flash.borrow().clone();
        for j in [&j, &Journal::open(copy).unwrap()] {
            assert_eq!(j.state().fc[0].unwrap().limit, 1099);
            assert_eq!(j.state().devices.len(), 60);
            for (k, v) in &want {
                assert_eq!(j.kv_read(k).unwrap().as_ref(), Some(v), "{k}");
            }
        }
    }

    /// Refused puts try the waiting compaction again only now and then (1,
    /// 2, 4 … 32 refusals apart), and a try that fails writes nothing.
    #[test]
    fn refused_puts_try_the_compaction_again_rarely_and_write_nothing() {
        let (mut j, _) = three_parts();
        fault(&mut j, "dev/big", 0, usize::MAX);
        let mut round = 0;
        while j.put("dev/x", &big(round as u8, 1500), false).is_ok() {
            j.commit(fc(100 + round)).unwrap();
            round += 1;
            assert!(round < 400);
        }
        let before = j.stats();
        for i in 0..100u8 {
            let e = j.put("dev/x", &big(i, 1500), false).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::StorageFull);
        }
        let after = j.stats();
        let tries = after.compactions_deferred - before.compactions_deferred;
        assert!((5..=8).contains(&tries), "{tries} tries");
        assert_eq!((after.programmed_bytes, after.refused - before.refused), (before.programmed_bytes, 100));
    }

    /// The device records and a value of two parts in the oldest sector,
    /// its second in the next.
    fn devices_and_a_value(devices: u8, len: usize) -> Journal<MemFlash> {
        let mut j = Journal::open(MemFlash::new(16, 4096)).unwrap();
        for i in 0..devices {
            j.commit(Change::Device(dev(i))).unwrap();
        }
        j.put("dev/v", &big(9, len), false).unwrap();
        let p = places(&j, "dev/v");
        assert_eq!((p.len(), p[0].0 / 4096, p[1].0 / 4096), (2, oldest(&j) as u32, oldest(&j) as u32 + 1));
        j
    }

    /// A value that cannot be read for a while, in a sector with many other
    /// records (the device records), and the hub writing on: values,
    /// refused while the compactions wait, and frame counters, always
    /// taken. The waiting compactions write nothing (they used to copy the
    /// device records again at every try, until no room was left to compact
    /// at all and the frame counters were refused for good). Once the value
    /// reads again everything goes on and nothing is lost but, if the room
    /// ran out first, that value (quarantined); the same after a restart.
    #[test]
    fn a_transient_read_error_under_load_leaves_room_to_compact() {
        for (devices, len, failures) in [(100u8, 3000, 8), (30, 4000, 17), (100, 3000, 400)] {
            let mut j = devices_and_a_value(devices, len);
            fault(&mut j, "dev/v", 1, failures);
            let mut refused = 0;
            let mut last = vec![Vec::new(); 5];
            for round in 0..1500u32 {
                j.commit(fc(round)).unwrap_or_else(|e| panic!("{devices}/{len}/{failures}, round {round}: {e}"));
                let k = round as usize % 5;
                let v = big(round as u8, 1500);
                match j.put(&format!("x/{k}"), &v, false) {
                    Ok(()) => last[k] = v,
                    Err(e) => {
                        assert_eq!(e.kind(), io::ErrorKind::StorageFull, "{e}");
                        refused += 1;
                    }
                }
            }
            let st = j.stats();
            let ctx = format!("{devices}/{len}/{failures}: {st:?}, {refused} refused");
            assert!(st.compactions_deferred > 0, "{ctx}");
            assert_eq!(st.compaction_error, None, "{ctx}");
            assert!(st.generation > 50, "{ctx}");
            let quarantined = st.quarantined;
            assert!(quarantined <= 1, "{ctx}");
            j.flash.get_mut().read_faults = None;
            let check = |j: &Journal<MemFlash>| {
                assert_eq!(j.state().fc[0].unwrap().limit, 1499, "{ctx}");
                assert_eq!(j.state().devices.len(), usize::from(devices), "{ctx}");
                let v = j.kv_read("dev/v").unwrap();
                assert_eq!(v, (quarantined == 0).then(|| big(9, len)), "{ctx}");
                for (k, want) in last.iter().enumerate().filter(|(_, v)| !v.is_empty()) {
                    assert_eq!(j.kv_read(&format!("x/{k}")).unwrap().as_ref(), Some(want), "{ctx}");
                }
            };
            check(&j);
            let want = logical(&j);
            let j = Journal::open(j.into_flash()).unwrap();
            check(&j);
            assert_eq!(logical(&j), want, "{ctx}");
        }
    }

    /// Steady state: long-lived 2100 B values at about 70 % of the room,
    /// other values churning, frame counters, and a read fault on a part of
    /// the value the next compaction copies. Faults of 2 or 3 reads (the
    /// retries read past them) and of 6 (waited out: the room kept for
    /// compacting is ample) drop no value. At a threshold of two free
    /// sectors without retries, a third of such runs dropped one at the
    /// first failed try (the settings in `cfg/` lost after a restart).
    #[test]
    fn transient_read_faults_in_steady_state_drop_no_value() {
        let mut seed = 0x2545_f491_u32;
        let mut rand = |n: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed % n
        };
        let (mut faults, mut waited) = (0, 0);
        for sectors in [16u32, 32] {
            for trial in 0..40u32 {
                let failures = [2, 3, 6][trial as usize % 3];
                let mut j = Journal::open(MemFlash::new(sectors, 4096)).unwrap();
                let mut long = Vec::new();
                while j.stats().fill_pct() < 60 {
                    let (k, v) = (format!("cfg/{}", long.len()), big(long.len() as u8, 2100));
                    j.put(&k, &v, false).unwrap();
                    long.push((k, v));
                }
                let (inject, mut injected) = (50 + rand(300), false);
                for round in 0..600u32 {
                    j.commit(fc(round)).unwrap();
                    let n = 200 + rand(1300) as usize;
                    let _ = j.put(&format!("x/{}", round % 4), &big(round as u8, n), false);
                    if round >= inject && !injected {
                        // A part of a long-lived value in the oldest sector,
                        // or the part after it.
                        let lo = oldest(&j) as u32 * 4096;
                        let in_oldest = |p: &[(u32, u16)]| p.iter().any(|(o, _)| (lo..lo + 4096).contains(o));
                        let hit = long.iter().map(|(k, _)| places(&j, k)).find(|p| in_oldest(p));
                        if let Some(p) = hit {
                            let (at, len) = p[if rand(2) == 0 { 0 } else { p.len() - 1 }];
                            j.flash.get_mut().read_faults = Some((at..at + u32::from(len), failures));
                            (faults, injected) = (faults + 1, true);
                        }
                    }
                }
                let st = j.stats();
                let ctx = format!("{sectors} sectors, trial {trial}, {failures} failed reads: {st:?}");
                // The fault was read (it counted down or its sector was
                // erased after the copy).
                let left = j.flash.get_mut().read_faults.as_ref().map(|f| f.1);
                assert!(!injected || left.is_none_or(|n| n < failures), "{ctx}");
                assert_eq!((st.quarantined, st.compaction_error), (0, None), "{ctx}");
                waited += u32::from(st.compactions_deferred > 0);
                assert!(st.fill_pct() >= 60 && st.fill_pct() <= 90, "{ctx}");
                j.flash.get_mut().read_faults = None;
                let want = logical(&j);
                let j = Journal::open(j.into_flash()).unwrap();
                assert_eq!(logical(&j), want, "{ctx}");
                for (k, v) in &long {
                    assert_eq!(j.kv_read(k).unwrap().as_ref(), Some(v), "{ctx}: {k}");
                }
            }
        }
        std::eprintln!("{faults} faults injected, {waited} runs waited a compaction out");
        assert!(faults >= 70 && waited > 10, "{faults} faults, {waited} waited");
    }

    /// A value that may be refused (`always` off) is never what a value
    /// is dropped for. Here a 9000 B put needs a compaction of the oldest
    /// sector (short values, then the first part of a 9000 B value whose
    /// read fails) with the head near the end of its sector: the room left
    /// takes that sector's copies, but not those and the put twice over.
    /// The compaction stops and the put is refused; nothing is dropped.
    /// The put's bytes used to count against that room as a frame
    /// counter's do, and the value was dropped to admit it.
    #[test]
    fn a_put_that_may_be_refused_drops_no_value() {
        let mut j = Journal::open(MemFlash::new(16, 4096)).unwrap();
        for i in 0..10u8 {
            j.put(&format!("s/{i}"), &big(i, 190), false).unwrap();
        }
        j.put("dev/v", &big(9, 9000), false).unwrap();
        let sector = oldest(&j);
        assert_eq!(places(&j, "dev/v")[0].0 / 4096, sector as u32);
        let mut round = 0u8;
        while j.live() < 8 {
            j.put("fill", &big(round, 3000), false).unwrap();
            round += 1;
        }
        let mut i = 0;
        while j.head.is_some_and(|(_, off)| j.size - off > 600) {
            j.commit(Change::Device(dev(i))).unwrap();
            i += 1;
        }
        assert_eq!((j.live(), j.free_sectors(), j.stats().generation), (8, 8, 0));
        fault(&mut j, "dev/v", 0, 10);
        let e = j.put("x", &big(1, 9000), false).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::StorageFull, "{e}");
        let st = j.stats();
        assert_eq!((st.quarantined, st.compaction_error), (0, Some(STUCK_VALUE)), "{st:?}");
        assert!(j.seqs[sector].is_some(), "the sector is kept");
        // The fault gone, the next writes compact and take the put.
        j.flash.get_mut().read_faults = None;
        for r in 0..40 {
            j.commit(fc(r)).unwrap();
            if j.put("x", &big(1, 9000), false).is_ok() {
                break;
            }
        }
        let j = Journal::open(j.into_flash()).unwrap();
        assert_eq!(j.kv_read("dev/v").unwrap(), Some(big(9, 9000)));
        assert_eq!(j.kv_read("x").unwrap(), Some(big(1, 9000)));
        assert_eq!(j.stats().quarantined, 0);
    }

    /// A value that never reads again: the frame counters (and the other
    /// records the hub must write) are always taken. Before the room left
    /// could no longer take the oldest sector's copies, the value is
    /// quarantined (counted, logged as an error) and the compactions go
    /// on. Whether its unreadable part is in the sector to compact or in a
    /// later one; a restart reads the rest, the fault still there.
    #[test]
    fn frame_counters_are_written_through_a_lasting_read_error() {
        for part in [0, 1] {
            let mut j = devices_and_a_value(30, 4000);
            fault(&mut j, "dev/v", part, usize::MAX);
            for round in 0..6000u32 {
                j.commit(fc(round)).unwrap_or_else(|e| panic!("part {part}, round {round}: {e}"));
            }
            let st = j.stats();
            assert_eq!((st.quarantined, st.compaction_error), (1, None), "part {part}: {st:?}");
            assert!(st.generation > 10, "part {part}: {st:?}");
            assert_eq!(j.kv_read("dev/v").unwrap(), None);
            // Values are taken again.
            j.put("dev/w", &big(4, 2000), false).unwrap();
            let want = logical(&j);
            let j = Journal::open(j.into_flash()).unwrap();
            assert_eq!(logical(&j), want, "part {part}");
            assert_eq!((j.state().devices.len(), j.state().fc[0].unwrap().limit), (30, 5999));
        }
    }

    /// A record other than a value that cannot be read (a device record)
    /// does not stop the compaction: RAM holds every such record, and
    /// they are written again from it.
    #[test]
    fn a_record_that_cannot_be_read_is_written_again_from_ram() {
        let mut j = devices_and_a_value(30, 4000);
        let at = 16 + 5 * 24;
        j.flash.get_mut().read_faults = Some((at + 4..at + 24, usize::MAX));
        let sector = oldest(&j);
        assert!(j.reclaim(0).unwrap());
        assert!(j.seqs[sector].is_none());
        assert_eq!((j.stats().quarantined, j.stats().compaction_error), (0, None));
        let want = logical(&j);
        let j = Journal::open(j.into_flash()).unwrap();
        assert_eq!(logical(&j), want);
        assert_eq!(j.state().devices.len(), 30);
        assert_eq!(j.kv_read("dev/v").unwrap(), Some(big(9, 4000)));
        // A short value's record (the value kept in RAM): the short values
        // are written again from RAM.
        let mut j = Journal::open(MemFlash::new(16, 4096)).unwrap();
        for i in 0..3 {
            j.commit(Change::Device(dev(i))).unwrap();
        }
        j.put("cfg/x", b"short", false).unwrap();
        j.put("dev/v", &big(9, 6000), false).unwrap();
        // Its record after the header and three device records.
        j.flash.get_mut().read_faults = Some((16 + 3 * 24 + 4..16 + 4 * 24, usize::MAX));
        assert!(j.reclaim(0).unwrap());
        let j = Journal::open(j.into_flash()).unwrap();
        assert_eq!(j.kv_read("cfg/x").unwrap().as_deref(), Some(&b"short"[..]));
        assert_eq!((j.state().devices.len(), j.kv_read("dev/v").unwrap()), (3, Some(big(9, 6000))));
    }

    /// A read that returns other bytes once (no error) is read again: the
    /// value is copied, not quarantined; damage that reads the same twice
    /// is quarantined.
    #[test]
    fn a_mismatch_read_once_is_not_damage() {
        struct Glitch(MemFlash, Range<u32>, usize);
        impl Flash for Glitch {
            fn sector_size(&self) -> u32 {
                self.0.sector_size()
            }
            fn sectors(&self) -> u32 {
                self.0.sectors()
            }
            fn read(&mut self, offset: u32, buf: &mut [u8]) -> io::Result<()> {
                self.0.read(offset, buf)?;
                if self.2 > 0 && self.1.contains(&offset) {
                    self.2 -= 1;
                    buf[0] ^= 0x10;
                }
                Ok(())
            }
            fn write(&mut self, offset: u32, data: &[u8]) -> io::Result<()> {
                self.0.write(offset, data)
            }
            fn erase(&mut self, sector: u32) -> io::Result<()> {
                self.0.erase(sector)
            }
        }
        use std::ops::Range;
        let (j, values) = three_parts();
        let (at, _) = places(&j, "dev/big")[1];
        let sector = oldest(&j);
        let mut j = Journal::open(Glitch(j.into_flash(), at..at + 1, 1)).unwrap();
        assert!(j.reclaim(0).unwrap());
        assert_eq!(j.stats().quarantined, 0);
        assert!(j.seqs[sector].is_none());
        let j = Journal::open(j.into_flash().0).unwrap();
        for (k, v) in &values {
            assert_eq!(j.kv_read(k).unwrap().as_ref(), Some(v), "{k}");
        }
        // Damaged for good (its middle part): quarantined, counted, and
        // absent after a restart too.
        let (mut j, _) = three_parts();
        damage(&mut j, "dev/big", 1);
        let sector = oldest(&j);
        assert!(j.reclaim(0).unwrap());
        assert_eq!(j.stats().quarantined, 1);
        assert!(j.seqs[sector].is_none());
        let j = Journal::open(j.into_flash()).unwrap();
        assert_eq!(j.kv_read("dev/big").unwrap(), None);
        assert!(j.state().kv_pending.is_none());
        assert_eq!(j.kv_read("dev/a").unwrap(), Some(big(1, 1000)));
        assert_eq!(j.kv_read("dev/c").unwrap(), Some(big(3, 700)));
    }

    /// The wear counters: every byte the journal programs and every
    /// erase, as the flash sees them; the bytes compactions copied are
    /// part of them; nothing is written for the counters.
    #[test]
    fn wear_is_counted_as_the_flash_sees_it() {
        #[derive(Default)]
        struct Counting(Option<MemFlash>, u64, u32);
        impl Flash for Counting {
            fn sector_size(&self) -> u32 {
                self.0.as_ref().unwrap().sector_size()
            }
            fn sectors(&self) -> u32 {
                self.0.as_ref().unwrap().sectors()
            }
            fn read(&mut self, offset: u32, buf: &mut [u8]) -> io::Result<()> {
                self.0.as_mut().unwrap().read(offset, buf)
            }
            fn write(&mut self, offset: u32, data: &[u8]) -> io::Result<()> {
                self.1 += data.len() as u64;
                self.0.as_mut().unwrap().write(offset, data)
            }
            fn erase(&mut self, sector: u32) -> io::Result<()> {
                self.2 += 1;
                self.0.as_mut().unwrap().erase(sector)
            }
        }
        let mut j = Journal::open(Counting(Some(MemFlash::new(16, 4096)), 0, 0)).unwrap();
        let st = j.stats();
        // The first sector opened: its erase and header.
        assert_eq!((st.programmed_bytes, st.copied_bytes, st.erased_sectors), (16, 0, 1));
        j.commit(fc(1)).unwrap();
        // A frame-counter record (8 + 10 B, padded to 20) and its commit byte.
        assert_eq!(j.stats().programmed_bytes, 16 + 20 + 1);
        // A mixed workload: values kept (copied by the compactions) and
        // values rewritten, checkpoints.
        let mut logical = 0u64;
        for k in 0..6 {
            j.put(&format!("udef/{k}"), &big(k, 900), false).unwrap();
            logical += 900;
        }
        for round in 0..300u32 {
            j.commit(fc(round)).unwrap();
            let v = big(round as u8, 200 + (round as usize * 37) % 3000);
            j.put(&format!("dev/{}", round % 7), &v, false).unwrap();
            logical += v.len() as u64;
        }
        let st = j.stats();
        let f = j.into_flash();
        assert_eq!((st.programmed_bytes, st.erased_sectors), (f.1, f.2), "{st:?}");
        assert!(st.copied_bytes > 0 && st.copied_bytes < st.programmed_bytes, "{st:?}");
        let wa = st.programmed_bytes as f64 / logical as f64;
        std::eprintln!("{st:?}: {logical} B of values, write amplification {wa:.2}");
        assert!(wa < 3.0, "{wa}");
        // A restart starts them again.
        let j = Journal::open(f.0.unwrap()).unwrap();
        assert_eq!((j.stats().programmed_bytes, j.stats().copied_bytes, j.stats().erased_sectors), (0, 0, 0));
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
            let j = Journal::open(j.into_flash()).unwrap();
            assert_eq!(j.state().fc[0].unwrap().limit, 2, "budget {budget}");
            assert_eq!(j.kv_read("k/new").unwrap(), Some(big(9, 3000)), "budget {budget}");
            for (k, v) in &want.1 {
                assert_eq!(j.kv_read(k).unwrap().as_ref(), Some(v), "budget {budget}: {k}");
            }
            if done {
                break;
            }
        }
        assert!(cut_at.len() > 20, "{cut_at:?}");
    }

    /// An earlier release's journal: a snapshot of the state (its values
    /// in parts of [`crate::state::KV_PART`] bytes) in fresh sectors.
    fn write_old_snapshot(j: &mut Journal<MemFlash>) {
        j.next_sector().unwrap();
        let g = j.generation + 1;
        j.write_record(rec::SNAP_BEGIN, &g.to_le_bytes()).unwrap();
        let mut records = j.state.snapshot_without_kv();
        for k in j.state.kv.keys().map(|k| k.to_string()).collect::<Vec<_>>() {
            records.extend(HostState::kv_changes(&k, &j.kv_read(&k).unwrap().unwrap()));
        }
        for c in &records {
            let (t, p) = c.encode();
            j.write_record(t, &p).unwrap();
        }
        let mut end = g.to_le_bytes().to_vec();
        end.extend_from_slice(&(records.len() as u32).to_le_bytes());
        j.write_record(rec::SNAP_END, &end).unwrap();
    }

    /// Device records of ~2.1 KB and last values of ~190 B: a 128 KiB
    /// journal held 26 devices before it filled up for good (a snapshot
    /// needed a free half; 2 KB parts left half sectors empty). Now the
    /// records fill most of the ring; past that, a value is refused while
    /// frame counters, deletes and smaller values still go.
    #[test]
    fn the_ring_holds_twice_the_devices_and_refuses_values_beyond() {
        let mut j = Journal::open(MemFlash::new(32, 4096)).unwrap();
        let mut n = 0u32;
        let refused = loop {
            if let Err(e) = j.put(&format!("dev/zb:00124b00{n:08x}"), &big(n as u8, 2100), false) {
                break e;
            }
            if let Err(e) = j.put(&format!("st/zb:00124b00{n:08x}"), &big(!(n as u8), 190), false) {
                break e;
            }
            j.commit(fc(n)).unwrap();
            n += 1;
        };
        assert_eq!(refused.kind(), io::ErrorKind::StorageFull);
        assert!(n >= 38, "{n} devices: {:?}", j.stats());
        let st = j.stats();
        assert!(st.fill_pct() >= 95, "{st:?}");
        // Full for such a value, though the fill is below 100 %; still after
        // a value rewritten as large as it was (it skips the room check).
        assert!(st.refusing && st.refused == 1, "{st:?}");
        j.put("dev/zb:00124b0000000003", &big(9, 2100), false).unwrap();
        assert!(j.stats().refusing, "{:?}", j.stats());
        // What must go still does, many times over.
        j.put("hub/owner", &big(3, 300), true).unwrap();
        for i in 0..500 {
            j.commit(fc(1000 + i)).unwrap();
            j.commit(Change::Device(dev((i % 4) as u8))).unwrap();
        }
        // A value no larger than its old one, and deletes.
        j.put("st/zb:00124b0000000000", &big(7, 150), false).unwrap();
        assert!(j.stats().refusing);
        j.kv_delete_for_test("dev/zb:00124b0000000001");
        j.kv_delete_for_test("dev/zb:00124b0000000002");
        assert!(!j.stats().refusing, "{:?}", j.stats());
        j.put(&format!("dev/zb:00124b00{n:08x}"), &big(1, 2000), false).unwrap();
        let want = logical(&j);
        let j = Journal::open(j.into_flash()).unwrap();
        assert_eq!(logical(&j), want);
        assert_eq!(j.state().fc[0].unwrap().limit, 1499);
    }

    /// With no sector free (an earlier release filled the ring), a frame
    /// counter or a delete still goes: a sector is compacted first.
    #[test]
    fn a_full_ring_still_takes_frame_counters_and_deletes() {
        let mut j = Journal::open(MemFlash::new(8, 512)).unwrap();
        for i in 0..30 {
            j.append(&[fc(i)]).unwrap();
        }
        j.append(&HostState::kv_changes("dev/a", &big(1, 300))).unwrap();
        let mut i = 30;
        while j.append(&[fc(i)]).is_ok() {
            i += 1;
        }
        assert_eq!(j.free_sectors(), 0);
        j.commit(fc(i)).unwrap();
        j.commit(Change::KvDel("dev/a".into())).unwrap();
        let j = Journal::open(j.into_flash()).unwrap();
        assert_eq!(j.state().fc[0].unwrap().limit, i);
        assert_eq!(j.kv_read("dev/a").unwrap(), None);
    }

    /// What the occupancy counts for each record is what it takes.
    #[test]
    fn used_bytes_count_every_record() {
        use crate::state::{EndpointRecord, FwPending, Meta, NetworkRecord};
        let mut j = Journal::open(MemFlash::new(8, 4096)).unwrap();
        let net = NetworkRecord {
            pan_id: 1,
            ext_pan_id: [2; 8],
            channel: 15,
            channel_mask: 0,
            network_key: [3; 16],
            key_seq: 0,
            nwk_update_id: 0,
            tx_power: 0,
            nwk_manager: 0,
        };
        for c in [
            Change::Meta(Meta::default()),
            Change::Network(net),
            fc(1),
            Change::Fc(2, FcRecord { key_seq: 0, limit: 2, generation: 2 }),
            Change::Device(dev(1)),
            Change::Device(dev(2)),
            Change::FwPending(FwPending { version: 1, sha256: [0; 32], slot: 1, activated: false }),
            Change::Endpoint(EndpointRecord { ep: 1, profile: 0x104, device_id: 5, version: 0, in_clusters: vec![0, 3, 6], out_clusters: vec![0x19] }),
        ] {
            j.commit(c).unwrap();
        }
        let want: u32 = j.state().snapshot_without_kv().iter().map(|c| pad4(RECORD_OVERHEAD + c.encode().1.len() as u32)).sum();
        assert_eq!(j.used_bytes(), want);
    }

    /// While the records fit well in half of the ring, no more than half of
    /// it is live: an earlier release, which compacts into a free half, can
    /// take the journal over.
    #[test]
    fn small_networks_stay_within_half_the_ring() {
        let mut j = Journal::open(MemFlash::new(32, 4096)).unwrap();
        for i in 0..2000u32 {
            let d = i % 12;
            if i % 9 == 0 {
                j.put(&format!("dev/{d}"), &big(i as u8, 2100), false).unwrap();
            }
            j.put(&format!("st/{d}"), &big(i as u8, 190), false).unwrap();
            j.commit(fc(i)).unwrap();
            assert!(j.stats().live_sectors <= 16, "{i}: {:?}", j.stats());
        }
    }

    /// A value of 2.1 KB fills the room the head sector has: no sector is
    /// left half empty.
    #[test]
    fn values_fill_the_sectors() {
        let mut j = Journal::open(MemFlash::new(32, 4096)).unwrap();
        for i in 0..20u8 {
            j.put(&format!("dev/zb:00124b00000000{i:02x}"), &big(i, 2100), false).unwrap();
        }
        j.compact().unwrap();
        let data: u32 = 20 * (2100 + 13 + 23 + 3);
        assert!(j.stats().live_sectors <= data.div_ceil(4080) + 2, "{:?}", j.stats());
        for i in 0..20u8 {
            assert_eq!(j.kv_read(&format!("dev/zb:00124b00000000{i:02x}")).unwrap(), Some(big(i, 2100)));
        }
    }

    /// An earlier release's journal (a snapshot, values in 2 KB parts) is
    /// read and compacted sector by sector; a key deleted before the
    /// snapshot does not come back once the snapshot's first sector is
    /// compacted (the sectors before it go first), at any reopen.
    #[test]
    fn an_earlier_releases_snapshot_is_compacted_away() {
        let mut j = Journal::open(MemFlash::new(16, 4096)).unwrap();
        put(&mut j, "dev/gone", &big(1, 3000));
        j.commit(Change::KvDel("dev/gone".into())).unwrap();
        j.commit(Change::Device(dev(9))).unwrap();
        j.commit(Change::DeviceDel([9; 8])).unwrap();
        for k in 0..5u8 {
            put(&mut j, &format!("dev/{k}"), &big(k, 2500));
        }
        write_old_snapshot(&mut j);
        j.commit(fc(5)).unwrap();
        put(&mut j, "dev/1", &big(0x11, 2600));
        let want = logical(&j);
        let mut j = Journal::open(j.into_flash()).unwrap();
        assert_eq!(logical(&j), want);
        for _ in 0..12 {
            if !j.reclaim(0).unwrap() {
                break;
            }
            let f = j.into_flash();
            j = Journal::open(f).unwrap();
            assert_eq!(logical(&j), want);
            assert!(!j.state().kv.contains_key("dev/gone") && j.state().devices.is_empty());
        }
        assert!(j.stats().live_sectors <= 5, "{:?}", j.stats());
    }

    /// A journal an earlier release left full: its snapshot cut short when
    /// the ring filled up, then it went on writing into the snapshot's last
    /// sector (frame-counter checkpoints, values, devices), maybe until that
    /// filled too. Those records count; the snapshot's other sectors are
    /// given back, the frame counters raised once if that sector was full
    /// (checkpoints may have been lost), and the journal goes on.
    #[test]
    fn a_journal_left_full_comes_back() {
        left_full_then(false);
        left_full_then(true);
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
        // The first, cut after a value; then that release's records.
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
        // Sectors more, no compaction.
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

    /// A 16-sector journal as a release before 0.5.0 left it: every sector
    /// full, a snapshot begun in the last one that restates the first
    /// `restated` values (nine to a sector), the head full too. `sectors`:
    /// of the region. The last limit written: 500.
    fn full_after_a_snapshot_of_one_sector(sectors: u32, restated: usize) -> MemFlash {
        let mut j = Journal::open_with_base(MemFlash::new(sectors, 4096), 16).unwrap();
        let value = |k: usize| HostState::kv_changes(&format!("dev/{k:03}"), &big(k as u8, 400)).remove(0);
        let write = |j: &mut Journal<MemFlash>, c: &Change| {
            let (t, payload) = c.encode();
            j.write_record(t, &payload).unwrap();
        };
        (0..135).for_each(|k| write(&mut j, &value(k)));
        assert_eq!(j.head_seq, 15);
        j.next_sector().unwrap();
        j.write_record(rec::SNAP_BEGIN, &7u32.to_le_bytes()).unwrap();
        (0..restated).for_each(|k| write(&mut j, &value(k)));
        while j.head.unwrap().1 + 20 <= 4096 {
            write(&mut j, &fc(500));
        }
        assert_eq!((j.head_seq, j.live()), (16, 16));
        j.into_flash()
    }

    fn values(j: &Journal<MemFlash>) -> usize {
        (0..135).filter(|k| j.kv_read(&format!("dev/{k:03}")).unwrap() == Some(big(*k as u8, 400))).count()
    }

    /// No room for the raised limit: nothing is written, each open raises
    /// it again, and the journal says that it takes no more writes.
    #[test]
    fn a_limit_raised_without_room_is_raised_at_every_open() {
        let mut flash = full_after_a_snapshot_of_one_sector(16, 5);
        for _ in 0..3 {
            let mut j = Journal::open(flash).unwrap();
            assert_eq!((j.state().fc[0].unwrap().limit, values(&j)), (500 + FC_MARGIN, 135));
            assert_eq!(j.commit(fc(600)).unwrap_err().kind(), io::ErrorKind::StorageFull);
            assert_eq!(j.put("a", b"b", true).unwrap_err().kind(), io::ErrorKind::StorageFull);
            assert!(j.commit(Change::KvDel("dev/001".into())).is_err() && j.compact().is_err());
            let st = j.stats();
            assert!(st.read_only && (st.programmed_bytes, st.erased_sectors) == (0, 0), "{st:?}");
            flash = j.into_flash();
        }
    }

    /// What the fuzzer found (`fuzz/seeds/store_journal`, their flash
    /// images), a snapshot begun in the last sector: four sectors with one
    /// number; the last sector with the last number there is.
    #[test]
    fn a_limit_is_never_lower_at_the_next_open() {
        let same_number = [
            "5a484a3131ff5d09ffffffff60fa36e2140013000229ffffffffd16665652a6565658b8b8b8b8b091a3ee4af100013000202ffd56565658b8b8b8b8b8b8b8b09cfe2ba350800130002ffffff0001fffff02e2e3f01009000ff56b959fcffffff0100170081c16117a0ffffff04000100ffffffff28745791",
            "5a484a31d6ffff81fffffffffe18dbd207000100ffffffffff0690ca1139",
            "5a484a31d6ffff81fffffffffe18dbd204000100fbf90d000dfe66f504000100fbf90d532ad713b704000100fbff06902c9f8c1f",
            "5a484a31d6ffff81fffffffffe18dbd206000100ffff1bffff297d1d80e6ffff05000100ffffffffff42fcc91cffffff01009000ff56b959fcffffff0100170081c16117a0ffffff07000100ffffff1bffff29de7eb3aaff05000100ffffffffff42fcc91cffffff01009000ff56b959fcffffff0100170081c16117a0ffffff04000100ffffff296b72256405000100ffffffffff42fcc91cffffff01009000ff56b959fcffffff0100170081c16117a0ffffff07000100ffffffffff0690ca1139",
            "5a484a31d6ffff81fffffffffe18dbd204000100fbf90d000dfe66f504000100fbf90d532ad713b705000100fbf90dff29ca75705fffffff03000100ffff29d1473ad4ff0700ffffffffdfffffff8628bc6b4eff0d0013000229ff658b8b8b8b8b8b8b03095870f593ffffff0c00130002ffffffffffffffffffff865cd7464d0000ff002bf019cd",
        ];
        let last_number = [
            "5a484a3131ff5d09ffffffff60fa36e20a0013000229ff4bffffffff069072a04e4a",
            "5a484a31d6ffff81fffffffffe18dbd201000100f9b0cd5c0dffffff0200ff13ff4710df0792ffff01ffffffd16665652a6565658b8b8b8b",
            "5a484a31ffffffffffffffffc9d0072201009000ff56b959fcffffff0100170081c16117a0ffffff02000100ffffc14c8f9effff01000d00ff3d8863f8ffffff0100170081c16117a0ffffff01000100901f852814",
            "5a484a31d679ff81ffffffff4b8a535204000000ffffff29c71d345c05000100ffffffffff42fcc91cffffff01009000ff56b959fcffffff0100170081c16117a0ffffff07000100ffffffffff0690ca1139",
            "5a484a31d6ffff81fffffffffe18dbd204000100fbf90d000dfe66f504000100fbf90d532ad713b705000100fbf90dff29ca75705fffffff03000100ffff29d1473ad4ff0700ffffffffdfffffff8628bc6b4eff0d0013000229ff658b8b8b8b8b8b8b03095870f593ffffff00001300e1976a63",
        ];
        for (sectors, limit) in [(same_number, 1_717_949_951), (last_number, u32::MAX)] {
            let mut flash = MemFlash::new(5, 256);
            for (i, hex) in sectors.iter().enumerate() {
                let byte = |k| u8::from_str_radix(&hex[k..k + 2], 16).unwrap();
                let bytes: Vec<u8> = (0..hex.len()).step_by(2).map(byte).collect();
                flash.write(i as u32 * 256, &bytes).unwrap();
            }
            let first = Journal::open(flash).unwrap();
            let state = first.state().clone();
            assert!(first.stats().read_only && state.fc.iter().flatten().any(|f| f.limit == limit), "{:?}", state.fc);
            assert_eq!(Journal::open(first.into_flash()).unwrap().state(), &state);
        }
    }

    /// Room found (the region is larger than that release's ring, or the
    /// oldest sector holds nothing in force): raised once, for good, and the
    /// journal goes on. A power cut on the way loses no record.
    #[test]
    fn a_limit_raised_with_room_is_stored() {
        use std::sync::{Arc, Mutex};
        #[derive(Clone)]
        struct Shared(Arc<Mutex<MemFlash>>);
        impl Flash for Shared {
            fn sector_size(&self) -> u32 {
                self.0.lock().unwrap().sector_size()
            }
            fn sectors(&self) -> u32 {
                self.0.lock().unwrap().sectors()
            }
            fn read(&mut self, offset: u32, buf: &mut [u8]) -> io::Result<()> {
                self.0.lock().unwrap().read(offset, buf)
            }
            fn write(&mut self, offset: u32, data: &[u8]) -> io::Result<()> {
                self.0.lock().unwrap().write(offset, data)
            }
            fn erase(&mut self, sector: u32) -> io::Result<()> {
                self.0.lock().unwrap().erase(sector)
            }
        }
        for (sectors, restated) in [(20, 5), (16, 9)] {
            let flash = full_after_a_snapshot_of_one_sector(sectors, restated);
            let open = |f: MemFlash| Journal::open_with_base(f, 16);
            let mut j = open(open(flash.clone()).unwrap().into_flash()).unwrap();
            assert_eq!((j.state().fc[0].unwrap().limit, values(&j)), (500 + FC_MARGIN, 135));
            assert!(!j.stats().read_only);
            j.commit(fc(500 + FC_MARGIN + 1)).unwrap();
            for budget in 0..80 {
                let shared = Shared(Arc::new(Mutex::new(flash.clone())));
                shared.0.lock().unwrap().budget = Some(budget);
                let _ = Journal::open_with_base(shared.clone(), 16);
                let mut f = shared.0.lock().unwrap().clone();
                f.budget = None;
                let j = open(f).unwrap();
                assert!(j.state().fc[0].unwrap().limit >= 500 && values(&j) == 135, "budget {budget}");
            }
        }
    }

    fn left_full_then(fill_last: bool) {
        let mut j = Journal::open(MemFlash::new(16, 4096)).unwrap();
        let values: Vec<(String, Vec<u8>)> = (0..6u8).map(|k| (format!("dev/{k}"), big(k, 2500))).collect();
        for (k, v) in &values {
            put(&mut j, k, v);
        }
        j.commit(Change::Device(dev(1))).unwrap();
        j.commit(fc(3)).unwrap();
        let live = j.stats().live_sectors;
        // That release's compaction: restating the state until the ring is
        // full; then what it went on writing (its compactions failed).
        j.next_sector().unwrap();
        j.write_record(rec::SNAP_BEGIN, &7u32.to_le_bytes()).unwrap();
        'full: for (k, v) in values.iter().cycle() {
            for c in HostState::kv_changes(k, v) {
                let (t, payload) = c.encode();
                if j.write_record(t, &payload).is_err() {
                    break 'full;
                }
            }
        }
        assert_eq!(j.free_sectors(), 0);
        assert!(j.head.is_some(), "room left in the last sector");
        let old = |j: &mut Journal<MemFlash>, c: &[Change]| j.append(c);
        old(&mut j, &[fc(500)]).unwrap();
        old(&mut j, &HostState::kv_changes("st/x", b"after")).unwrap();
        old(&mut j, &[Change::Device(dev(2))]).unwrap();
        let mut limit = 500;
        while fill_last && old(&mut j, &[fc(limit + 1)]).is_ok() {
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
        // And the journal goes on.
        for round in 1..=300u32 {
            j.commit(fc(limit + round)).unwrap();
            let (k, v) = &values[round as usize % 6];
            j.put(k, v, false).unwrap();
        }
        let want = logical(&j);
        let j = Journal::open(j.into_flash()).unwrap();
        assert_eq!(logical(&j), want);
        check(&j, limit + 300);
    }

    /// A power cut anywhere in the compaction of a sector keeps the state,
    /// and what is committed after the restart survives the next one.
    #[test]
    fn a_power_cut_while_a_sector_is_compacted_keeps_the_state() {
        let mut j = Journal::open(MemFlash::new(12, 4096)).unwrap();
        // The oldest sectors hold values still in force, a short one too.
        for i in 0..4u32 {
            j.put(&format!("cold/{i}"), &big(i as u8, 1800 + i as usize * 400), false).unwrap();
            j.put(&format!("st/{i}"), &big(i as u8, 100), false).unwrap();
            j.commit(fc(i)).unwrap();
        }
        for i in 0..6u32 {
            j.put("hot", &big(i as u8, 1500), false).unwrap();
        }
        let want = logical(&j);
        let flash = j.into_flash();
        let mut cuts = 0;
        for budget in (0..12_000).step_by(97) {
            let mut f = flash.clone();
            f.budget = Some(budget);
            let mut j = Journal::open(f).unwrap();
            let done = j.reclaim(0).is_ok();
            let mut f = j.into_flash();
            f.budget = None;
            let mut j = Journal::open(f).unwrap();
            assert_eq!(logical(&j), want, "budget {budget}");
            j.commit(fc(100)).unwrap();
            j.put("dev/new", &big(9, 3000), false).unwrap();
            let j = Journal::open(j.into_flash()).unwrap();
            assert_eq!(j.state().fc[0].unwrap().limit, 100, "budget {budget}");
            assert_eq!(j.kv_read("dev/new").unwrap(), Some(big(9, 3000)), "budget {budget}");
            if done {
                break;
            }
            cuts += 1;
        }
        assert!(cuts > 20, "{cuts}");
    }

    /// Values and frame counters in a small ring, a power cut after every
    /// few bytes programmed: what opens is the state after the last
    /// operation that returned, or after the one cut short.
    #[test]
    fn power_cut_at_every_point_of_puts_and_compactions() {
        let ops: Vec<(u8, usize)> = (0..80).map(|i| ((i * 7 % 5) as u8, [20, 100, 300, 700][i * 3 % 4])).collect();
        let run = |j: &mut Journal<MemFlash>, (k, n): (u8, usize), i: usize| -> io::Result<()> {
            if k == 4 {
                j.commit(fc(i as u32))
            } else {
                match j.put(&format!("k/{k}"), &big(i as u8, n), false) {
                    Err(e) if e.kind() == io::ErrorKind::StorageFull => Ok(()),
                    r => r,
                }
            }
        };
        let mut j = Journal::open(MemFlash::new(16, 512)).unwrap();
        let mut states = vec![logical(&j)];
        for (i, op) in ops.iter().enumerate() {
            run(&mut j, *op, i).unwrap();
            states.push(logical(&j));
        }
        assert!(j.stats().generation > 10, "{:?}", j.stats());
        for budget in (0..60_000).step_by(53) {
            let mut flash = MemFlash::new(16, 512);
            flash.budget = Some(budget);
            let mut done = 0;
            if let Ok(mut j) = Journal::open(flash.clone()) {
                for (i, op) in ops.iter().enumerate() {
                    if run(&mut j, *op, i).is_err() {
                        break;
                    }
                    done += 1;
                }
                flash = j.into_flash();
            }
            flash.budget = None;
            let j = Journal::open(flash).unwrap();
            let got = logical(&j);
            assert!(got == states[done] || got == states[(done + 1).min(ops.len())], "budget {budget}: {done} operations");
            if done == ops.len() {
                assert!(budget > 20_000, "{budget}");
                return;
            }
        }
        panic!("the operations never completed");
    }

    /// Random puts, deletes, frame counters and devices against a model,
    /// reopened now and then: the journal holds what the model holds.
    #[test]
    fn random_operations_match_a_model() {
        let mut rng = 0x2545_F491_4F6C_DD1Du64;
        let mut next = move |m: u64| {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng % m
        };
        let mut model: std::collections::BTreeMap<String, Vec<u8>> = Default::default();
        let mut j = Journal::open(MemFlash::new(16, 4096)).unwrap();
        let (mut limit, mut reclaimed) = (0, 0);
        for step in 0..3000 {
            let key = format!("k/{}", next(24));
            match next(10) {
                0..=5 => {
                    let n = [10, 120, 400, 900, 2100, 4500, 9000][next(7) as usize];
                    let v = big(next(256) as u8, n);
                    match j.put(&key, &v, false) {
                        Ok(()) => {
                            model.insert(key, v);
                        }
                        Err(e) => assert_eq!(e.kind(), io::ErrorKind::StorageFull, "step {step}"),
                    }
                }
                6 => {
                    j.commit(Change::KvDel(key.clone())).unwrap();
                    model.remove(&key);
                }
                7 | 8 => {
                    limit += 1;
                    j.commit(fc(limit)).unwrap();
                }
                _ => {
                    reclaimed += j.stats().generation;
                    let f = j.into_flash();
                    j = Journal::open(f).unwrap();
                }
            }
            if step % 50 == 0 {
                let got: std::collections::BTreeMap<String, Vec<u8>> = logical(&j).1.into_iter().collect();
                assert_eq!(got, model, "step {step}");
                assert_eq!(j.state().fc[0].map_or(0, |f| f.limit), limit, "step {step}");
            }
        }
        assert!(reclaimed > 50, "{reclaimed}");
    }

    /// A ring that may extend: it stays in its base sectors (what earlier
    /// releases read) until the records need more, then extends, and stays
    /// extended when opened again.
    #[test]
    fn the_ring_extends_once_the_records_need_it() {
        let mut j = Journal::open_with_base(MemFlash::new(80, 4096), 32).unwrap();
        for i in 0..30u32 {
            j.put(&format!("dev/{i:03}"), &big(i as u8, 2100), false).unwrap();
            j.commit(fc(i)).unwrap();
        }
        for round in 0..20u32 {
            j.put(&format!("dev/{:03}", round % 30), &big(round as u8, 2100), false).unwrap();
        }
        assert!(!j.stats().extended, "{:?}", j.stats());
        let f = j.into_flash();
        assert!(f.bytes()[32 * 4096..].iter().all(|b| *b == 0xFF), "nothing beyond the base");
        let mut j = Journal::open_with_base(f, 32).unwrap();
        assert_eq!(j.stats().sectors, 32);
        let mut n = 30;
        while j.put(&format!("dev/{n:03}"), &big(n as u8, 2100), false).is_ok() {
            n += 1;
        }
        let st = j.stats();
        assert!(st.extended && st.sectors == 80, "{st:?}");
        assert!(n >= 100, "{n} devices: {st:?}");
        let want = logical(&j);
        let j = Journal::open_with_base(j.into_flash(), 32).unwrap();
        assert!(j.stats().extended);
        assert_eq!(logical(&j), want);
    }

    /// A sector header numbered `u32::MAX` with its CRC right (damaged or
    /// foreign data, found by the `store_journal` fuzz target) leaves no
    /// next sequence: a commit that needs a new sector fails, where it
    /// panicked (overflow checks) or numbered the sector 0, the oldest at
    /// the next open, and lost what it took.
    #[test]
    fn a_head_at_the_end_of_the_sequence_range_takes_no_new_sector() {
        let mut flash = MemFlash::new(4, 256);
        flash.write(0, &header_bytes(u32::MAX)).unwrap();
        let mut j = Journal::open(flash).unwrap();
        let mut n = 0;
        while j.commit(Change::Device(dev(n))).is_ok() {
            n += 1;
            assert!(n < 100);
        }
        assert!(n > 0, "the head sector takes records");
        let e = j.commit(Change::Device(dev(200))).unwrap_err();
        assert!(e.to_string().contains("sequence exhausted"), "{e}");
        assert!(j.put("k", &[7; 300], true).is_err());
        let state = j.state().clone();
        assert_eq!(state.devices.len(), usize::from(n));
        let j = Journal::open(j.into_flash()).unwrap();
        assert_eq!(j.state(), &state);
    }

    /// A put that fails part way (the journal full) left its parts pending
    /// in RAM, where the next open, once a compaction had dropped them,
    /// read nothing pending: the state in RAM was not the journal's (found
    /// by the `store_journal` fuzz target, which reopens after every run).
    #[test]
    fn a_put_cut_short_leaves_nothing_pending() {
        let mut j = Journal::open(MemFlash::new(4, 256)).unwrap();
        j.commit(Change::KvDel("k3".into())).unwrap();
        let mut j = Journal::open(j.into_flash()).unwrap();
        assert!(j.put("k0", &[0xA4; 739], true).is_err());
        assert!(j.state().kv_pending.is_none());
        assert!(j.put("k0", &[0xC3; 735], true).is_err());
        j.commit(Change::Device(dev(194))).unwrap();
        assert!(j.put("k0", &[], false).is_err());
        let state = j.state().clone();
        let j = Journal::open(j.into_flash()).unwrap();
        assert_eq!(j.state(), &state);
        // Parts of a put cut by a power cut are not pending after an open.
        let mut flash = MemFlash::new(8, 512);
        flash.budget = Some(1200);
        let mut j = Journal::open(flash).unwrap();
        assert!(j.put("big", &[7; 1500], true).is_err());
        let mut flash = j.into_flash();
        flash.budget = None;
        let j = Journal::open(flash).unwrap();
        assert!(j.state().kv_pending.is_none());
    }

    /// A sector numbered far ahead of the others (a damaged header with its
    /// CRC right, found by the `store_journal` fuzz target): the oldest
    /// live sequence went up one at a time across the gap, so `compact`
    /// ran for billions of steps, and the bounded compaction of every
    /// commit never reached a sector to free.
    #[test]
    fn a_gap_in_the_sequence_is_crossed_at_once() {
        let mut flash = MemFlash::new(4, 256);
        flash.write(0, &header_bytes(0)).unwrap();
        flash.write(256, &header_bytes(4_000_000_000)).unwrap();
        let mut j = Journal::open(flash).unwrap();
        j.commit(Change::Device(dev(1))).unwrap();
        let state = j.state().clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let r = j.compact();
            let _ = tx.send((r.is_ok(), j));
        });
        let (ok, j) = rx.recv_timeout(std::time::Duration::from_secs(10)).expect("compact ends");
        assert!(ok);
        assert_eq!(j.state(), &state);
        assert_eq!(j.stats().live_sectors, 1);
        let j = Journal::open(j.into_flash()).unwrap();
        assert_eq!(j.state(), &state);
    }

    /// Sectors with the same sequence (damaged or foreign headers with
    /// their CRC right, found by the `store_journal` fuzz target): the
    /// compaction freed the first and moved the sequence on, which left
    /// the others, the old head with the newest records among them, for
    /// free sectors; the records were gone at the next open.
    #[test]
    fn sectors_with_the_same_sequence_are_all_compacted() {
        let mut flash = MemFlash::new(14, 256);
        for sector in [5, 6, 11, 12] {
            flash.write(sector * 256, &header_bytes(235_601_919)).unwrap();
        }
        let mut j = Journal::open(flash).unwrap();
        for d in [93, 255] {
            j.commit(Change::Device(dev(d))).unwrap();
        }
        j.compact().unwrap();
        j.commit(Change::Device(dev(199))).unwrap();
        j.compact().unwrap();
        j.put("k0", &[0xFF; 1088], true).unwrap();
        j.commit(Change::Device(dev(0))).unwrap();
        j.put("k7", &[13; 941], true).unwrap();
        let _ = j.compact();
        let state = j.state().clone();
        assert_eq!(state.devices.len(), 4);
        let j = Journal::open(j.into_flash()).unwrap();
        assert_eq!(j.state(), &state);
    }

    /// The head sector looked erased at its first free record but was not
    /// further on (found by the `store_journal` fuzz target): a record
    /// written over a zero byte under its commit byte failed its read-back
    /// (the commit refused) yet read as committed at the next open.
    #[test]
    fn a_head_sector_not_erased_beyond_its_records_takes_none() {
        let mut j = Journal::open(MemFlash::new(4, 256)).unwrap();
        j.commit(Change::Device(dev(1))).unwrap();
        let mut flash = j.into_flash();
        // The next record goes to 40..64, the one after it to 64..: its
        // commit byte at 67.
        flash.write(67, &[0]).unwrap();
        let mut j = Journal::open(flash).unwrap();
        j.commit(Change::Device(dev(2))).unwrap();
        j.commit(Change::Fc(1, FcRecord { key_seq: 0, limit: 7, generation: 1 })).unwrap();
        let state = j.state().clone();
        let j = Journal::open(j.into_flash()).unwrap();
        assert_eq!(j.state(), &state);
    }

    /// The erased end of a sector is read in pieces, to its last byte: a
    /// bit cleared anywhere in it (the end or the start of a piece, the
    /// sector's last byte) closes the sector; none, and the next record
    /// goes there.
    #[test]
    fn the_erased_end_is_checked_to_the_sectors_last_byte() {
        // The head after one device record: 16 + 24; its pieces from 44.
        let first = 40 + 4 + SCAN_PIECE as u32;
        for cleared in [None, Some(first - 1), Some(first), Some(4095)] {
            let mut j = Journal::open(MemFlash::new(4, 4096)).unwrap();
            j.commit(Change::Device(dev(1))).unwrap();
            assert_eq!(j.head, Some((0, 40)));
            let mut flash = j.into_flash();
            if let Some(at) = cleared {
                flash.write(at, &[0x7F]).unwrap();
            }
            let mut j = Journal::open(flash).unwrap();
            assert_eq!(j.head.is_some(), cleared.is_none(), "{cleared:?}");
            j.commit(Change::Device(dev(2))).unwrap();
            assert_eq!(j.head_seq > 1, cleared.is_some(), "{cleared:?}");
            let state = j.state().clone();
            let j = Journal::open(j.into_flash()).unwrap();
            assert_eq!(j.state(), &state, "{cleared:?}");
            assert_eq!(j.state().devices.len(), 2);
        }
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
