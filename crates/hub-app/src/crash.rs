//! Crash reports (API 1.7, `hub/crash*`): what the firmware recorded about
//! a boot that ended in a crash, kept in the host store until the operator
//! clears it, and the core dump the crash left in flash.
//!
//! The firmware builds a [`Report`] at the boot after the crash (its panic
//! handler's RTC record, the Rust panic message, the failed allocations,
//! the log lines kept across the reset and the identity of the core dump
//! the crash wrote) and hands it over once
//! ([`crate::Platform::take_crash`]); [`store`] keeps the last [`KEEP`]
//! (hub-scoped records: kept whatever the network). Each is kept as the
//! JSON the API serves (`crash/r/<id>`, without the log) next to its log
//! lines (`crash/l/<id>`, a JSON array) and, once seen, a marker
//! (`crash/s/<id>`): replies splice the stored text, nothing is decoded.
//! Only a value this version wrote is spliced ([`Kept::members`]); a
//! record of an earlier development build (other fields first, `acked` and
//! `log` inside) or a damaged one is skipped and, at the app's start,
//! removed ([`tidy`]). IDs only grow (`crash/seq`), so a client that saw
//! one never mistakes a later crash for it. Clients (the web UI, Home Assistant) turn a record
//! into the text a user pastes into an issue.
//!
//! The core dump (S3 images: the `coredump` partition, ELF format) is not
//! copied: `hub/crash/coredump` reads it in chunks from flash. It belongs to
//! the record whose crash wrote it ([`Report::coredump`]: its length and
//! checksum at the boot after it).

use hub_devices::hub::ApiError;
use hub_store::{KvStore, kv};

use crate::jw::Jw;

/// Crash records kept (the oldest goes first).
pub const KEEP: usize = 3;
/// Prefix of the records (`crash/r/<id>`).
pub const RECORD_PREFIX: &str = "crash/r/";
/// Prefix of the records' log lines (`crash/l/<id>`).
pub const LOG_PREFIX: &str = "crash/l/";
/// Prefix of the seen markers (`crash/s/<id>`).
pub const SEEN_PREFIX: &str = "crash/s/";
/// The last ID given out (decimal text).
pub const SEQ_KEY: &str = "crash/seq";
/// Bytes of kept log lines (JSON); the oldest lines go first.
pub const LOG_BUDGET: usize = 2560;
/// Longest reason and Rust panic message kept (bytes).
const MAX_TEXT: usize = 400;
/// `hub/crash/coredump` chunk size by default and at most (raw bytes).
pub const CHUNK_DEFAULT: usize = 4096;
/// See [`CHUNK_DEFAULT`].
pub const CHUNK_MAX: usize = 8192;

/// A firmware build: `version` (`esp_app_desc_t.version`, e.g.
/// `tbr-hub-0.4.5`), the git `commit` it was built from (empty if
/// unknown), the SHA-256 of its ELF (hex, as `esp_app_get_elf_sha256`)
/// and whether it is a release build (its ELF is in the release's
/// `*-elf.tar.zst`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Firmware {
    /// `esp_app_desc_t.version`.
    pub version: String,
    /// Git commit (hex), `-dirty` appended for a modified tree.
    pub commit: String,
    /// SHA-256 of the app's ELF, hex.
    pub elf_sha256: String,
    /// Built by the release workflow.
    pub release: bool,
}

impl Firmware {
    /// `{"version", "commit", "elf_sha256", "release"}`.
    pub fn write(&self, w: &mut Jw) {
        w.obj().key("version").str(&self.version).key("commit").str(&self.commit).key("elf_sha256").str(&self.elf_sha256);
        w.key("release").num(self.release).end_obj();
    }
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

/// A core dump: the one in flash ([`crate::Platform::coredump`]) or the
/// one a crash wrote ([`Report::coredump`]), told apart by the bytes of its
/// ELF and the image's checksum.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Coredump {
    /// Bytes of the ELF core file.
    pub size: usize,
    /// The image's checksum: its last word (the CRC32, or the last word of
    /// the SHA-256).
    pub checksum: u32,
}

