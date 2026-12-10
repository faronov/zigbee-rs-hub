//! The in-process NCP's Zigbee persistence on the `zbnv` partition
//! (partitions.csv: 192 KiB at 0xC20000): zigbee-rs's NV journals, each in
//! its window of the ESP32 NCP's `zbnv` layout (zigbee-rs
//! `products/esp32-zigbee-ncp/src/layout.rs` `Nv`, `src/stores.rs`), through
//! ESP-IDF's partition API.
//!
//! Every access is bounds-checked twice: against the journal's window here
//! ([`Window`]), and by `esp_partition_*` against the partition. Erase is
//! 4 KiB sectors, program whole 32-bit words (NOR semantics: the journals
//! only clear bits of erased words), read any byte.
//!
//! A flash erase or write disables the flash cache on both cores; ESP-IDF
//! v6.1.1 allocates the 802.15.4 interrupt without `ESP_INTR_FLAG_IRAM`, so
//! the radio is held off meanwhile. Each operation is timed ([`stats`]) for
//! the console's `radio`.

use core::sync::atomic::{AtomicPtr, AtomicU32, Ordering::Relaxed};

use embedded_storage::nor_flash::{ErrorType, NorFlash, NorFlashError, NorFlashErrorKind, ReadNorFlash};
use esp_idf_svc::sys;
use zigbee_runtime::aps_table_store::ApsTableJournal;
use zigbee_runtime::child_store::ChildTableJournal;
use zigbee_runtime::gp_store::GpProxyJournal;
use zigbee_runtime::security_journal::SecurityStateJournal;
use zigbee_runtime::trust_center_stream::{TRUST_CENTER_STREAM_MIN_SECTOR_SIZE, TrustCenterStreamJournal};

/// The partition's label.
pub const LABEL: &core::ffi::CStr = c"zbnv";
/// Erase unit.
pub const SECTOR: u32 = 4096;
const KIB: u32 = 1024;

/// `zbnv`-relative journal windows: zigbee-rs's ESP32 NCP layout
/// (`products/esp32-zigbee-ncp/src/layout.rs` `Nv`), so a `zbnv` reads the
/// same in both. Each window holds two logical sectors.
pub struct Nv;

impl Nv {
    /// `SecurityStateJournal`: 2 × 16 KiB (NWK + global APS reservations,
    /// keys, APS replay floors).
    pub const SECURITY: (u32, u32) = (0, 32 * KIB);
    pub const SECURITY_SECTOR: usize = 16 * 1024;
    /// `TrustCenterStreamJournal`: 2 × 32 KiB (256-device snapshots).
    pub const TRUST_CENTER: (u32, u32) = (32 * KIB, 64 * KIB);
    pub const TRUST_CENTER_SECTOR: usize = 32 * 1024;
    /// `ChildTableJournal`: 2 × 4 KiB (64 children).
    pub const CHILDREN: (u32, u32) = (96 * KIB, 8 * KIB);
    /// GP journal (Proxy + Sink Tables): 2 × 8 KiB.
    pub const GREEN_POWER: (u32, u32) = (104 * KIB, 16 * KIB);
    pub const GREEN_POWER_SECTOR: usize = 8 * 1024;
    /// APS bindings, groups and application keys: 2 × 4 KiB.
    pub const APS_TABLES: (u32, u32) = (120 * KIB, 8 * KIB);
    /// The NCP image's identity journal (IEEE override): kept free here
    /// (no `SYS_SET_IEEE` in process), never written.
    pub const IDENTITY: (u32, u32) = (128 * KIB, 8 * KIB);
    /// Bytes of `zbnv` the layout uses (56 KiB of the 192 KiB spare).
    pub const USED: u32 = 136 * KIB;

    pub const ALL: [(u32, u32); 6] =
        [Self::SECURITY, Self::TRUST_CENTER, Self::CHILDREN, Self::GREEN_POWER, Self::APS_TABLES, Self::IDENTITY];
}

/// Contiguous, sector-aligned windows of whole logical-sector pairs (the
/// zigbee-rs layout's own check).
const fn layout_ok() -> bool {
    let mut end = 0;
    let mut i = 0;
    while i < Nv::ALL.len() {
        let (start, size) = Nv::ALL[i];
        if start != end || !start.is_multiple_of(SECTOR) || !size.is_multiple_of(2 * SECTOR) {
            return false;
        }
        end = start + size;
        i += 1;
    }
    end == Nv::USED
}
const _: () = assert!(layout_ok());
const _: () = assert!(Nv::SECURITY.1 as usize == 2 * Nv::SECURITY_SECTOR);
const _: () = assert!(Nv::TRUST_CENTER.1 as usize == 2 * Nv::TRUST_CENTER_SECTOR);
const _: () = assert!(Nv::GREEN_POWER.1 as usize == 2 * Nv::GREEN_POWER_SECTOR);
const _: () = assert!(TRUST_CENTER_STREAM_MIN_SECTOR_SIZE <= Nv::TRUST_CENTER_SECTOR);

