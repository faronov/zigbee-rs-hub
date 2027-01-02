//! The hub's own update on a standalone install (`docs/linux.md`,
//! "Self-update"): `firmware/*` with the API shape of the ESP hubs, on
//! when `self_update = true` and the binary is the hub's own to replace:
//! not in a container or the Home Assistant add-on (their image is the
//! update), not installed by a package manager (opkg, apk, dpkg: the
//! package is), in a directory the hub's user may write.
//!
//! **What is installed**: the release's static binary for this
//! architecture (`zigbee-rs-hub-<version>-linux-<arch>`), from the hub's
//! GitHub releases. The hub's own download (`firmware/update`, builds with
//! HTTPS) checks the signed `release-manifest.json` with the release keys
//! compiled in (a production release must verify), the binary's signed
//! statement in `image-signatures.json` (repository, tag, name, size,
//! SHA-256) and, while it downloads, the size and SHA-256. An upload
//! (`firmware/begin`, `chunk`, `end`: Home Assistant, a build without
//! HTTPS) needs the same statement (`release`); one without it only with
//! `self_update_unsigned = true`. Either way the file must be an ELF
//! executable for this machine, and a release older than the running one
//! (or the same) only with `downgrade` (`reinstall`).
//!
//! **Where it goes**: a temporary file next to the binary, synced, then
//! renamed over it (the old one kept as `<binary>.bak`, a hard link, when
//! the file system has room for both); a failed or aborted transfer
//! deletes its file. When the binary's file system has no room for a
//! second copy (an OpenWrt overlay) but would once the running binary is
//! gone, the new one is staged in `self_update_stage_dir` (`/tmp`, RAM)
//! and installed at the restart: the process `exec`s the staged copy with
//! `--self-install <binary> <sha256> <size>`, which removes the old
//! binary, copies itself into its place, then `exec`s it. A power cut
//! during that copy leaves no binary (the reason to keep a copy elsewhere
//! on such a router).
//!
//! **Nobody else's file is written or run**: the hub refuses a binary
//! whose directory another user may write; its temporary file there is
//! created new (`O_EXCL`, `O_NOFOLLOW`: a file or symlink someone left in
//! its place is removed first, not written through). A staged copy goes
//! into a private directory made fresh under the stage directory
//! (`mkdtemp`, 0700, the hub's user; the stage directory itself must be
//! the hub's or root's, and sticky when others may write it), created new
//! the same way. Before a binary is renamed into place, and again before
//! the restart `exec`s a staged copy (by its open descriptor, `fexecve`)
//! and before `--self-install` removes the old binary, the open file is
//! checked once more: a regular file of the hub's user that nobody else
//! may write, of the size and SHA-256 that were verified.
//!
//! **Restart**: `firmware/update` restarts the hub when the binary is in
//! place (`restart: false` keeps it running); after an upload,
//! `hub/reboot` does. The daemon `exec`s itself (same PID: procd and
//! systemd see no restart); if that fails it exits and the service manager
//! starts the new binary.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use base64::Engine as _;
use hub_app::provenance::{self, Authenticity, Expect, Provenance, Statement};
use hub_app::selfupdate::{HUB_UPDATE, LOCK};
use hub_devices::hub::ApiError;
use hub_update::fetch::{self, Fetch};
use hub_update::release::{self, HUB_REPO, MANIFEST, MANIFEST_MAX, SIG_MAX, SIGNATURE, Signature};
use log::{info, warn};
use serde_json::{Value as J, json};
use sha2::{Digest, Sha256};

use crate::platform::Control;
use crate::space::Space;

const VERSION: &str = env!("CARGO_PKG_VERSION");
/// `firmware/chunk`'s largest piece.
pub const CHUNK_MAX: usize = 4096;
/// A binary is at least this large (and at most [`BINARY_MAX`]).
pub const BINARY_MIN: u64 = 256 * 1024;
pub const BINARY_MAX: u64 = 64 << 20;
/// `image-signatures.json` read at most.
pub const STATEMENTS_MAX: u64 = 1 << 20;
/// The command-line option of the staged copy's install (`main`).
pub const SELF_INSTALL: &str = "--self-install";
/// The temporary file next to the binary.
const NEW: &str = ".zigbee-rs-hub.new";
/// The private directories of staged copies in the stage directory
/// (`<STAGE_PREFIX>XXXXXX`).
const STAGE_PREFIX: &str = "zigbee-rs-hub-stage.";
/// The staged copy in its private directory.
const STAGED: &str = "zigbee-rs-hub";

/// The configuration's settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// `self_update` (default false).
    pub enabled: bool,
    /// `self_update_unsigned`: uploads without a release statement.
    pub unsigned: bool,
    /// `self_update_stage_dir` (default `/tmp`).
    pub stage_dir: PathBuf,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: false,
            unsigned: false,
            stage_dir: "/tmp".into(),
        }
    }
}

/// The release's name of this build's architecture.
pub fn arch() -> &'static str {
    match std::env::consts::ARCH {
        "arm" if env!("ZRH_LINUX_TARGET") == "arm-unknown-linux-musleabihf" => "armv6",
        "arm" => "armv7",
        "mips" if cfg!(target_endian = "little") => "mipsel",
        a => a,
    }
}

/// The release file of `version` for this architecture.
pub fn asset(version: &str) -> String {
    format!("zigbee-rs-hub-{version}-linux-{}", arch())
}

/// The binary started (the path it had at the start: once replaced,
/// `/proc/self/exe` names a deleted file).
pub fn exe() -> Option<&'static Path> {
    static EXE: OnceLock<Option<PathBuf>> = OnceLock::new();
    EXE.get_or_init(|| {
        std::env::current_exe()
            .ok()
            .and_then(|p| fs::canonicalize(p).ok())
    })
    .as_deref()
}

/// A new binary staged for the restart ([`SELF_INSTALL`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Staged {
    /// Its private directory.
    pub dir: PathBuf,
    /// The staged copy.
    pub file: PathBuf,
    /// What it was verified to be.
    pub size: u64,
    pub sha256: [u8; 32],
    /// The binary it replaces.
    pub target: PathBuf,
}

