//! Crash reports (API 1.7, `hub/crash`) of the Linux hub: a Rust panic.
//!
//! A panic hook writes what it knows to `crash.json` in the data directory
//! (the message, the thread, the build, this run's boot ID and uptime, the
//! last log lines) before the process ends (profile `linux`:
//! `panic = "abort"`; the service manager starts it again). The next start
//! hands it to the app once ([`take`] through `Platform::take_crash`),
//! which keeps it in the host store like the ESP hubs' records; the file
//! is removed then ([`remove`], `Platform::crash_stored`). A crash
//! without a panic (a signal, the OOM killer) leaves nothing; there is no
//! core dump (`hub/crash/coredump` answers `not_found`).
//!
//! A record goes on to bug reports (Home Assistant's, a GitHub issue): its
//! panic message and log lines are [`redact`]ed, without the run's API
//! tokens and anything token-like.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use hub_app::crash::{Firmware, Report};
use serde_json::{Value as J, json};

use crate::logger::LOGS;

/// The record's file in the data directory.
pub const FILE: &str = "crash.json";
/// Log lines kept with it.
const LOG_LINES: usize = 40;
/// What a secret is replaced with.
const REDACTED: &str = "<redacted>";

/// This run's secrets (the API token, a rotated one).
static SECRETS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Keeps `s` out of crash records.
pub fn secret(s: &str) {
    if s.is_empty() {
        return;
    }
    let mut v = SECRETS.lock().unwrap_or_else(|p| p.into_inner());
    if !v.iter().any(|x| x == s) {
        v.push(s.to_string());
    }
}

/// `text` without the run's [`secret`]s and anything token-like: the value
/// after `token`, `password`, `passwd`, `secret` or `key` and `:` or `=`
/// (`token: …`, `"token":"…"`, `api_key=…`), and hex strings of 24 digits
/// or more (API tokens, keys; an IEEE address has 16).
pub fn redact(text: &str) -> String {
    let mut s = text.to_string();
    // Never waits: the panic hook may run while another thread holds it.
    if let Ok(secrets) = SECRETS.try_lock() {
        for x in secrets.iter() {
            s = s.replace(x.as_str(), REDACTED);
        }
    }
    redact_hex(&redact_values(&s))
}

/// The values of `key: value` pairs whose key names a secret.
fn redact_values(s: &str) -> String {
    const KEYS: [&str; 5] = ["token", "password", "passwd", "secret", "key"];
    let b = s.as_bytes();
    let lower = s.to_ascii_lowercase();
    let lower = lower.as_bytes();
    let quote = |c: u8| c == b'"' || c == b'\'';
    let (mut out, mut copied, mut pos) = (String::with_capacity(s.len()), 0, 0);
    while pos < b.len() {
        let at_word = pos == 0 || !b[pos - 1].is_ascii_alphanumeric();
        if let Some(k) = KEYS
            .iter()
            .find(|k| at_word && lower[pos..].starts_with(k.as_bytes()))
        {
            let mut j = pos + k.len();
            if j < b.len() && quote(b[j]) {
                j += 1;
            }
            while j < b.len() && b[j] == b' ' {
                j += 1;
            }
            if j < b.len() && (b[j] == b':' || b[j] == b'=') {
                j += 1;
                while j < b.len() && b[j] == b' ' {
                    j += 1;
                }
                // A quoted value up to its quote, else up to a delimiter.
                let closing = (j < b.len() && quote(b[j])).then(|| b[j]);
                if closing.is_some() {
                    j += 1;
                }
                let start = j;
                while j < b.len()
                    && match closing {
                        Some(q) => b[j] != q,
                        None => !matches!(b[j], b' ' | b',' | b';' | b'}' | b')' | b']'),
                    }
                {
                    j += 1;
                }
                if j > start {
                    out.push_str(&s[copied..start]);
                    out.push_str(REDACTED);
                    (copied, pos) = (j, j);
                    continue;
                }
            }
        }
        pos += 1;
    }
    out.push_str(&s[copied..]);
    out
}

