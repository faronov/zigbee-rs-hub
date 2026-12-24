//! What the application needs from the machine it runs on (the S3 firmware,
//! `hubctl` on a desktop): facts for `hub/system`, Wi-Fi credentials, the
//! API token's storage, reboot, boot mode, random bytes and a log tail.
//!
//! [`LogRing`] is a fixed-size byte ring of recent log lines (no per-line
//! allocation once full) that a platform's logger can feed.

use std::collections::VecDeque;
use std::sync::Mutex;

use serde_json::Value as J;

/// `hub/system` `storage.warning` (added within API 1.11; the web UI's
/// banner) of a platform whose hub data are in RAM only, `why` it is
/// (its data region not in use: another partition table, as with only the
/// app installed).
pub fn ram_only_warning(why: &str) -> String {
    format!("The hub's data (devices, their names and settings, automations) are in RAM only and lost at every restart: {why}")
}

/// The platform (see the module docs). Every method has a default that
/// reports the feature as unsupported.
pub trait Platform: Send + Sync {
    /// Facts for `hub/system`: `version`, `uptime_s`, `heap` {`free`,
    /// `min_free`, `largest_block`}, `mode`, `wifi` {`ssid`, `state`, `ip`,
    /// `rssi`, `channel`}, `reset_reason` … (absent when unknown).
    fn system(&self) -> J {
        J::Object(Default::default())
    }

    /// [`system`](Self::system) member by member: `put` writes each away
    /// before the next is made. All of them at once took 20 KB on an ESP32,
    /// so a hub without PSRAM has this one instead.
    fn system_parts(&self, put: &mut dyn FnMut(&str, J)) {
        if let J::Object(o) = self.system() {
            for (k, v) in o {
                put(&k, v);
            }
        }
    }

    /// The 2.4 GHz Wi-Fi channel the hub's own radio uses (1–14): the
    /// energy scan steers the Zigbee channel away from it.
    fn wifi_channel(&self) -> Option<u8> {
        None
    }

    /// Store Wi-Fi credentials and reconnect with them.
    fn set_wifi(&self, _ssid: &str, _password: &str) -> Result<(), String> {
        Err("Wi-Fi settings are not supported here".into())
    }

    /// Persist a new API token.
    fn save_token(&self, _token: &str) -> Result<(), String> {
        Err("token storage is not supported here".into())
    }

    /// Reboot the hub shortly (after the reply went out).
    fn reboot(&self) -> Result<(), String> {
        Err("reboot is not supported here".into())
    }

    /// "Find my hub" for `ms` milliseconds (`hub/identify`: the SONOFF
    /// ZBBridge-PR2's buzzer beeps), returning at once. `None`: the hub has
    /// nothing to do it with (`unsupported`); its `hub/system` then has no
    /// `identify`.
    fn identify(&self, _ms: u32) -> Option<Result<(), String>> {
        None
    }

    /// Persist the boot mode (`hub`, `bridge`) and reboot into it.
    fn set_mode(&self, _mode: &str) -> Result<(), String> {
        Err("boot modes are not supported here".into())
    }

    /// Fill `buf` with random bytes (tokens).
    fn random(&self, buf: &mut [u8]);

    /// `(free, largest free block)` of the byte-accessible internal RAM
    /// (DRAM), the heap thread stacks, FreeRTOS objects and C buffers come
    /// from: what jobs, streams and joining are admitted by. Not all
    /// internal RAM: on the classic ESP32 with PSRAM (the Dongle Max) that
    /// also counts IRAM only 32-bit accesses reach, a figure for
    /// diagnostics only (`hub/system` `heap.free`; this one is
    /// `heap.dram`). None where it does not matter (desktop).
    fn heap(&self) -> Option<(usize, usize)> {
        None
    }