impl Coredump {
    /// `{"size":…,"checksum":"…"}`, as kept in a record.
    pub fn json(&self) -> String {
        format!("{{\"size\":{},\"checksum\":\"{:08x}\"}}", self.size, self.checksum)
    }
}

/// The [`Report::reset`] of a crash by its [`Report::kind`], where the
/// reset that followed it is no longer known.
pub fn reset_of(kind: &str) -> &'static str {
    match kind {
        "interrupt watchdog" => "interrupt_watchdog",
        "task watchdog" => "task_watchdog",
        _ => "panic",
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

/// `s` cut to at most `max` bytes (at a character boundary).
fn cut(s: &str, max: usize) -> &str {
    let mut n = s.len().min(max);
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    &s[..n]
}

fn hex(w: &mut Jw, v: u32) {
    w.raw(&format!("\"0x{v:08x}\""));
}

fn opt_num(w: &mut Jw, k: &str, v: Option<i64>) {
    w.key(k);
    match v {
        Some(v) => w.num(v),
        None => w.null(),
    };
}

impl Report {
    /// The record as kept and served (`hub/crash`), without its log.
    pub fn record_json(&self, id: u32, recorded: Option<i64>) -> Result<String, ApiError> {
        let mut w = Jw::value(900 + 2 * MAX_TEXT)?;
        w.obj().key("id").num(id);
        opt_num(&mut w, "recorded", recorded);
        w.key("reset").str(&self.reset).key("kind").str(&self.kind).key("reason").str(cut(&self.reason, MAX_TEXT));
        w.opt_str("panic", self.panic.as_deref().map(|p| cut(p, MAX_TEXT)));
        w.key("firmware");
        self.firmware.write(&mut w);
        w.opt_str("boot_id", self.boot_id.as_deref());
        opt_num(&mut w, "uptime_s", self.uptime_s.map(|u| u as i64));
        opt_num(&mut w, "time", self.time);
        opt_num(&mut w, "core", self.core.map(i64::from));
        w.key("task").str(cut(&self.task, 32)).key("registers").obj();
        for (k, v) in [("pc", self.pc), ("a0", self.a0), ("sp", self.sp), ("excvaddr", self.excvaddr)] {
            w.key(k);
            hex(&mut w, v);
        }
        w.key("exccause").num(self.exccause).end_obj().key("backtrace").arr();
        for &p in self.backtrace.iter().take(32) {
            hex(&mut w, p);
        }
        w.end_arr().key("backtrace_corrupted").num(self.backtrace_corrupted).key("alloc_failures");
        match self.alloc_failures {
            Some(a) => w.obj().key("count").num(a.count).key("last_size").num(a.last_size).key("last_caps").num(a.last_caps).key("last_ms").num(a.last_ms).end_obj(),
            None => w.null(),
        };
        w.key("coredump").raw(&self.coredump.map_or("null".into(), |d| d.json()));
        w.end_obj();
        w.finish_value()
    }

    /// The log lines as a JSON array within [`LOG_BUDGET`] (the newest).
    pub fn log_json(&self) -> Result<String, ApiError> {
        let (mut used, mut first) = (2, self.log.len());
        for (i, l) in self.log.iter().enumerate().rev() {
            // A line, its quotes and comma, its escapes (as `Jw` writes them).
            used += l.len() + 3 + l.bytes().map(|b| matches!(b, b'"' | b'\\' | b'\n') as usize + 5 * (b < 0x20 && b != b'\n') as usize).sum::<usize>();
            if used > LOG_BUDGET {
                break;
            }
            first = i;
        }
        let mut w = Jw::value(LOG_BUDGET.min(used))?;
        w.arr();
        for l in &self.log[first..] {
            w.str(l);
        }
        w.end_arr();
        w.finish_value()
    }
}

fn key(prefix: &str, id: u32) -> String {
    format!("{prefix}{id}")
}

/// A record as this version writes it ([`Report::record_json`]): UTF-8,
/// `{"id":` first and `}` last, so its members can be spliced.
fn valid(v: &[u8]) -> bool {
    v.starts_with(b"{\"id\":") && v.ends_with(b"}") && std::str::from_utf8(v).is_ok()
}

/// The kept records' IDs: those this version can serve, or `all`.
fn record_ids(s: &dyn kv::Kv, all: bool) -> Vec<u32> {
    let id = |k: &str| k[RECORD_PREFIX.len()..].parse().ok();
    if all {
        return s.keys(RECORD_PREFIX).iter().filter_map(|k| id(k)).collect();
    }
    kv::records(s, RECORD_PREFIX).iter().filter(|(_, v)| valid(v)).filter_map(|(k, _)| id(k)).collect()
}

fn seq(s: &dyn kv::Kv) -> Option<u32> {
    s.get(SEQ_KEY).and_then(|b| std::str::from_utf8(&b).ok()?.parse().ok())
}

/// A kept record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kept {
    /// Its ID (grows across clears).
    pub id: u32,
    /// The operator (or Home Assistant) has seen it.
    pub seen: bool,
    /// Its JSON ([`Report::record_json`]).
    pub json: String,
}

