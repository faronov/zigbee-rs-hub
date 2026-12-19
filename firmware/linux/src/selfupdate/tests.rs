//! The hub's own update against a fake release (signed with a test key)
//! and fake file systems.

use std::collections::BTreeMap;

use ed25519_compact::{KeyPair, Seed};

use super::*;
use crate::space::{Fs, FsStat, Reserve};

const BASE: &str = "https://example.test/faronov/zigbee-rs-hub/releases";
const NEW_VERSION: &str = "99.0.0";

fn key() -> KeyPair {
    KeyPair::from_seed(Seed::new([7; 32]))
}

fn sign(msg: &[u8]) -> J {
    let k = key();
    json!({
        "alg": "ed25519",
        "key_id": hub_update::hex(&release::key_id(&k.pk)),
        "signature": base64::engine::general_purpose::STANDARD.encode(*k.sk.sign(msg, None)),
    })
}

/// An ELF header for this machine, then `len` bytes.
fn elf(len: usize, fill: u8) -> Vec<u8> {
    let mut b = vec![fill; 64 + len];
    b[..4].copy_from_slice(b"\x7fELF");
    b[4] = if cfg!(target_pointer_width = "64") {
        2
    } else {
        1
    };
    b[5] = if cfg!(target_endian = "little") { 1 } else { 2 };
    let m = elf_machine();
    b[18..20].copy_from_slice(&if cfg!(target_endian = "little") {
        m.to_le_bytes()
    } else {
        m.to_be_bytes()
    });
    b
}

/// GitHub's release downloads, in memory.
#[derive(Default)]
struct Releases(Mutex<BTreeMap<String, Vec<u8>>>);

impl Releases {
    fn put(&self, url: String, b: Vec<u8>) {
        self.0.lock().unwrap().insert(url, b);
    }

    /// Release `version` with `binary` as this architecture's file.
    fn release(&self, version: &str, binary: &[u8], signed: bool) {
        let tag = format!("hub-v{version}");
        let dl = |n: &str| format!("{BASE}/download/{tag}/{n}");
        let manifest = json!({"schema": 1, "repository": HUB_REPO, "tag": tag, "version": version})
            .to_string();
        let name = asset(version);
        let st = Statement {
            repository: HUB_REPO.into(),
            tag: tag.clone(),
            board: "-".into(),
            role: "extra".into(),
            name: name.clone(),
            size: binary.len() as u32,
            sha256: Sha256::digest(binary).into(),
        }
        .text();
        let images = json!({"format": 1, "images": [{"board": "-", "role": "extra", "name": name, "statement": st,
            "signature": sign(st.as_bytes())}]});
        if signed {
            self.put(
                dl(SIGNATURE),
                sign(manifest.as_bytes()).to_string().into_bytes(),
            );
        }
        self.put(dl(MANIFEST), manifest.clone().into_bytes());
        self.put(
            format!("{BASE}/latest/download/{MANIFEST}"),
            manifest.into_bytes(),
        );
        self.put(
            dl(hub_update::statement::ASSET),
            images.to_string().into_bytes(),
        );
        self.put(dl(&name), binary.to_vec());
    }

    fn statement(&self, version: &str) -> J {
        let tag = format!("hub-v{version}");
        let b = &self.0.lock().unwrap()
            [&format!("{BASE}/download/{tag}/{}", hub_update::statement::ASSET)];
        let v: J = serde_json::from_slice(b).unwrap();
        json!({"statement": v["images"][0]["statement"], "signature": v["images"][0]["signature"]})
    }
}

impl Fetch for Releases {
    fn get(
        &self,
        url: &str,
        _: &str,
        max: u64,
        sink: &mut dyn FnMut(&[u8]) -> Result<(), String>,
    ) -> Result<u64, String> {
        let b = self
            .0
            .lock()
            .unwrap()
            .get(url)
            .cloned()
            .ok_or_else(|| format!("{url}: HTTP 404"))?;
        if b.len() as u64 > max {
            return Err(format!("{url}: more than {max} B"));
        }
        for c in b.chunks(1000) {
            sink(c)?;
        }
        Ok(b.len() as u64)
    }
}

