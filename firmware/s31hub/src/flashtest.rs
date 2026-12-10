//! The console's `flashtest <n> scratch [gap_ms]`: what a flash erase costs
//! the 802.15.4 radio (ESP-IDF v6.1.1 allocates its interrupt without
//! `ESP_INTR_FLAG_IRAM`, so it is held off while the flash cache is off).
//!
//! `n` cycles, each: erase one 4 KiB sector of the `scratch` partition
//! (partitions.csv: 60 KiB between otadata and ota_0, used by nothing
//! else), program it with a pattern, read it back; the erase and the
//! program are timed one by one, `gap_ms` (default 50) apart. The radio's
//! counters (esp-idf-radio) are read before and after, so frames an
//! external transmitter sent during the run can be compared with the
//! frames received (docs/esp32-s31.md, "Flash erase and the radio").
//!
//! Only `scratch` is ever written: the name is checked, and every access
//! goes through `esp_partition_*` on that partition (bounds-checked by
//! ESP-IDF).

use std::time::Duration;

use esp_idf_svc::sys;

use crate::ncp;

const SECTOR: usize = 4096;
const MAX_CYCLES: u32 = 10_000;

fn check(what: &str, err: sys::esp_err_t) -> Result<(), String> {
    if err == sys::ESP_OK { Ok(()) } else { Err(format!("{what}: esp_err {err}")) }
}

/// Minimum, maximum and sum of a series of µs.
#[derive(Default)]
struct Series {
    n: u32,
    min: u64,
    max: u64,
    sum: u64,
}

impl Series {
    fn add(&mut self, us: u64) {
        self.min = if self.n == 0 { us } else { self.min.min(us) };
        self.max = self.max.max(us);
        self.sum += us;
        self.n += 1;
    }

    fn text(&self) -> String {
        let avg = if self.n == 0 { 0 } else { self.sum / u64::from(self.n) };
        format!("min {} avg {} max {} us", self.min, avg, self.max)
    }
}

/// `flashtest <n> <area> [gap_ms]`.
pub fn command(n: &str, area: &str, gap_ms: Option<&str>) -> String {
    match run(n, area, gap_ms) {
        Ok(report) => report,
        Err(e) => format!("flashtest: {e}\r\n"),
    }
}

fn run(n: &str, area: &str, gap_ms: Option<&str>) -> Result<String, String> {
    let cycles: u32 =
        n.parse().ok().filter(|c| (1..=MAX_CYCLES).contains(c)).ok_or(format!("<n>: 1..={MAX_CYCLES} cycles"))?;
    if area != "scratch" {
        return Err(format!(
            "area {area:?} refused: only `scratch` is written (never zbnv, otadata, nvs, the app slots, coredump \
             or hubdata)"
        ));
    }
    let gap = match gap_ms {
        None => 50,
        Some(g) => g.parse::<u64>().ok().filter(|g| *g <= 10_000).ok_or("[gap_ms]: 0..=10000")?,
    };
    let part = zrh_espapp::flash::partition(c"scratch")
        .ok_or("no `scratch` partition (flash the image with its partitions.csv: docs/esp32-s31.md)")?;
    let sectors = unsafe { (*part).size } as usize / SECTOR;
    if sectors == 0 {
        return Err("`scratch` is smaller than a sector".into());
    }
    let mut pattern = vec![0u8; SECTOR];
    let mut readback = vec![0u8; SECTOR];
    let (mut erase, mut program) = (Series::default(), Series::default());
    let mut mismatches = 0u32;
    let mut s = String::new();
    let before = esp_idf_radio::radio_stats();
    let started = ncp::now_us();
    for cycle in 0..cycles {
        let offset = (cycle as usize % sectors) * SECTOR;
        for (i, b) in pattern.iter_mut().enumerate() {
            *b = (i as u32 ^ cycle.wrapping_mul(0x9E37_79B9)) as u8;
        }
        let t0 = ncp::now_us();
        check("erase", unsafe { sys::esp_partition_erase_range(part, offset, SECTOR) })?;
        let t1 = ncp::now_us();
        check("program", unsafe { sys::esp_partition_write(part, offset, pattern.as_ptr().cast(), SECTOR) })?;
        let t2 = ncp::now_us();
        check("read", unsafe { sys::esp_partition_read(part, offset, readback.as_mut_ptr().cast(), SECTOR) })?;
        if readback != pattern {
            mismatches += 1;
        }
        erase.add(t1 - t0);
        program.add(t2 - t1);
        if cycles <= 20 {
            s += &format!(
                "  cycle {cycle}: sector {} at {} us: erase {} us, program {} us\r\n",
                offset / SECTOR,
                t0,
                t1 - t0,
                t2 - t1
            );
        }
        if gap > 0 {
            std::thread::sleep(Duration::from_millis(gap));
        }
    }
    let ended = ncp::now_us();
    let after = esp_idf_radio::radio_stats();
    let d = |a: u32, b: u32| b.wrapping_sub(a);
    let mut out = format!(
        "flashtest: {cycles} cycles on `scratch` ({sectors} sectors), gap {gap} ms, {} us .. {} us since boot \
         ({} ms)\r\n",
        started,
        ended,
        (ended - started) / 1000
    );
    out += &s;
    out += &format!("  erase 4 KiB: {}\r\n  program 4 KiB: {}\r\n", erase.text(), program.text());
    out += &format!("  read-back mismatches: {mismatches}\r\n");
    out += &format!(
        "  radio during the run: rx frames +{} ring-full +{} invalid +{} handle-done-failed +{}; tx started +{} \
         done +{} failed +{} timeouts +{}\r\n",
        d(before.rx_frames, after.rx_frames),
        d(before.rx_ring_full, after.rx_ring_full),
        d(before.rx_invalid, after.rx_invalid),
        d(before.handle_done_failed, after.handle_done_failed),
        d(before.tx_started, after.tx_started),
        d(before.tx_done, after.tx_done),
        d(before.tx_failed, after.tx_failed),
        d(before.tx_timeouts, after.tx_timeouts),
    );
    Ok(out)
}
