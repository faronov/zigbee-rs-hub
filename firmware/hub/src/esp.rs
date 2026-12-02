//! ESP32-S3 platform glue for the host core: UART1 to the H2 (through the
//! bridge's UART driver: IRAM ISR, 16 KiB RX ring, RTS/CTS on the reserved
//! lines), H2 EN/BOOT, the `hubdata` journal (`zrh_espapp::flash`), the
//! inactive app slot, the hardware RNG and the flash-size check.
//!
//! The H2 updater (`ncpflash`) borrows the UART and EN/BOOT from the host
//! core by parking its ports ([`park`]): nothing goes out, nothing comes
//! in, line changes wait for the UART to be given back
//! ([`Parked::give_back`]) and a reset the host core asks for is not made.
//! The host core sees a silent NCP, as when the H2 resets. Its NCP health
//! watchdog is held ([`H2Lines`]' `busy`) while the ports are parked and
//! for the whole update ([`H2_HOLD`]: from `ncp/update/start` until the
//! hub restarts on the new firmware, and the kept network's restore).

use std::ffi::CStr;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use esp_idf_svc::sys;
use hub_core::layout::{self, Part, Verdict};
use hub_ncp::Rng;
use hub_ncp::store::{Flash, JOURNAL_BYTES, SECTOR};
use hub_ncp::transport::{Line, NcpControl, PortRx, PortTx, UpdaterHold};
use log::{error, info, warn};
use tbr_bridge::{h2, uart};

pub struct UartRx;
pub struct UartTx;
pub struct H2Lines;

/// The host core's ports are parked (the H2 updater has the UART).
static PARKED: AtomicBool = AtomicBool::new(false);
/// The H2 updater's session (`ncpflash`): the NCP health watchdog leaves
/// the H2 alone.
pub static H2_HOLD: UpdaterHold = UpdaterHold::new();
/// The line the host core asked for while parked.
static WANTED: Mutex<Option<Line>> = Mutex::new(None);

/// The host core's ports are parked.
pub fn parked() -> bool {
    PARKED.load(Ordering::Acquire)
}

fn apply(line: Line) {
    uart::set_baud(line.baud);
    if uart::flow() != line.flow {
        uart::set_flow(line.flow);
    }
}

/// The UART borrowed from the host core ([`park`]).
#[cfg(feature = "app")]
pub struct Parked {
    line: Line,
}

/// Parks the host core's ports and takes the UART: flow control off, input
/// dropped. A read of the host core's in progress ends within its timeout
/// (1 s at most); what it queued leaves first.
#[cfg(feature = "app")]
pub fn park() -> Parked {
    let line = Line { baud: uart::BAUD.load(Ordering::Relaxed), flow: uart::flow() };
    PARKED.store(true, Ordering::Release);
    std::thread::sleep(Duration::from_millis(1100));
    unsafe { sys::uart_wait_tx_done(uart::PORT, 200) };
    uart::set_flow(false);
    // The parked reader no longer reads: this thread may flush.
    unsafe { sys::uart_flush_input(uart::PORT) };
    Parked { line }
}

#[cfg(feature = "app")]
impl Parked {
    /// Gives the UART back: the line the host core uses (or asked for
    /// meanwhile), input dropped, the ports unparked.
    pub fn give_back(self) {
        let line = WANTED.lock().unwrap().take().unwrap_or(self.line);
        apply(line);
        unsafe { sys::uart_flush_input(uart::PORT) };
        PARKED.store(false, Ordering::Release);
    }
}

impl PortRx for UartRx {
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        if parked() {
            std::thread::sleep(timeout.min(Duration::from_millis(100)));
            return Ok(0);
        }
        Ok(uart::read(buf, timeout.as_millis().clamp(1, 1000) as u32))
    }
    fn clear_input(&mut self) -> io::Result<()> {
        // This thread is the only reader, so it may flush directly.
        if !parked() {
            unsafe { sys::uart_flush_input(uart::PORT) };
        }
        Ok(())
    }
}