static STAGED_INSTALL: Mutex<Option<Staged>> = Mutex::new(None);

/// The staged install for the restart, if one is ready.
pub fn staged_install() -> Option<Staged> {
    STAGED_INSTALL
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
}

/// The effective user ID.
fn euid() -> u32 {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() }
}

/// `dir` may hold the hub's files: a directory (not a symlink) of the hub's
/// user or root that no one else may write, or, with `sticky_ok`, that
/// others may write only with the sticky bit (`/tmp`).
fn dir_is_safe(dir: &Path, sticky_ok: bool) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let m = fs::symlink_metadata(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let others_write = m.mode() & 0o022 != 0;
    let sticky = m.mode() & 0o1000 != 0;
    if !m.is_dir()
        || (m.uid() != euid() && m.uid() != 0)
        || (others_write && !(sticky_ok && sticky))
    {
        return Err(format!(
            "{}: not a directory of the hub's user or root that only they may write (mode {:o}, owner {})",
            dir.display(),
            m.mode() & 0o7777,
            m.uid()
        ));
    }
    Ok(())
}

/// An open binary is the one verified: a regular file of the hub's user
/// that nobody else may write, of `size` bytes with `sha256` (read again
/// from its start).
pub fn verify_open(f: &mut File, size: u64, sha256: &[u8; 32]) -> io::Result<()> {
    use std::io::{Read, Seek};
    use std::os::unix::fs::MetadataExt;
    let bad = |m: String| io::Error::new(io::ErrorKind::PermissionDenied, m);
    let m = f.metadata()?;
    if !m.is_file() || m.uid() != euid() || m.mode() & 0o022 != 0 || m.nlink() != 1 {
        return Err(bad(format!(
            "the new binary is not a private file of the hub's user (mode {:o}, owner {}, links {})",
            m.mode() & 0o7777,
            m.uid(),
            m.nlink()
        )));
    }
    if m.len() != size {
        return Err(bad(format!(
            "the new binary changed: {} B, {size} B verified",
            m.len()
        )));
    }
    f.seek(io::SeekFrom::Start(0))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    if <[u8; 32]>::from(h.finalize()) != *sha256 {
        return Err(bad(
            "the new binary changed after it was verified (SHA-256)".into(),
        ));
    }
    f.seek(io::SeekFrom::Start(0))?;
    Ok(())
}

/// A new file at `path`, never an existing one or through a symlink
/// (`O_EXCL`, `O_NOFOLLOW`), read-write, mode 0700.
fn create_new(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .create_new(true)
        .read(true)
        .write(true)
        .mode(0o700)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
}

/// A fresh private directory under `stage_dir` (`mkdtemp`: 0700, the
/// hub's user).
fn private_dir(stage_dir: &Path) -> io::Result<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::fs::MetadataExt;
    dir_is_safe(stage_dir, true).map_err(|e| io::Error::new(io::ErrorKind::PermissionDenied, e))?;
    let template = stage_dir.join(format!("{STAGE_PREFIX}XXXXXX"));
    let mut t = std::ffi::CString::new(template.into_os_string().into_vec())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "a NUL in the stage directory"))?
        .into_bytes_with_nul();
    // SAFETY: a writable NUL-terminated template ending in XXXXXX.
    if unsafe { libc::mkdtemp(t.as_mut_ptr().cast()) }.is_null() {
        return Err(io::Error::last_os_error());
    }
    t.pop();
    let dir = PathBuf::from(std::ffi::OsString::from_vec(t));
    let m = fs::symlink_metadata(&dir)?;
    if !m.is_dir() || m.uid() != euid() || m.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{}: not private", dir.display()),
        ));
    }
    Ok(dir)
}

/// The package manager that installed `exe`, if any.
pub fn package_owner(exe: &Path) -> Option<&'static str> {
    let name = exe.to_string_lossy();
    let lists = |dir: &str, ext: &str| -> bool {
        fs::read_dir(dir).into_iter().flatten().flatten().any(|e| {
            e.path().extension().is_some_and(|x| x == ext)
                && fs::read_to_string(e.path())
                    .is_ok_and(|t| t.lines().any(|l| l.split('\t').next() == Some(&name)))
        })
    };
    if lists("/usr/lib/opkg/info", "list") {
        return Some("opkg");
    }
    if lists("/lib/apk/packages", "list") {
        return Some("apk");
    }
    if lists("/var/lib/dpkg/info", "list") {
        return Some("dpkg");
    }
    // Alpine's apk: `F:usr/bin` then `R:zigbee-rs-hub`.
    if let (Ok(db), Some(dir), Some(file)) = (
        fs::read_to_string("/lib/apk/db/installed"),
        exe.parent()
            .map(|d| d.to_string_lossy().trim_start_matches('/').to_string()),
        exe.file_name().map(|f| f.to_string_lossy().into_owned()),
    ) {
        let mut in_dir = false;
        for l in db.lines() {
            if let Some(d) = l.strip_prefix("F:") {
                in_dir = d == dir;
            } else if in_dir && l.strip_prefix("R:") == Some(&file) {
                return Some("apk");
            }
        }
    }
    None
}

