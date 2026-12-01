//! The data directory (`/var/lib/zigbee-rs-hub`; `/data` in the Docker
//! image and the Home Assistant add-on), what the ESP hubs keep in flash:
//!
//! | File | What | As on the ESP |
//! |---|---|---|
//! | `journal.bin` | the host store: network, device registry, settings (128 KiB) | the `hubdata` journal |
//! | `catalog.bin` | the definitions catalog and the web tools (1 MiB) | the `hubdata` catalog area |
//! | `ota.bin` | the Zigbee device OTA image store (`ota_store_mb`) | the inactive app slot |
//! | `mqtt.json` | the MQTT bridge's settings | NVS `mqtt` |
//! | `token` | the API token (mode 0600) | NVS `api_token` |
//! | `ncp.json` | the backend that answered last (auto detection's hint) | NVS `ncp_hint` |
//!
//! The journal and the OTA store are flash images in files (`FileFlash`:
//! every write and erase is synced), so the journal's power-cut safety
//! carries over. Small files are replaced atomically (a synced temporary
//! file renamed over the old one, the directory synced). A lock
//! (`.lock`, `flock`) keeps a second daemon off the directory.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};

/// The open data directory (locked while it lives).
pub struct DataDir {
    path: PathBuf,
    _lock: File,
}

impl DataDir {
    /// Creates `path` if needed (mode 0700) and locks it.
    pub fn open(path: &Path) -> io::Result<DataDir> {
        if !path.exists() {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(path)?;
        }
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(path.join(".lock"))?;
        // SAFETY: flock on an open descriptor.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            let e = io::Error::last_os_error();
            return Err(if e.kind() == io::ErrorKind::WouldBlock {
                io::Error::other(format!(
                    "{}: another zigbee-rs-hub uses this data directory",
                    path.display()
                ))
            } else {
                e
            });
        }
        let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        Ok(DataDir { path, _lock: lock })
    }

    /// The directory.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// A file in it.
    pub fn file(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    /// A small file's contents (`None`: missing or unreadable).
    pub fn read(&self, name: &str) -> Option<String> {
        fs::read_to_string(self.file(name)).ok()
    }

    /// Replaces `name` with `data` atomically, with `mode`.
    pub fn write(&self, name: &str, data: &[u8], mode: u32) -> io::Result<()> {
        write_atomic(&self.file(name), data, mode)
    }
}

/// Replaces `path` with `data`: a temporary file next to it, synced, then
/// renamed over it, and the directory synced. A crash leaves the old file
/// or the new one, never a part.
pub fn write_atomic(path: &Path, data: &[u8], mode: u32) -> io::Result<()> {
    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?;
    let tmp = dir.join(format!(".{}.tmp", name.to_string_lossy()));
    {
        let mut f = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(mode)
            .open(&tmp)?;
        f.set_permissions(fs::Permissions::from_mode(mode))?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    File::open(dir)?.sync_all()
}

/// The MQTT bridge's settings in `mqtt.json`.
pub struct MqttSettings(pub PathBuf);

impl hub_mqtt::SettingsStore for MqttSettings {
    fn load(&self) -> Option<String> {
        fs::read_to_string(&self.0).ok()
    }
    fn save(&self, json: &str) -> Result<(), String> {
        // It may hold the broker's password.
        write_atomic(&self.0, json.as_bytes(), 0o600)
            .map_err(|e| format!("{}: {e}", self.0.display()))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn scratch(name: &str) -> PathBuf {
        // target/<profile>/test-data (the test binary is in target/<profile>/deps).
        let exe = std::env::current_exe().unwrap();
        let p = exe
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("test-data")
            .join(format!("{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        p
    }

    #[test]
    fn atomic_replace_and_lock() {
        let dir = scratch("datadir");
        let d = DataDir::open(&dir).unwrap();
        assert_eq!(
            fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
        d.write("token", b"first", 0o600).unwrap();
        d.write("token", b"second", 0o600).unwrap();
        assert_eq!(d.read("token").as_deref(), Some("second"));
        assert_eq!(
            fs::metadata(d.file("token")).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // No temporary file left; a second daemon is refused.
        assert!(!d.file(".token.tmp").exists());
        let e = DataDir::open(&dir).err().expect("locked");
        assert!(e.to_string().contains("another zigbee-rs-hub"), "{e}");
        drop(d);
        assert!(DataDir::open(&dir).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }
}