impl PortTx for UartTx {
    fn write_all(&mut self, mut data: &[u8]) -> io::Result<()> {
        if parked() {
            return Ok(());
        }
        while !data.is_empty() {
            let n = uart::write(data);
            if n == 0 {
                return Err(io::Error::other("uart_write_bytes failed"));
            }
            data = &data[n..];
        }
        Ok(())
    }
    fn set_line(&mut self, line: Line) -> io::Result<()> {
        if parked() {
            *WANTED.lock().unwrap() = Some(line);
            return Ok(());
        }
        apply(line);
        Ok(())
    }
    /// UART1: the link paces itself by its rate.
    fn line_rate(&self, line: Line) -> u32 {
        line.baud
    }
}

impl NcpControl for H2Lines {
    fn reset(&mut self) -> io::Result<()> {
        if parked() {
            warn!("H2 reset asked while the H2 updater has it: not made");
            return Ok(());
        }
        h2::reset();
        Ok(())
    }
    fn enter_rom_loader(&mut self) -> io::Result<()> {
        if parked() {
            return Err(io::Error::other("the H2 updater has the H2"));
        }
        h2::enter_download();
        Ok(())
    }
    /// The NCP health watchdog's hold: the ports parked (also a failed
    /// flash that keeps the H2 in its ROM loader), or the update's session.
    fn busy(&self) -> Option<&'static str> {
        if parked() { Some("ncp update") } else { H2_HOLD.busy() }
    }
}

pub fn rng() -> Rng {
    Arc::new(|buf: &mut [u8]| unsafe { sys::esp_fill_random(buf.as_mut_ptr().cast(), buf.len()) })
}

/// The host store journal and its base sectors: the first 128 KiB of the
/// `hubdata` data partition, then (8 MB layout) what the partition has
/// beyond its map, which the journal extends into when its records need it.
pub fn journal() -> Option<(Box<dyn Flash>, u32)> {
    let Some(base) = zrh_espapp::flash::Region::find(c"hubdata", 0, JOURNAL_BYTES) else {
        warn!("hubdata missing or smaller than the journal ({JOURNAL_BYTES} B)");
        return None;
    };
    let more = layout::HubdataMap::for_size(layout::PRODUCTION_HUBDATA)
        .map(|m| m.journal_more)
        .and_then(|a| zrh_espapp::flash::Region::find(c"hubdata", a.offset, a.size));
    let flash: Box<dyn Flash> = match more {
        Some(more) => Box::new(hub_ncp::store::Joined::new(base, more)),
        None => Box::new(base),
    };
    Some((flash, JOURNAL_BYTES / SECTOR))
}

#[cfg(feature = "ota-store")]
fn check(err: sys::esp_err_t) -> io::Result<()> {
    if err == sys::ESP_OK { Ok(()) } else { Err(io::Error::other(format!("esp_partition: {err}"))) }
}

/// The inactive app slot of the 8 MB layout: the store of the devices'
/// OTA images (`hub_app::ota_store`). Shared with the hub's own firmware
/// update through `hub_app::ota_store::APP_SLOT`.
#[cfg(feature = "ota-store")]
pub struct InactiveSlot {
    part: *const sys::esp_partition_t,
    sectors: u32,
    /// The slot's otadata entry is invalid (never booted from).
    invalidated: bool,
}

// The partition descriptor is a static ESP-IDF table entry.
#[cfg(feature = "ota-store")]
unsafe impl Send for InactiveSlot {}