    /// Where the system clock's UTC comes from (`sntp`, `rtc`, `system`),
    /// None while it has not been set.
    fn time_source(&self) -> Option<&'static str> {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        (t >= crate::clock::VALID_AFTER_UNIX).then_some("system")
    }

    /// Use these SNTP servers.
    fn set_time(&self, _servers: &[String]) -> Result<(), String> {
        Ok(())
    }

    /// The local time's offset east of UTC changed (log times), s.
    fn set_utc_offset(&self, _offset_s: i32) {}

    /// Free bytes of the heap the application's data come from (PSRAM
    /// included where it holds them); None where it does not matter.
    fn data_heap_free(&self) -> Option<usize> {
        None
    }

    /// The least free stack the calling thread had so far, in bytes
    /// (job threads log it when they end).
    fn stack_high_water(&self) -> Option<usize> {
        None
    }

    /// The last `max` log lines, oldest first.
    fn logs(&self, _max: usize) -> Vec<String> {
        Vec::new()
    }

    /// The radio setting stored for the next boot (`hub/radio`: the JSON
    /// text of a [`RadioConfig`](crate::radio::RadioConfig); `None`: none
    /// stored, the local radio). Platforms that keep one list the feature
    /// `radio`.
    fn radio_setting(&self) -> Option<String> {
        None
    }

    /// Store the radio setting for the next boot (`hub/radio/set`).
    fn set_radio_setting(&self, _json: &str) -> Result<(), String> {
        Err("this hub runs on its own radio only".into())
    }

    /// Feature names for `hub/info` `maintenance` (`wifi`, `reboot`,
    /// `mode`, `logs`, `token_rotate`, `crash`, `radio`).
    fn features(&self) -> Vec<&'static str> {
        Vec::new()
    }

    /// The previous boot's crash, or an older one no app kept yet (the
    /// updater ran in between), handed over once at the app's start (the app
    /// keeps it in the host store, `hub/crash`).
    fn take_crash(&self) -> Option<crate::crash::Report> {
        None
    }

    /// The report [`Self::take_crash`] handed over is in the host store:
    /// the platform may drop its own copy now (not called when storing it
    /// failed).
    fn crash_stored(&self) {}

    /// The running firmware (crash reports compare their own with it).
    fn firmware(&self) -> Option<crate::crash::Firmware> {
        None
    }

    /// Whether this hub keeps core dumps at all (`hub/crash`
    /// `coredump_kept`; the 4 MB S3 layout has no partition for them).
    fn coredump_kept(&self) -> bool {
        true
    }

    /// The core dump in flash, if there is a valid one.
    fn coredump(&self) -> Option<crate::crash::Coredump> {
        None
    }

    /// Reads the core dump's ELF from `offset` into `buf`; the bytes read.
    fn coredump_read(&self, _offset: usize, _buf: &mut [u8]) -> Result<usize, String> {
        Err("no core dump on this hub".into())
    }

    /// Erases the core dump.
    fn coredump_erase(&self) -> Result<(), String> {
        Ok(())
    }

    /// This boot's ID (`hub/system` `boot_id`, kept in a crash record of
    /// the boot); None: the app picks a random one.
    fn boot_id(&self) -> Option<u32> {
        None
    }

    /// Room for `bytes` of `what` (a catalog bank, an OTA image) about to
    /// be written to the hub's storage: `Err` says why not (needed and
    /// available), and the request or download is refused with
    /// [`INSUFFICIENT_SPACE`] before anything is written. Platforms whose
    /// storage is fixed flash regions have nothing to check (the default);
    /// the Linux hub checks its data directory's file system (feature
    /// `host-storage`).
    #[cfg(feature = "host-storage")]
    fn storage_room(&self, _what: &str, _bytes: u64) -> Result<(), String> {
        Ok(())
    }
}

/// The error code of a refusal by [`Platform::storage_room`].
#[cfg(feature = "host-storage")]
pub const INSUFFICIENT_SPACE: &str = "insufficient_space";

/// [`Platform::storage_room`] of `platform` (none: room) as an API error.
#[cfg(feature = "host-storage")]
pub fn storage_room(
    platform: Option<&std::sync::Arc<dyn Platform>>,
    what: &str,
    bytes: u64,
) -> Result<(), hub_devices::hub::ApiError> {
    match platform.map(|p| p.storage_room(what, bytes)) {
        Some(Err(m)) => {
            log::warn!("{m}");
            Err(hub_devices::hub::ApiError::new(INSUFFICIENT_SPACE, m))
        }
        _ => Ok(()),
    }
}

