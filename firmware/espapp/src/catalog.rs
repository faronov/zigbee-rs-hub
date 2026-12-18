//! The definitions catalog's flash (device-support 9): a window of a data
//! partition (`hubdata` on the S3, the `hubdata` area of the Dongle-M's
//! claimed `files` region) memory-mapped for in-place reads of the banks,
//! local definitions and web tools, written through `esp_partition`.
//! Clients upload the signed release files; with the feature
//! `catalog-fetch` the hub downloads them itself as well ([`fetcher`]).

use std::ffi::CStr;
use std::io;
use std::sync::Arc;

use esp_idf_svc::sys;
use hub_app::catalog::data::{DataFlash, Held, Leases};
use log::{info, warn};

fn check(err: sys::esp_err_t) -> io::Result<()> {
    if err == sys::ESP_OK { Ok(()) } else { Err(io::Error::other(format!("esp_partition: {err}"))) }
}

/// A window of a data partition: reads in place through one read-only
/// data mapping (made at start, kept for the process), writes and erases
/// through `esp_partition` (which flushes the cache of the range), never
/// over a region a view holds ([`Leases`]).
pub struct HubData {
    part: *const sys::esp_partition_t,
    /// Window start in the partition.
    offset: u32,
    base: *const u8,
    size: u32,
    leases: Arc<Leases>,
    /// Writes and erases pass it (the Dongle-M closes it before the
    /// return to stock).
    gate: Option<hub_store::WriteGate>,
}

// The partition descriptor is a static ESP-IDF table entry; the mapping is
// never released.
unsafe impl Send for HubData {}

// `esp_mmu_map.h` (not in esp-idf-sys's bindings).
unsafe extern "C" {
    fn esp_mmu_map_get_max_consecutive_free_block_size(caps: u32, target: u32, out_len: *mut usize) -> sys::esp_err_t;
}

/// The largest free run of data mappings (`MMU_MEM_CAP_READ |
/// MMU_MEM_CAP_8BIT` of `MMU_TARGET_FLASH0`, what `esp_partition_mmap`
/// takes), for the log of a failed mapping.
fn free_data_mapping() -> Option<usize> {
    let mut len = 0usize;
    let err = unsafe { esp_mmu_map_get_max_consecutive_free_block_size(1 << 1 | 1 << 4, 1 << 0, &mut len) };
    (err == sys::ESP_OK).then_some(len)
}

/// `ESP_ERR_NO_MEM (0x101)`; the code alone without ESP-IDF's name table
/// (`errname`: `0x101`).
fn err_name(err: sys::esp_err_t) -> String {
    let name = unsafe { CStr::from_ptr(sys::esp_err_to_name(err)) }.to_string_lossy();
    if name.contains("0x") { name.into_owned() } else { format!("{name} (0x{err:X})") }
}

impl HubData {
    /// Maps the whole `hubdata` partition (the S3); else why not.
    pub fn open() -> Result<Self, String> {
        Self::window(c"hubdata", 0, None)
    }