impl Kept {
    /// Written by the firmware whose ELF SHA-256 is `elf_sha256`.
    pub fn same_build(&self, elf_sha256: &str) -> bool {
        // Quotes inside JSON strings are escaped: only the field matches.
        !elf_sha256.is_empty() && self.json.contains(&format!("\"elf_sha256\":\"{elf_sha256}\""))
    }

    /// Its crash wrote `dump`.
    pub fn wrote(&self, dump: &Coredump) -> bool {
        self.json.contains(&format!("\"coredump\":{}", dump.json()))
    }

    /// The members of its JSON object (`"id":…`), to splice into a reply
    /// after other members; None for a value this version did not write.
    pub fn members(&self) -> Option<&str> {
        valid(self.json.as_bytes()).then(|| &self.json[1..self.json.len() - 1])
    }
}

/// The kept records, newest first.
pub fn list(kv: &dyn KvStore) -> Vec<Kept> {
    let mut out: Vec<Kept> = kv::with(kv, |s| {
        let skipped = record_ids(s, true).len() - record_ids(s, false).len();
        if skipped > 0 {
            log::warn!("crash reports: {skipped} kept record(s) of another format skipped");
        }
        record_ids(s, false)
            .into_iter()
            .filter_map(|id| {
                let json = String::from_utf8(s.get(&key(RECORD_PREFIX, id))?).ok()?;
                Some(Kept { id, seen: s.get(&key(SEEN_PREFIX, id)).is_some(), json })
            })
            .collect()
    });
    hub_vecmap::sort::sort_by(&mut out, |a, b| a.id > b.id);
    out
}

/// How many records are kept and how many of them were not seen yet (the
/// records are not decoded).
pub fn counts(kv: &dyn KvStore) -> (usize, usize) {
    kv::with(kv, |s| {
        let ids = record_ids(s, false);
        let unseen = ids.iter().filter(|&&id| s.get(&key(SEEN_PREFIX, id)).is_none()).count();
        (ids.len(), unseen)
    })
}

/// The log lines of record `id` (a JSON array; `[]` without any).
pub fn log(kv: &dyn KvStore, id: u32) -> String {
    kv::get(kv, &key(LOG_PREFIX, id)).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_else(|| "[]".into())
}

