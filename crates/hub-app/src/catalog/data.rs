//! Raw access to the `hubdata` partition for the catalog areas
//! (`hub_core::layout::HubdataMap`): banks, manifest, local definitions,
//! scratch. Installed areas are read in place through [`DataFlash::view`]
//! (memory-mapped flash on the ESP hubs, the store's own buffer on the
//! host), so a catalog lookup copies nothing.
//!
//! A view holds its region ([`Leases`]): until the last [`Held`] of it is
//! dropped, a write or an erase that overlaps it fails
//! ([`io::ErrorKind::ResourceBusy`]) instead of changing bytes a reader has.
//! A bank stays the bytes a lookup started on while the next one is
//! installed into the other slot; the slot is reused only after its
//! catalog is gone.

use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex};

pub use hub_devices::held::Held;

/// Flash sector (erase unit).
pub const SECTOR: u32 = 4096;

/// `hubdata` access. Offsets are from the start of the partition.
///
/// [`view`](Self::view) holds the region it returns: [`write`](Self::write)
/// and [`erase`](Self::erase) fail where they overlap a view that is still
/// held, so a view's bytes never change. The catalog store writes only
/// regions nothing reads (the inactive bank slot, the free end of the
/// local definitions' live half, the other half, the scratch area) and
/// drops its own views of a region before it reuses it.
pub trait DataFlash: Send {
    /// Partition size.
    fn size(&self) -> u32;
    /// Reads `buf.len()` bytes at `offset`.
    fn read(&mut self, offset: u32, buf: &mut [u8]) -> io::Result<()>;
    /// Writes `data` at `offset` (erased bytes only, as NOR flash).
    fn write(&mut self, offset: u32, data: &[u8]) -> io::Result<()>;
    /// Erases `[offset, offset + len)`; both multiples of [`SECTOR`].
    fn erase(&mut self, offset: u32, len: u32) -> io::Result<()>;
    /// `[offset, offset + len)` (cut at the partition's end) as memory,
    /// held while the view, a clone or a slice of it lives.
    fn view(&self, offset: u32, len: u32) -> Held;
}

/// Shared handle (the app thread reads and swaps, the download worker
/// writes the inactive areas).
pub type SharedFlash = Arc<Mutex<Box<dyn DataFlash>>>;

fn range(size: u32, offset: u32, len: usize) -> io::Result<()> {
    if (offset as u64) + (len as u64) > size as u64 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "beyond hubdata"));
    }
    Ok(())
}

/// The regions of a partition its views hold (`[start, end)`, by lease).
#[derive(Default)]
pub struct Leases {
    held: Mutex<LeaseTable>,
}

#[derive(Default)]
struct LeaseTable {
    next: u64,
    regions: Vec<(u64, u32, u32)>,
}

/// One view's hold on its region; released when the view's last holder
/// drops it.
struct Lease {
    leases: Arc<Leases>,
    id: u64,
    _memory: Option<Arc<dyn Send + Sync>>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut t = self.leases.held.lock().unwrap_or_else(|e| e.into_inner());
        t.regions.retain(|r| r.0 != self.id);
    }
}

impl Leases {
    /// A new table.
    pub fn new() -> Arc<Leases> {
        Arc::default()
    }

    /// `Err` (`ResourceBusy`) when `[offset, offset + len)` overlaps a held
    /// view: the bytes a reader has may not change.
    pub fn check(&self, offset: u32, len: u32) -> io::Result<()> {
        let end = offset.saturating_add(len);
        let t = self.held.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(r) = t.regions.iter().find(|r| offset < r.2 && r.1 < end) {
            return Err(io::Error::new(
                io::ErrorKind::ResourceBusy,
                format!("hubdata 0x{:X}..0x{:X} is being read", r.1, r.2),
            ));
        }
        Ok(())
    }

    /// Regions held now (tests, diagnostics).
    pub fn held(&self) -> Vec<(u32, u32)> {
        self.held.lock().unwrap_or_else(|e| e.into_inner()).regions.iter().map(|r| (r.1, r.2)).collect()
    }