    /// Maps `size` bytes (the rest of the partition when `None`) at
    /// `offset` of the data partition `label`; else why not (also logged).
    pub fn window(label: &CStr, offset: u32, size: Option<u32>) -> Result<Self, String> {
        let name = label.to_str().unwrap_or("?");
        let part = unsafe {
            sys::esp_partition_find_first(
                sys::esp_partition_type_t_ESP_PARTITION_TYPE_DATA,
                sys::esp_partition_subtype_t_ESP_PARTITION_SUBTYPE_ANY,
                label.as_ptr(),
            )
        };
        if part.is_null() {
            return Err(format!("no data partition {name}"));
        }
        let total = unsafe { (*part).size };
        let size = size.unwrap_or(total.saturating_sub(offset));
        if offset.checked_add(size).is_none_or(|end| end > total) {
            let why = format!("window 0x{offset:X}+0x{size:X} beyond {name} ({total} B)");
            warn!("catalog: {why}");
            return Err(why);
        }
        let mut ptr: *const core::ffi::c_void = core::ptr::null();
        let mut handle: sys::esp_partition_mmap_handle_t = 0;
        let err = unsafe {
            sys::esp_partition_mmap(
                part,
                offset as usize,
                size as usize,
                sys::esp_partition_mmap_flag_t_ESP_PARTITION_MMAP_DATA,
                &mut ptr,
                &mut handle,
            )
        };
        if err != sys::ESP_OK {
            let free = free_data_mapping().map_or("?".into(), |n| format!("{} KiB", n / 1024));
            let why = format!(
                "{name} mmap ({} KiB at 0x{offset:X}, flash 0x{:X}): {}; largest free data mapping {free}",
                size / 1024,
                unsafe { (*part).address } + offset,
                err_name(err)
            );
            warn!("catalog: {why}");
            return Err(why);
        }
        info!("catalog: {name} at 0x{offset:X} mapped at {ptr:?} ({} KiB)", size / 1024);
        Ok(Self { part, offset, base: ptr.cast(), size, leases: Leases::new(), gate: None })
    }
}

impl HubData {
    /// Writes and erases behind `gate`.
    pub fn with_gate(mut self, gate: hub_store::WriteGate) -> Self {
        self.gate = Some(gate);
        self
    }

    fn gated(&self, f: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
        match &self.gate {
            Some(g) => g.write(f),
            None => f(),
        }
    }

    /// The partition offset of window offset `offset`, if `len` bytes fit.
    fn at(&self, offset: u32, len: usize) -> io::Result<usize> {
        if offset as u64 + len as u64 > self.size as u64 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "beyond the catalog window"));
        }
        Ok((self.offset + offset) as usize)
    }

    /// [`Self::at`] for a write or an erase: no view holds the range.
    fn changed(&self, offset: u32, len: usize) -> io::Result<usize> {
        let at = self.at(offset, len)?;
        self.leases.check(offset, len as u32)?;
        Ok(at)
    }
}

impl DataFlash for HubData {
    fn size(&self) -> u32 {
        self.size
    }
    fn read(&mut self, offset: u32, buf: &mut [u8]) -> io::Result<()> {
        let at = self.at(offset, buf.len())?;
        check(unsafe { sys::esp_partition_read(self.part, at, buf.as_mut_ptr().cast(), buf.len()) })
    }
    fn write(&mut self, offset: u32, data: &[u8]) -> io::Result<()> {
        let at = self.changed(offset, data.len())?;
        let part = self.part;
        self.gated(|| check(unsafe { sys::esp_partition_write(part, at, data.as_ptr().cast(), data.len()) }))
    }
    fn erase(&mut self, offset: u32, len: u32) -> io::Result<()> {
        let at = self.changed(offset, len as usize)?;
        let part = self.part;
        self.gated(|| check(unsafe { sys::esp_partition_erase_range(part, at, len as usize) }))
    }
    fn view(&self, offset: u32, len: u32) -> Held {
        // SAFETY: the mapping lives for the process (never unmapped), and
        // its bytes change only through `write` and `erase`, which check
        // the leases.
        unsafe { self.leases.view(self.base, self.size, offset, len, None) }
    }
}

/// Byte-accessible internal RAM (DRAM) a download needs free before its
/// thread starts: the thread's stack ([`FETCH_STACK`], internal: the
/// download writes flash, which a task whose stack is in PSRAM must not;
/// the classic ESP32 allows no PSRAM task stacks besides), a few KiB of
/// lwIP and esp-tls, and room left for the rest of the hub. mbedTLS takes
/// PSRAM (the allocator [`crate::alloc::init`] sets).
#[cfg(feature = "catalog-fetch")]
pub const FETCH_MIN_INTERNAL: usize = 36 * 1024;

/// Stack of the download thread, internal RAM, only while a run downloads:
/// 4.8 KB used on the Dongle-M (TLS to GitHub Pages, a bank streamed into
/// flash), logged when the thread ends.
#[cfg(feature = "catalog-fetch")]
pub const FETCH_STACK: usize = 12 * 1024;

