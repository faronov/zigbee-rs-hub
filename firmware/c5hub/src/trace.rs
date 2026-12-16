//! Bring-up trace (feature `boot-trace`): how far the boot got and the
//! USB-Serial-JTAG's state over time, written to the `scratch` partition so
//! that a boot which loses the USB console can be read back from flash
//! afterwards (a flash backup in the ROM loader). `scratch` must be erased
//! before the boot (it is 0xFF after the table's first flash).
//!
//! - 0x000..0x040: one byte per boot step ([`step`]), in order;
//! - 0x1000..: 48-byte heartbeat records ([`start_heartbeat`]): magic
//!   `HBT1`, number, ms since boot, then the registers below;
//! - after a minute the chip restarts into the ROM loader ([`back_to_loader`]).

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use esp_idf_svc::sys;

const STEPS: u32 = 0;
const RECORDS: u32 = 0x1000;
const RECORD: u32 = 48;

static NEXT_STEP: AtomicU32 = AtomicU32::new(0);

fn part() -> Option<*const sys::esp_partition_t> {
    zrh_espapp::flash::partition(c"scratch")
}

fn write(at: u32, data: &[u8]) {
    let Some(p) = part() else { return };
    if at + data.len() as u32 > unsafe { (*p).size } {
        return;
    }
    unsafe { sys::esp_partition_write(p, at as usize, data.as_ptr().cast(), data.len()) };
}

/// Boot step `tag` reached.
pub fn step(tag: u8) {
    let n = NEXT_STEP.fetch_add(1, Ordering::Relaxed);
    if n < 0x40 {
        write(STEPS + n, &[tag]);
    }
}

fn reg(addr: usize) -> u32 {
    unsafe { (addr as *const u32).read_volatile() }
}

/// USB-Serial-JTAG (0x6000F000) CONF0, INT_RAW, FRAM_NUM, BUS_RESET_ST,
/// MEM_CONF; PCR (0x60096000) USB_DEVICE_CONF, SYSCLK_CONF, CPU_FREQ_CONF.
fn registers() -> [u32; 8] {
    [
        reg(0x6000_F018),
        reg(0x6000_F008),
        reg(0x6000_F024),
        reg(0x6000_F068),
        reg(0x6000_F048),
        reg(0x6009_6094),
        reg(0x6009_6110),
        reg(0x6009_6118),
    ]
}

/// After this long the trace restarts the chip into the ROM loader, so its
/// records can be read back over USB-Serial-JTAG without a person at the
/// board (when the USB died with the application, not with the chip).
const BACK_TO_LOADER_MS: u32 = 60_000;

/// LP_AON_SYS_CFG_REG (0x600B1034) FORCE_DOWNLOAD_BOOT (bits 30:29) = 01:
/// download boot 0 (UART/USB) at the next reset; then a software restart.
fn back_to_loader() -> ! {
    step(b'Z');
    unsafe {
        let r = 0x600B_1034 as *mut u32;
        r.write_volatile((r.read_volatile() & !(3 << 29)) | (1 << 29));
        sys::esp_restart()
    }
}

/// A low-priority thread writing a record every 250 ms for 30 s, then
/// every 2 s while there is room.
pub fn start_heartbeat() {
    let _ = hub_coord::thread::spawn("boot-trace", 3072, || {
        let mut n: u32 = 0;
        loop {
            let mut rec = [0xFFu8; RECORD as usize];
            rec[..4].copy_from_slice(b"HBT1");
            rec[4..8].copy_from_slice(&n.to_le_bytes());
            let ms = (unsafe { sys::esp_timer_get_time() } / 1000) as u32;
            rec[8..12].copy_from_slice(&ms.to_le_bytes());
            for (i, r) in registers().iter().enumerate() {
                rec[12 + 4 * i..16 + 4 * i].copy_from_slice(&r.to_le_bytes());
            }
            let at = RECORDS + n * RECORD;
            if at + RECORD > 0xF000 {
                return;
            }
            write(at, &rec);
            n += 1;
            if ms > BACK_TO_LOADER_MS {
                back_to_loader();
            }
            std::thread::sleep(Duration::from_millis(if ms < 30_000 { 250 } else { 2000 }));
        }
    });
}