/// Hex strings of 24 digits or more (`0x` or not).
fn redact_hex(s: &str) -> String {
    let b = s.as_bytes();
    let (mut out, mut copied, mut i) = (String::with_capacity(s.len()), 0, 0);
    while i < b.len() {
        if !b[i].is_ascii_alphanumeric() {
            i += 1;
            continue;
        }
        let start = i;
        while i < b.len() && b[i].is_ascii_alphanumeric() {
            i += 1;
        }
        let word = &s[start..i];
        let digits = word
            .strip_prefix("0x")
            .or_else(|| word.strip_prefix("0X"))
            .unwrap_or(word);
        if digits.len() >= 24 && digits.bytes().all(|c| c.is_ascii_hexdigit()) {
            out.push_str(&s[copied..start]);
            out.push_str(REDACTED);
            copied = i;
        }
    }
    out.push_str(&s[copied..]);
    out
}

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
    let log: Vec<String> = LOGS.lines(LOG_LINES).iter().map(|l| redact(l)).collect();
    json!({
        "panic": redact(&format!("thread '{thread}' panicked at {}: {message}", at.unwrap_or("?"))),
        "thread": thread,
        "firmware": {"version": fw.version, "commit": fw.commit, "elf_sha256": fw.elf_sha256, "release": fw.release},
        "boot_id": format!("{:08x}", run.boot_id),
        "uptime_s": run.started.elapsed().as_secs(),
        "time": time,
        "log": log,
    })
}

/// The previous run's record (redacted again: an older build's may not
/// be), left in its file until the app keeps it ([`remove`]); a file that
/// is not one is removed.
pub fn take(dir: &Path) -> Option<Report> {
    let file = dir.join(FILE);
    let text = std::fs::read_to_string(&file).ok()?;
    let v: J = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(e) => {
            log::warn!("{}: {e} (removed)", file.display());
            let _ = std::fs::remove_file(&file);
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
        panic: v["panic"].as_str().map(redact),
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
            .map(|a| a.iter().filter_map(|l| l.as_str().map(redact)).collect())
            .unwrap_or_default(),
        ..Report::default()
    })
}

/// Removes the record of the run `boot_id` handed over (the app keeps it
/// now); not a later run's.
pub fn remove(dir: &Path, boot_id: Option<&str>) {
    let file = dir.join(FILE);
    let Ok(text) = std::fs::read_to_string(&file) else {
        return;
    };
    let same = serde_json::from_str::<J>(&text).is_ok_and(|v| v["boot_id"].as_str() == boot_id);
    if same && let Err(e) = std::fs::remove_file(&file) {
        log::warn!("{}: {e}", file.display());
    }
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
        // Kept until the app has it, then removed (not a later run's).
        assert!(take(&dir).is_some(), "still there");
        remove(&dir, Some("00000001"));
        assert!(take(&dir).is_some(), "another run's");
        remove(&dir, Some("1234abcd"));
        assert!(take(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn records_keep_no_secrets() {
        secret("hunter2-configured-token");
        let cases = [
            (
                "API token generated: 0123456789abcdef01234567 (kept in /data/token)",
                "API token generated: <redacted> (kept in /data/token)",
            ),
            (
                "auth with hunter2-configured-token failed",
                "auth with <redacted> failed",
            ),
            (
                r#"mqtt: {"host":"broker","password":"p@ss word","token": "x1"}"#,
                r#"mqtt: {"host":"broker","password":"<redacted>","token": "<redacted>"}"#,
            ),
            ("api_key=abc;next", "api_key=<redacted>;next"),
            (
                "network key 0x00112233445566778899aabbccddeeff",
                "network key <redacted>",
            ),
            // Not secrets: an IEEE address, a word ending in "key", plain
            // mentions of tokens.
            (
                "device 00124b0001020304 joined; monkey: 5; API token rotated (saved in /data/token)",
                "device 00124b0001020304 joined; monkey: 5; API token rotated (saved in /data/token)",
            ),
            ("ключ token=секрет готов", "ключ token=<redacted> готов"),
        ];
        for (line, want) in cases {
            assert_eq!(redact(line), want, "{line}");
        }
    }
}