impl std::fmt::Debug for dyn Platform {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Platform")
    }
}

/// Recent log lines in at most `capacity` bytes.
pub struct LogRing {
    capacity: usize,
    inner: Mutex<(VecDeque<u8>, u64)>,
}

/// Longest line kept (longer ones are cut).
pub const MAX_LINE: usize = 240;

impl LogRing {
    /// An empty ring of `capacity` bytes (allocated on the first line).
    pub const fn new(capacity: usize) -> Self {
        Self { capacity, inner: Mutex::new((VecDeque::new(), 0)) }
    }

    /// Append one line (cut at [`MAX_LINE`] bytes on a character boundary;
    /// the oldest lines make room).
    pub fn push(&self, line: &str) {
        let mut end = line.len().min(MAX_LINE).min(self.capacity.saturating_sub(1));
        while !line.is_char_boundary(end) {
            end -= 1;
        }
        let line = line[..end].trim_end_matches(['\r', '\n']);
        let Ok(mut g) = self.inner.lock() else { return };
        let (buf, lines) = &mut *g;
        if buf.capacity() < self.capacity {
            buf.reserve_exact(self.capacity - buf.len());
        }
        while buf.len() + line.len() + 1 > self.capacity {
            match buf.iter().position(|b| *b == b'\n') {
                Some(i) => {
                    buf.drain(..=i);
                }
                None => buf.clear(),
            }
        }
        buf.extend(line.bytes().map(|b| if b == b'\n' { b' ' } else { b }));
        buf.push_back(b'\n');
        *lines += 1;
    }

    /// The last `max` lines, oldest first.
    pub fn lines(&self, max: usize) -> Vec<String> {
        let Ok(g) = self.inner.lock() else { return Vec::new() };
        let (a, b) = g.0.as_slices();
        let mut all = Vec::with_capacity(a.len() + b.len());
        all.extend_from_slice(a);
        all.extend_from_slice(b);
        drop(g);
        let text = String::from_utf8_lossy(&all);
        let lines: Vec<&str> = text.lines().collect();
        lines[lines.len().saturating_sub(max)..].iter().map(|s| s.to_string()).collect()
    }

    /// Lines pushed since start (including those dropped).
    pub fn total(&self) -> u64 {
        self.inner.lock().map_or(0, |g| g.1)
    }
}

/// Log lines kept across a reset in a buffer the platform keeps where a
/// reset does not clear it (the ESP32's RTC slow memory): an 8-byte header
/// (magic with the buffer's size, write position, start of the oldest
/// line), then a byte ring of whole `\n`-terminated lines. The caller
/// serialises [`KeptLog::push`]; a reset in the middle of one loses at
/// most that line (the header drops the overwritten lines before the
/// bytes change and takes the new one after).
pub struct KeptLog;

impl KeptLog {
    const HEADER: usize = 8;

    fn magic(buf: &[u8]) -> u32 {
        0x4C4B_0001 ^ ((buf.len() as u32) << 4)
    }

    /// `(write position, oldest line)`.
    fn header(buf: &[u8]) -> Option<(usize, usize)> {
        let cap = buf.len().checked_sub(Self::HEADER).filter(|c| (2..=0xFFFF).contains(c))?;
        let word = |i: usize| u32::from_le_bytes(buf[i..i + 4].try_into().unwrap());
        let (pos, tail) = ((word(4) & 0xFFFF) as usize, (word(4) >> 16) as usize);
        (word(0) == Self::magic(buf) && pos < cap && tail < cap).then_some((pos, tail))
    }

    fn set_header(buf: &mut [u8], pos: usize, tail: usize) {
        let m = Self::magic(buf);
        buf[..4].copy_from_slice(&m.to_le_bytes());
        buf[4..8].copy_from_slice(&((pos as u32) | ((tail as u32) << 16)).to_le_bytes());
    }

    /// Empties the ring (`buf`: 10 B to 64 KiB).
    pub fn reset(buf: &mut [u8]) {
        if (Self::HEADER + 2..=Self::HEADER + 0xFFFF).contains(&buf.len()) {
            Self::set_header(buf, 0, 0);
        }
    }

