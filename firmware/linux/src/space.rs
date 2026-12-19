//! Free space on the file systems the hub writes to (`docs/linux.md`,
//! "Small flash"): before a download or an upload is written (a catalog
//! bank, a Zigbee OTA image, the hub's own binary) the file system must
//! have room for its size and a reserve; otherwise the request is refused
//! (`insufficient_space`, with the bytes needed and available) before
//! anything is written. The reserve is [`Reserve::kib`] or
//! [`Reserve::percent`] of the file system, whichever is larger, at most
//! [`RESERVE_CAP`]: an OpenWrt overlay keeps room for the system's own
//! writes, a large disk does not hold back gigabytes.
//!
//! The data directory's files are fixed-size regions written in place
//! (`catalog.bin`, `ota.bin`): on ext4 rewriting them takes no new blocks,
//! but on a file system that compresses (JFFS2 and UBIFS on OpenWrt) their
//! erased bytes take almost nothing and written ones their size, so the
//! check counts every byte to be written.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value as J, json};

/// Largest reserve the percentage asks for.
pub const RESERVE_CAP: u64 = 64 << 20;

/// What a file system has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FsStat {
    /// Its size, bytes.
    pub total: u64,
    /// Bytes this process may still write (`f_bavail`).
    pub available: u64,
}

/// Where [`FsStat`]s come from: `statvfs(3)`, or a fake in tests.
pub trait Fs: Send + Sync {
    fn stat(&self, path: &Path) -> io::Result<FsStat>;
}

/// `statvfs(3)`.
pub struct Statvfs;

impl Fs for Statvfs {
    // The field types differ between targets (32-bit block counts on
    // 32-bit Linux and macOS).
    #[allow(clippy::unnecessary_cast)]
    fn stat(&self, path: &Path) -> io::Result<FsStat> {
        use std::os::unix::ffi::OsStrExt;
        let c = std::ffi::CString::new(path.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "a NUL in the path"))?;
        // SAFETY: statvfs fills the zeroed struct for a NUL-terminated path.
        let s = unsafe {
            let mut s: libc::statvfs = std::mem::zeroed();
            if libc::statvfs(c.as_ptr(), &mut s) != 0 {
                return Err(io::Error::last_os_error());
            }
            s
        };
        let unit = s.f_frsize as u64;
        Ok(FsStat {
            total: (s.f_blocks as u64).saturating_mul(unit),
            available: (s.f_bavail as u64).saturating_mul(unit),
        })
    }
}

/// The space kept free.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reserve {
    /// At least this much, KiB (default 1024).
    pub kib: u64,
    /// At least this share of the file system, % (default 5), up to
    /// [`RESERVE_CAP`].
    pub percent: u8,
}

impl Default for Reserve {
    fn default() -> Self {
        Self {
            kib: 1024,
            percent: 5,
        }
    }
}

impl Reserve {
    /// The reserve on a file system of `total` bytes.
    pub fn bytes(&self, total: u64) -> u64 {
        let share = (total / 100)
            .saturating_mul(self.percent.into())
            .min(RESERVE_CAP);
        share.max(self.kib.saturating_mul(1024))
    }
}

/// A refusal: not enough room.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Short {
    pub what: String,
    pub path: PathBuf,
    pub needed: u64,
    pub reserve: u64,
    pub available: u64,
}

impl std::fmt::Display for Short {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "insufficient space for {} in {}: {} needed ({} and a reserve of {}), {} available",
            self.what,
            self.path.display(),
            kib(self.needed.saturating_add(self.reserve)),
            kib(self.needed),
            kib(self.reserve),
            kib(self.available)
        )
    }
}

fn kib(b: u64) -> String {
    if b >= 10 << 20 {
        format!("{} MiB", b >> 20)
    } else {
        format!("{} KiB", b.div_ceil(1024))
    }
}

/// The checks.
#[derive(Clone)]
pub struct Space {
    pub fs: Arc<dyn Fs>,
    pub reserve: Reserve,
}

impl Space {
    pub fn new(reserve: Reserve) -> Self {
        Self {
            fs: Arc::new(Statvfs),
            reserve,
        }
    }