/// File systems by directory: the longest prefix's figures.
struct Disks(Mutex<Vec<(PathBuf, FsStat)>>);

impl Disks {
    fn new(v: &[(&Path, u64)]) -> Arc<Disks> {
        Arc::new(Disks(Mutex::new(
            v.iter()
                .map(|(p, avail)| {
                    (
                        p.to_path_buf(),
                        FsStat {
                            total: 16 << 20,
                            available: *avail,
                        },
                    )
                })
                .collect(),
        )))
    }
}

impl Fs for Disks {
    fn stat(&self, path: &Path) -> io::Result<FsStat> {
        let v = self.0.lock().unwrap();
        v.iter()
            .filter(|(p, _)| path.starts_with(p))
            .max_by_key(|(p, _)| p.as_os_str().len())
            .map(|(_, s)| *s)
            .ok_or_else(|| io::Error::other("no such file system"))
    }
}

fn space(fs: Arc<Disks>) -> Space {
    Space {
        fs,
        reserve: Reserve {
            kib: 1024,
            percent: 0,
        },
    }
}

struct Rig {
    dir: PathBuf,
    exe: PathBuf,
    stage: PathBuf,
    releases: Arc<Releases>,
    su: SelfUpdate,
}

fn rig(name: &str, settings: Settings, disks: Option<Arc<Disks>>) -> Rig {
    let dir = crate::data::tests::scratch(name);
    let (bin, stage) = (dir.join("bin"), dir.join("tmp"));
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&stage).unwrap();
    // Whatever the umask: directories only the hub's user writes.
    for d in [&bin, &stage] {
        fs::set_permissions(d, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let exe = bin.join("zigbee-rs-hub");
    fs::write(&exe, elf(1000, 0x11)).unwrap();
    let releases = Arc::new(Releases::default());
    let disks = disks.unwrap_or_else(|| Disks::new(&[(&dir, 1 << 30)]));
    let settings = Settings {
        stage_dir: stage.clone(),
        ..settings
    };
    let fetch: Arc<dyn Fetch + Send + Sync> = releases.clone();
    let mut su = SelfUpdate::new(
        settings,
        None,
        Some(exe.clone()),
        space(disks),
        Some(fetch),
        Arc::new(Control::default()),
    );
    su.base = BASE.into();
    su.keys = Arc::new(vec![key().pk.as_ref().try_into().unwrap()]);
    Rig {
        dir,
        exe,
        stage,
        releases,
        su,
    }
}

fn enabled() -> Settings {
    Settings {
        enabled: true,
        ..Settings::default()
    }
}

/// Waits for a background job to end.
fn settle(su: &SelfUpdate) -> J {
    for _ in 0..500 {
        let s = su.status();
        if !matches!(s["job"].as_str(), Some("checking" | "downloading")) {
            return s;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("the job does not end: {}", su.status());
}

fn tmp_files(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".zigbee") || n.starts_with(STAGE_PREFIX))
        .collect()
}

#[test]
fn elf_headers_of_other_machines_are_refused() {
    assert!(check_elf(&elf(0, 0)).is_ok());
    let mut other = elf(0, 0);
    other[18] ^= 0x7f;
    assert!(check_elf(&other).unwrap_err().contains("another machine"));
    assert!(
        check_elf(b"#!/bin/sh\nexec evil\n")
            .unwrap_err()
            .contains("not an ELF")
    );
    assert_eq!(version_of_asset(&asset("1.2.3-rc.1")), Some("1.2.3-rc.1"));
    assert_eq!(version_of_asset("zigbee-rs-hub-1.2.3-linux-sparc"), None);
}

#[test]
fn refusals() {
    let s = Settings::default();
    let exe = Path::new("/usr/bin/zigbee-rs-hub");
    assert!(
        refusal(&s, "process", Some(exe), None)
            .unwrap()
            .contains("self_update = true")
    );
    let on = enabled();
    assert!(
        refusal(&on, "container", Some(exe), None)
            .unwrap()
            .contains("container")
    );
    assert!(
        refusal(&on, "home-assistant-add-on", Some(exe), None)
            .unwrap()
            .contains("add-on")
    );
    assert!(
        refusal(&on, "systemd", Some(exe), Some("opkg"))
            .unwrap()
            .contains("package (opkg)")
    );
    let dir = crate::data::tests::scratch("refusal");
    fs::create_dir_all(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        refusal(&on, "systemd", Some(&dir.join("zigbee-rs-hub")), None),
        None
    );
    // A directory others may write: they could swap the new binary.
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o777)).unwrap();
    let e = refusal(&on, "systemd", Some(&dir.join("zigbee-rs-hub")), None).unwrap();
    assert!(e.contains("another user could replace"), "{e}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn where_the_new_binary_goes_by_the_room() {
    let r = rig("place", enabled(), None);
    let bin = r.exe.parent().unwrap().to_path_buf();
    let old = fs::metadata(&r.exe).unwrap().len();
    let new = 600 * 1024;
    let at = |bin_avail: u64, stage_avail: u64| {
        let s = space(Disks::new(&[(&bin, bin_avail), (&r.stage, stage_avail)]));
        place(&s, &r.exe, &r.stage, new)
    };
    let mib = 1 << 20;
    // Room for both: next to it, the old one kept.
    assert_eq!(
        at(mib + new + old, 0),
        Ok(Place::InPlace {
            tmp: bin.join(NEW),
            keep_bak: true
        })
    );
    // Room for the new one only: no .bak.
    assert_eq!(
        at(mib + new, 0),
        Ok(Place::InPlace {
            tmp: bin.join(NEW),
            keep_bak: false
        })
    );
    // Room only once the old binary is gone: staged in RAM.
    assert_eq!(
        at(mib + new - old, mib + new),
        Ok(Place::Staged {
            stage_dir: r.stage.clone()
        })
    );
    // Not even that, or no room to stage it.
    let e = at(mib + new - old - 1, 1 << 30).unwrap_err();
    assert!(
        e.starts_with("insufficient space for the new hub binary"),
        "{e}"
    );
    let e = at(mib + new - old, mib + new - 1).unwrap_err();
    assert!(e.contains("staged until the restart"), "{e}");
}

