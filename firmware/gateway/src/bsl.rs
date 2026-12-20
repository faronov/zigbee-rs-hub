//! A TI radio's ROM serial bootloader (the HMG-01 Plus's CC2652P7, the
//! Zigbee Bridge Pro's CC2652P1F, the Dongle-MP10's CC2674P10 with its
//! family's registers; `hub_core::tibsl`,
//! `profile::NcpLoader::TiRom`): the NCP UART as the bootloader's port
//! ([`UartPort`]), and `ncp bsl` on the console, which borrows the UART
//! from the hub's backend, resets the radio with its backdoor pin held,
//! syncs with the bootloader, reads the chip's identity (chip ID, flash
//! size, wafer ID, IEEE address) and resets it back into its firmware.
//! Read only; the backend's session resumes after the radio's restart, as
//! after any NCP reset. Flashing the radio through it is
//! [`crate::tiflash`].

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use hub_core::tibsl::{self, Bsl, ChipInfo, PortError};
use log::{info, warn};
use hub_devices::json;
use serde_json::Value as J;

use crate::{lines, uart};

/// The bootloader has the radio now (`ncp bsl`, a flash).
static BUSY: AtomicBool = AtomicBool::new(false);
/// The last identification (or why it failed).
static LAST: Mutex<Option<Result<ChipInfo, String>>> = Mutex::new(None);

/// While the bootloader has the radio: the NCP watchdog must not reset it.
pub fn hold() -> Option<&'static str> {
    BUSY.load(Ordering::Relaxed).then_some("the radio's ROM bootloader is in use")
}

/// Takes the bootloader for a user (false: in use).
pub(crate) fn take() -> bool {
    !BUSY.swap(true, Ordering::AcqRel)
}

/// Gives it back.
pub(crate) fn give() {
    BUSY.store(false, Ordering::Release);
}

/// Keeps an identification for `hub/system` `ncp_bsl`.
pub(crate) fn remember(r: Result<ChipInfo, String>) {
    *LAST.lock().unwrap() = Some(r);
}

/// The bootloader's rate (automatic detection; the radios' own).
pub(crate) const BAUD: u32 = 115_200;

/// The NCP UART as the bootloader's port (the caller holds a lease).
pub(crate) struct UartPort;

impl tibsl::Port for UartPort {
    fn write(&mut self, data: &[u8]) -> Result<(), PortError> {
        uart::write_all(data).map_err(|_| PortError("write failed"))
    }
    fn read(&mut self, buf: &mut [u8], timeout_ms: u32) -> Result<usize, PortError> {
        uart::read(buf, timeout_ms).map_err(|_| PortError("read failed"))
    }
    fn discard_input(&mut self) {
        uart::flush_input();
    }
}

/// Sync with the bootloader and read the chip's identity.
fn identify() -> Result<ChipInfo, String> {
    let mut port = UartPort;
    let mut b = Bsl::new(&mut port);
    b.sync(3).map_err(|e| e.to_string())?;
    b.identify(crate::tiflash::family()).map_err(|e| e.to_string())
}

pub(crate) fn text(i: &ChipInfo) -> String {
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
    if !take() {
        return "busy (the radio's bootloader is in use: a flash)\r\n".into();
    }
    let lease = match uart::lease() {
        Ok(l) => l,
        Err(u) => {
            give();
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
    give();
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

/// The radio's chip as the last identification found it.
pub fn chip_name() -> String {
    // The CC2652 boards' name as before the CC13x4/CC26x4 (API clients show it).
    let family = match crate::tiflash::family() {
        tibsl::Family::Cc26x2 => "CC26xx/CC13xx",
        f => f.name(),
    };
    match &*LAST.lock().unwrap() {
        Some(Ok(i)) => format!("{family}, {} KiB", i.flash / 1024),
        _ => family.into(),
    }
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