    /// A held view of `[offset, offset + len)` of the partition of `size`
    /// bytes at `base`, cut at its end; `memory` (if any) keeps that memory
    /// allocated.
    ///
    /// # Safety
    ///
    /// `base..base + size` must stay readable while `memory` (or, without
    /// it, the process) lives, and change only through writes and erases
    /// that pass [`Self::check`] of this table first.
    pub unsafe fn view(
        self: &Arc<Self>,
        base: *const u8,
        size: u32,
        offset: u32,
        len: u32,
        memory: Option<Arc<dyn Send + Sync>>,
    ) -> Held {
        let end = offset.saturating_add(len).min(size);
        let offset = offset.min(end);
        let id = {
            let mut t = self.held.lock().unwrap_or_else(|e| e.into_inner());
            t.next += 1;
            let id = t.next;
            if end > offset {
                t.regions.push((id, offset, end));
            }
            id
        };
        let lease = Lease { leases: self.clone(), id, _memory: memory };
        // SAFETY: inside the partition (cut above), readable while `memory`
        // lives (the caller's contract; the lease keeps it), and unchanged
        // while the lease holds the region: writes and erases check it.
        unsafe { Held::new(base.add(offset as usize), (end - offset) as usize, Box::new(lease)) }
    }
}

/// The heap buffer of a [`MemData`], freed when the partition and every
/// view of it are gone. Reached only through raw pointers: a read or a
/// view makes a shared slice of its own range, a write or an erase a
/// mutable one of the range it changes (which no view holds), never of the
/// whole buffer.
struct Buffer {
    ptr: *mut u8,
    len: usize,
}

// SAFETY: the buffer is plain bytes; concurrent access is limited to
// shared reads of held regions and the owner's writes elsewhere (leases).
unsafe impl Send for Buffer {}
// SAFETY: as above.
unsafe impl Sync for Buffer {}

impl Drop for Buffer {
    fn drop(&mut self) {
        // SAFETY: `ptr` and `len` came from `Box::into_raw` of a boxed slice
        // in `MemData::from_bytes`, freed only here.
        drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(self.ptr, self.len)) });
    }
}

/// `hubdata` in memory, optionally backed by a file (desktop runs of
/// `hubctl serve --hubdata FILE`, the Linux hub's `catalog.bin`, tests).
/// Bytes start erased (0xFF).
pub struct MemData {
    buf: Arc<Buffer>,
    size: u32,
    leases: Arc<Leases>,
    file: Option<File>,
}

impl MemData {
    fn from_bytes(bytes: Box<[u8]>) -> Self {
        let size = bytes.len() as u32;
        let len = bytes.len();
        let ptr = Box::into_raw(bytes) as *mut u8;
        Self { buf: Arc::new(Buffer { ptr, len }), size, leases: Leases::new(), file: None }
    }

    /// An erased partition of `size` bytes in RAM.
    pub fn new(size: u32) -> Self {
        Self::from_bytes(vec![0xFFu8; size as usize].into_boxed_slice())
    }

    /// A partition image in `path` (created erased, grown to `size`).
    pub fn file(path: &Path, size: u32) -> io::Result<Self> {
        let mut bytes = vec![0xFFu8; size as usize].into_boxed_slice();
        let mut f = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path)?;
        let len = f.metadata()?.len();
        let n = (len as usize).min(size as usize);
        if n > 0 {
            use io::Read;
            f.read_exact(&mut bytes[..n])?;
        }
        if n < size as usize {
            use io::{Seek, Write};
            // The erased rest of the partition, from the buffer itself.
            f.seek(io::SeekFrom::Start(n as u64))?;
            f.write_all(&bytes[n..])?;
        }
        let mut m = Self::from_bytes(bytes);
        m.file = Some(f);
        Ok(m)
    }

    /// The regions its views hold now.
    pub fn leases(&self) -> &Arc<Leases> {
        &self.leases
    }

    /// `[offset, offset + len)` to change: no view holds it.
    fn changed(&mut self, offset: u32, len: usize) -> io::Result<&mut [u8]> {
        range(self.size, offset, len)?;
        self.leases.check(offset, len as u32)?;
        // SAFETY: inside the buffer; no view holds the range (checked), and
        // `&mut self` keeps this handle's other accesses out while the slice
        // lives.
        Ok(unsafe { std::slice::from_raw_parts_mut(self.buf.ptr.add(offset as usize), len) })
    }

    fn persist(&mut self, offset: u32, len: usize) -> io::Result<()> {
        let Some(f) = self.file.as_mut() else {
            return Ok(());
        };
        use io::{Seek, Write};
        f.seek(io::SeekFrom::Start(offset as u64))?;
        // SAFETY: the range just written, inside the buffer; read only.
        let data = unsafe { std::slice::from_raw_parts(self.buf.ptr.add(offset as usize), len) };
        f.write_all(data)
    }
}

