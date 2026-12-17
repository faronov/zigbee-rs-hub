//! Host store (spec 3.4, 8.8): a raw-flash journal in the `hubdata`
//! partition (S3), a file (desktop) or RAM (no `hubdata` partition).
//!
//! It keeps what the hub needs to own the network: the store identity and
//! table bookkeeping, the owned network, the frame-counter checkpoint log
//! (floors for `NWK_INIT`), a minimal ZRHP device registry, the pending NCP
//! update and the host endpoints; plus application key/value records (the
//! engine's device registry and user definitions, spec device-support
//! 16.1: everything shares the 128 KiB journal, which extends into the
//! rest of `hubdata` where it has room). Link keys and host-backed tables
//! (`HOST_TABLES`) come later. A value the journal has no room for is
//! refused (`StorageFull`); the records the hub must not lose are always
//! written ([`journal`]).
//!
//! The key/value records are not copied into RAM: the state indexes them
//! (key, length, hash, where in the journal), values up to [`KV_INLINE`]
//! bytes excepted, and [`Store::kv_get`] reads a value back when asked.
//! "Unchanged" is answered from the length and hash ([`Store::kv_holds`]).

pub mod crc;
pub mod files;
pub mod flash;
pub mod journal;
pub mod kv;
pub mod kvmap;
pub mod littlefs;
pub mod state;
#[cfg(test)]
mod lfs_tests;
#[cfg(test)]
mod testutil;

use std::io;

pub use flash::{FileFlash, Flash, Gated, Joined, MemFlash, WriteGate};
pub use journal::{FILL_MAX, Journal, JournalStats};
pub use kv::{Gate, Guarded, Kv, KvStore, OWNER_KEY, Scope};
pub use kvmap::{KvKey, KvMap};
pub use state::{
    Change, DeviceRecord, EndpointRecord, FcRecord, FwPending, HostState, KV_INLINE, KvData, KvEntry, Meta, NetworkRecord, kv_hash,
};

/// Journal size in `hubdata` (spec 3.4: 32 × 4 KiB).
pub const JOURNAL_BYTES: u32 = 128 * 1024;
/// Flash sector size.
pub const SECTOR: u32 = 4096;

/// The store.
pub struct Store {
    journal: Journal<Box<dyn Flash>>,
    volatile: bool,
    unavailable: Option<&'static str>,
}

impl Store {
    /// Open the journal in `flash`.
    pub fn open(flash: Box<dyn Flash>) -> io::Result<Self> {
        Ok(Self { journal: Journal::open(flash)?, volatile: false, unavailable: None })
    }

    /// Open the journal in `flash`: a ring of its first `base` sectors that
    /// extends into the others when the records need them (earlier releases
    /// read only the base: [`JOURNAL_BYTES`]).
    pub fn open_with_base(flash: Box<dyn Flash>, base: u32) -> io::Result<Self> {
        Ok(Self { journal: Journal::open_with_base(flash, base)?, volatile: false, unavailable: None })
    }

    /// A RAM-only store (lost at reset; used when no `hubdata` exists).
    pub fn volatile() -> Self {
        Self::volatile_sectors(JOURNAL_BYTES / SECTOR)
    }

    /// A RAM-only store of `sectors` 4 KiB sectors in one allocation (a
    /// device without PSRAM has no 128 KiB block for [`Self::volatile`]).
    pub fn volatile_sectors(sectors: u32) -> Self {
        let flash: Box<dyn Flash> = Box::new(MemFlash::new(sectors, SECTOR));
        Self { journal: Journal::open(flash).expect("RAM journal"), volatile: true, unavailable: None }
    }

    /// A RAM-only store standing in for one that could not be opened
    /// (`error`): its stats tell (`unavailable`), so the hub reports it and
    /// does not open joining unasked. The message is kept for the
    /// process's life (once per boot).
    pub fn unavailable(error: &io::Error) -> Self {
        Self::unavailable_sectors(error, JOURNAL_BYTES / SECTOR)
    }

