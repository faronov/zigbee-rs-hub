//! Crash reports (API 1.7, `hub/crash*`): what the firmware recorded about
//! a boot that ended in a crash, kept in the host store until the operator
//! clears it, and the core dump the crash left in flash.
//!
//! The firmware builds a [`Report`] at the boot after the crash (its panic
//! handler's RTC record, the Rust panic message, the failed allocations,
//! the log lines kept across the reset and the core dump's summary) and
//! hands it over once ([`crate::Platform::take_crash`]); [`store`] keeps
//! the last [`KEEP`] under `crash/r/<id>` (hub-scoped records: kept
//! whatever the network). IDs only grow (`crash/seq`), so a client that
//! saw one never mistakes a later crash for it. [`report_text`] is the
//! Markdown report a user pastes into an issue: firmware, time, reason,
//! backtrace and the commands that decode it with the release's ELF.
//!
//! The core dump (S3 images: the `coredump` partition, ELF format) is not
//! copied: `hub/crash/coredump` reads it in chunks from flash. It belongs to
//! the record whose crash wrote it ([`Report::coredump`]: the dump's ELF
//! SHA-256 prefix and crashed PC at the boot after it).

use hub_store::{KvStore, kv};
use serde_json::{Value as J, json};

/// Crash records kept (the oldest goes first).
pub const KEEP: usize = 3;
/// Prefix of the records (`crash/r/<id>`).
pub const RECORD_PREFIX: &str = "crash/r/";
/// The last ID given out (decimal text).
pub const SEQ_KEY: &str = "crash/seq";
/// Largest encoded record: one journal record fits a 4 KiB sector; the
/// oldest log lines go first.
pub const MAX_RECORD_BYTES: usize = 3 * 1024;
/// `hub/crash/coredump` chunk size by default and at most (raw bytes).
pub const CHUNK_DEFAULT: usize = 4096;
/// See [`CHUNK_DEFAULT`].
pub const CHUNK_MAX: usize = 8192;
/// The repository whose releases carry the ELFs.
pub const REPOSITORY: &str = "faronov/zigbee-rs-hub";

/// A firmware build: `version` (`esp_app_desc_t.version`, e.g.
/// `tbr-hub-0.4.5`), the git `commit` it was built from (empty if
/// unknown) and the SHA-256 of its ELF (hex, as `esp_app_get_elf_sha256`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Firmware {
    /// `esp_app_desc_t.version`.
    pub version: String,
    /// Git commit (hex), `-dirty` appended for a modified tree.
    pub commit: String,
    /// SHA-256 of the app's ELF, hex.
    pub elf_sha256: String,
}

impl Firmware {
    fn json(&self) -> J {
        json!({"version": self.version, "commit": self.commit, "elf_sha256": self.elf_sha256})
    }

    fn parse(v: &J) -> Self {
        let s = |k: &str| v.get(k).and_then(J::as_str).unwrap_or_default().to_string();
        Self { version: s("version"), commit: s("commit"), elf_sha256: s("elf_sha256") }
    }

    /// The release version (`0.4.5` of `tbr-hub-0.4.5`).
    pub fn release(&self) -> Option<&str> {
        let v = &self.version;
        v.char_indices()
            .find(|&(i, c)| c.is_ascii_digit() && (i == 0 || v.as_bytes()[i - 1] == b'-'))
            .map(|(i, _)| &v[i..])
    }

    /// The chip the image is for (`esp32s3`: `tbr-*`, `esp32`: `zrh-*`).
    pub fn chip(&self) -> &'static str {
        if self.version.starts_with("zrh-") { "esp32" } else { "esp32s3" }
    }

    /// The same build (ELF SHA-256; a prefix of at least 8 hex digits
    /// matches, as the core dump keeps only one).
    pub fn same_elf(&self, sha: &str) -> bool {
        same_sha(&self.elf_sha256, sha)
    }
}

