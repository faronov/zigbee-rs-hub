//! Local definitions in `hubdata` (device-support 9.2): definitions fetched
//! on demand (9.3), stored as standalone CBOR with the index-key hashes
//! they were found under, and read in place.
//!
//! The area is two halves written alternately. A half starts with a
//! 16-byte header `"ZLD1" | u32 generation | u32 crc32c(magic, generation)
//! | 0xFFFFFFFF`; the valid half with the higher generation is live.
//! Records follow, 4-byte aligned:
//!
//! ```text
//! u16 length (whole record) | u8 key count | u8 kind (1 = definition)
//! u32 crc32c(first 4 bytes, everything after the crc) | n x u64 key hashes
//! | standalone CBOR | 0xFF padding to 4
//! ```
//!
//! Erased bytes (`length` 0xFFFF) end the log. A record that fails its CRC
//! (power lost while appending) ends it too, and the next append first
//! compacts into the other half: the kept records are copied, then the new
//! header is written last, so a power cut during compaction leaves the old
//! half live. Fetched definitions are a cache, least recently stored first
//! out: a compaction for room keeps every pinned record (a paired device
//! resolves to it) and as many of the others as fit, newest first; what
//! does not fit next to the pinned ones is refused (`no_space`), never
//! written over data.
//!
//! The records are read in place through one view of the live half's used
//! part ([`DataFlash::view`]): appending writes after it, a compaction the
//! other half. A compaction that would erase a half still read (records of
//! two compactions ago someone kept) fails instead (`ResourceBusy`).

use std::io;
use std::ops::Range;

use hub_devices::bankcat::{Fetched, FetchedCatalog};
use hub_store::crc::crc32c;

use super::data::{DataFlash, Held, SECTOR};

const MAGIC: &[u8; 4] = b"ZLD1";
const HEADER: u32 = 16;
const KIND_DEF: u8 = 1;

fn align4(n: u32) -> u32 {
    (n + 3) & !3
}

fn header(generation: u32) -> [u8; 16] {
    let mut h = [0xFFu8; 16];
    h[..4].copy_from_slice(MAGIC);
    h[4..8].copy_from_slice(&generation.to_le_bytes());
    let c = crc32c(&h[..8]);
    h[8..12].copy_from_slice(&c.to_le_bytes());
    h
}

fn parse_header(b: &[u8]) -> Option<u32> {
    (b.len() >= 16 && &b[..4] == MAGIC && crc32c(&b[..8]).to_le_bytes() == b[8..12])
        .then(|| u32::from_le_bytes(b[4..8].try_into().unwrap()))
}

/// Bytes a record of `keys` index keys and `cbor` takes in the area.
pub fn record_len(keys: usize, cbor: usize) -> u32 {
    align4((8 + keys * 8 + cbor) as u32)
}

fn record(keys: &[u64], cbor: &[u8]) -> io::Result<Vec<u8>> {
    let len = 8 + keys.len() * 8 + cbor.len();
    if keys.is_empty() || keys.len() > 255 || len > 0xFFF0 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "local definition record size"));
    }
    let mut r = Vec::with_capacity(align4(len as u32) as usize);
    r.extend_from_slice(&(len as u16).to_le_bytes());
    r.push(keys.len() as u8);
    r.push(KIND_DEF);
    r.extend_from_slice(&[0; 4]);
    for k in keys {
        r.extend_from_slice(&k.to_le_bytes());
    }
    r.extend_from_slice(cbor);
    let mut c = r[..4].to_vec();
    c.extend_from_slice(&r[8..]);
    r[4..8].copy_from_slice(&crc32c(&c).to_le_bytes());
    r.resize(align4(len as u32) as usize, 0xFF);
    Ok(r)
}

/// Records of a half: the keys and where the CBOR is of each, the end of
/// the log; `clean` is false when a torn record ended it.
struct Scan {
    recs: Vec<(Vec<u64>, Range<usize>)>,
    end: u32,
    clean: bool,
}

impl Scan {
    /// The records over `used` (a view of the half up to [`Self::end`]).
    fn defs(self, used: &Held) -> Vec<Fetched> {
        self.recs.into_iter().map(|(keys, cbor)| Fetched { keys, cbor: used.slice(cbor) }).collect()
    }
}

/// Reads the live half at `base` of `half` bytes: its records, as views of
/// its used part only (the rest stays free for appends).
fn read_half(f: &dyn DataFlash, base: u32, half: u32) -> (Vec<Fetched>, u32, bool) {
    let s = scan(&f.view(base, half));
    let (end, clean) = (s.end, s.clean);
    (s.defs(&f.view(base, end)), end, clean)
}