#[test]
fn a_partial_file_is_deleted_a_finished_one_installed_atomically() {
    let r = rig("install", enabled(), None);
    let bin = r.exe.parent().unwrap();
    let mut w = Writer::create(Place::InPlace {
        tmp: bin.join(NEW),
        keep_bak: true,
    })
    .unwrap();
    w.write(b"part").unwrap();
    drop(w);
    assert!(
        tmp_files(bin).is_empty(),
        "a dropped transfer leaves nothing"
    );

    let mut w = Writer::create(Place::InPlace {
        tmp: bin.join(NEW),
        keep_bak: true,
    })
    .unwrap();
    w.write(&elf(100, 0x22)).unwrap();
    let done = w.finish().unwrap();
    assert_eq!((done.size, check_elf(&done.head)), (164, Ok(())));
    assert_eq!(
        fs::metadata(bin.join(NEW)).unwrap().permissions().mode() & 0o777,
        0o755
    );
    assert_eq!(install(done, &r.exe).unwrap(), None);
    assert_eq!(fs::read(&r.exe).unwrap(), elf(100, 0x22));
    assert_eq!(fs::read(bak_of(&r.exe)).unwrap(), elf(1000, 0x11));
    assert!(tmp_files(bin).is_empty());

    // Staged: a private directory; the copy installs itself over the old
    // binary from its open file, checked against what was verified.
    let mut w = Writer::create(Place::Staged {
        stage_dir: r.stage.clone(),
    })
    .unwrap();
    w.write(&elf(10, 0x33)).unwrap();
    let staged = install(w.finish().unwrap(), &r.exe)
        .unwrap()
        .expect("staged");
    let m = fs::symlink_metadata(&staged.dir).unwrap();
    assert!(
        m.is_dir() && m.permissions().mode() & 0o777 == 0o700,
        "{m:?}"
    );
    assert!(staged.dir.starts_with(&r.stage) && staged.file.starts_with(&staged.dir));
    let mut me = open_staged(&staged).unwrap();
    install_staged(
        &mut me,
        Some(&staged.file),
        &r.exe,
        staged.size,
        &staged.sha256,
    )
    .unwrap();
    assert_eq!(fs::read(&r.exe).unwrap(), elf(10, 0x33));
    assert_eq!(
        fs::metadata(&r.exe).unwrap().permissions().mode() & 0o777,
        0o755
    );
    assert!(!staged.dir.exists() && tmp_files(bin).is_empty() && tmp_files(&r.stage).is_empty());
    let _ = fs::remove_dir_all(&r.dir);
}