fn same_sha(a: &str, b: &str) -> bool {
    let n = a.len().min(b.len());
    n >= 8 && a[..n].eq_ignore_ascii_case(&b[..n])
}

/// Failed heap allocations of the crashed boot (also those the caller
/// survived): how many, the last one's size and capabilities, and when
/// (ms since boot).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AllocFailures {
    /// Count.
    pub count: u32,
    /// Size of the last one.
    pub last_size: u32,
    /// `MALLOC_CAP_*` of the last one.
    pub last_caps: u32,
    /// When the last one failed, ms since boot.
    pub last_ms: u32,
}

/// The core dump in flash ([`crate::Platform::coredump`]) or the one a
/// crash wrote ([`Report::coredump`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Coredump {
    /// Bytes of the ELF core file.
    pub size: usize,
    /// The crashed app's ELF SHA-256 as the dump has it (a prefix).
    pub elf_sha256: String,
    /// The crashed task's PC.
    pub pc: u32,
    /// The crashed task.
    pub task: String,
}

impl Coredump {
    fn json(&self) -> J {
        json!({"size": self.size, "elf_sha256": self.elf_sha256, "pc": hex32(self.pc), "task": self.task})
    }

    fn parse(v: &J) -> Option<Self> {
        Some(Self {
            size: v.get("size")?.as_u64()? as usize,
            elf_sha256: v.get("elf_sha256")?.as_str()?.to_string(),
            pc: num(v.get("pc")),
            task: v.get("task").and_then(J::as_str).unwrap_or_default().to_string(),
        })
    }

    /// The same dump as `other` (what a record claims vs. what is in flash).
    pub fn same(&self, other: &Coredump) -> bool {
        self.size == other.size && self.pc == other.pc && same_sha(&self.elf_sha256, &other.elf_sha256)
    }
}

/// What a crashed boot left (see the module docs). Registers are those of
/// the crashed task at the exception.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// How the boot ended (the boot after it's reset): `panic`,
    /// `interrupt_watchdog`, `task_watchdog`, `watchdog`.
    pub reset: String,
    /// The panic handler's kind: `abort`, `fault`, `interrupt watchdog`,
    /// `task watchdog`, `debug` (empty without a record).
    pub kind: String,
    /// ESP-IDF's reason: the exception, the abort or assert text.
    pub reason: String,
    /// The Rust panic's message, with its thread.
    pub panic: Option<String>,
    /// The firmware that crashed.
    pub firmware: Firmware,
    /// `hub/system` `boot_id` of the crashed boot.
    pub boot_id: Option<String>,
    /// Uptime at the crash, s.
    pub uptime_s: Option<u64>,
    /// Unix time of the crash (while the clock was set).
    pub time: Option<i64>,
    /// The core that crashed.
    pub core: Option<u8>,
    /// The crashed FreeRTOS task.
    pub task: String,
    /// Program counter.
    pub pc: u32,
    /// Return address (A0).
    pub a0: u32,
    /// Stack pointer (A1).
    pub sp: u32,
    /// Xtensa EXCCAUSE.
    pub exccause: u32,
    /// Xtensa EXCVADDR.
    pub excvaddr: u32,
    /// PCs, the crash site first (as ESP-IDF's panic output: return
    /// addresses minus 3).
    pub backtrace: Vec<u32>,
    /// The stack walk stopped at an invalid frame.
    pub backtrace_corrupted: bool,
    /// The crashed boot's failed allocations.
    pub alloc_failures: Option<AllocFailures>,
    /// The core dump this crash wrote.
    pub coredump: Option<Coredump>,
    /// The crashed boot's last log lines.
    pub log: Vec<String>,
}

fn hex32(v: u32) -> String {
    format!("0x{v:08x}")
}

/// A register: `"0x…"` or a number.
fn num(v: Option<&J>) -> u32 {
    match v {
        Some(J::String(s)) => u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or(0),
        Some(v) => v.as_u64().unwrap_or(0) as u32,
        None => 0,
    }
}