    /// Appends one line (cut at [`MAX_LINE`] bytes and to fit the ring;
    /// a ring without a valid header starts empty).
    pub fn push(buf: &mut [u8], line: &str) {
        if Self::header(buf).is_none() {
            Self::reset(buf);
        }
        let Some((mut pos, mut tail)) = Self::header(buf) else { return };
        let cap = buf.len() - Self::HEADER;
        let line = line.trim_end_matches(['\r', '\n']);
        let mut end = line.len().min(MAX_LINE).min(cap - 2);
        while !line.is_char_boundary(end) {
            end -= 1;
        }
        let n = end + 1;
        // One byte stays free (pos == tail: empty); the oldest lines go.
        while cap - 1 - (pos + cap - tail) % cap < n {
            while buf[Self::HEADER + tail] != b'\n' && tail != pos {
                tail = (tail + 1) % cap;
            }
            tail = (tail + 1) % cap;
        }
        Self::set_header(buf, pos, tail);
        for b in line[..end].bytes().map(|b| if b == b'\n' { b' ' } else { b }).chain(std::iter::once(b'\n')) {
            buf[Self::HEADER + pos] = b;
            pos = (pos + 1) % cap;
        }
        Self::set_header(buf, pos, tail);
    }

    /// The kept lines, oldest first; None without a valid header (power-on,
    /// another firmware's layout).
    pub fn lines(buf: &[u8]) -> Option<Vec<String>> {
        let (pos, tail) = Self::header(buf)?;
        let cap = buf.len() - Self::HEADER;
        let bytes: Vec<u8> = (0..(pos + cap - tail) % cap).map(|i| buf[Self::HEADER + (tail + i) % cap]).collect();
        Some(String::from_utf8_lossy(&bytes).lines().map(str::to_string).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_keeps_the_newest_whole_lines() {
        let r = LogRing::new(64);
        for i in 0..20 {
            r.push(&format!("line {i}\n"));
        }
        let lines = r.lines(100);
        assert_eq!(lines.last().unwrap(), "line 19");
        assert!(lines.iter().all(|l| l.starts_with("line ")));
        assert!(lines.iter().map(|l| l.len() + 1).sum::<usize>() <= 64);
        assert_eq!(r.lines(2), vec!["line 18", "line 19"]);
        assert_eq!(r.total(), 20);
        r.push(&"é".repeat(300));
        let last = r.lines(1).pop().unwrap();
        assert!(last.len() <= 63 && last.chars().all(|c| c == 'é'));
    }

    #[test]
    fn kept_log_survives_in_its_buffer_and_wraps_on_whole_lines() {
        let mut buf = [0xA5u8; 72];
        assert_eq!(KeptLog::lines(&buf), None, "no header: power-on");
        KeptLog::reset(&mut buf);
        assert_eq!(KeptLog::lines(&buf), Some(vec![]));
        KeptLog::push(&mut buf, "first\n");
        KeptLog::push(&mut buf, "two\nlines");
        assert_eq!(KeptLog::lines(&buf).unwrap(), vec!["first", "two lines"]);
        for i in 0..20 {
            KeptLog::push(&mut buf, &format!("line {i}"));
        }
        let lines = KeptLog::lines(&buf).unwrap();
        assert_eq!(lines.last().unwrap(), "line 19");
        assert!(lines.iter().all(|l| l.starts_with("line ")), "whole lines only: {lines:?}");
        assert!(lines.iter().map(|l| l.len() + 1).sum::<usize>() <= 64);
        // A line longer than the ring is cut to fit it alone.
        KeptLog::push(&mut buf, &"x".repeat(500));
        assert_eq!(KeptLog::lines(&buf).unwrap(), vec!["x".repeat(62)]);
        KeptLog::push(&mut buf, "next");
        assert_eq!(KeptLog::lines(&buf).unwrap(), vec!["next"]);
        // Another size (another firmware's layout) is not read.
        assert_eq!(KeptLog::lines(&buf[..64]), None);
        // A damaged header is not trusted.
        buf[5] = 0xFF;
        assert_eq!(KeptLog::lines(&buf), None);
        KeptLog::push(&mut buf, "after");
        assert_eq!(KeptLog::lines(&buf).unwrap(), vec!["after"]);
    }
}