/// What another local user could leave or change is never written through
/// nor run: a file or symlink where the temporary file goes, a stage
/// directory others may write, a staged or temporary binary changed after
/// it was verified.
#[test]
fn files_of_others_are_not_written_through_and_changes_are_caught() {
    use std::os::unix::fs::symlink;
    let r = rig("attacks", enabled(), None);
    let bin = r.exe.parent().unwrap().to_path_buf();
    // A symlink where the temporary file goes: removed, its target intact.
    let victim = r.dir.join("victim");
    fs::write(&victim, b"keep").unwrap();
    symlink(&victim, bin.join(NEW)).unwrap();
    let mut w = Writer::create(Place::InPlace {
        tmp: bin.join(NEW),
        keep_bak: false,
    })
    .unwrap();
    w.write(&elf(50, 0x44)).unwrap();
    let done = w.finish().unwrap();
    assert_eq!(fs::read(&victim).unwrap(), b"keep");
    assert!(
        !fs::symlink_metadata(bin.join(NEW))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    // Changed after it was verified (another writer of the inode): refused,
    // deleted, the old binary stays.
    fs::OpenOptions::new()
        .append(true)
        .open(bin.join(NEW))
        .unwrap()
        .write_all(b"evil")
        .unwrap();
    let e = install(done, &r.exe).unwrap_err();
    assert!(e.to_string().contains("changed"), "{e}");
    assert_eq!(fs::read(&r.exe).unwrap(), elf(1000, 0x11));
    assert!(tmp_files(&bin).is_empty());
    // A copy others may write is not a private file.
    let mut w = Writer::create(Place::InPlace {
        tmp: bin.join(NEW),
        keep_bak: false,
    })
    .unwrap();
    w.write(&elf(50, 0x45)).unwrap();
    let done = w.finish().unwrap();
    fs::set_permissions(bin.join(NEW), fs::Permissions::from_mode(0o777)).unwrap();
    let e = install(done, &r.exe).unwrap_err();
    assert!(e.to_string().contains("not a private file"), "{e}");

    // Staged: the copy changed before the restart is not run, and
    // --self-install refuses a running binary that is not the one verified
    // (the old binary is not removed).
    let mut w = Writer::create(Place::Staged {
        stage_dir: r.stage.clone(),
    })
    .unwrap();
    w.write(&elf(50, 0x46)).unwrap();
    let staged = install(w.finish().unwrap(), &r.exe).unwrap().unwrap();
    fs::OpenOptions::new()
        .append(true)
        .open(&staged.file)
        .unwrap()
        .write_all(b"evil")
        .unwrap();
    assert!(open_staged(&staged).is_err());
    let mut f = fs::File::open(&staged.file).unwrap();
    let e = install_staged(
        &mut f,
        Some(&staged.file),
        &r.exe,
        staged.size,
        &staged.sha256,
    )
    .unwrap_err();
    assert!(e.to_string().contains("changed"), "{e}");
    assert_eq!(fs::read(&r.exe).unwrap(), elf(1000, 0x11));
    // A symlink in place of the staged copy is not followed.
    fs::remove_file(&staged.file).unwrap();
    symlink(&victim, &staged.file).unwrap();
    assert!(open_staged(&staged).is_err());

    // A stage directory others may write without the sticky bit is refused;
    // with it (as /tmp) it is used, through a fresh private directory.
    let shared = r.dir.join("shared");
    fs::create_dir_all(&shared).unwrap();
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o777)).unwrap();
    let e = Writer::create(Place::Staged {
        stage_dir: shared.clone(),
    })
    .err()
    .expect("refused");
    assert!(e.to_string().contains("only they may write"), "{e}");
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o1777)).unwrap();
    let w = Writer::create(Place::Staged {
        stage_dir: shared.clone(),
    })
    .unwrap();
    assert!(w.path().parent().unwrap().starts_with(&shared));
    drop(w);
    assert!(
        tmp_files(&shared).is_empty(),
        "a dropped staging leaves nothing"
    );

    // Leftover private directories go at the start, but the running one.
    let a = private_dir(&r.stage).unwrap();
    let b = private_dir(&r.stage).unwrap();
    clean_up(&r.exe, &r.stage, Some(&b.join(STAGED)));
    assert!(!a.exists() && b.exists());
    let _ = fs::remove_dir_all(&r.dir);
}

