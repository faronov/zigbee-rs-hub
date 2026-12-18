//! The log: stderr, with syslog priority prefixes under systemd (journald
//! reads them from `<N>`), else with UTC timestamps (Docker, a terminal);
//! info and above also in the ring `hub/logs` reads (and crash records
//! keep), except [`console`] lines.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use hub_app::LogRing;

/// Log lines for `hub/logs`.
pub static LOGS: LogRing = LogRing::new(64 * 1024);

struct Logger {
    level: log::LevelFilter,
    journald: bool,
}

/// stderr goes to the journal.
static JOURNALD: AtomicBool = AtomicBool::new(false);

/// A line as stderr gets it.
fn stderr_line(level: log::Level, args: &std::fmt::Arguments<'_>, journald: bool) -> String {
    if journald {
        let prio = match level {
            log::Level::Error => 3,
            log::Level::Warn => 4,
            log::Level::Info => 6,
            log::Level::Debug | log::Level::Trace => 7,
        };
        format!("<{prio}>{args}\n")
    } else {
        format!("{} {:5} {args}\n", utc(now_ms()), level)
    }
}

/// An info line on stderr only (the journal, `docker logs`, the add-on's
/// log), not in the ring: a secret the operator reads there once (a
/// generated API token) stays out of `hub/logs` and crash records.
pub fn console(args: std::fmt::Arguments<'_>) {
    let line = stderr_line(log::Level::Info, &args, JOURNALD.load(Ordering::Relaxed));
    let _ = std::io::stderr().lock().write_all(line.as_bytes());
}

/// `YYYY-MM-DDTHH:MM:SS.mmmZ` of a Unix time in milliseconds.
pub fn utc(ms: u64) -> String {
    let (s, ms) = (ms / 1000, ms % 1000);
    let (days, rem) = (s / 86_400, s % 86_400);
    // Civil from days (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{ms:03}Z",
        rem / 3600,
        rem / 60 % 60,
        rem % 60
    )
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

impl log::Log for Logger {
    fn enabled(&self, m: &log::Metadata<'_>) -> bool {
        // The WebSocket library's own debug output is noise here, and so
        // is the Matter stack's progress (its arena, every session) below
        // `debug`: its warnings and errors stay.
        m.level() <= self.level
            && !(m.level() > log::Level::Info && m.target().starts_with("tungstenite"))
            && !(m.level() > log::Level::Warn
                && self.level < log::LevelFilter::Debug
                && m.target().starts_with("rs_matter"))
    }

    fn log(&self, r: &log::Record<'_>) {
        if !self.enabled(r.metadata()) {
            return;
        }
        let line = stderr_line(r.level(), r.args(), self.journald);
        let _ = std::io::stderr().lock().write_all(line.as_bytes());
        if r.level() <= log::Level::Info {
            LOGS.push(&format!("{} {} {}", utc(now_ms()), r.level(), r.args()));
        }
    }

    fn flush(&self) {}
}

/// Installs the logger; `journald`: stderr goes to the journal.
pub fn init(level: log::LevelFilter, journald: bool) {
    JOURNALD.store(journald, Ordering::Relaxed);
    if log::set_logger(Box::leak(Box::new(Logger { level, journald }))).is_ok() {
        log::set_max_level(level);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn utc_times() {
        assert_eq!(super::utc(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(super::utc(951_782_400_000), "2000-02-29T00:00:00.000Z");
        assert_eq!(super::utc(1_796_052_985_689), "2026-11-30T15:36:25.689Z");
    }
}