impl Report {
    /// The record's JSON (also the API's, with `id` and `acked` added).
    pub fn to_json(&self) -> J {
        let opt = |s: &Option<String>| s.as_ref().map_or(J::Null, |s| J::from(s.as_str()));
        json!({
            "reset": self.reset,
            "kind": self.kind,
            "reason": self.reason,
            "panic": opt(&self.panic),
            "firmware": self.firmware.json(),
            "boot_id": opt(&self.boot_id),
            "uptime_s": self.uptime_s,
            "time": self.time,
            "core": self.core,
            "task": self.task,
            "registers": {
                "pc": hex32(self.pc), "a0": hex32(self.a0), "sp": hex32(self.sp),
                "exccause": self.exccause, "excvaddr": hex32(self.excvaddr),
            },
            "backtrace": self.backtrace.iter().map(|&p| hex32(p)).collect::<Vec<_>>(),
            "backtrace_corrupted": self.backtrace_corrupted,
            "alloc_failures": self.alloc_failures.map(|a| json!({
                "count": a.count, "last_size": a.last_size, "last_caps": format!("0x{:x}", a.last_caps), "last_ms": a.last_ms,
            })),
            "coredump": self.coredump.as_ref().map(Coredump::json),
            "log": self.log,
        })
    }

    /// Reads [`Report::to_json`]'s form back (missing fields: defaults).
    pub fn from_json(v: &J) -> Option<Self> {
        let s = |k: &str| v.get(k).and_then(J::as_str).unwrap_or_default().to_string();
        let o = |k: &str| v.get(k).and_then(J::as_str).map(str::to_string);
        let r = v.get("registers").unwrap_or(&J::Null);
        Some(Self {
            reset: v.get("reset")?.as_str()?.to_string(),
            kind: s("kind"),
            reason: s("reason"),
            panic: o("panic"),
            firmware: Firmware::parse(v.get("firmware").unwrap_or(&J::Null)),
            boot_id: o("boot_id"),
            uptime_s: v.get("uptime_s").and_then(J::as_u64),
            time: v.get("time").and_then(J::as_i64),
            core: v.get("core").and_then(J::as_u64).map(|c| c as u8),
            task: s("task"),
            pc: num(r.get("pc")),
            a0: num(r.get("a0")),
            sp: num(r.get("sp")),
            exccause: num(r.get("exccause")),
            excvaddr: num(r.get("excvaddr")),
            backtrace: v.get("backtrace").and_then(J::as_array).map(|a| a.iter().map(|p| num(Some(p))).collect()).unwrap_or_default(),
            backtrace_corrupted: v.get("backtrace_corrupted").and_then(J::as_bool).unwrap_or(false),
            alloc_failures: v.get("alloc_failures").filter(|a| a.is_object()).map(|a| AllocFailures {
                count: num(a.get("count")),
                last_size: num(a.get("last_size")),
                last_caps: num(a.get("last_caps")),
                last_ms: num(a.get("last_ms")),
            }),
            coredump: v.get("coredump").and_then(Coredump::parse),
            log: v.get("log").and_then(J::as_array).map(|a| a.iter().filter_map(J::as_str).map(str::to_string).collect()).unwrap_or_default(),
        })
    }

    /// The PC `abort()` was called at (`abort() was called at PC 0x… on
    /// core …`: ESP-IDF's text).
    pub fn abort_caller(&self) -> Option<u32> {
        const AT: &str = "abort() was called at PC 0x";
        let at = self.reason.find(AT)? + AT.len();
        let hex: String = self.reason[at..].chars().take_while(char::is_ascii_hexdigit).collect();
        u32::from_str_radix(&hex, 16).ok()
    }