/// Why the hub may not replace `exe` (`None`: it may). `runtime`:
/// `hub/system` `host.runtime`; `owner`: the package manager of `exe`.
pub fn refusal(
    settings: &Settings,
    runtime: &str,
    exe: Option<&Path>,
    owner: Option<&str>,
) -> Option<String> {
    if !settings.enabled {
        return Some(
            "off: `self_update = true` in the configuration turns the hub's own update on".into(),
        );
    }
    if matches!(runtime, "container" | "home-assistant-add-on") {
        return Some(format!(
            "the hub runs in a {}: update its image instead",
            if runtime == "container" {
                "container"
            } else {
                "Home Assistant add-on"
            }
        ));
    }
    let Some(exe) = exe else {
        return Some("the hub's binary is unknown".into());
    };
    if let Some(pm) = owner {
        return Some(format!(
            "{} belongs to a package ({pm}): update the package instead",
            exe.display()
        ));
    }
    let dir = exe.parent().unwrap_or(Path::new("/"));
    if let Err(e) = dir_is_safe(dir, false) {
        return Some(format!("{e}: another user could replace the new binary"));
    }
    let c = std::ffi::CString::new(dir.as_os_str().as_encoded_bytes()).ok()?;
    // SAFETY: access on a NUL-terminated path.
    if unsafe { libc::access(c.as_ptr(), libc::W_OK) } != 0 {
        return Some(format!(
            "{} is not writable by the hub's user",
            dir.display()
        ));
    }
    None
}

/// The ELF machine of this build.
fn elf_machine() -> u16 {
    match std::env::consts::ARCH {
        "x86_64" => 62,
        "aarch64" => 183,
        "arm" => 40,
        "mips" => 8,
        "x86" => 3,
        "riscv64" => 243,
        _ => 0,
    }
}

/// `head` starts an ELF executable for this machine (class, byte order,
/// machine), or why not.
pub fn check_elf(head: &[u8]) -> Result<(), String> {
    if head.len() < 20 || head[..4] != *b"\x7fELF" {
        return Err("not an ELF executable (a Linux binary of the hub expected)".into());
    }
    let class = if cfg!(target_pointer_width = "64") {
        2
    } else {
        1
    };
    let order = if cfg!(target_endian = "little") { 1 } else { 2 };
    let machine = match head[5] {
        1 => u16::from_le_bytes([head[18], head[19]]),
        _ => u16::from_be_bytes([head[18], head[19]]),
    };
    if head[4] != class || head[5] != order || machine != elf_machine() {
        return Err(format!(
            "an ELF binary for another machine (class {}, order {}, machine {machine}): this hub is {}",
            head[4],
            head[5],
            arch()
        ));
    }
    Ok(())
}

/// Where a new binary goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// Next to the binary, renamed over it at the end; the old one kept as
    /// `.bak` with `keep_bak`.
    InPlace { tmp: PathBuf, keep_bak: bool },
    /// In a private directory made under the stage directory, installed at
    /// the restart.
    Staged { stage_dir: PathBuf },
}

/// Where a binary of `size` bytes replacing `exe` goes, by the room on
/// the file systems.
pub fn place(space: &Space, exe: &Path, stage_dir: &Path, size: u64) -> Result<Place, String> {
    let dir = exe.parent().unwrap_or(Path::new("/"));
    let old = fs::metadata(exe).map_or(0, |m| m.len());
    let here = match space.check(dir, "the new hub binary", size) {
        Ok(()) => {
            let keep_bak = space
                .check(dir, "the new hub binary and the old one", size + old)
                .is_ok();
            return Ok(Place::InPlace {
                tmp: dir.join(NEW),
                keep_bak,
            });
        }
        Err(e) => e,
    };
    // Room once the old binary is gone, and room to stage it meanwhile.
    if space.spare(dir).unwrap_or(0).saturating_add(old) < size {
        return Err(here);
    }
    space
        .check(
            stage_dir,
            "the new hub binary (staged until the restart)",
            size,
        )
        .map_err(|e| format!("{here}; {e}"))?;
    Ok(Place::Staged {
        stage_dir: stage_dir.into(),
    })
}

/// A new binary being written: its file (and a staged copy's private
/// directory) is deleted unless it is finished.
pub struct Writer {
    path: PathBuf,
    /// A staged copy's private directory.
    dir: Option<PathBuf>,
    keep_bak: bool,
    file: Option<File>,
    sha: Sha256,
    written: u64,
    head: Vec<u8>,
}

/// A finished new binary, still open: what it was written as.
pub struct Done {
    pub file: File,
    pub path: PathBuf,
    pub dir: Option<PathBuf>,
    pub keep_bak: bool,
    pub size: u64,
    pub sha256: [u8; 32],
    pub head: Vec<u8>,
}

impl Done {
    /// Deletes it (and a staged copy's directory).
    pub fn discard(self) {
        let _ = fs::remove_file(&self.path);
        if let Some(d) = &self.dir {
            let _ = fs::remove_dir(d);
        }
    }
}

impl Writer {
    pub fn create(place: Place) -> io::Result<Writer> {
        let (path, dir, keep_bak) = match place {
            Place::InPlace { tmp, keep_bak } => {
                // A file or symlink left there goes; the new one is ours.
                match fs::remove_file(&tmp) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                    _ => {}
                }
                (tmp, None, keep_bak)
            }
            Place::Staged { stage_dir } => {
                let dir = private_dir(&stage_dir)?;
                (dir.join(STAGED), Some(dir), false)
            }
        };
        let file = match create_new(&path) {
            Ok(f) => f,
            Err(e) => {
                if let Some(d) = &dir {
                    let _ = fs::remove_dir(d);
                }
                return Err(e);
            }
        };
        Ok(Writer {
            path,
            dir,
            keep_bak,
            file: Some(file),
            sha: Sha256::new(),
            written: 0,
            head: Vec::new(),
        })
    }

    /// Where it is written.
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn write(&mut self, b: &[u8]) -> io::Result<()> {
        let f = self.file.as_mut().ok_or(io::ErrorKind::BrokenPipe)?;
        f.write_all(b)?;
        self.sha.update(b);
        self.written += b.len() as u64;
        if self.head.len() < 64 {
            let n = (64 - self.head.len()).min(b.len());
            self.head.extend_from_slice(&b[..n]);
        }
        Ok(())
    }

    pub fn written(&self) -> u64 {
        self.written
    }

    /// Synced and executable (0755), still open.
    pub fn finish(mut self) -> io::Result<Done> {
        let f = self.file.take().ok_or(io::ErrorKind::BrokenPipe)?;
        let mut done = Done {
            file: f,
            path: std::mem::take(&mut self.path),
            dir: self.dir.take(),
            keep_bak: self.keep_bak,
            size: self.written,
            sha256: std::mem::take(&mut self.sha).finalize().into(),
            head: std::mem::take(&mut self.head),
        };
        let synced = (|| {
            done.file.sync_all()?;
            done.file.set_permissions(fs::Permissions::from_mode(0o755))
        })();
        if let Err(e) = synced {
            done.discard();
            return Err(e);
        }
        done.head.truncate(64);
        Ok(done)
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        if self.file.take().is_some() {
            let _ = fs::remove_file(&self.path);
            if let Some(d) = &self.dir {
                let _ = fs::remove_dir(d);
            }
        }
    }
}

