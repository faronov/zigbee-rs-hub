//! H2 link tests on the console (hub mode): an echo flood, stalls of the
//! S3's receive side and the line rate (ZRHP `SYS_SET_UART`), to measure
//! the UART with and without RTS/CTS (the ZBBridge-PR2's spare lines,
//! `docs/sonoff-zbbridge-pr2.md`).
//!
//! - `hub flood <s> [size] [inflight]`: `SYS_ECHO`s of `size` bytes (64 by
//!   default, up to 480), `inflight` outstanding (8, up to 16), each
//!   payload checked, for `s` seconds in the background; then the
//!   throughput (the link's bytes each way), the round-trip latency and the
//!   line's error counters on both sides (host link, the S3's UART driver,
//!   the NCP's link from `DIAG_GET_COUNTERS`). The NCP echoes at most 64
//!   bytes: above that every other request is a `size`-byte echo the NCP
//!   must refuse whole (`INVALID_PARAMETER`: a large frame to the NCP) and
//!   the others `DIAG_GET_COUNTERS` of every group (a large frame back).
//!   `busy` counts the NCP's `BUSY` answers (its queues full: back-pressure,
//!   the request arrived intact). `hub flood` alone: the last result.
//! - `hub stall reader|isr <ms> <every_ms>`: every `every_ms` the S3 stops
//!   receiving for `ms`: `reader` the host core's reader takes nothing (the
//!   driver's 4 KiB ring fills, then the 128-byte FIFO), `isr` the UART's
//!   receive interrupts off (the FIFO fills at once). With RTS/CTS the H2
//!   waits; without, the FIFO overflows. `hub stall off` ends it.
//! - `hub line [baud|off]`: the line now; a rate moves the session there
//!   with `SYS_SET_UART` (RTS/CTS kept; the NCP's 921 600, 1 500 000 or
//!   2 000 000), `off` keeps the line the next session comes up on.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use esp_idf_svc::sys;
use hub_ncp::driver::CallOpts;
use hub_ncp::lifecycle::Hub;
use hub_ncp::transport::Line;
use hub_ncp::zrhp::msg::ids;
use tbr_bridge::{stats, uart};

static LAST: Mutex<Option<String>> = Mutex::new(None);
/// The NCP's `SYS_ECHO` limit.
const ECHO_MAX: usize = 64;
static FLOODING: AtomicBool = AtomicBool::new(false);

/// 0 off, 1 reader, 2 isr.
static STALL_MODE: AtomicU32 = AtomicU32::new(0);
static STALL_MS: AtomicU32 = AtomicU32::new(0);
static STALL_EVERY_MS: AtomicU32 = AtomicU32::new(0);
static STALLS: AtomicU32 = AtomicU32::new(0);
static STALLER: AtomicBool = AtomicBool::new(false);

