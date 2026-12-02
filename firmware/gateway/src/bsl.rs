//! A TI radio's ROM serial bootloader (CC2652P7 on the HMG-01 Plus;
//! `hub_core::tibsl`, `profile::NcpLoader::TiRom`): `ncp bsl` on the
//! console borrows the NCP UART from the hub's backend, resets the radio
//! with its backdoor pin held, syncs with the bootloader, reads the chip's
//! identity (chip ID, flash size, wafer ID, IEEE address) and resets it
//! back into its firmware. Read only: nothing is erased or written. The
//! ZRHP session resumes after the radio's restart, as after any NCP reset.
//!
//! Flashing a new NCP image through it (streamed from a client, the
//! sector holding the CCFG written last so an interrupted update always
//! leaves a bootloader to come back to) is the next step
//! (`docs/lite-edition.md`, "Radio firmware").

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use hub_core::tibsl::{self, ChipInfo, Packet, Reply, reg};
use log::{info, warn};
use serde_json::{Value as J, json};

use crate::{lines, uart};

/// The bootloader has the radio now.
static BUSY: AtomicBool = AtomicBool::new(false);
/// The last identification (or why it failed).
static LAST: Mutex<Option<Result<ChipInfo, String>>> = Mutex::new(None);

/// While the bootloader has the radio: the NCP watchdog must not reset it.
pub fn hold() -> Option<&'static str> {
    BUSY.load(Ordering::Relaxed).then_some("the radio's ROM bootloader is in use (ncp bsl)")
}

/// The bootloader's rate (automatic detection; the CC2652P7 NCP's own).
const BAUD: u32 = 115_200;
/// One reply's wait.
const REPLY: Duration = Duration::from_millis(500);

/// Bytes until `parse` finds a reply.
fn read_reply<T>(buf: &mut Vec<u8>, mut parse: impl FnMut(&[u8]) -> Option<T>) -> Result<T, String> {
    let t0 = Instant::now();
    let mut chunk = [0u8; 64];
    loop {
        if let Some(r) = parse(buf) {
            return Ok(r);
        }
        let left = REPLY.saturating_sub(t0.elapsed());
        if left.is_zero() {
            return Err(format!("no reply ({} bytes: {:02x?})", buf.len(), &buf[..buf.len().min(16)]));
        }
        let n = uart::read(&mut chunk, left.as_millis() as u32).map_err(|e| e.to_string())?;
        buf.extend_from_slice(&chunk[..n]);
    }
}

fn ack(buf: &mut Vec<u8>) -> Result<(), String> {
    let r = read_reply(buf, |b| match tibsl::parse_ack(b) {
        Reply::Incomplete => None,
        Reply::Ack { used } => Some(Ok(used)),
        Reply::Nack { .. } => Some(Err("NACK".to_string())),
        _ => Some(Err(format!("unexpected bytes {:02x?}", &b[..b.len().min(16)]))),
    })??;
    buf.drain(..r);
    Ok(())
}

/// A command and its reply packet's data (acknowledged).
fn call(p: &Packet) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    uart::write_all(p.as_bytes()).map_err(|e| e.to_string())?;
    ack(&mut buf)?;
    let data = read_reply(&mut buf, |b| match tibsl::parse_data(b) {
        Reply::Incomplete => None,
        Reply::Data { data, .. } => Some(Ok(data.to_vec())),
        _ => Some(Err(format!("bad reply packet {:02x?}", &b[..b.len().min(16)]))),
    })??;
    uart::write_all(&tibsl::ACK_REPLY).map_err(|e| e.to_string())?;
    Ok(data)
}

fn read_word(addr: u32) -> Result<u32, String> {
    let d = call(&Packet::memory_read(addr, 1))?;
    tibsl::word(&d, 0).ok_or_else(|| format!("short read at 0x{addr:08X}"))
}

/// Sync with the bootloader and read the chip's identity.
fn identify() -> Result<ChipInfo, String> {
    let mut synced = Err(String::new());
    for _ in 0..3 {
        uart::flush_input();
        uart::write_all(&tibsl::SYNC).map_err(|e| e.to_string())?;
        synced = ack(&mut Vec::new());
        if synced.is_ok() {
            break;
        }
    }
    synced.map_err(|e| format!("the bootloader did not answer the sync: {e}"))?;
    let id = call(&Packet::get_chip_id())?;
    let flash = read_word(reg::FLASH_SIZE)?;
    let device = read_word(reg::ICEPICK_DEVICE_ID)?;
    let user = read_word(reg::USER_ID)?;
    let ieee = call(&Packet::memory_read(reg::IEEE_PRIMARY, 2))?;
    let (lo, hi) = (tibsl::word(&ieee, 0), tibsl::word(&ieee, 1));
    ChipInfo::new(&id, flash, device, user, lo.unwrap_or(0), hi.unwrap_or(0)).ok_or_else(|| format!("chip ID reply {id:02x?}"))
}

fn text(i: &ChipInfo) -> String {
    format!(
        "chip ID 0x{:08X}, wafer 0x{:04X} rev {}, user ID 0x{:08X}, flash {} KiB ({}), IEEE {}",
        i.chip_id,
        i.wafer_id(),
        i.revision(),
        i.user_id,
        i.flash / 1024,
        i.family(),
        i.ieee.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":")
    )
}

/// `ncp bsl` on the console.
pub fn probe() -> String {
    if BUSY.swap(true, Ordering::AcqRel) {
        return "busy\r\n".into();
    }
    let lease = match uart::lease() {
        Ok(l) => l,
        Err(u) => {
            BUSY.store(false, Ordering::Release);
            return format!("the NCP UART is in use ({u:?})\r\n");
        }
    };
    let before = uart::baud();
    uart::set_baud(BAUD);
    let result = lines::enter_bootloader().map_err(str::to_string).and_then(|()| {
        // The boot ROM starts its bootloader within milliseconds.
        std::thread::sleep(Duration::from_millis(50));
        identify()
    });
    // Back into the NCP firmware, the UART to the backend.
    lines::reset_to_app();
    uart::set_baud(before);
    lease.give_back();
    BUSY.store(false, Ordering::Release);
    let reply = match &result {
        Ok(i) => {
            info!("ncp bsl: {}", text(i));
            format!("TI ROM bootloader: {}\r\nthe radio was reset into its firmware\r\n", text(i))
        }
        Err(e) => {
            warn!("ncp bsl: {e}");
            format!("TI ROM bootloader: {e}\r\nthe radio was reset into its firmware\r\n")
        }
    };
    *LAST.lock().unwrap() = Some(result);
    reply
}

/// `hub/system` `ncp_bsl`: the last `ncp bsl`.
pub fn status_json() -> J {
    match &*LAST.lock().unwrap() {
        None => J::Null,
        Some(Ok(i)) => json!({
            "chip_id": format!("0x{:08X}", i.chip_id),
            "wafer_id": format!("0x{:04X}", i.wafer_id()),
            "revision": i.revision(),
            "flash_kib": i.flash / 1024,
            "ieee": i.ieee.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":"),
        }),
        Some(Err(e)) => json!({"error": e}),
    }
}