impl DataFlash for MemData {
    fn size(&self) -> u32 {
        self.size
    }
    fn read(&mut self, offset: u32, buf: &mut [u8]) -> io::Result<()> {
        range(self.size, offset, buf.len())?;
        // SAFETY: inside the buffer; a copy, no reference to its bytes.
        unsafe { std::ptr::copy_nonoverlapping(self.buf.ptr.add(offset as usize), buf.as_mut_ptr(), buf.len()) };
        Ok(())
    }
    fn write(&mut self, offset: u32, data: &[u8]) -> io::Result<()> {
        for (d, s) in self.changed(offset, data.len())?.iter_mut().zip(data) {
            // NOR flash: a write only clears bits.
            *d &= *s;
        }
        self.persist(offset, data.len())
    }
    fn erase(&mut self, offset: u32, len: u32) -> io::Result<()> {
        if offset % SECTOR != 0 || len % SECTOR != 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "erase not sector aligned"));
        }
        self.changed(offset, len as usize)?.fill(0xFF);
        self.persist(offset, len as usize)
    }
    fn view(&self, offset: u32, len: u32) -> Held {
        let memory: Arc<dyn Send + Sync> = self.buf.clone();
        // SAFETY: the buffer stays allocated while `memory` lives and
        // changes only through `changed`, which checks the leases.
        unsafe { self.leases.view(self.buf.ptr, self.size, offset, len, Some(memory)) }
    }
}

/// Writes a stream into an area, erasing sector by sector ahead of the
/// data (a download never holds more than one chunk in RAM).
pub struct AreaWriter {
    offset: u32,
    size: u32,
    written: u32,
    erased: u32,
}

impl AreaWriter {
    /// A writer for the area `[offset, offset + size)`.
    pub fn new(offset: u32, size: u32) -> Self {
        Self { offset, size, written: 0, erased: 0 }
    }

    /// A writer for an area whose first `written` bytes (whole sectors)
    /// are written already: the next write erases from there on.
    pub fn resumed(offset: u32, size: u32, written: u32) -> Self {
        Self { offset, size, written, erased: written }
    }

    /// Bytes written.
    pub fn len(&self) -> u32 {
        self.written
    }

    /// Nothing written yet.
    pub fn is_empty(&self) -> bool {
        self.written == 0
    }