    /// The encoded record within [`MAX_RECORD_BYTES`]: the oldest log
    /// lines are dropped, then long texts cut.
    pub fn encode(&self, id: u32, acked: bool, recorded: Option<i64>) -> Vec<u8> {
        let mut r = self.clone();
        loop {
            let mut v = r.to_json();
            v["id"] = id.into();
            v["acked"] = acked.into();
            v["recorded"] = recorded.into();
            let b = serde_json::to_vec(&v).unwrap_or_default();
            if b.len() <= MAX_RECORD_BYTES {
                return b;
            }
            let panic_len = r.panic.as_ref().map_or(0, String::len);
            if !r.log.is_empty() {
                let drop = (r.log.len() / 4).max(1);
                r.log.drain(..drop);
            } else if r.backtrace.len() > 8 {
                r.backtrace.truncate(8);
            } else if r.reason.len() > 160 || r.task.len() > 32 || panic_len > 400 {
                cut(&mut r.reason, 160);
                cut(&mut r.task, 32);
                r.panic.iter_mut().for_each(|p| cut(p, 400));
            } else if panic_len > 120 {
                r.panic.iter_mut().for_each(|p| cut(p, 120));
            } else {
                // Nothing left to shorten (never with the firmware's limits).
                return Vec::new();
            }
        }
    }
}

fn cut(s: &mut String, max: usize) {
    if s.len() > max {
        let mut n = max;
        while !s.is_char_boundary(n) {
            n -= 1;
        }
        s.truncate(n);
    }
}

/// A kept record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stored {
    /// Its ID (grows across clears).
    pub id: u32,
    /// The operator (or Home Assistant) has seen it.
    pub acked: bool,
    /// When the hub stored it (unix time, if the clock was set).
    pub recorded: Option<i64>,
    /// The report.
    pub report: Report,
}

impl Stored {
    fn decode(id: u32, bytes: &[u8]) -> Option<Self> {
        let v: J = serde_json::from_slice(bytes).ok()?;
        Some(Self {
            id,
            acked: v.get("acked").and_then(J::as_bool).unwrap_or(false),
            recorded: v.get("recorded").and_then(J::as_i64),
            report: Report::from_json(&v)?,
        })
    }
}

fn key(id: u32) -> String {
    format!("{RECORD_PREFIX}{id}")
}

/// The kept records, newest first.
pub fn list(kv: &dyn KvStore) -> Vec<Stored> {
    let mut out: Vec<Stored> = kv::with(kv, |s| {
        s.prefix(RECORD_PREFIX)
            .filter_map(|(k, v)| Stored::decode(k[RECORD_PREFIX.len()..].parse().ok()?, v))
            .collect()
    });
    hub_vecmap::sort::sort_by(&mut out, |a, b| a.id > b.id);
    out
}

/// Keeps `report` (the oldest beyond [`KEEP`] go); returns its ID.
pub fn store(kv: &dyn KvStore, report: &Report, now: Option<i64>) -> Result<u32, String> {
    kv::with(kv, |s| {
        let seq = s.get(SEQ_KEY).and_then(|b| std::str::from_utf8(b).ok()?.parse::<u32>().ok());
        let mut ids: Vec<u32> = s.prefix(RECORD_PREFIX).filter_map(|(k, _)| k[RECORD_PREFIX.len()..].parse().ok()).collect();
        let id = seq.into_iter().chain(ids.iter().copied()).max().unwrap_or(0).wrapping_add(1).max(1);
        let bytes = report.encode(id, false, now);
        if bytes.is_empty() {
            return Err("crash record too large".to_string());
        }
        s.put(SEQ_KEY, id.to_string().as_bytes()).map_err(|e| e.to_string())?;
        s.put(&key(id), &bytes).map_err(|e| e.to_string())?;
        hub_vecmap::sort::sort(&mut ids);
        for old in ids.iter().take((ids.len() + 1).saturating_sub(KEEP)) {
            s.delete(&key(*old)).map_err(|e| e.to_string())?;
        }
        Ok(id)
    })
}