/// `hub flood|stall|line …` (module docs).
pub fn command(hub: Option<&Hub>, args: &[&str], reply: fn(&str)) -> String {
    match args {
        ["flood"] => LAST.lock().unwrap().clone().unwrap_or_else(|| "no flood yet: hub flood <s> [size] [inflight]\r\n".into()),
        ["flood", secs, rest @ ..] => {
            let Some(hub) = hub else { return "error: not in hub mode\r\n".into() };
            let Ok(secs @ 1..=3600) = secs.parse::<u64>() else { return "hub flood <1-3600 s> [size 1-480] [inflight 1-16]\r\n".into() };
            let size = rest.first().and_then(|v| v.parse().ok()).unwrap_or(64usize).clamp(1, 480);
            let inflight = rest.get(1).and_then(|v| v.parse().ok()).unwrap_or(8usize).clamp(1, 16);
            if FLOODING.swap(true, Ordering::AcqRel) {
                return "a flood is running\r\n".into();
            }
            let hub = hub.clone();
            let spawned = hub_coord::thread::spawn("flood", 8192, move || {
                let text = flood(&hub, Duration::from_secs(secs), size, inflight);
                *LAST.lock().unwrap() = Some(text.clone());
                FLOODING.store(false, Ordering::Release);
                reply(&text);
            });
            match spawned {
                Ok(_) => format!("flood: {secs} s of {size}-byte echoes, {inflight} in flight; the result follows (`hub flood`)\r\n"),
                Err(e) => {
                    FLOODING.store(false, Ordering::Release);
                    format!("error: {e}\r\n")
                }
            }
        }
        ["stall"] => stall_text(),
        ["stall", "off"] => {
            STALL_MODE.store(0, Ordering::Release);
            format!("stall off ({} stalls)\r\n", STALLS.load(Ordering::Relaxed))
        }
        ["stall", mode @ ("reader" | "isr"), ms, every] => {
            let (Ok(ms @ 1..=2000), Ok(every)) = (ms.parse::<u32>(), every.parse::<u32>()) else {
                return "hub stall reader|isr <1-2000 ms> <every_ms, more than ms>\r\n".into();
            };
            if every <= ms {
                return "every_ms must be more than ms\r\n".into();
            }
            STALL_MS.store(ms, Ordering::Release);
            STALL_EVERY_MS.store(every, Ordering::Release);
            STALLS.store(0, Ordering::Relaxed);
            STALL_MODE.store(if *mode == "reader" { 1 } else { 2 }, Ordering::Release);
            if !STALLER.swap(true, Ordering::AcqRel)
                && let Err(e) = hub_coord::thread::spawn("uart-stall", 3072, staller)
            {
                STALLER.store(false, Ordering::Release);
                STALL_MODE.store(0, Ordering::Release);
                return format!("error: {e}\r\n");
            }
            stall_text()
        }
        ["line"] => match hub.and_then(|h| h.client().session()) {
            Some(s) => format!(
                "line {} {} (S3 UART1 {} Bd, RTS/CTS {})\r\n",
                s.line.baud,
                if s.line.flow { "rts/cts" } else { "no flow" },
                uart::BAUD.load(Ordering::Relaxed),
                if uart::flow() { "on" } else { "off" }
            ),
            None => "no session\r\n".into(),
        },
        ["line", "off"] => {
            let Some(hub) = hub else { return "error: not in hub mode\r\n".into() };
            hub.client().set_boost(None);
            "the line stays where the next session comes up\r\n".into()
        }
        ["line", baud] => {
            let Some(hub) = hub else { return "error: not in hub mode\r\n".into() };
            match baud.parse::<u32>() {
                Ok(b @ (460_800 | 921_600 | 1_500_000 | 2_000_000)) => {
                    hub.client().set_boost(Some(Line { baud: b, flow: true }));
                    format!("switching to {b} Bd with RTS/CTS (SYS_SET_UART); `hub line` shows the result\r\n")
                }
                _ => "hub line 460800|921600|1500000|2000000|off\r\n".into(),
            }
        }
        _ => "hub flood [s] [size] [inflight] | hub stall [reader|isr <ms> <every_ms>|off] | hub line [baud|off]\r\n".into(),
    }
}

fn stall_text() -> String {
    match STALL_MODE.load(Ordering::Acquire) {
        0 => "stall off\r\n".into(),
        m => format!(
            "stall {}: {} ms every {} ms, {} so far\r\n",
            if m == 1 { "reader" } else { "isr" },
            STALL_MS.load(Ordering::Relaxed),
            STALL_EVERY_MS.load(Ordering::Relaxed),
            STALLS.load(Ordering::Relaxed)
        ),
    }
}

fn staller() {
    loop {
        let mode = STALL_MODE.load(Ordering::Acquire);
        if mode == 0 {
            std::thread::sleep(Duration::from_millis(100));
            continue;
        }
        let ms = STALL_MS.load(Ordering::Relaxed);
        let every = STALL_EVERY_MS.load(Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis((every - ms).into()));
        if mode == 1 {
            crate::esp::READER_STALLED.store(true, Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(ms.into()));
            crate::esp::READER_STALLED.store(false, Ordering::Relaxed);
        } else {
            unsafe { sys::uart_disable_rx_intr(uart::PORT) };
            std::thread::sleep(Duration::from_millis(ms.into()));
            unsafe { sys::uart_enable_rx_intr(uart::PORT) };
        }
        STALLS.fetch_add(1, Ordering::Relaxed);
    }
}

/// The payload of echo `seq`: its number, then bytes that depend on it.
fn payload(seq: u32, size: usize) -> Vec<u8> {
    let mut v = Vec::with_capacity(size);
    v.extend_from_slice(&seq.to_le_bytes()[..size.min(4)]);
    let mut x = seq.wrapping_mul(0x9E37_79B1) | 1;
    while v.len() < size {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        v.push(x as u8);
    }
    v
}

/// NCP link counters (`DIAG_GET_COUNTERS` group 0): bad frames, overflows,
/// retransmissions.
fn ncp_link(hub: &Hub) -> Option<(u32, u32, u32)> {
    let c = hub.diag_counters(0x01).ok()?;
    let get = |id: u16| c.iter().find(|(i, _)| *i == id).map_or(0, |(_, v)| *v);
    Some((get(0x0113), get(0x0119), get(0x0103)))
}