fn sync_dir(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

/// Puts a finished binary in place of `exe`, once its open file is checked
/// again ([`verify_open`]): renamed over it (the old one hard-linked to
/// `.bak` first with `keep_bak`), or left staged for the restart
/// (`Some`). An error deletes it.
pub fn install(mut done: Done, exe: &Path) -> io::Result<Option<Staged>> {
    if let Err(e) = verify_open(&mut done.file, done.size, &done.sha256) {
        done.discard();
        return Err(e);
    }
    if let Some(dir) = done.dir.clone() {
        return Ok(Some(Staged {
            dir,
            file: done.path.clone(),
            size: done.size,
            sha256: done.sha256,
            target: exe.into(),
        }));
    }
    let dir = exe.parent().unwrap_or(Path::new("/"));
    let bak = bak_of(exe);
    let _ = fs::remove_file(&bak);
    if done.keep_bak
        && let Err(e) = fs::hard_link(exe, &bak)
    {
        warn!("self-update: no {}: {e}", bak.display());
    }
    if let Err(e) = fs::rename(&done.path, exe) {
        done.discard();
        return Err(e);
    }
    sync_dir(dir)?;
    Ok(None)
}

/// The old binary kept by an install.
pub fn bak_of(exe: &Path) -> PathBuf {
    let mut s = exe.as_os_str().to_os_string();
    s.push(".bak");
    s.into()
}

/// The staged copy, opened for the restart (`O_NOFOLLOW`) and checked
/// ([`verify_open`]).
pub fn open_staged(s: &Staged) -> io::Result<File> {
    let mut f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&s.file)?;
    verify_open(&mut f, s.size, &s.sha256)?;
    Ok(f)
}

/// Runs the open binary `f` with `args` (`fexecve`: the file checked, not a
/// path someone could swap meanwhile; elsewhere than Linux by `path`).
/// Returns only on failure.
pub fn exec_open(f: &File, path: &Path, args: &[std::ffi::OsString]) -> io::Error {
    #[cfg(target_os = "linux")]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::io::AsRawFd;
        let c = |b: &[u8]| {
            CString::new(b).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "a NUL"))
        };
        let mut argv = vec![match c(path.as_os_str().as_bytes()) {
            Ok(a) => a,
            Err(e) => return e,
        }];
        for a in args {
            match c(a.as_bytes()) {
                Ok(a) => argv.push(a),
                Err(e) => return e,
            }
        }
        let env: Vec<CString> = std::env::vars_os()
            .filter_map(|(k, v)| {
                let mut kv = k.as_bytes().to_vec();
                kv.push(b'=');
                kv.extend_from_slice(v.as_bytes());
                CString::new(kv).ok()
            })
            .collect();
        let mut argp: Vec<*const libc::c_char> = argv.iter().map(|a| a.as_ptr()).collect();
        argp.push(std::ptr::null());
        let mut envp: Vec<*const libc::c_char> = env.iter().map(|e| e.as_ptr()).collect();
        envp.push(std::ptr::null());
        // SAFETY: NUL-terminated argument and environment arrays of live
        // CStrings; fexecve returns only on failure.
        unsafe { libc::fexecve(f.as_raw_fd(), argp.as_ptr(), envp.as_ptr()) };
        io::Error::last_os_error()
    }
    #[cfg(not(target_os = "linux"))]
    {
        use std::os::unix::process::CommandExt;
        let _ = f;
        std::process::Command::new(path).args(args).exec()
    }
}

/// The running binary, open (`--self-install`): on Linux the very file
/// being run (`/proc/self/exe`), elsewhere its path (`O_NOFOLLOW`).
pub fn open_self() -> io::Result<File> {
    if cfg!(target_os = "linux") {
        File::open("/proc/self/exe")
    } else {
        let me = exe().ok_or_else(|| io::Error::other("the running binary is unknown"))?;
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(me)
    }
}

/// The staged copy `me` (open, the running binary) installs itself as
/// `target` ([`SELF_INSTALL`]): checked again first ([`verify_open`];
/// nothing is removed otherwise), then the old binary removed (its space
/// freed: no process runs it any more), a copy synced next to it (created
/// new, `O_NOFOLLOW`) and renamed into place, the staged copy and its
/// private directory removed (`staged`: its path).
pub fn install_staged(
    me: &mut File,
    staged: Option<&Path>,
    target: &Path,
    size: u64,
    sha256: &[u8; 32],
) -> io::Result<()> {
    verify_open(me, size, sha256)?;
    let dir = target.parent().unwrap_or(Path::new("/"));
    let tmp = dir.join(NEW);
    match fs::remove_file(&tmp) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    match fs::remove_file(target) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let copied = (|| {
        let mut out = create_new(&tmp)?;
        io::copy(me, &mut out)?;
        out.set_permissions(fs::Permissions::from_mode(0o755))?;
        out.sync_all()?;
        fs::rename(&tmp, target)?;
        sync_dir(dir)
    })();
    if let Err(e) = copied {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Some(s) = staged {
        let _ = fs::remove_file(s);
        if let Some(d) = s.parent().filter(|d| {
            d.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with(STAGE_PREFIX))
        }) {
            let _ = fs::remove_dir(d);
        }
    }
    Ok(())
}