    /// Appends `data`.
    pub fn write(&mut self, f: &mut dyn DataFlash, data: &[u8]) -> io::Result<()> {
        let end = self.written as u64 + data.len() as u64;
        if end > self.size as u64 {
            return Err(io::Error::new(io::ErrorKind::OutOfMemory, "larger than its flash area"));
        }
        let end = end as u32;
        while self.erased < end {
            f.erase(self.offset + self.erased, SECTOR)?;
            self.erased += SECTOR;
        }
        f.write(self.offset + self.written, data)?;
        self.written = end;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file of the test's own next to the test binary (in the target
    /// directory), removed when dropped.
    struct TestFile(std::path::PathBuf);

    impl TestFile {
        fn new(name: &str, content: Option<&[u8]>) -> Self {
            let dir = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
            let path = dir.join(format!("hub-app-memdata-{name}-{}", std::process::id()));
            let _ = std::fs::remove_file(&path);
            if let Some(c) = content {
                std::fs::write(&path, c).unwrap();
            }
            Self(path)
        }
    }

    impl Drop for TestFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    /// A partition file opened when missing, empty, short, full or longer:
    /// what it held is read, the rest is erased (`0xFF`) in RAM and in the
    /// file, which is grown to the size (never shrunk), and kept across a
    /// write and a reopen.
    #[test]
    #[cfg_attr(miri, ignore = "files")]
    fn a_partition_file_is_read_and_grown_erased() {
        const SIZE: u32 = 3 * SECTOR;
        let held: Vec<u8> = (0..SIZE as usize).map(|i| [0x00, 0xFF, 0x5A, i as u8][i % 4]).collect();
        let cases: [(&str, Option<&[u8]>); 5] = [
            ("missing", None),
            ("empty", Some(&[])),
            ("short", Some(&held[..1000])),
            ("full", Some(&held)),
            ("longer", Some(&[0x11; SIZE as usize + 10])),
        ];
        for (name, content) in cases {
            let file = TestFile::new(name, content);
            let had = content.map_or(0, <[u8]>::len).min(SIZE as usize);
            let mut want = vec![0xFF; SIZE as usize];
            want[..had].copy_from_slice(&content.unwrap_or_default()[..had]);
            let mut m = MemData::file(&file.0, SIZE).unwrap();
            assert!(*m.view(0, SIZE) == want[..], "{name}: in RAM");
            let on_disk = std::fs::read(&file.0).unwrap();
            let len = content.map_or(0, <[u8]>::len).max(SIZE as usize);
            assert_eq!(on_disk.len(), len, "{name}");
            assert!(on_disk[..SIZE as usize] == want[..], "{name}: in the file");
            // Written through and read again.
            m.write(SIZE - 4, &[0x0F; 4]).unwrap();
            drop(m);
            want[SIZE as usize - 4..].iter_mut().for_each(|b| *b &= 0x0F);
            let m = MemData::file(&file.0, SIZE).unwrap();
            assert!(*m.view(0, SIZE) == want[..], "{name}: reopened");
        }
    }

    fn busy(r: io::Result<()>) -> bool {
        r.is_err_and(|e| e.kind() == io::ErrorKind::ResourceBusy)
    }

    #[test]
    fn a_view_holds_its_region_until_its_last_holder_goes() {
        let mut f = MemData::new(4 * SECTOR);
        f.write(SECTOR, &[1, 2, 3, 4]).unwrap();
        let v = f.view(SECTOR, 4);
        let part = v.slice(1..3);
        assert_eq!((&*v, &*part), (&[1u8, 2, 3, 4][..], &[2u8, 3][..]));
        assert_eq!(f.leases().held(), [(SECTOR, SECTOR + 4)]);
        // Overlapping writes and erases fail; the bytes stay.
        assert!(busy(f.write(SECTOR + 3, &[0])));
        assert!(busy(f.write(SECTOR - 1, &[0, 0])));
        assert!(busy(f.erase(0, 2 * SECTOR)));
        // Anything else goes on.
        f.write(SECTOR + 4, &[0x55]).unwrap();
        f.erase(2 * SECTOR, SECTOR).unwrap();
        let mut b = [0; 5];
        f.read(SECTOR, &mut b).unwrap();
        assert_eq!(b, [1, 2, 3, 4, 0x55]);
        drop(v);
        assert!(busy(f.erase(0, 2 * SECTOR)), "a slice still holds it");
        assert_eq!(&*part, &[2, 3]);
        drop(part);
        assert!(f.leases().held().is_empty());
        f.erase(0, 2 * SECTOR).unwrap();
        assert_eq!(&*f.view(SECTOR, 2), &[0xFF, 0xFF]);
    }

    /// A reader that spans a change of generation (the store writes the
    /// other region, then wants this one back) finishes on the bytes it
    /// started with, also after the partition handle is gone.
    #[test]
    fn readers_spanning_a_generation_change_keep_the_old_bytes() {
        let shared: SharedFlash = Arc::new(Mutex::new(Box::new(MemData::new(4 * SECTOR)) as Box<dyn DataFlash>));
        let (a, b) = (0, 2 * SECTOR);
        shared.lock().unwrap().write(a, b"generation 1").unwrap();
        let old = shared.lock().unwrap().view(a, 12);
        let reader = {
            let old = old.clone();
            std::thread::spawn(move || {
                let mut sum = 0u32;
                for _ in 0..200 {
                    sum = sum.wrapping_add(old.iter().map(|x| *x as u32).sum::<u32>());
                    std::thread::yield_now();
                }
                (sum, old.to_vec())
            })
        };
        {
            let mut f = shared.lock().unwrap();
            f.erase(b, 2 * SECTOR).unwrap();
            f.write(b, b"generation 2").unwrap();
            // The old region is not reused while it is read.
            assert!(busy(f.erase(a, 2 * SECTOR)));
        }
        let (sum, seen) = reader.join().unwrap();
        assert_eq!(seen, b"generation 1");
        assert_eq!(sum, 200 * b"generation 1".iter().map(|x| *x as u32).sum::<u32>());
        let new = shared.lock().unwrap().view(b, 12);
        assert_eq!(&*new, b"generation 2");
        drop(shared);
        assert_eq!(&*old, b"generation 1", "the views keep the buffer");
        drop(old);
    }
}