    /// [`Self::unavailable`] of `sectors` 4 KiB sectors (no PSRAM:
    /// [`Self::volatile_sectors`]).
    pub fn unavailable_sectors(error: &io::Error, sectors: u32) -> Self {
        Self { unavailable: Some(Box::leak(error.to_string().into_boxed_str())), ..Self::volatile_sectors(sectors) }
    }

    /// Whether nothing survives a reset.
    pub fn is_volatile(&self) -> bool {
        self.volatile
    }

    /// Current state.
    pub fn state(&self) -> &HostState {
        self.journal.state()
    }

    /// Durably apply one change.
    pub fn commit(&mut self, change: Change) -> io::Result<()> {
        self.journal.commit(change)
    }

    /// Commit only if the change alters the state.
    pub fn commit_if_changed(&mut self, change: Change) -> io::Result<()> {
        if self.state().would_change(&change) {
            self.commit(change)?;
        }
        Ok(())
    }

    /// Store `value` under `key` (skipped when identical: same length and
    /// hash). Values larger than one record are written as parts; a power
    /// cut in the middle keeps the previous value. A value the journal has
    /// no room for is refused (`ErrorKind::StorageFull`).
    pub fn kv_put(&mut self, key: &str, value: &[u8]) -> io::Result<()> {
        self.kv_put_freeing(key, value, 0)
    }

    /// [`Store::kv_put`] of a value whose write frees `freed` bytes of
    /// other values deleted right after it ([`Journal::put_freeing`]).
    pub fn kv_put_freeing(&mut self, key: &str, value: &[u8], freed: usize) -> io::Result<()> {
        if key.is_empty() || key.len() > state::KV_KEY_MAX {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "key length"));
        }
        if self.kv_holds(key, value) {
            return Ok(());
        }
        // The ownership tag and the backend's records (frame counters, the
        // NCP's network) are written even when the store is full.
        let always = key == kv::OWNER_KEY || kv::scope(key) == kv::Scope::Backend;
        self.journal.put_freeing(key, value, always, u32::try_from(freed).unwrap_or(u32::MAX))
    }

    /// Whether `key` holds `value` (no flash read).
    pub fn kv_holds(&self, key: &str, value: &[u8]) -> bool {
        self.state().kv.get(key).is_some_and(|e| e.holds(value))
    }

    /// Remove `key`.
    pub fn kv_delete(&mut self, key: &str) -> io::Result<()> {
        self.commit_if_changed(Change::KvDel(key.to_string()))
    }

    /// The value of `key` (`None` too when it cannot be read, logged: see
    /// [`Store::kv_read`]).
    #[inline(never)]
    pub fn kv_get(&self, key: &str) -> Option<Vec<u8>> {
        self.kv_read(key).unwrap_or_else(|e| {
            log::warn!("host store: {key}: {e}");
            None
        })
    }

    /// The value of `key`, read from the journal unless short.
    pub fn kv_read(&self, key: &str) -> io::Result<Option<Vec<u8>>> {
        self.journal.kv_read(key)
    }

    /// Keys starting with `prefix`, ascending.
    pub fn kv_keys(&self, prefix: &str) -> Vec<String> {
        self.state().kv.keys().filter(|k| k.starts_with(prefix)).map(|k| k.to_string()).collect()
    }

    /// The records that rebuild the store (a snapshot, values read from
    /// the journal): tests and exports.
    pub fn records(&self) -> io::Result<Vec<Change>> {
        let mut out = self.state().snapshot_without_kv();
        for k in self.state().kv.keys() {
            let k = k.as_str();
            if let Some(v) = self.kv_read(&k)? {
                out.extend(HostState::kv_changes(&k, &v));
            }
        }
        Ok(out)
    }

    /// Journal occupancy.
    pub fn stats(&self) -> JournalStats {
        JournalStats { unavailable: self.unavailable, ..self.journal.stats() }
    }
}