#[inline(never)]
fn scan(half: &[u8]) -> Scan {
    let mut at = HEADER as usize;
    let mut recs = Vec::new();
    loop {
        if at + 8 > half.len() {
            return Scan { recs, end: at as u32, clean: true };
        }
        let len = u16::from_le_bytes([half[at], half[at + 1]]) as usize;
        if len == 0xFFFF {
            // Erased: the end, if everything up to the next 8 bytes is too.
            let clean = half[at..at + 8].iter().all(|b| *b == 0xFF);
            return Scan { recs, end: at as u32, clean };
        }
        let n = half[at + 2] as usize;
        if len < 8 + n * 8 || at + len > half.len() || n == 0 {
            return Scan { recs, end: at as u32, clean: false };
        }
        let r = &half[at..at + len];
        let mut c = r[..4].to_vec();
        c.extend_from_slice(&r[8..]);
        if crc32c(&c).to_le_bytes() != r[4..8] {
            return Scan { recs, end: at as u32, clean: false };
        }
        if r[3] == KIND_DEF {
            let keys = (0..n).map(|i| u64::from_le_bytes(r[8 + i * 8..16 + i * 8].try_into().unwrap())).collect();
            recs.push((keys, at + 8 + n * 8..at + len));
        }
        at += align4(len as u32) as usize;
    }
}

/// The local definitions area.
pub struct LocalDefs {
    offset: u32,
    half: u32,
    live: u8,
    generation: u32,
    end: u32,
    clean: bool,
    defs: Vec<Fetched>,
}