/// Marks a record (`None`: all) seen; returns how many changed.
pub fn ack(kv: &dyn KvStore, id: Option<u32>) -> Result<usize, String> {
    let mut n = 0;
    for r in list(kv).into_iter().filter(|r| !r.acked && id.is_none_or(|id| r.id == id)) {
        let bytes = r.report.encode(r.id, true, r.recorded);
        kv::with(kv, |s| s.put(&key(r.id), &bytes)).map_err(|e| e.to_string())?;
        n += 1;
    }
    Ok(n)
}

/// Removes a record (`None`: all); returns how many.
pub fn clear(kv: &dyn KvStore, id: Option<u32>) -> Result<usize, String> {
    let ids: Vec<u32> = list(kv).iter().map(|r| r.id).filter(|r| id.is_none_or(|id| *r == id)).collect();
    kv::with(kv, |s| ids.iter().try_for_each(|r| s.delete(&key(*r)))).map_err(|e| e.to_string())?;
    Ok(ids.len())
}

/// The ELF core file inside ESP-IDF's core dump image (its 24-byte header
/// first: data length and version; a CRC32 or SHA-256 checksum last):
/// `(offset, length)` of the ELF, None if the header is not an ELF dump's.
pub fn coredump_elf_span(header: &[u8], image_len: usize) -> Option<(usize, usize)> {
    const HEADER: usize = 24;
    let word = |i: usize| Some(u32::from_le_bytes(header.get(i * 4..i * 4 + 4)?.try_into().ok()?));
    let (len, version) = (word(0)? as usize, word(1)?);
    // COREDUMP_VERSION_ELF_CRC32 (…02) and _SHA256 (…03), byte 1 = 1 (ELF).
    let sum = match version & 0xFFFF {
        0x0102 => 4,
        0x0103 => 32,
        _ => return None,
    };
    if len > image_len || len < HEADER + sum + 52 || header.get(HEADER..HEADER + 4)? != b"\x7fELF" {
        return None;
    }
    Some((HEADER, len - HEADER - sum))
}