/// Keeps `report` (the oldest beyond [`KEEP`] go); returns its ID.
pub fn store(kv: &dyn KvStore, report: &Report, now: Option<i64>) -> Result<u32, String> {
    let log = report.log_json().map_err(|e| e.message)?;
    kv::with(kv, |s| {
        let mut ids = record_ids(s, true);
        let id = seq(s).into_iter().chain(ids.iter().copied()).max().unwrap_or(0).wrapping_add(1).max(1);
        let json = report.record_json(id, now).map_err(|e| e.message)?;
        let e = |e: std::io::Error| e.to_string();
        s.put(SEQ_KEY, id.to_string().as_bytes()).map_err(e)?;
        s.put(&key(RECORD_PREFIX, id), json.as_bytes()).map_err(e)?;
        if !report.log.is_empty() {
            s.put(&key(LOG_PREFIX, id), log.as_bytes()).map_err(e)?;
        }
        hub_vecmap::sort::sort(&mut ids);
        for &old in ids.iter().take((ids.len() + 1).saturating_sub(KEEP)) {
            remove(s, old).map_err(e)?;
        }
        Ok(id)
    })
}

fn remove(s: &mut dyn kv::Kv, id: u32) -> std::io::Result<()> {
    [RECORD_PREFIX, LOG_PREFIX, SEEN_PREFIX].iter().try_for_each(|p| s.delete(&key(p, id)))
}

/// Marks a record (`None`: all) seen; returns how many changed.
pub fn ack(kv: &dyn KvStore, id: Option<u32>) -> Result<usize, String> {
    kv::with(kv, |s| {
        let ids: Vec<u32> = record_ids(s, false).into_iter().filter(|&r| id.is_none_or(|id| r == id) && s.get(&key(SEEN_PREFIX, r)).is_none()).collect();
        ids.iter().try_for_each(|&r| s.put(&key(SEEN_PREFIX, r), b"1")).map_err(|e| e.to_string())?;
        Ok(ids.len())
    })
}

/// Removes a record (`None`: all); returns how many.
pub fn clear(kv: &dyn KvStore, id: Option<u32>) -> Result<usize, String> {
    kv::with(kv, |s| {
        let ids: Vec<u32> = record_ids(s, true).into_iter().filter(|&r| id.is_none_or(|id| r == id)).collect();
        ids.iter().try_for_each(|&r| remove(s, r)).map_err(|e| e.to_string())?;
        Ok(ids.len())
    })
}