impl LocalDefs {
    /// Opens the area `[offset, offset + size)` (`size`: two halves of
    /// whole sectors). An area without a valid half is formatted.
    #[inline(never)]
    pub fn open(f: &mut dyn DataFlash, offset: u32, size: u32) -> io::Result<Self> {
        let half = (size / 2) / SECTOR * SECTOR;
        if half < 2 * SECTOR {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "local area too small"));
        }
        let gens: Vec<Option<u32>> = (0..2).map(|i| parse_header(&f.view(offset + i * half, HEADER))).collect();
        let live = match (gens[0], gens[1]) {
            (Some(a), Some(b)) => u8::from(b > a),
            (Some(_), None) => 0,
            (None, Some(_)) => 1,
            (None, None) => {
                f.erase(offset, half)?;
                f.write(offset, &header(1))?;
                0
            }
        };
        let generation = gens[live as usize].unwrap_or(1);
        let (defs, end, clean) = read_half(f, offset + live as u32 * half, half);
        Ok(Self { offset, half, live, generation, end, clean, defs })
    }

    /// The live records as a catalog (views of the area: whoever keeps it
    /// keeps the half it reads from being erased; replace it after a
    /// change).
    pub fn catalog(&self) -> FetchedCatalog {
        FetchedCatalog { defs: self.defs.clone() }
    }

    /// Records.
    pub fn defs(&self) -> &[Fetched] {
        &self.defs
    }

    /// Bytes used in the live half, and its size.
    pub fn usage(&self) -> (u32, u32) {
        (self.end, self.half)
    }

    /// The shards (top byte of the index keys) the records were found
    /// under, ascending.
    pub fn shards(&self) -> Vec<u8> {
        let mut v: Vec<u8> = Vec::new();
        for n in self.defs.iter().flat_map(|d| d.keys.iter().map(|k| zdef::bank::shard_of(*k))) {
            if let Err(i) = v.binary_search(&n) {
                v.insert(i, n);
            }
        }
        v
    }

    /// Whether records of `sizes` (each [`record_len`]) fit next to the
    /// live ones `keep` pins, without the others.
    pub fn fits(&self, keep: &dyn Fn(&Fetched) -> bool, sizes: &[u32]) -> bool {
        let pinned: u32 = self.defs.iter().filter(|d| keep(d)).map(|d| record_len(d.keys.len(), d.cbor.len())).sum();
        HEADER + pinned + sizes.iter().sum::<u32>() <= self.half
    }

    fn base(&self, half: u8) -> u32 {
        self.offset + half as u32 * self.half
    }

    /// Copies the live records into the other half and makes it live,
    /// leaving `room` bytes free if it can: every record `keep` pins, then
    /// the others newest first while they fit (the oldest go first);
    /// records superseded by a later one of the same definition (stored
    /// again under more keys) are dropped.
    #[inline(never)]
    pub fn compact(&mut self, f: &mut dyn DataFlash, keep: &dyn Fn(&Fetched) -> bool, room: u32) -> io::Result<()> {
        let to = 1 - self.live;
        let base = self.base(to);
        let gone = FetchedCatalog::superseded(&self.defs);
        let size = |d: &Fetched| record_len(d.keys.len(), d.cbor.len());
        let pinned: Vec<bool> = self.defs.iter().map(keep).collect();
        let mut budget = self.half.saturating_sub(HEADER + room);
        for (i, d) in self.defs.iter().enumerate() {
            if pinned[i] && !gone[i] {
                budget = budget.saturating_sub(size(d));
            }
        }
        let mut kept: Vec<bool> = pinned.iter().zip(&gone).map(|(p, g)| *p && !g).collect();
        for i in (0..self.defs.len()).rev() {
            if !kept[i] && !gone[i] && size(&self.defs[i]) <= budget {
                budget -= size(&self.defs[i]);
                kept[i] = true;
            }
        }
        f.erase(base, self.half)?;
        let mut at = HEADER;
        for (d, _) in self.defs.iter().zip(kept).filter(|(_, k)| *k) {
            let r = record(&d.keys, &d.cbor)?;
            f.write(base + at, &r)?;
            at += r.len() as u32;
        }
        let generation = self.generation.wrapping_add(1).max(1);
        f.write(base, &header(generation))?;
        self.live = to;
        self.generation = generation;
        (self.defs, self.end, self.clean) = read_half(f, base, self.half);
        Ok(())
    }

    /// Appends a definition. Compacts first after a torn record, or when it
    /// does not fit (dropping the oldest records `keep` does not pin);
    /// `no_space` (OutOfMemory) if it still does not fit.
    #[inline(never)]
    pub fn append(
        &mut self,
        f: &mut dyn DataFlash,
        keys: &[u64],
        cbor: &[u8],
        keep: &dyn Fn(&Fetched) -> bool,
    ) -> io::Result<()> {
        let r = record(keys, cbor)?;
        if !self.clean || self.end + r.len() as u32 > self.half {
            self.compact(f, keep, r.len() as u32)?;
        }
        if self.end + r.len() as u32 > self.half {
            return Err(io::Error::new(io::ErrorKind::OutOfMemory, "local definitions area full"));
        }
        let at = self.base(self.live) + self.end;
        f.write(at, &r)?;
        (self.defs, self.end, self.clean) = read_half(f, self.base(self.live), self.half);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::data::MemData;
    use super::*;

    const OFF: u32 = 8192;
    const SIZE: u32 = 4 * SECTOR;

    fn keep_all(_: &Fetched) -> bool {
        true
    }

    #[test]
    fn append_reopen_compact_and_torn_records() {
        let mut f = MemData::new(OFF + SIZE);
        let mut l = LocalDefs::open(&mut f, OFF, SIZE).unwrap();
        assert!(l.defs().is_empty());
        l.append(&mut f, &[1, 2], b"\xa1\x01\x61x", &keep_all).unwrap();
        l.append(&mut f, &[3], &[0x42; 1000], &keep_all).unwrap();
        let l2 = LocalDefs::open(&mut f, OFF, SIZE).unwrap();
        assert_eq!(l2.defs().len(), 2);
        assert_eq!(l2.defs()[0].keys, [1, 2]);
        assert_eq!(&*l2.defs()[1].cbor, &[0x42; 1000][..]);
        // One opener of the area at a time (each holds what it read).
        drop((l, l2));

        // A torn append (power cut after the length field): the log ends
        // before it, and the next append compacts into the other half.
        let end = LocalDefs::open(&mut f, OFF, SIZE).unwrap().usage().0;
        f.write(OFF + end, &[0x20, 0x00, 0x01, 0x01, 0x00]).unwrap();
        let mut l = LocalDefs::open(&mut f, OFF, SIZE).unwrap();
        assert_eq!(l.defs().len(), 2);
        assert!(!l.clean);
        l.append(&mut f, &[4], b"abc", &keep_all).unwrap();
        assert_eq!(l.live, 1);
        drop(l);
        let l = LocalDefs::open(&mut f, OFF, SIZE).unwrap();
        assert_eq!((l.live, l.defs().len()), (1, 3));

        // Full: unused records are dropped; too large is refused.
        let mut l = l;
        let big = vec![7u8; 7200];
        l.append(&mut f, &[5], &big, &|d| d.keys != [3]).unwrap();
        assert!(l.defs().iter().all(|d| d.keys != [3]), "dropped when compacting");
        let err = l.append(&mut f, &[6], &vec![1u8; 9000], &keep_all).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::OutOfMemory);
        drop(l);
        let l = LocalDefs::open(&mut f, OFF, SIZE).unwrap();
        assert!(l.defs().iter().any(|d| d.keys == [5]));
    }

    /// A record someone keeps (a catalog handed out before the area
    /// changed) holds its half: the compaction that would erase it fails
    /// and changes nothing; the reader has its bytes to the end.
    #[test]
    fn a_record_kept_across_compactions_holds_its_half() {
        let mut f = MemData::new(OFF + SIZE);
        let mut l = LocalDefs::open(&mut f, OFF, SIZE).unwrap();
        l.append(&mut f, &[1], b"first", &keep_all).unwrap();
        let kept = l.catalog();
        // Into the other half: the reader's half stays.
        l.compact(&mut f, &keep_all, 0).unwrap();
        assert_eq!(l.live, 1);
        // Back into the reader's half: refused while it reads.
        let err = l.compact(&mut f, &keep_all, 0).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::ResourceBusy);
        assert_eq!((l.live, &*l.defs()[0].cbor), (1, &b"first"[..]));
        assert_eq!(&*kept.defs[0].cbor, b"first");
        drop(kept);
        l.compact(&mut f, &keep_all, 0).unwrap();
        assert_eq!(l.live, 0);
        drop(l);
        let l = LocalDefs::open(&mut f, OFF, SIZE).unwrap();
        assert_eq!((l.live, l.defs().len(), &*l.defs()[0].cbor), (0, 1, &b"first"[..]));
    }

    /// The cache drops the oldest records no device runs first and never a
    /// pinned one: a record that fits only without one is refused.
    #[test]
    fn a_full_area_drops_the_oldest_unpinned_records_first() {
        let mut f = MemData::new(OFF + SIZE);
        let mut l = LocalDefs::open(&mut f, OFF, SIZE).unwrap();
        for k in [1u64, 2, 3] {
            l.append(&mut f, &[k], &vec![k as u8; 2000], &keep_all).unwrap();
        }
        let keys = |l: &LocalDefs| l.defs().iter().map(|d| d.keys[0]).collect::<Vec<_>>();
        let pinned = |d: &Fetched| d.keys == [1] || d.keys == [4];
        assert!(l.fits(&pinned, &[record_len(1, 3000)]));
        l.append(&mut f, &[4], &[4; 3000], &pinned).unwrap();
        assert_eq!(keys(&l), [1, 3, 4], "2, the oldest unpinned, went; 3 still fits");
        assert!(!l.fits(&keep_all, &[record_len(1, 4000)]));
        let err = l.append(&mut f, &[5], &[5; 4000], &keep_all).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::OutOfMemory);
        assert_eq!(keys(&LocalDefs::open(&mut f, OFF, SIZE).unwrap()), [1, 3, 4]);
        assert_eq!(l.shards(), [0]);
    }

    #[test]
    fn compaction_interrupted_before_its_header_keeps_the_old_half() {
        let mut f = MemData::new(OFF + SIZE);
        let mut l = LocalDefs::open(&mut f, OFF, SIZE).unwrap();
        l.append(&mut f, &[9], b"old", &keep_all).unwrap();
        // The other half got records but no header (power cut).
        let other = OFF + SIZE / 2;
        f.erase(other, SIZE / 2).unwrap();
        f.write(other + HEADER, &record(&[8], b"half-done").unwrap()).unwrap();
        let l = LocalDefs::open(&mut f, OFF, SIZE).unwrap();
        assert_eq!(l.live, 0);
        assert_eq!(&*l.defs()[0].cbor, b"old");
    }

    /// A definition stored again under more keys supersedes its earlier
    /// record: compaction drops that one (the catalog reads only the
    /// newest), records of it with other keys stay.
    #[test]
    fn compaction_drops_superseded_records() {
        use hub_devices::resolve::Catalog as _;
        let def = |id: &str| {
            let src = format!("zdef: 1\nid: {id}\nrevision: 1\nvendor: V\nmodel: M\nmatch: [{{model: M}}]\n");
            zdefc::compile_str(&src, zdefc::Format::Yaml, &Default::default()).unwrap().cbor
        };
        let (x, y) = (def("v/x"), def("v/y"));
        let mut f = MemData::new(OFF + SIZE);
        let mut l = LocalDefs::open(&mut f, OFF, SIZE).unwrap();
        for (keys, cbor) in [(&[1u64][..], &x), (&[9][..], &x), (&[1, 2][..], &x), (&[3][..], &y)] {
            l.append(&mut f, keys, cbor, &keep_all).unwrap();
        }
        assert_eq!(l.catalog().all().len(), 3, "x under [9], x under [1, 2], y");
        l.compact(&mut f, &keep_all, 0).unwrap();
        let keys: Vec<Vec<u64>> = l.defs().iter().map(|d| d.keys.clone()).collect();
        assert_eq!(keys, [vec![9], vec![1, 2], vec![3]]);
    }
}