/// Leftovers of an update that did not finish (a crash, a power cut): the
/// temporary file next to the binary, and the hub's own private stage
/// directories but the one `running` from.
pub fn clean_up(exe: &Path, stage_dir: &Path, running: Option<&Path>) {
    use std::os::unix::fs::MetadataExt;
    let dir = exe.parent().unwrap_or(Path::new("/"));
    let _ = fs::remove_file(dir.join(NEW));
    for e in fs::read_dir(stage_dir).into_iter().flatten().flatten() {
        let p = e.path();
        let ours = e.file_name().to_string_lossy().starts_with(STAGE_PREFIX)
            && fs::symlink_metadata(&p).is_ok_and(|m| m.is_dir() && m.uid() == euid());
        if ours && running.is_none_or(|r| !r.starts_with(&p)) {
            let _ = fs::remove_dir_all(&p);
        }
    }
}

/// A release the check found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub tag: String,
    pub version: String,
    /// Newer than the running version.
    pub newer: bool,
    pub signature: Signature,
    pub notes_url: String,
    /// The binary: its URL and statement.
    pub url: String,
    pub statement: Statement,
    pub provenance: Provenance,
}

impl Offer {
    fn json(&self) -> J {
        json!({
            "tag": self.tag,
            "version": self.version,
            "newer": self.newer,
            "signature": self.signature.as_str(),
            "notes_url": self.notes_url,
            "file": self.statement.name,
            "size": self.statement.size,
        })
    }
}

/// The binary's statement: this repository's `hub-v*` release, a file of
/// no board (`extra_files`).
fn expect_binary() -> Expect<'static> {
    Expect {
        repository: HUB_REPO,
        prefix: "hub-v",
        boards: &[hub_update::statement::NO_BOARD],
        roles: &["extra"],
    }
}

/// The version a binary's name gives, for this architecture.
fn version_of_asset(name: &str) -> Option<&str> {
    name.strip_prefix("zigbee-rs-hub-")?
        .strip_suffix(&format!("-linux-{}", arch()))
}

/// The release `tag` (`None`: the newest one) under `base`
/// ([`release::releases_url`]) checked against `keys`: its signed
/// manifest, and the statement of this architecture's binary.
pub fn check(
    f: &dyn Fetch,
    base: &str,
    tag: Option<&str>,
    keys: &[[u8; 32]],
    running: &str,
) -> Result<Offer, String> {
    let dl = |tag: &str, name: &str| format!("{base}/download/{tag}/{name}");
    let manifest_tag = |b: &[u8]| -> Result<(String, J), String> {
        let m: J = serde_json::from_slice(b).map_err(|e| format!("{MANIFEST}: {e}"))?;
        let t = m["tag"].as_str().unwrap_or_default().to_string();
        Ok((t, m))
    };
    let named = match tag {
        Some(t) => t.to_string(),
        None => {
            let b = f.get_all(
                &format!("{base}/latest/download/{MANIFEST}"),
                "application/octet-stream",
                MANIFEST_MAX,
            )?;
            manifest_tag(&b)?.0
        }
    };
    if !named.starts_with("hub-v") {
        return Err(format!("{named:?} is not a hub-v* release"));
    }
    let sig = match f.get_all(&dl(&named, SIGNATURE), "application/octet-stream", SIG_MAX) {
        Ok(s) => Some(s),
        Err(e) if e.contains("HTTP 404") => None,
        Err(e) => return Err(e),
    };
    let bytes = f.get_all(
        &dl(&named, MANIFEST),
        "application/octet-stream",
        MANIFEST_MAX,
    )?;
    let signature = release::verify_manifest(&bytes, sig.as_deref(), keys)
        .map_err(|e| format!("{named}: {e}"))?;
    if signature == Signature::Unsigned {
        return Err(format!(
            "{named}: the release is not signed (a development build): not installed as an update"
        ));
    }
    let (mtag, m) = manifest_tag(&bytes)?;
    if mtag != named || m["repository"].as_str() != Some(HUB_REPO) {
        return Err(format!(
            "{MANIFEST} of {named} names {} {mtag}",
            m["repository"].as_str().unwrap_or("?")
        ));
    }
    let version = m["version"].as_str().unwrap_or_default().to_string();
    let name = asset(&version);
    let st = f.get_all(
        &dl(&named, hub_update::statement::ASSET),
        "application/json",
        STATEMENTS_MAX,
    )?;
    let st: J = serde_json::from_slice(&st)
        .map_err(|e| format!("{}: {e}", hub_update::statement::ASSET))?;
    let entry = st["images"]
        .as_array()
        .and_then(|v| v.iter().find(|i| i["name"] == name.as_str()))
        .ok_or_else(|| format!("{named} has no {name} (no Linux {} binary?)", arch()))?;
    let text = entry["statement"].as_str().unwrap_or_default();
    let statement = Statement::parse(text)?;
    let provenance = Provenance::check(
        text,
        entry["signature"].to_string().as_bytes(),
        keys,
        &expect_binary(),
        statement.size,
        None,
    )?;
    if statement.tag != named || statement.name != name {
        return Err(format!(
            "the statement of {name} names {} {}",
            statement.tag, statement.name
        ));
    }
    Ok(Offer {
        newer: release::newer(running, &version),
        url: dl(&named, &name),
        notes_url: format!("{base}/tag/{named}"),
        tag: named,
        version,
        signature,
        statement,
        provenance,
    })
}