/// The `zbnv` partition, found by [`open`].
static PART: AtomicPtr<sys::esp_partition_t> = AtomicPtr::new(core::ptr::null_mut());

/// Finds `zbnv` and checks that it holds the layout; the windows work from
/// then on. `Err`: why the NCP cannot keep a network.
pub fn open() -> Result<(), String> {
    let part = zrh_espapp::flash::partition(LABEL)
        .ok_or("no zbnv partition (flash the image with its partitions.csv: docs/esp32-s31.md)")?;
    let size = unsafe { (*part).size };
    if size < Nv::USED {
        return Err(format!("zbnv of {size} B is smaller than the NCP's journals ({} B)", Nv::USED));
    }
    PART.store(part.cast_mut(), Relaxed);
    Ok(())
}

/// Why a journal's flash access failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NvError {
    /// Outside the window (or `zbnv` not opened).
    OutOfBounds,
    /// A program not on whole words, an erase not on whole sectors.
    NotAligned,
    /// `esp_partition_*` failed with this `esp_err_t`.
    Esp(sys::esp_err_t),
}

impl NorFlashError for NvError {
    fn kind(&self) -> NorFlashErrorKind {
        match self {
            NvError::OutOfBounds => NorFlashErrorKind::OutOfBounds,
            NvError::NotAligned => NorFlashErrorKind::NotAligned,
            NvError::Esp(_) => NorFlashErrorKind::Other,
        }
    }
}

/// The journals' sector erases and programs since boot, the longest of each
/// (µs) and the failures.
#[derive(Debug, Default, Clone, Copy)]
pub struct NvStats {
    pub erases: u32,
    pub erase_max_us: u32,
    pub writes: u32,
    pub write_max_us: u32,
    pub errors: u32,
}

static ERASES: AtomicU32 = AtomicU32::new(0);
static ERASE_MAX_US: AtomicU32 = AtomicU32::new(0);
static WRITES: AtomicU32 = AtomicU32::new(0);
static WRITE_MAX_US: AtomicU32 = AtomicU32::new(0);
static ERRORS: AtomicU32 = AtomicU32::new(0);

/// The journals' flash operations since boot.
pub fn stats() -> NvStats {
    NvStats {
        erases: ERASES.load(Relaxed),
        erase_max_us: ERASE_MAX_US.load(Relaxed),
        writes: WRITES.load(Relaxed),
        write_max_us: WRITE_MAX_US.load(Relaxed),
        errors: ERRORS.load(Relaxed),
    }
}

/// `op` timed into `count`/`max`; a failure counted.
fn timed(count: &AtomicU32, max: &AtomicU32, op: impl FnOnce() -> sys::esp_err_t) -> Result<(), NvError> {
    let start = crate::ncp::now_us();
    let err = op();
    let us = crate::ncp::now_us().saturating_sub(start).min(u64::from(u32::MAX)) as u32;
    count.fetch_add(1, Relaxed);
    max.fetch_max(us, Relaxed);
    if err == sys::ESP_OK {
        Ok(())
    } else {
        ERRORS.fetch_add(1, Relaxed);
        Err(NvError::Esp(err))
    }
}

/// The journal window `START..START + SIZE` of `zbnv` (offsets relative to
/// the window).
pub struct Window<const START: u32, const SIZE: u32>;

impl<const START: u32, const SIZE: u32> Window<START, SIZE> {
    const IN_LAYOUT: () = assert!(
        START.is_multiple_of(SECTOR) && SIZE.is_multiple_of(SECTOR) && SIZE > 0 && START + SIZE <= Nv::USED,
        "a zbnv window must be whole sectors inside the layout"
    );

    #[allow(clippy::let_unit_value)]
    pub const fn new() -> Self {
        let () = Self::IN_LAYOUT;
        Self
    }

    /// The partition and the partition offset of `offset..offset + len`.
    fn at(offset: u32, len: usize) -> Result<(*const sys::esp_partition_t, usize), NvError> {
        let part = PART.load(Relaxed);
        let len = u32::try_from(len).map_err(|_| NvError::OutOfBounds)?;
        let inside = offset.checked_add(len).is_some_and(|end| end <= SIZE);
        if part.is_null() || !inside {
            return Err(NvError::OutOfBounds);
        }
        Ok((part, (START + offset) as usize))
    }
}