/// Standard base64 with padding (`hub/crash/coredump` pieces; smaller than
/// the base64 crate's engine in the firmware).
pub fn base64(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            out.push(if i <= c.len() { A[((n >> (18 - 6 * i)) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

/// `"1 h 3 min"`.
fn duration(s: u64) -> String {
    match s {
        0..60 => format!("{s} s"),
        60..3600 => format!("{} min {} s", s / 60, s % 60),
        3600..86_400 => format!("{} h {} min", s / 3600, s / 60 % 60),
        _ => format!("{} d {} h", s / 86_400, s / 3600 % 24),
    }
}

/// The Markdown report of `s` (an issue's body): firmware, when, why,
/// where, the backtrace and how to decode it, the failed allocations and
/// the log before the crash. `dump`: the core dump in flash is this
/// crash's.
pub fn report_text(s: &Stored, dump: bool) -> String {
    let r = &s.report;
    let f = &r.firmware;
    let mut t = format!("### zigbee-rs hub crash report #{}\n\n", s.id);
    let commit = if f.commit.is_empty() { "unknown".to_string() } else { f.commit.chars().take(12).collect() };
    t += &format!("- **Firmware:** `{}`, commit `{commit}`, ELF SHA-256 `{}`\n", f.version, f.elf_sha256);
    let when = match r.time {
        Some(at) => format!("{} UTC", crate::clock::civil(at, 0)),
        None => "clock not set".into(),
    };
    let up = r.uptime_s.map_or(String::new(), |u| format!(", {} after boot", duration(u)));
    let boot = r.boot_id.as_ref().map_or(String::new(), |b| format!(" (boot `{b}`)"));
    t += &format!("- **Crashed:** {when}{up}{boot}\n");
    let kind = if r.kind.is_empty() { String::new() } else { format!(", {}", r.kind) };
    t += &format!("- **Reset:** {}{kind}\n", r.reset.replace('_', " "));
    if !r.reason.is_empty() {
        t += &format!("- **Reason:** `{}`\n", r.reason.replace('`', "'"));
    }
    if let Some(p) = &r.panic {
        t += &format!("- **Rust panic:** `{}`\n", p.replace('`', "'").replace('\n', " "));
    }
    let core = r.core.map_or(String::new(), |c| format!(" on core {c}"));
    t += &format!("- **Task:** `{}`{core}\n", r.task);
    t += &format!(
        "- **Registers:** PC {} A0 {} SP {} EXCCAUSE {} EXCVADDR {}\n",
        hex32(r.pc),
        hex32(r.a0),
        hex32(r.sp),
        r.exccause,
        hex32(r.excvaddr)
    );
    if let Some(a) = r.alloc_failures.filter(|a| a.count > 0) {
        t += &format!(
            "- **Failed allocations:** {}, the last {} B (caps 0x{:x}) {} after boot\n",
            a.count,
            a.last_size,
            a.last_caps,
            duration(u64::from(a.last_ms) / 1000)
        );
    }
    if let Some(c) = &r.coredump {
        t += &format!(
            "- **Core dump:** {} B, task `{}`{}\n",
            c.size,
            c.task,
            if dump { " (in the hub's flash: Settings › Diagnostics › Download)" } else { " (no longer in flash)" }
        );
    }
    let bt: Vec<String> = r.backtrace.iter().map(|&p| hex32(p)).collect();
    t += &format!("\nBacktrace{}:\n```\n{}\n```\n", if r.backtrace_corrupted { " (corrupted after the last frame)" } else { "" }, bt.join(" "));
    // A failed assert() in an image built with silent assertions is a bare
    // abort(): its caller is the assert's place.
    let caller = r.abort_caller().map(hex32);
    if let Some(c) = &caller {
        t += &format!("\nThe abort's caller (a failed `assert()` in images with silent assertions): `{c}`\n");
    }
    let addrs: Vec<&str> = caller.iter().chain(bt.iter().filter(|p| Some(*p) != caller.as_ref())).map(String::as_str).collect();
    let chip = f.chip();
    let elf = match f.release() {
        Some(v) if !f.commit.ends_with("-dirty") => format!(
            "the ELF whose SHA-256 is `{}` (`ELF-SHA256SUMS`) in `zigbee-rs-hub-{v}-elf.tar.zst` of https://github.com/{REPOSITORY}/releases/tag/hub-v{v}",
            f.elf_sha256
        ),
        _ => format!("the ELF of this build (SHA-256 `{}`)", f.elf_sha256),
    };
    t += &format!(
        "\nDecode with {elf}:\n```\nxtensa-{chip}-elf-addr2line -pfiaC -e app.elf {}\n{}```\n",
        addrs.join(" "),
        if r.coredump.is_some() { "espcoredump.py info_corefile -c dump.elf app.elf\n" } else { "" }
    );
    if !r.log.is_empty() {
        t += &format!("\n<details><summary>Log before the crash</summary>\n\n```\n{}\n```\n</details>\n", r.log.join("\n").replace("```", "'''"));
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;
    use hub_store::Store;

    fn sample() -> Report {
        Report {
            reset: "panic".into(),
            kind: "abort".into(),
            reason: "abort() was called at PC 0x421bd48c on core 0".into(),
            panic: None,
            firmware: Firmware { version: "tbr-hub-0.4.5".into(), commit: "6fdd8a347586".into(), elf_sha256: "bc2143b1".repeat(8) },
            boot_id: Some("33977575".into()),
            uptime_s: Some(3725),
            time: Some(1_764_536_400),
            core: Some(0),
            task: "zrhp-link".into(),
            pc: 0x4037_c318,
            a0: 0x8037_c2e0,
            sp: 0x3fcb_1960,
            exccause: 0,
            excvaddr: 0,
            backtrace: vec![0x4037_c315, 0x4037_c2dd, 0x421b_d489],
            backtrace_corrupted: false,
            alloc_failures: Some(AllocFailures { count: 2, last_size: 4096, last_caps: 0x1800, last_ms: 5000 }),
            coredump: Some(Coredump { size: 25_548, elf_sha256: "bc2143b1b".into(), pc: 0x4037_c318, task: "zrhp-link".into() }),
            log: vec!["11-30 20:50:09 INFO ncp: up".into(), "+3.250 WARN app: retry".into()],
        }
    }

    #[test]
    fn a_record_survives_its_encoding() {
        let r = sample();
        assert_eq!(Report::from_json(&r.to_json()), Some(r.clone()));
        let s = Stored::decode(7, &r.encode(7, true, Some(5))).unwrap();
        assert_eq!((s.id, s.acked, s.recorded), (7, true, Some(5)));
        assert_eq!(s.report, r);
        // Registers read as hex text or numbers; unknown fields are ignored.
        let v = json!({"reset": "task_watchdog", "registers": {"pc": 1074_000_000u32, "a0": "0x10"}, "x": 1});
        let o = Report::from_json(&v).unwrap();
        assert_eq!((o.pc, o.a0, o.task.as_str(), o.coredump), (1_074_000_000, 0x10, "", None));
        assert!(Report::from_json(&json!({"kind": "abort"})).is_none(), "a record has its reset");
    }

    #[test]
    fn a_large_record_loses_its_oldest_log_lines_first() {
        let mut r = sample();
        r.log = (0..200).map(|i| format!("line {i:03} {}", "x".repeat(40))).collect();
        let b = r.encode(1, false, None);
        assert!(b.len() <= MAX_RECORD_BYTES, "{}", b.len());
        let s = Stored::decode(1, &b).unwrap();
        assert!(!s.report.log.is_empty() && s.report.log.len() < 200);
        assert!(s.report.log.last().unwrap().starts_with("line 199"), "the newest lines stay");
        assert_eq!(s.report.backtrace, r.backtrace);
        // Long texts are cut once the log is gone.
        r.log.clear();
        r.panic = Some("é".repeat(3000));
        let s = Stored::decode(1, &r.encode(1, false, None)).unwrap();
        assert!(s.report.panic.unwrap().len() <= 400);
    }

    #[test]
    fn the_ring_keeps_the_last_three_and_ids_keep_growing() {
        let kv = std::sync::Mutex::new(Store::volatile());
        for i in 0..5u64 {
            let mut r = sample();
            r.uptime_s = Some(i);
            assert_eq!(store(&kv, &r, Some(100 + i as i64)), Ok(i as u32 + 1));
        }
        let l = list(&kv);
        assert_eq!(l.iter().map(|r| r.id).collect::<Vec<_>>(), vec![5, 4, 3]);
        assert_eq!(l[0].report.uptime_s, Some(4));
        assert_eq!(l[0].recorded, Some(104));
        assert!(l.iter().all(|r| !r.acked));
        assert_eq!(ack(&kv, Some(4)), Ok(1));
        assert_eq!(ack(&kv, Some(4)), Ok(0));
        assert_eq!(list(&kv).iter().map(|r| r.acked).collect::<Vec<_>>(), vec![false, true, false]);
        assert_eq!(ack(&kv, None), Ok(2));
        assert_eq!(clear(&kv, Some(3)), Ok(1));
        assert_eq!(list(&kv).iter().map(|r| r.id).collect::<Vec<_>>(), vec![5, 4]);
        assert_eq!(clear(&kv, None), Ok(2));
        assert!(list(&kv).is_empty());
        // After a clear the next crash does not reuse an ID a client saw.
        assert_eq!(store(&kv, &sample(), None), Ok(6));
    }

    #[test]
    fn the_elf_is_found_inside_the_core_dump_image() {
        let mut h = Vec::new();
        for w in [25_572u32, 0x0009_0102, 0, 0, 0, 1] {
            h.extend_from_slice(&w.to_le_bytes());
        }
        h.extend_from_slice(b"\x7fELF");
        assert_eq!(coredump_elf_span(&h, 0xE000), Some((24, 25_572 - 24 - 4)));
        // SHA-256 checksum.
        h[4..8].copy_from_slice(&0x0009_0103u32.to_le_bytes());
        assert_eq!(coredump_elf_span(&h, 0xE000), Some((24, 25_572 - 24 - 32)));
        // Binary format, a length beyond the partition, no ELF, erased flash.
        h[4..8].copy_from_slice(&0x0009_0003u32.to_le_bytes());
        assert_eq!(coredump_elf_span(&h, 0xE000), None);
        h[4..8].copy_from_slice(&0x0009_0102u32.to_le_bytes());
        assert_eq!(coredump_elf_span(&h, 25_000), None);
        h[24] = 0;
        assert_eq!(coredump_elf_span(&h, 0xE000), None);
        assert_eq!(coredump_elf_span(&[0xFF; 28], 0xE000), None);
    }

    #[test]
    fn the_report_names_the_build_and_how_to_decode_it() {
        let s = Stored { id: 3, acked: false, recorded: None, report: sample() };
        let t = report_text(&s, true);
        for want in [
            "crash report #3",
            "`tbr-hub-0.4.5`, commit `6fdd8a347586`",
            "2025-11-30 21:00:00 UTC, 1 h 2 min after boot (boot `33977575`)",
            "panic, abort",
            "`abort() was called at PC 0x421bd48c on core 0`",
            "`zrhp-link` on core 0",
            "PC 0x4037c318 A0 0x8037c2e0 SP 0x3fcb1960",
            "Failed allocations:** 2, the last 4096 B (caps 0x1800) 5 s after boot",
            "0x4037c315 0x4037c2dd 0x421bd489",
            "`zigbee-rs-hub-0.4.5-elf.tar.zst` of https://github.com/faronov/zigbee-rs-hub/releases/tag/hub-v0.4.5",
            "The abort's caller (a failed `assert()` in images with silent assertions): `0x421bd48c`",
            "xtensa-esp32s3-elf-addr2line -pfiaC -e app.elf 0x421bd48c 0x4037c315 0x4037c2dd 0x421bd489",
            "espcoredump.py info_corefile -c dump.elf app.elf",
            "Download)",
            "+3.250 WARN app: retry",
        ] {
            assert!(t.contains(want), "{want:?} not in:\n{t}");
        }
        // A Dongle Max development build without a core dump.
        let mut r = sample();
        r.firmware = Firmware { version: "zrh-donglem-0.4.5".into(), commit: "abc-dirty".into(), elf_sha256: "12".repeat(32) };
        r.coredump = None;
        r.time = None;
        r.reason = "LoadProhibited".into();
        let t = report_text(&Stored { id: 1, acked: true, recorded: None, report: r }, false);
        assert!(t.contains("xtensa-esp32-elf-addr2line") && t.contains("the ELF of this build") && t.contains("clock not set"), "{t}");
        assert!(!t.contains("espcoredump") && !t.contains("abort's caller"), "{t}");
    }

    #[test]
    fn base64_as_the_standard_alphabet_with_padding() {
        use base64::Engine;
        let data: Vec<u8> = (0..=255u8).chain(0..7).collect();
        for n in [0, 1, 2, 3, 4, 5, 262] {
            assert_eq!(base64(&data[..n]), base64::engine::general_purpose::STANDARD.encode(&data[..n]), "{n} bytes");
        }
    }

    #[test]
    fn firmware_identity_helpers() {
        let f = Firmware { version: "tbr-hub-0.5.0-rc.1".into(), commit: String::new(), elf_sha256: "ABCDEF0123".into() };
        assert_eq!(f.release(), Some("0.5.0-rc.1"));
        assert!(f.same_elf("abcdef012"));
        assert!(!f.same_elf("abcdef0"), "too short a prefix");
        assert!(!f.same_elf("abcdef013"));
        assert_eq!(Firmware { version: "custom".into(), ..f }.release(), None);
    }
}
