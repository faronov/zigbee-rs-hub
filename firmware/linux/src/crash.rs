//! Crash reports (API 1.7, `hub/crash`) of the Linux hub: a Rust panic.
//!
//! A panic hook writes what it knows to `crash.json` in the data directory
//! (the message, the thread, the build, this run's boot ID and uptime, the
//! last log lines) before the process ends (profile `linux`:
//! `panic = "abort"`; the service manager starts it again). The next start
//! hands it to the app once ([`take`] through `Platform::take_crash`),
//! which keeps it in the host store like the ESP hubs' records. A crash
//! without a panic (a signal, the OOM killer) leaves nothing; there is no
//! core dump (`hub/crash/coredump` answers `not_found`).

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use hub_app::crash::{Firmware, Report};
use serde_json::{Value as J, json};

use crate::logger::LOGS;

/// The record's file in the data directory.
pub const FILE: &str = "crash.json";
/// Log lines kept with it.
const LOG_LINES: usize = 40;

/// The running build: its version, the commit it was built from
/// (`GITHUB_SHA` in CI builds) and its SHA-256, computed once. `release`
/// is false: the release's ELF archive has the ESP images only (a Linux
/// binary is stripped, and its records have no backtrace to decode).
pub fn firmware() -> &'static Firmware {
    static FW: OnceLock<Firmware> = OnceLock::new();
    FW.get_or_init(|| Firmware {
        version: format!("zigbee-rs-hub-{}", env!("CARGO_PKG_VERSION")),
        commit: option_env!("GITHUB_SHA").unwrap_or_default().to_string(),
        elf_sha256: exe_sha256().unwrap_or_default(),
        release: false,
    })
}

fn exe_sha256() -> Option<String> {
    use sha2::{Digest, Sha256};
    let mut f = std::fs::File::open(std::env::current_exe().ok()?).ok()?;
    let mut h = Sha256::new();
    std::io::copy(&mut f, &mut h).ok()?;
    Some(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// What the hook needs of this run.
struct Run {
    file: PathBuf,
    boot_id: u32,
    started: Instant,
}

static RUN: OnceLock<Run> = OnceLock::new();

/// Installs the hook for a run whose data directory is `dir` (the default
/// hook still prints the panic after it).
pub fn install(dir: &Path, boot_id: u32, started: Instant) {
    let _ = RUN.set(Run {
        file: dir.join(FILE),
        boot_id,
        started,
    });
    // The build's hash before a panic needs it.
    let _ = firmware();
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(run) = RUN.get() {
            let thread = std::thread::current();
            let message = match info.payload().downcast_ref::<&str>() {
                Some(s) => (*s).to_string(),
                None => info
                    .payload()
                    .downcast_ref::<String>()
                    .cloned()
                    .unwrap_or_else(|| "Box<dyn Any>".into()),
            };
            let at = info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()));
            let v = record(run, thread.name().unwrap_or("?"), &message, at.as_deref());
            let _ = crate::data::write_atomic(&run.file, v.to_string().as_bytes(), 0o600);
        }
        default(info);
    }));
}

/// The record of a panic in `thread` with `message` at `at`.
fn record(run: &Run, thread: &str, message: &str, at: Option<&str>) -> J {
    let fw = firmware();
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs() as i64)
        .filter(|t| *t >= hub_app::clock::VALID_AFTER_UNIX);
    json!({
        "panic": format!("thread '{thread}' panicked at {}: {message}", at.unwrap_or("?")),
        "thread": thread,
        "firmware": {"version": fw.version, "commit": fw.commit, "elf_sha256": fw.elf_sha256, "release": fw.release},
        "boot_id": format!("{:08x}", run.boot_id),
        "uptime_s": run.started.elapsed().as_secs(),
        "time": time,
        "log": LOGS.lines(LOG_LINES),
    })
}

/// The previous run's record (removed: it is handed over once).
pub fn take(dir: &Path) -> Option<Report> {
    let file = dir.join(FILE);
    let text = std::fs::read_to_string(&file).ok()?;
    if let Err(e) = std::fs::remove_file(&file) {
        log::warn!("{}: {e}", file.display());
    }
    let v: J = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(e) => {
            log::warn!("{}: {e}", file.display());
            return None;
        }
    };
    let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
    let f = &v["firmware"];
    let fs = |k: &str| f[k].as_str().unwrap_or_default().to_string();
    Some(Report {
        reset: "panic".into(),
        kind: "abort".into(),
        reason: "Rust panic".into(),
        panic: v["panic"].as_str().map(str::to_string),
        firmware: Firmware {
            version: fs("version"),
            commit: fs("commit"),
            elf_sha256: fs("elf_sha256"),
            release: f["release"].as_bool().unwrap_or(false),
        },
        boot_id: v["boot_id"].as_str().map(str::to_string),
        uptime_s: v["uptime_s"].as_u64(),
        time: v["time"].as_i64(),
        task: s("thread"),
        log: v["log"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|l| l.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default(),
        ..Report::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_leaves_a_record_for_the_next_start() {
        let dir = crate::data::tests::scratch("crash");
        std::fs::create_dir_all(&dir).unwrap();
        log::info!("before the panic");
        install(&dir, 0x1234_abcd, Instant::now());
        let r = std::thread::Builder::new()
            .name("radio-tcp".into())
            .spawn(|| panic!("the link broke"))
            .unwrap()
            .join();
        assert!(r.is_err());
        let _ = std::panic::take_hook();

        let report = take(&dir).expect("a record");
        let panic = report.panic.as_deref().unwrap();
        assert!(
            panic.starts_with("thread 'radio-tcp' panicked at firmware/linux/src/crash.rs:"),
            "{panic}"
        );
        assert!(panic.ends_with(": the link broke"), "{panic}");
        assert_eq!(
            (report.reset.as_str(), report.task.as_str()),
            ("panic", "radio-tcp")
        );
        assert_eq!(report.boot_id.as_deref(), Some("1234abcd"));
        assert_eq!(report.firmware, *firmware());
        assert_eq!(report.firmware.elf_sha256.len(), 64);
        // Handed over once.
        assert!(take(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