    /// Room for `bytes` of `what` in `dir` and the reserve; `Err` also when
    /// the file system cannot be asked (nothing is written blind).
    pub fn check(&self, dir: &Path, what: &str, bytes: u64) -> Result<(), String> {
        let st = self
            .fs
            .stat(dir)
            .map_err(|e| format!("{}: free space unknown: {e}", dir.display()))?;
        let reserve = self.reserve.bytes(st.total);
        if st.available >= bytes.saturating_add(reserve) {
            return Ok(());
        }
        Err(Short {
            what: what.into(),
            path: dir.into(),
            needed: bytes,
            reserve,
            available: st.available,
        }
        .to_string())
    }

    /// Bytes of `dir`'s file system free beyond the reserve.
    pub fn spare(&self, dir: &Path) -> Option<u64> {
        let st = self.fs.stat(dir).ok()?;
        Some(st.available.saturating_sub(self.reserve.bytes(st.total)))
    }

    /// `hub/system` `disk`: `dir`'s file system.
    pub fn json(&self, dir: &Path) -> J {
        match self.fs.stat(dir) {
            Ok(st) => json!({
                "path": dir.display().to_string(),
                "total_kib": st.total / 1024,
                "available_kib": st.available / 1024,
                "reserve_kib": self.reserve.bytes(st.total) / 1024,
                "used_by_hub_kib": used(dir) / 1024,
            }),
            Err(e) => json!({"path": dir.display().to_string(), "error": e.to_string()}),
        }
    }
}

/// Bytes the files directly in `dir` take on disk (allocated blocks: a
/// compressing file system's own figure where it gives one).
pub fn used(dir: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.metadata().ok())
        .filter(|m| m.is_file())
        .map(|m| m.blocks().saturating_mul(512))
        .sum()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::Mutex;

    /// A file system of `total` bytes with `available` free.
    pub(crate) struct Fake(pub Mutex<FsStat>);

    impl Fake {
        pub(crate) fn new(total: u64, available: u64) -> Arc<Fake> {
            Arc::new(Fake(Mutex::new(FsStat { total, available })))
        }
        pub(crate) fn set_available(&self, available: u64) {
            self.0.lock().unwrap().available = available;
        }
    }

    impl Fs for Fake {
        fn stat(&self, _: &Path) -> io::Result<FsStat> {
            Ok(*self.0.lock().unwrap())
        }
    }

    pub(crate) fn space(fs: Arc<Fake>) -> Space {
        Space {
            fs,
            reserve: Reserve::default(),
        }
    }

    #[test]
    fn the_reserve_is_the_larger_share_up_to_its_cap() {
        let r = Reserve::default();
        // A 16 MiB overlay: 1 MiB (5 % is less).
        assert_eq!(r.bytes(16 << 20), 1 << 20);
        // 100 MiB: 5 %.
        assert_eq!(r.bytes(100 << 20), 5 << 20);
        // A 1 TB disk: capped.
        assert_eq!(r.bytes(1 << 40), RESERVE_CAP);
        let none = Reserve { kib: 0, percent: 0 };
        assert_eq!(none.bytes(1 << 30), 0);
    }

    #[test]
    fn refused_with_needed_and_available() {
        let fs = Fake::new(16 << 20, 3 << 20);
        let s = space(fs.clone());
        let dir = Path::new("/overlay/zigbee-rs-hub");
        assert!(s.check(dir, "the OTA image", 2 << 20).is_ok());
        let e = s.check(dir, "the OTA image", (2 << 20) + 1).unwrap_err();
        assert_eq!(
            e,
            "insufficient space for the OTA image in /overlay/zigbee-rs-hub: 3073 KiB needed (2049 KiB and a reserve \
             of 1024 KiB), 3072 KiB available"
        );
        fs.set_available(512 << 10);
        // Below the reserve nothing fits, not even an empty file.
        assert!(s.check(dir, "x", 0).is_err());
        assert_eq!(s.spare(dir), Some(0));
        let j = s.json(dir);
        assert_eq!(
            (j["available_kib"].as_u64(), j["reserve_kib"].as_u64()),
            (Some(512), Some(1024))
        );
    }

    #[test]
    fn statvfs_of_a_real_directory() {
        let st = Statvfs.stat(Path::new(".")).unwrap();
        assert!(st.total > 0 && st.available <= st.total, "{st:?}");
        assert!(Statvfs.stat(Path::new("/no/such/dir")).is_err());
    }
}