#[test]
fn the_newest_signed_release_is_downloaded_checked_and_installed() {
    let r = rig("online", enabled(), None);
    let binary = elf(300 * 1024, 0x44);
    r.releases.release(NEW_VERSION, &binary, true);
    r.su.request("firmware/check", &json!({})).unwrap();
    let s = settle(&r.su);
    assert_eq!(s["latest"]["version"], NEW_VERSION, "{s}");
    assert_eq!(
        (
            s["latest"]["newer"].clone(),
            s["latest"]["signature"].clone()
        ),
        (json!(true), json!("verified"))
    );

    r.su.request("firmware/update", &json!({"restart": false}))
        .unwrap();
    let s = settle(&r.su);
    assert_eq!(s["state"], "ready", "{s}");
    assert_eq!(
        (
            s["ready_version"].as_str(),
            s["ready_authenticity"].as_str()
        ),
        (Some(NEW_VERSION), Some("verified"))
    );
    assert_eq!(fs::read(&r.exe).unwrap(), binary);
    assert!(
        s["backup"].as_str().is_some_and(|b| b.ends_with(".bak")),
        "{s}"
    );
    assert!(
        !r.su.control.restart.load(Ordering::SeqCst),
        "restart: false"
    );
    let e = r.su.request("firmware/update", &json!({})).unwrap_err();
    assert_eq!(e.code, "busy", "ready: one update per start");
    LOCK.give(HUB_UPDATE);
    let _ = fs::remove_dir_all(&r.dir);
}

#[test]
fn bad_releases_are_refused_and_leave_the_binary() {
    let old = elf(1000, 0x11);
    // A binary that is not the one its statement names.
    let r = rig("tampered", enabled(), None);
    r.releases.release(NEW_VERSION, &elf(1000, 0x55), true);
    let url = format!("{BASE}/download/hub-v{NEW_VERSION}/{}", asset(NEW_VERSION));
    r.releases.put(url, elf(1000, 0x66));
    r.su.request("firmware/update", &json!({"restart": false}))
        .unwrap();
    let s = settle(&r.su);
    assert_eq!(
        (s["state"].as_str(), s["job"].as_str()),
        (Some("idle"), Some("failed")),
        "{s}"
    );
    assert!(s["message"].as_str().unwrap().contains("SHA-256"), "{s}");
    assert_eq!(fs::read(&r.exe).unwrap(), old);
    assert!(tmp_files(r.exe.parent().unwrap()).is_empty());

    // Unsigned (a development build), older than the running one, or for
    // another key: never installed.
    let r = rig("unsigned", enabled(), None);
    r.releases.release(NEW_VERSION, &elf(1000, 0x55), false);
    r.su.request("firmware/update", &json!({"restart": false}))
        .unwrap();
    assert!(
        settle(&r.su)["message"]
            .as_str()
            .unwrap()
            .contains("not signed")
    );
    let r = rig("older", enabled(), None);
    r.releases.release("0.0.1", &elf(1000, 0x55), true);
    r.su.request("firmware/update", &json!({"restart": false}))
        .unwrap();
    assert!(
        settle(&r.su)["message"]
            .as_str()
            .unwrap()
            .contains("downgrade")
    );
    let mut r = rig("foreign-key", enabled(), None);
    r.releases.release(NEW_VERSION, &elf(1000, 0x55), true);
    r.su.keys = Arc::new(vec![[9; 32]]);
    r.su.request("firmware/update", &json!({"restart": false}))
        .unwrap();
    assert!(
        settle(&r.su)["message"]
            .as_str()
            .unwrap()
            .contains("does not trust")
    );
    assert_eq!(fs::read(&r.exe).unwrap(), old);

    // Turned off: nothing but the status.
    let r = rig("off", Settings::default(), None);
    let mut su = r.su.clone();
    su.refused = refusal(&su.settings, "process", Some(&r.exe), None);
    assert_eq!(
        su.request("firmware/update", &json!({})).unwrap_err().code,
        "unsupported"
    );
    assert_eq!(su.status()["allowed"], false);
}