/// A release of `version` may replace the running one: newer, or the same
/// with `reinstall`, or older with `downgrade`.
fn may_install(version: &str, reinstall: bool, downgrade: bool) -> Result<(), String> {
    if release::newer(VERSION, version) {
        return Ok(());
    }
    if release::newer(version, VERSION) {
        return if downgrade {
            Ok(())
        } else {
            Err(format!(
                "{version} is older than the running {VERSION}: a downgrade only with \"downgrade\": true"
            ))
        };
    }
    if reinstall {
        Ok(())
    } else {
        Err(format!(
            "{version} is running already: install it again only with \"reinstall\": true"
        ))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Idle,
    Checking,
    Downloading,
    Uploading,
    Ready,
    Failed,
}

impl State {
    fn as_str(self) -> &'static str {
        match self {
            State::Idle => "idle",
            State::Checking => "checking",
            State::Downloading => "downloading",
            State::Uploading => "uploading",
            State::Ready => "ready",
            State::Failed => "failed",
        }
    }

    /// `firmware/status` `state`, as the other hubs': `idle`, `uploading`,
    /// `ready`.
    fn slots(self) -> &'static str {
        match self {
            State::Uploading => "uploading",
            State::Ready => "ready",
            _ => "idle",
        }
    }

    /// `firmware/status` `job`: the hub's own check or download
    /// (`checking`, `downloading`), or its failure (`failed`).
    fn job(self) -> Option<&'static str> {
        matches!(self, State::Checking | State::Downloading | State::Failed).then(|| self.as_str())
    }
}

struct Upload {
    writer: Writer,
    size: u64,
    expect_sha: Option<[u8; 32]>,
    provenance: Provenance,
}

struct Inner {
    state: State,
    message: Option<String>,
    done: u64,
    total: u64,
    latest: Option<Offer>,
    upload: Option<Upload>,
    ready: Option<(String, Authenticity)>,
}

/// The `firmware/*` service.
#[derive(Clone)]
pub struct SelfUpdate {
    inner: Arc<Mutex<Inner>>,
    pub settings: Settings,
    /// Why not (`None`: allowed).
    pub refused: Option<String>,
    pub exe: Option<PathBuf>,
    pub space: Space,
    pub fetch: Option<Arc<dyn Fetch + Send + Sync>>,
    /// [`release::releases_url`] of the hub (a test server in tests).
    pub base: String,
    pub keys: Arc<Vec<[u8; 32]>>,
    pub control: Arc<Control>,
}

fn err(code: &str, m: impl Into<String>) -> ApiError {
    ApiError::new(code, m)
}