#[cfg(feature = "ota-store")]
impl InactiveSlot {
    /// The slot, unless the running app still waits for its confirmation
    /// (then the slot holds the previous app for a rollback).
    pub fn find() -> Result<Self, String> {
        let running = unsafe { sys::esp_ota_get_running_partition() };
        let part = unsafe { sys::esp_ota_get_next_update_partition(core::ptr::null()) };
        if part.is_null() || part == running {
            return Err("no inactive app slot".into());
        }
        let mut state: sys::esp_ota_img_states_t = 0;
        if unsafe { sys::esp_ota_get_state_partition(running, &mut state) } == sys::ESP_OK
            && state == sys::esp_ota_img_states_t_ESP_OTA_IMG_PENDING_VERIFY
        {
            return Err("the running hub firmware is not confirmed yet: the inactive slot keeps the previous one for a rollback".into());
        }
        let size = unsafe { (*part).size };
        let label = unsafe { CStr::from_ptr((*part).label.as_ptr()) }.to_string_lossy().into_owned();
        info!("OTA image store: inactive app slot {label}, {} KiB", size / 1024);
        Ok(Self { part, sectors: size / SECTOR, invalidated: false })
    }
}

#[cfg(feature = "ota-store")]
impl Flash for InactiveSlot {
    fn sector_size(&self) -> u32 {
        SECTOR
    }
    fn sectors(&self) -> u32 {
        self.sectors
    }
    fn read(&mut self, offset: u32, buf: &mut [u8]) -> io::Result<()> {
        check(unsafe { sys::esp_partition_read(self.part, offset as usize, buf.as_mut_ptr().cast(), buf.len()) })
    }
    fn write(&mut self, offset: u32, data: &[u8]) -> io::Result<()> {
        check(unsafe { sys::esp_partition_write(self.part, offset as usize, data.as_ptr().cast(), data.len()) })
    }
    fn erase(&mut self, sector: u32) -> io::Result<()> {
        // Before the first change: the bootloader must never fall back to
        // this slot (it no longer holds an app).
        if !self.invalidated {
            self.invalidated = true;
            let e = unsafe { sys::esp_ota_invalidate_inactive_ota_data_slot() };
            if e != sys::ESP_OK {
                info!("OTA image store: otadata of the inactive slot: {e}");
            }
        }
        check(unsafe { sys::esp_partition_erase_range(self.part, (sector * SECTOR) as usize, SECTOR as usize) })
    }
}

/// Detected S3 flash size and the boot check of the partition table
/// (`hub_core::layout`: 8 MB production, 4 MB dev; spec 3.4, decision N9).
pub fn flash_layout() -> (u32, Verdict) {
    let mut size = 0u32;
    unsafe { sys::esp_flash_get_size(core::ptr::null_mut(), &mut size) };
    let mut labels = Vec::new();
    let mut parts = Vec::new();
    unsafe {
        let mut it = sys::esp_partition_find(
            sys::esp_partition_type_t_ESP_PARTITION_TYPE_ANY,
            sys::esp_partition_subtype_t_ESP_PARTITION_SUBTYPE_ANY,
            core::ptr::null(),
        );
        while !it.is_null() {
            let p = &*sys::esp_partition_get(it);
            let label = CStr::from_ptr(p.label.as_ptr()).to_string_lossy().into_owned();
            info!("partition {label:<10} 0x{:06X} {:>8} B", p.address, p.size);
            parts.push((p.type_ == sys::esp_partition_type_t_ESP_PARTITION_TYPE_APP, p.subtype as u8, p.address, p.size));
            labels.push(label);
            it = sys::esp_partition_next(it);
        }
    }
    let parts: Vec<Part<'_>> = labels
        .iter()
        .zip(&parts)
        .map(|(label, &(app, subtype, offset, size))| Part { label, app, subtype, offset, size })
        .collect();
    let verdict = layout::check(size, &parts);
    match verdict {
        Verdict::Ok(l) => info!("S3 flash {} KiB, {l:?} layout", size / 1024),
        Verdict::Foreign => warn!("S3 flash {} KiB, not a hub layout (stock table?): host store in RAM", size / 1024),
        Verdict::Fatal(m) => error!("S3 flash {} KiB: partition table does not belong to this flash ({m:?})", size / 1024),
    }
    (size, verdict)
}