fn flood(hub: &Hub, span: Duration, size: usize, inflight: usize) -> String {
    let line = hub.client().session().map(|s| s.line);
    let host0 = hub.client().counters();
    let s30 = stats::snapshot();
    let ncp0 = ncp_link(hub);
    let opts = CallOpts::timeout(Duration::from_secs(3));
    let start = Instant::now();
    let mut queue = VecDeque::new();
    let (mut seq, mut ok, mut mismatched, mut failed, mut busy) = (0u32, 0u64, 0u64, 0u64, 0u64);
    let (mut lat_sum, mut lat_max) = (Duration::ZERO, Duration::ZERO);
    let mut first_error = None;
    loop {
        let running = start.elapsed() < span;
        while running && queue.len() < inflight {
            let big = size > ECHO_MAX;
            let (id, data) = if big && seq % 2 == 1 { (ids::DIAG_GET_COUNTERS, vec![0xFF]) } else { (ids::SYS_ECHO, payload(seq, size)) };
            match hub.client().start(id, data.clone(), opts) {
                Ok(t) => queue.push_back((t, data, Instant::now())),
                Err(e) => {
                    failed += 1;
                    first_error.get_or_insert(e.to_string());
                    std::thread::sleep(Duration::from_millis(10));
                    break;
                }
            }
            seq = seq.wrapping_add(1);
        }
        let Some((ticket, data, at)) = queue.pop_front() else {
            if running {
                continue;
            }
            break;
        };
        let expected = |p: &[u8]| match (size > ECHO_MAX, data.len()) {
            // A large echo: refused whole (INVALID_PARAMETER).
            (true, n) if n > 1 => p == [0x03],
            // All counters: a large answer.
            (true, _) => p.first() == Some(&0) && p.len() > 200,
            (false, _) => p.first() == Some(&0) && p[1..] == data[..],
        };
        match ticket.wait() {
            Ok(o) if expected(&o.reply.payload) => {
                ok += 1;
                let l = at.elapsed();
                lat_sum += l;
                lat_max = lat_max.max(l);
            }
            // BUSY: the NCP's back-pressure (four DIAG_GET_COUNTERS queued
            // at most, its response queue full); the request crossed intact.
            Ok(o) if o.reply.payload == [0x02] => busy += 1,
            Ok(o) => {
                mismatched += 1;
                let p = &o.reply.payload;
                first_error.get_or_insert_with(|| {
                    format!("{} B answer to a {}-byte {}: {:02X?}", p.len(), data.len(), if data.len() == 1 { "DIAG_GET_COUNTERS" } else { "SYS_ECHO" }, &p[..p.len().min(4)])
                });
            }
            Err(e) => {
                failed += 1;
                first_error.get_or_insert(e.to_string());
            }
        }
    }
    let secs = start.elapsed().as_secs_f64();
    let host1 = hub.client().counters();
    let s31 = stats::snapshot();
    let ncp1 = ncp_link(hub);
    let d = |a: u32, b: u32| b.wrapping_sub(a);
    let mut out = format!(
        "flood {:.0} s, {size} B x{inflight} at {}: {ok} ok, {mismatched} mismatched, {failed} failed, {busy} busy{}\r\n\
         \x20 link {:.1} KiB/s to the NCP, {:.1} KiB/s back, {:.0} answers/s; latency mean {:.2} ms, max {:.2} ms\r\n\
         \x20 host link: retransmissions +{}, bad frames +{}, duplicates +{}\r\n\
         \x20 S3 UART: FIFO overflows +{}, ring full +{}, frame errors +{}\r\n",
        secs,
        line.map_or("?".into(), |l| format!("{} {}", l.baud, if l.flow { "rts/cts" } else { "no flow" })),
        first_error.map_or(String::new(), |e| format!(" (first: {e})")),
        f64::from(d(host0.tx_bytes, host1.tx_bytes)) / 1024.0 / secs,
        f64::from(d(host0.rx_bytes, host1.rx_bytes)) / 1024.0 / secs,
        ok as f64 / secs,
        if ok > 0 { lat_sum.as_secs_f64() * 1000.0 / ok as f64 } else { 0.0 },
        lat_max.as_secs_f64() * 1000.0,
        d(host0.tx_retransmissions, host1.tx_retransmissions),
        d(host0.rx_bad_frame, host1.rx_bad_frame),
        d(host0.rx_duplicate, host1.rx_duplicate),
        d(s30.rx_fifo_ovf, s31.rx_fifo_ovf),
        d(s30.rx_buffer_full, s31.rx_buffer_full),
        d(s30.frame_err, s31.frame_err),
    );
    out += &match (ncp0, ncp1) {
        (Some(a), Some(b)) => format!(
            "  NCP link: bad frames +{}, overflows +{}, retransmissions +{}\r\n",
            d(a.0, b.0),
            d(a.1, b.1),
            d(a.2, b.2)
        ),
        _ => "  NCP link: counters not read\r\n".into(),
    };
    if STALL_MODE.load(Ordering::Acquire) != 0 {
        out += &format!("  {}", stall_text());
    }
    out
}