impl SelfUpdate {
    pub fn new(
        settings: Settings,
        refused: Option<String>,
        exe: Option<PathBuf>,
        space: Space,
        fetch: Option<Arc<dyn Fetch + Send + Sync>>,
        control: Arc<Control>,
    ) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                state: State::Idle,
                message: None,
                done: 0,
                total: 0,
                latest: None,
                upload: None,
                ready: None,
            })),
            settings,
            refused,
            exe,
            space,
            fetch,
            base: release::releases_url(HUB_REPO),
            keys: Arc::new(release::release_keys()),
            control,
        }
    }

    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// `firmware/status` (also `hub/system` `firmware`).
    pub fn status(&self) -> J {
        let i = self.inner();
        let bak = self.exe.as_deref().map(bak_of).filter(|b| b.exists());
        json!({
            "method": "linux",
            "version": VERSION,
            "running": self.exe.as_ref().map(|p| p.display().to_string()),
            "board": format!("linux-{}", arch()),
            "asset": asset(VERSION),
            "allowed": self.refused.is_none(),
            "why_not": self.refused,
            "online": self.fetch.is_some(),
            "unsigned_uploads": self.settings.unsigned,
            "state": i.state.slots(),
            "job": i.state.job(),
            "message": i.message,
            "written": (i.total > 0).then_some(i.done),
            "size": (i.total > 0).then_some(i.total),
            "latest": i.latest.as_ref().map(Offer::json),
            "ready_version": i.ready.as_ref().map(|r| r.0.clone()),
            "ready_authenticity": i.ready.as_ref().map(|r| r.1.as_str()),
            "ready_release": i.ready.as_ref().and_then(|r| r.1.tag().map(str::to_string)),
            "staged": staged_install().map(|s| s.file.display().to_string()),
            "backup": bak.map(|b| b.display().to_string()),
            "chunk": CHUNK_MAX,
            "trust": provenance::trust(),
            "busy": LOCK.holder().filter(|h| *h != HUB_UPDATE),
        })
    }

    fn allowed(&self) -> Result<&Path, ApiError> {
        if let Some(why) = &self.refused {
            return Err(err("unsupported", format!("the hub's own update: {why}")));
        }
        self.exe
            .as_deref()
            .ok_or_else(|| err("unsupported", "the hub's binary is unknown"))
    }

    fn not_busy(&self, i: &Inner) -> Result<(), ApiError> {
        match i.state {
            State::Checking | State::Downloading | State::Uploading => {
                Err(err("busy", format!("an update is {}", i.state.as_str())))
            }
            State::Ready => Err(err(
                "busy",
                "an update is installed and waits for the restart that starts it (hub/reboot)",
            )),
            _ => Ok(()),
        }
    }

    fn fetcher(&self) -> Result<Arc<dyn Fetch + Send + Sync>, ApiError> {
        self.fetch.clone().ok_or_else(|| {
            err(
                "unsupported",
                "this build has no HTTPS client (the MIPS builds): upload the release's binary with its \
                 statement (firmware/begin), or update by hand",
            )
        })
    }

    /// `firmware/check {tag?}`: the release in the background
    /// (`firmware/status` `latest`).
    fn check(&self, req: &J) -> Result<J, ApiError> {
        self.allowed()?;
        let f = self.fetcher()?;
        let tag = req["tag"].as_str().map(str::to_string);
        {
            let mut i = self.inner();
            self.not_busy(&i)?;
            i.state = State::Checking;
            i.message = None;
        }
        let me = self.clone();
        self.spawn(move || {
            let r = check(&*f, &me.base, tag.as_deref(), &me.keys, VERSION);
            let mut i = me.inner();
            i.state = State::Idle;
            match r {
                Ok(o) => {
                    i.message = Some(if o.newer {
                        format!("{} is out (running {VERSION})", o.tag)
                    } else {
                        format!("up to date ({})", o.tag)
                    });
                    i.latest = Some(o);
                }
                Err(e) => {
                    warn!("self-update: check: {e}");
                    i.state = State::Failed;
                    i.message = Some(e);
                }
            }
        })?;
        Ok(json!({"started": true}))
    }

    fn spawn(&self, f: impl FnOnce() + Send + 'static) -> Result<(), ApiError> {
        std::thread::Builder::new()
            .name("self-update".into())
            .spawn(f)
            .map(drop)
            .map_err(|e| {
                self.inner().state = State::Failed;
                err("failed", format!("thread: {e}"))
            })
    }

    /// `firmware/update {tag?, reinstall?, downgrade?, restart?}`: the
    /// hub downloads, checks and installs the release, then restarts.
    fn update(&self, req: &J) -> Result<J, ApiError> {
        let exe = self.allowed()?.to_path_buf();
        let f = self.fetcher()?;
        let tag = req["tag"].as_str().map(str::to_string);
        let flag = |k: &str| req[k].as_bool().unwrap_or(false);
        let (reinstall, downgrade) = (flag("reinstall"), flag("downgrade"));
        let restart = req["restart"].as_bool().unwrap_or(true);
        {
            let mut i = self.inner();
            self.not_busy(&i)?;
            LOCK.take(HUB_UPDATE)
                .map_err(|h| err("busy", format!("{h} is running")))?;
            i.state = State::Downloading;
            i.message = Some("checking the release".into());
            (i.done, i.total) = (0, 0);
        }
        let me = self.clone();
        self.spawn(move || {
            let r = me.download(&*f, &exe, tag.as_deref(), reinstall, downgrade);
            let mut i = me.inner();
            match r {
                Ok((version, a)) => {
                    let staged = staged_install().is_some();
                    let msg = format!(
                        "{version} {} ({}){}",
                        if staged {
                            "staged for the restart"
                        } else {
                            "installed"
                        },
                        a.text(),
                        if restart {
                            ": restarting"
                        } else {
                            ": restart to start it"
                        }
                    );
                    warn!("self-update: {msg}");
                    i.state = State::Ready;
                    i.message = Some(msg);
                    i.ready = Some((version, a));
                    drop(i);
                    if restart {
                        me.restart_soon();
                    }
                }
                Err(e) => {
                    warn!("self-update: {e}");
                    i.state = State::Failed;
                    i.message = Some(e);
                    LOCK.give(HUB_UPDATE);
                }
            }
        })
        .inspect_err(|_| LOCK.give(HUB_UPDATE))?;
        Ok(json!({"started": true}))
    }

    fn download(
        &self,
        f: &dyn Fetch,
        exe: &Path,
        tag: Option<&str>,
        reinstall: bool,
        downgrade: bool,
    ) -> Result<(String, Authenticity), String> {
        let o = check(f, &self.base, tag, &self.keys, VERSION)?;
        self.inner().latest = Some(o.clone());
        may_install(&o.version, reinstall, downgrade)?;
        let size = u64::from(o.statement.size);
        let place = place(&self.space, exe, &self.settings.stage_dir, size)?;
        let mut w = Writer::create(place).map_err(|e| format!("the new binary: {e}"))?;
        {
            let mut i = self.inner();
            i.message = Some(format!("downloading {}", o.statement.name));
            i.total = size;
        }
        let expect = fetch::Expect::exact(size, o.statement.sha256);
        let got = fetch::download(
            f,
            &o.url,
            "application/octet-stream",
            &expect,
            64 * 1024,
            &mut |_, b| {
                w.write(b).map_err(|e| e.to_string())?;
                self.inner().done = w.written();
                Ok(())
            },
        )?;
        self.finish(w, exe, &o.provenance, got.size, Some(got.sha256))
    }

    /// The binary written: checked (size and SHA-256 against its
    /// statement, an ELF for this machine) and put in place.
    fn finish(
        &self,
        w: Writer,
        exe: &Path,
        provenance: &Provenance,
        size: u64,
        sha: Option<[u8; 32]>,
    ) -> Result<(String, Authenticity), String> {
        let done = w.finish().map_err(|e| format!("writing the binary: {e}"))?;
        if done.size != size || sha.is_some_and(|s| s != done.sha256) {
            let m = format!("{} B written of {size}, or another SHA-256", done.size);
            done.discard();
            return Err(m);
        }
        let checked = provenance
            .finish(done.size as u32, &done.sha256)
            .and_then(|a| check_elf(&done.head).map(|()| a));
        let a = match checked {
            Ok(a) => a,
            Err(e) => {
                done.discard();
                return Err(e);
            }
        };
        let version = provenance
            .statement()
            .and_then(|s| version_of_asset(&s.name))
            .unwrap_or("unknown")
            .to_string();
        match install(done, exe) {
            Ok(Some(staged)) => {
                *STAGED_INSTALL.lock().unwrap_or_else(|p| p.into_inner()) = Some(staged);
            }
            Ok(None) => {}
            Err(e) => return Err(format!("{}: {e}", exe.display())),
        }
        info!("self-update: {version} ready ({})", a.text());
        Ok((version, a))
    }

    /// Restarts the daemon after the reply went out.
    fn restart_soon(&self) {
        self.control.restart.store(true, Ordering::SeqCst);
        let control = self.control.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            control.stop();
        });
    }

    /// `firmware/begin {size, sha256?, release?, reinstall?, downgrade?}`.
    fn begin(&self, req: &J) -> Result<J, ApiError> {
        let exe = self.allowed()?;
        let size = req["size"]
            .as_u64()
            .ok_or_else(|| err("invalid_format", "size missing"))?;
        if !(BINARY_MIN..=BINARY_MAX).contains(&size) {
            return Err(err(
                "invalid_value",
                format!("size {size}: a hub binary is {BINARY_MIN} to {BINARY_MAX} B"),
            ));
        }
        let expect_sha = match req["sha256"].as_str() {
            Some(h) => Some(
                hub_update::unhex32(h)
                    .ok_or_else(|| err("invalid_value", "sha256: 64 hex digits"))?,
            ),
            None => None,
        };
        let provenance = provenance::from_request_with(
            req,
            &self.keys,
            &expect_binary(),
            size as u32,
            expect_sha,
        )?;
        match provenance.statement() {
            Some(s) => {
                let version = version_of_asset(&s.name).ok_or_else(|| {
                    err(
                        "verification_failed",
                        format!(
                            "{} is not this hub's binary ({})",
                            s.name,
                            asset("<version>")
                        ),
                    )
                })?;
                if s.tag != format!("hub-v{version}") {
                    return Err(err(
                        "verification_failed",
                        format!("{} in {}", s.name, s.tag),
                    ));
                }
                let flag = |k: &str| req[k].as_bool().unwrap_or(false);
                may_install(version, flag("reinstall"), flag("downgrade"))
                    .map_err(|e| err("invalid_value", e))?;
            }
            None if !self.settings.unsigned => {
                return Err(err(
                    "verification_failed",
                    "an upload without its release statement (release) is refused: `self_update_unsigned = true` in \
                     the configuration allows it",
                ));
            }
            None => {}
        }
        let mut i = self.inner();
        if i.state == State::Uploading {
            // A new begin replaces an upload a client left.
            i.upload = None;
            i.state = State::Idle;
        }
        self.not_busy(&i)?;
        let place = place(&self.space, exe, &self.settings.stage_dir, size)
            .map_err(|e| err("insufficient_space", e))?;
        LOCK.take(HUB_UPDATE)
            .map_err(|h| err("busy", format!("{h} is running")))?;
        let writer = match Writer::create(place) {
            Ok(w) => w,
            Err(e) => {
                LOCK.give(HUB_UPDATE);
                return Err(err("failed", e.to_string()));
            }
        };
        info!(
            "self-update: upload of {size} B begins ({})",
            provenance.expected().text()
        );
        let mut r = json!({"chunk": CHUNK_MAX, "target": writer.path().display().to_string()});
        provenance::add(&mut r, &provenance.expected());
        i.upload = Some(Upload {
            writer,
            size,
            expect_sha,
            provenance,
        });
        i.state = State::Uploading;
        (i.done, i.total) = (0, size);
        i.message = None;
        Ok(r)
    }

    fn drop_upload(&self, i: &mut Inner, why: Option<String>) {
        if i.upload.take().is_some() {
            LOCK.give(HUB_UPDATE);
        }
        i.state = if why.is_some() {
            State::Failed
        } else {
            State::Idle
        };
        i.message = why;
    }

    fn chunk(&self, req: &J) -> Result<J, ApiError> {
        let offset = req["offset"]
            .as_u64()
            .ok_or_else(|| err("invalid_format", "offset missing"))?;
        let data = req["data"]
            .as_str()
            .ok_or_else(|| err("invalid_format", "data missing"))?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|e| err("invalid_value", format!("data: {e}")))?;
        let mut i = self.inner();
        let up = i
            .upload
            .as_mut()
            .ok_or_else(|| err("not_found", "no update in progress (firmware/begin)"))?;
        let written = up.writer.written();
        if offset != written {
            return Err(err(
                "invalid_value",
                format!("offset {offset}: expected {written}"),
            ));
        }
        if bytes.is_empty() || bytes.len() > CHUNK_MAX || written + bytes.len() as u64 > up.size {
            return Err(err(
                "invalid_value",
                format!("chunk of {} B at {offset} of {}", bytes.len(), up.size),
            ));
        }
        if let Err(e) = up.writer.write(&bytes) {
            let m = format!("writing the binary: {e} (update aborted)");
            self.drop_upload(&mut i, Some(m.clone()));
            return Err(err("failed", m));
        }
        let written = up.writer.written();
        i.done = written;
        Ok(json!({"written": written}))
    }

    fn end(&self) -> Result<J, ApiError> {
        let exe = self.allowed()?;
        let mut i = self.inner();
        let up = i
            .upload
            .take()
            .ok_or_else(|| err("not_found", "no update in progress (firmware/begin)"))?;
        match self.finish(up.writer, exe, &up.provenance, up.size, up.expect_sha) {
            Ok((version, a)) => {
                let mut r = json!({
                    "version": version,
                    "target": exe.display().to_string(),
                    "staged": staged_install().map(|s| s.file.display().to_string()),
                    "reboot": "hub/reboot starts it",
                });
                provenance::add(&mut r, &a);
                warn!(
                    "self-update: {version} uploaded ({}): hub/reboot starts it",
                    a.text()
                );
                i.state = State::Ready;
                i.ready = Some((version, a));
                i.message = None;
                Ok(r)
            }
            Err(e) => {
                let m = format!("{e} (update aborted)");
                LOCK.give(HUB_UPDATE);
                i.state = State::Failed;
                i.message = Some(m.clone());
                Err(err("verification_failed", m))
            }
        }
    }

    /// A `firmware/*` request.
    pub fn request(&self, ty: &str, req: &J) -> Result<J, ApiError> {
        match ty {
            "firmware/status" => Ok(self.status()),
            "firmware/check" => self.check(req),
            "firmware/update" => self.update(req),
            "firmware/begin" => self.begin(req),
            "firmware/chunk" => self.chunk(req),
            "firmware/end" => self.end(),
            "firmware/abort" => {
                let mut i = self.inner();
                if i.upload.is_some() {
                    warn!("self-update: upload aborted");
                    self.drop_upload(&mut i, None);
                }
                Ok(json!({}))
            }
            _ => Err(err("invalid_format", format!("unknown request {ty}"))),
        }
    }
}

/// The `firmware/*` hook: maintenance feature `firmware` only when the
/// hub may update itself; `firmware/status` says why not otherwise.
pub struct Hook(pub SelfUpdate);

impl hub_app::RequestHook for Hook {
    fn prefix(&self) -> &'static str {
        "firmware/"
    }
    fn feature(&self) -> Option<&'static str> {
        self.0.refused.is_none().then_some("firmware")
    }
    fn request(&mut self, ty: &str, req: &J) -> Result<J, ApiError> {
        self.0.request(ty, req)
    }
}

#[cfg(test)]
mod tests;