impl<const START: u32, const SIZE: u32> ErrorType for Window<START, SIZE> {
    type Error = NvError;
}

impl<const START: u32, const SIZE: u32> ReadNorFlash for Window<START, SIZE> {
    const READ_SIZE: usize = 1;

    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), NvError> {
        let (part, at) = Self::at(offset, bytes.len())?;
        let err = unsafe { sys::esp_partition_read(part, at, bytes.as_mut_ptr().cast(), bytes.len()) };
        if err == sys::ESP_OK {
            Ok(())
        } else {
            ERRORS.fetch_add(1, Relaxed);
            Err(NvError::Esp(err))
        }
    }

    fn capacity(&self) -> usize {
        SIZE as usize
    }
}

impl<const START: u32, const SIZE: u32> NorFlash for Window<START, SIZE> {
    const WRITE_SIZE: usize = 4;
    const ERASE_SIZE: usize = SECTOR as usize;

    fn erase(&mut self, from: u32, to: u32) -> Result<(), NvError> {
        if from > to || !from.is_multiple_of(SECTOR) || !to.is_multiple_of(SECTOR) {
            return Err(NvError::NotAligned);
        }
        let (part, at) = Self::at(from, (to - from) as usize)?;
        // One sector per call: each erase holds the radio off for one
        // sector's time, not for the whole range.
        for sector in (0..(to - from) as usize).step_by(SECTOR as usize) {
            timed(&ERASES, &ERASE_MAX_US, || unsafe {
                sys::esp_partition_erase_range(part, at + sector, SECTOR as usize)
            })?;
        }
        Ok(())
    }

    fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), NvError> {
        if !offset.is_multiple_of(4) || !bytes.len().is_multiple_of(4) {
            return Err(NvError::NotAligned);
        }
        let (part, at) = Self::at(offset, bytes.len())?;
        timed(&WRITES, &WRITE_MAX_US, || unsafe {
            sys::esp_partition_write(part, at, bytes.as_ptr().cast(), bytes.len())
        })
    }
}

pub type SecurityFlash = Window<{ Nv::SECURITY.0 }, { Nv::SECURITY.1 }>;
pub type TrustCenterFlash = Window<{ Nv::TRUST_CENTER.0 }, { Nv::TRUST_CENTER.1 }>;
pub type ChildFlash = Window<{ Nv::CHILDREN.0 }, { Nv::CHILDREN.1 }>;
pub type GreenPowerFlash = Window<{ Nv::GREEN_POWER.0 }, { Nv::GREEN_POWER.1 }>;
pub type ApsTableFlash = Window<{ Nv::APS_TABLES.0 }, { Nv::APS_TABLES.1 }>;

/// NWK/APS reservations, keys and replay floors: 2 × 16 KiB sectors.
pub type SecurityStore = SecurityStateJournal<SecurityFlash, { Nv::SECURITY_SECTOR }>;
/// Trust Center devices (256), streamed in 2 × 32 KiB logical sectors.
pub type TrustCenterStore = TrustCenterStreamJournal<TrustCenterFlash, { Nv::TRUST_CENTER_SECTOR }>;
/// 64 children, 2 × 4 KiB.
pub type ChildStore = ChildTableJournal<ChildFlash, { SECTOR as usize }>;
/// GP combo (Proxy Table 8 + Sink Table 16), 2 × 8 KiB.
pub type GreenPowerStore = GpProxyJournal<GreenPowerFlash, { Nv::GREEN_POWER_SECTOR }>;
/// APS bindings, groups and keys, 2 × 4 KiB.
pub type ApsTableStore = ApsTableJournal<ApsTableFlash, { SECTOR as usize }>;

// The full replay snapshot fits a 16 KiB security sector with room to append.
const _: () = assert!(SecurityStore::NCP_SECTOR_FITS);

pub fn security_store() -> SecurityStore {
    SecurityStore::new_with_sector_size(SecurityFlash::new(), 0, Nv::SECURITY_SECTOR as u32)
}

pub fn trust_center_store() -> TrustCenterStore {
    TrustCenterStore::new(TrustCenterFlash::new(), 0, Nv::TRUST_CENTER_SECTOR as u32)
}

pub fn child_store() -> ChildStore {
    ChildStore::new_with_sector_size(ChildFlash::new(), 0, SECTOR)
}

pub fn green_power_store() -> GreenPowerStore {
    GreenPowerStore::new(GreenPowerFlash::new(), 0, Nv::GREEN_POWER_SECTOR as u32)
}

pub fn aps_table_store() -> ApsTableStore {
    ApsTableStore::new_with_sector_size(ApsTableFlash::new(), 0, SECTOR)
}