/// Removes the kept records this version cannot serve (an earlier
/// development build's format, or damaged) with their log and seen keys;
/// their IDs stay given out. Returns how many went (at the app's start).
pub fn tidy(kv: &dyn KvStore) -> Result<usize, String> {
    kv::with(kv, |s| {
        let all = record_ids(s, true);
        let good = record_ids(s, false);
        let stray: Vec<u32> = all.into_iter().filter(|id| !good.contains(id)).collect();
        let e = |e: std::io::Error| e.to_string();
        if let Some(&max) = stray.iter().max()
            && seq(s).is_none_or(|q| q < max)
        {
            s.put(SEQ_KEY, max.to_string().as_bytes()).map_err(e)?;
        }
        stray.iter().try_for_each(|&id| remove(s, id)).map_err(e)?;
        Ok(stray.len())
    })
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

#[cfg(test)]
mod tests {
    use super::*;
    use hub_store::Store;
    use hub_devices::json;
    use serde_json::Value as J;

    fn sample() -> Report {
        Report {
            reset: "panic".into(),
            kind: "abort".into(),
            reason: "abort() was called at PC 0x421bd48c on core 0".into(),
            panic: None,
            firmware: Firmware { version: "tbr-hub-0.4.5".into(), commit: "6fdd8a347586".into(), elf_sha256: "bc2143b1".repeat(8), release: true },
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
            coredump: Some(Coredump { size: 25_548, checksum: 0x1234_abcd }),
            log: vec!["11-30 20:50:09 INFO ncp: up".into(), "+3.250 WARN app: \"retry\"".into()],
        }
    }

    #[test]
    fn a_record_is_kept_as_the_json_the_api_serves() {
        let r = sample();
        let v: J = serde_json::from_str(&r.record_json(7, Some(5)).unwrap()).unwrap();
        assert_eq!(
            v,
            json!({
                "id": 7, "recorded": 5, "reset": "panic", "kind": "abort",
                "reason": "abort() was called at PC 0x421bd48c on core 0", "panic": null,
                "firmware": {"version": "tbr-hub-0.4.5", "commit": "6fdd8a347586", "elf_sha256": "bc2143b1".repeat(8), "release": true},
                "boot_id": "33977575", "uptime_s": 3725, "time": 1_764_536_400, "core": 0, "task": "zrhp-link",
                "registers": {"pc": "0x4037c318", "a0": "0x8037c2e0", "sp": "0x3fcb1960", "excvaddr": "0x00000000", "exccause": 0},
                "backtrace": ["0x4037c315", "0x4037c2dd", "0x421bd489"], "backtrace_corrupted": false,
                "alloc_failures": {"count": 2, "last_size": 4096, "last_caps": 6144, "last_ms": 5000},
                "coredump": {"size": 25_548, "checksum": "1234abcd"},
            })
        );
        let v: J = serde_json::from_str(&r.log_json().unwrap()).unwrap();
        assert_eq!(v, json!(["11-30 20:50:09 INFO ncp: up", "+3.250 WARN app: \"retry\""]));
        // Unknown values are nulls; long texts are cut.
        let o = Report { reset: "task_watchdog".into(), panic: Some("é".repeat(3000)), ..Report::default() };
        let v: J = serde_json::from_str(&o.record_json(1, None).unwrap()).unwrap();
        assert_eq!((&v["recorded"], &v["time"], &v["coredump"], &v["alloc_failures"]), (&J::Null, &J::Null, &J::Null, &J::Null));
        assert_eq!(v["panic"].as_str().unwrap().len(), MAX_TEXT);
    }

    #[test]
    fn a_long_log_keeps_its_newest_lines_within_the_budget() {
        let mut r = sample();
        r.log = (0..200).map(|i| format!("line {i:03} \"{}\"", "x".repeat(40))).collect();
        let t = r.log_json().unwrap();
        assert!(t.len() <= LOG_BUDGET, "{}", t.len());
        let v: Vec<String> = serde_json::from_str(&t).unwrap();
        assert!(v.len() > 40 && v.len() < 200 && t.len() > LOG_BUDGET - 60, "{} lines, {} bytes", v.len(), t.len());
        assert!(v.last().unwrap().starts_with("line 199"), "the newest lines stay");
        assert_eq!(&v[..], &r.log[200 - v.len()..]);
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
        let v: J = serde_json::from_str(&l[0].json).unwrap();
        assert_eq!((&v["uptime_s"], &v["recorded"]), (&json!(4), &json!(104)));
        assert!(l.iter().all(|r| !r.seen));
        assert_eq!(counts(&kv), (3, 3));
        assert!(log(&kv, 5).contains("ncp: up"));
        assert_eq!(log(&kv, 1), "[]", "evicted with its record");
        assert_eq!(ack(&kv, Some(4)), Ok(1));
        assert_eq!(ack(&kv, Some(4)), Ok(0));
        assert_eq!(list(&kv).iter().map(|r| r.seen).collect::<Vec<_>>(), vec![false, true, false]);
        assert_eq!(counts(&kv), (3, 2));
        assert_eq!(ack(&kv, None), Ok(2));
        assert_eq!(clear(&kv, Some(3)), Ok(1));
        assert_eq!(list(&kv).iter().map(|r| r.id).collect::<Vec<_>>(), vec![5, 4]);
        assert_eq!(clear(&kv, None), Ok(2));
        assert!(list(&kv).is_empty());
        assert_eq!(counts(&kv), (0, 0));
        // After a clear the next crash does not reuse an ID a client saw;
        // nothing of the cleared ones is left behind.
        assert_eq!(store(&kv, &Report { log: Vec::new(), ..sample() }, None), Ok(6));
        assert_eq!(counts(&kv), (1, 1));
        assert_eq!(kv::with(&kv, |s| s.keys("crash/")), ["crash/r/6", "crash/seq"]);
    }

    #[test]
    fn records_of_another_format_are_skipped_then_removed() {
        let kv = std::sync::Mutex::new(Store::volatile());
        let put = |k: &str, v: &[u8]| kv::with(&kv, |s| s.put(k, v)).unwrap();
        // A development build's record (`acked` and `log` inside), its seen
        // and log keys, a value too short to splice and one that ends in
        // the middle of a character.
        put("crash/seq", b"2");
        put("crash/r/6", br#"{"acked":true,"id":6,"log":["x"],"report":"r","reset":"panic"}"#);
        put("crash/s/6", b"1");
        put("crash/l/6", b"[]");
        put("crash/r/4", b"}");
        put("crash/r/5", "{\"id\":5,\"t\":\"\u{e9}".as_bytes());
        // (The app tidies first; without it the oldest of all goes beyond KEEP.)
        assert_eq!(store(&kv, &sample(), None), Ok(7), "no ID given out again");
        assert_eq!(list(&kv).iter().map(|r| r.id).collect::<Vec<_>>(), [7]);
        assert_eq!(counts(&kv), (1, 1));
        assert_eq!(ack(&kv, None), Ok(1));
        assert_eq!(counts(&kv), (1, 0));
        let k = &list(&kv)[0];
        assert_eq!(k.members(), k.json.strip_prefix('{').and_then(|j| j.strip_suffix('}')));
        assert!(k.members().unwrap().starts_with("\"id\":7,"));
        assert_eq!(Kept { id: 4, seen: false, json: "}".into() }.members(), None);
        assert_eq!(Kept { id: 6, seen: false, json: r#"{"acked":true,"id":6}"#.into() }.members(), None);
        assert_eq!(tidy(&kv), Ok(2), "5 and 6; 4 went beyond KEEP");
        assert_eq!(tidy(&kv), Ok(0));
        let keys = kv::with(&kv, |s| s.keys("crash/"));
        assert_eq!(keys, ["crash/l/7", "crash/r/7", "crash/s/7", "crash/seq"]);
        // The removed IDs stay given out (a lower `crash/seq` is raised).
        put("crash/seq", b"7");
        put("crash/r/9", b"{}");
        assert_eq!(tidy(&kv), Ok(1));
        assert_eq!(store(&kv, &sample(), None), Ok(10));
    }

    #[test]
    fn a_record_knows_its_build_and_its_core_dump() {
        let r = sample();
        let k = Kept { id: 1, seen: false, json: r.record_json(1, None).unwrap() };
        assert!(k.same_build(&"bc2143b1".repeat(8)));
        assert!(!k.same_build("bc2143b1") && !k.same_build(""));
        assert!(k.wrote(&Coredump { size: 25_548, checksum: 0x1234_abcd }));
        assert!(!k.wrote(&Coredump { size: 25_548, checksum: 0x1234_abce }));
        // A panic message quoting a field cannot pass for it.
        let r = Report { panic: Some(format!("\"elf_sha256\":\"{}\"", "00".repeat(32))), coredump: None, ..sample() };
        let k = Kept { id: 1, seen: false, json: r.record_json(1, None).unwrap() };
        assert!(!k.same_build(&"00".repeat(32)));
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
    fn base64_as_the_standard_alphabet_with_padding() {
        use base64::Engine;
        let data: Vec<u8> = (0..=255u8).chain(0..7).collect();
        for n in [0, 1, 2, 3, 4, 5, 262] {
            assert_eq!(base64(&data[..n]), base64::engine::general_purpose::STANDARD.encode(&data[..n]), "{n} bytes");
        }
    }
}