fn upload(su: &SelfUpdate, b: &[u8], release: Option<J>) -> Result<J, ApiError> {
    let mut req = json!({"size": b.len(), "sha256": hub_update::hex(&Sha256::digest(b))});
    if let Some(r) = release {
        req["release"] = r;
    }
    su.request("firmware/begin", &req)?;
    for (n, c) in b.chunks(CHUNK_MAX).enumerate() {
        let data = base64::engine::general_purpose::STANDARD.encode(c);
        su.request(
            "firmware/chunk",
            &json!({"offset": n * CHUNK_MAX, "data": data}),
        )?;
    }
    su.request("firmware/end", &json!({}))
}

#[test]
fn uploads_need_their_statement_and_room() {
    let binary = elf(BINARY_MIN as usize, 0x77);
    let r = rig("upload", enabled(), None);
    r.releases.release(NEW_VERSION, &binary, true);
    // Without its statement: refused unless self_update_unsigned.
    let e = upload(&r.su, &binary, None).unwrap_err();
    assert_eq!(e.code, "verification_failed", "{}", e.message);
    let end = upload(&r.su, &binary, Some(r.releases.statement(NEW_VERSION))).unwrap();
    assert_eq!(
        (end["version"].as_str(), end["authenticity"].as_str()),
        (Some(NEW_VERSION), Some("verified")),
        "{end}"
    );
    assert_eq!(fs::read(&r.exe).unwrap(), binary);
    LOCK.give(HUB_UPDATE);

    // Unsigned allowed: `unauthenticated`; something else than an ELF
    // binary for this machine is not installed.
    let r = rig(
        "upload-unsigned",
        Settings {
            unsigned: true,
            ..enabled()
        },
        None,
    );
    let mut script = vec![b'#'; BINARY_MIN as usize];
    script[..10].copy_from_slice(b"#!/bin/sh\n");
    let e = upload(&r.su, &script, None).unwrap_err();
    assert!(e.message.contains("not an ELF"), "{}", e.message);
    assert_eq!(fs::read(&r.exe).unwrap(), elf(1000, 0x11));
    assert!(tmp_files(r.exe.parent().unwrap()).is_empty());
    let end = upload(&r.su, &binary, None).unwrap();
    assert_eq!(end["authenticity"], "unauthenticated", "{end}");
    LOCK.give(HUB_UPDATE);

    // No room anywhere: refused before anything is written.
    let tight = Disks::new(&[(Path::new("/"), 100 * 1024)]);
    let r = rig("upload-full", enabled(), Some(tight));
    r.releases.release(NEW_VERSION, &binary, true);
    let e = upload(&r.su, &binary, Some(r.releases.statement(NEW_VERSION))).unwrap_err();
    assert_eq!(e.code, "insufficient_space", "{}", e.message);
    assert!(
        e.message.contains("needed") && e.message.contains("available"),
        "{}",
        e.message
    );
    assert!(tmp_files(r.exe.parent().unwrap()).is_empty() && tmp_files(&r.stage).is_empty());
    assert_eq!(r.su.status()["state"], "idle");
}

/// `--self-install` reads the very file being run.
#[cfg(target_os = "linux")]
#[test]
fn the_running_binary_is_opened_by_proc_self_exe() {
    let f = open_self().unwrap();
    let running = fs::metadata(std::env::current_exe().unwrap()).unwrap();
    assert_eq!(f.metadata().unwrap().len(), running.len());
}