/// HTTPS with the pinned roots loaded only while a download thread runs
/// (parsed, they take some KiB), and only when internal RAM has room.
#[cfg(feature = "catalog-fetch")]
struct Guarded {
    https: zrh_espupdate::https::Https,
    /// Download threads that hold the roots.
    users: std::sync::Mutex<usize>,
}

/// The pinned roots into esp-tls's global CA store (some may fail to parse:
/// the others still serve).
#[cfg(feature = "catalog-fetch")]
fn load_roots() -> Result<usize, String> {
    match zrh_espupdate::https::set_roots(hub_update::roots::GITHUB) {
        Ok(n) => Ok(n),
        Err(e) if zrh_espupdate::https::trust_available() => {
            warn!("catalog: {e}");
            Ok(0)
        }
        Err(e) => Err(e),
    }
}

#[cfg(feature = "catalog-fetch")]
fn dram_free() -> (usize, usize) {
    let caps = sys::MALLOC_CAP_INTERNAL | sys::MALLOC_CAP_8BIT;
    unsafe { (sys::heap_caps_get_free_size(caps), sys::heap_caps_get_largest_free_block(caps)) }
}

#[cfg(feature = "catalog-fetch")]
impl hub_update::fetch::Fetch for Guarded {
    fn get(&self, url: &str, accept: &str, max: u64, sink: &mut dyn FnMut(&[u8]) -> Result<(), String>) -> Result<u64, String> {
        self.https.get(url, accept, max, sink)
    }

    fn get_from(
        &self,
        url: &str,
        accept: &str,
        from: u64,
        max: u64,
        sink: &mut dyn FnMut(&[u8]) -> Result<(), String>,
    ) -> Result<u64, String> {
        self.https.get_from(url, accept, from, max, sink)
    }

    fn ready(&self) -> Result<(), String> {
        let (free, largest) = dram_free();
        if free < FETCH_MIN_INTERNAL || largest < FETCH_STACK {
            return Err(format!(
                "low memory: {free} B of internal RAM free (largest block {largest} B), a download needs {FETCH_MIN_INTERNAL}"
            ));
        }
        let mut users = self.users.lock().unwrap_or_else(|e| e.into_inner());
        if *users == 0 {
            load_roots().map_err(|e| format!("TLS roots: {e}"))?;
        }
        *users += 1;
        Ok(())
    }

    fn finished(&self) {
        // On the download thread: its stack's high-water mark (bytes on ESP-IDF).
        let left = unsafe { sys::uxTaskGetStackHighWaterMark(core::ptr::null_mut()) };
        let (free, _) = dram_free();
        info!("catalog: download thread ends, {left} B of its {FETCH_STACK} B stack never used, {free} B internal RAM free");
        let mut users = self.users.lock().unwrap_or_else(|e| e.into_inner());
        *users = users.saturating_sub(1);
        if *users == 0 {
            zrh_espupdate::https::free_roots();
        }
    }
}

/// The hub's own catalog download (`hub_app::catalog::sync`): HTTPS with
/// the pinned roots of GitHub's hosts and the catalog's mirror
/// (`hub_update::roots`, loaded into esp-tls's global CA store while a
/// download runs). `None` (clients fetch and upload, as before) when they
/// do not parse.
#[cfg(feature = "catalog-fetch")]
pub fn fetcher(user_agent: &'static str) -> Option<hub_app::catalog::FetchSetup> {
    let loaded = load_roots();
    zrh_espupdate::https::free_roots();
    match loaded {
        Ok(n) => info!("catalog: downloads trust the pinned roots ({n} parsed)"),
        Err(e) => {
            warn!("catalog: no download of its own: {e}");
            return None;
        }
    }
    let fetch = std::sync::Arc::new(Guarded { https: zrh_espupdate::https::Https { user_agent }, users: std::sync::Mutex::new(0) });
    Some(hub_app::catalog::FetchSetup { fetch, stack: FETCH_STACK })
}
