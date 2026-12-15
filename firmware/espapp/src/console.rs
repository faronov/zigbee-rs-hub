//! A line console for the images whose console is ESP-IDF's
//! USB-Serial-JTAG (the ESP32-S31's, firmware/s31hub): input read from
//! the USB-Serial-JTAG driver, local echo and line editing, output and
//! logs through stdout on the same driver, one command per line; and the
//! commands every hub console has, worded as the other consoles word them
//! (firmware/hub, firmware/gateway):
//!
//! - `token`: the API token, printed on the console on request only (never
//!   logged);
//! - `link confirm`: the API token to the client waiting for it
//!   (`hub/link/start`), as the board's button held 3–10 s.
//!
//! - `api <json>`: one request of the hub's API ([`api`]; the gateways'
//!   and the S3 hub's consoles, the S31's has its own).
//!
//! The firmware keeps its own commands ([`run`]'s `command`) and answers
//! these with [`common`] first. The other consoles still have their own
//! copies (their images keep their bytes); they can move onto this module.

/// The commands every hub console has (`token`, `link confirm`); `token`:
/// the stored API token (`None`: none yet). `None` for any other command.
pub fn common(words: &[&str], token: impl FnOnce() -> Option<String>) -> Option<String> {
    Some(match words {
        ["token"] => match token() {
            Some(t) => format!("API token: {t}\r\n"),
            None => "no token yet (generated when the hub starts)\r\n".into(),
        },
        ["link", "confirm"] => {
            if crate::setup::link_confirm() {
                "the waiting client gets the API token\r\n".into()
            } else {
                "nothing to confirm (no client waits for the API token, or two asked at once)\r\n".into()
            }
        }
        _ => return None,
    })
}

/// The help lines of [`common`]'s commands.
pub const COMMON_HELP: &str = "\
  token                the API token (WebSocket API, web UI, Home Assistant)\r
  link confirm         give the API token to the client waiting for it\r
                       (hub/link/start; as the button held 3-10 s)\r
";

/// `api <json>` (the words joined again with single spaces: the console
/// splits at whitespace): one request of the hub's API in a trusted
/// session, the console's owner trust (`token` prints the API token); its
/// result frame is printed as the hub renders it, a list piece by piece
/// (`hub_app::local::Local::stream`) through `out` (the console's
/// writer). For what the web UI cannot do now, e.g. removing a stuck
/// device.
#[inline(never)]
pub fn api(app: Option<&hub_app::App>, words: &[&str], out: &mut dyn FnMut(&str)) -> String {
    let Some(app) = app else {
        return "api: the hub is not running\r\n".into();
    };
    let timeout = std::time::Duration::from_secs(60);
    match crate::local::Local::open(app).and_then(|mut l| l.stream(&words.join(" "), timeout, out)) {
        Ok(()) => "\r\n".into(),
        Err(e) => format!("api: {e}\r\n"),
    }
}

/// The help lines of [`api`].
pub const API_HELP: &str = "\
  api <json>           one WebSocket API request, e.g. {\"type\":\"devices/list\"},\r
                       {\"type\":\"devices/remove\",\"device\":\"<id>\",\"force\":true}\r
";

/// Writes `s` to the console (stdout: the USB-Serial-JTAG driver once
/// [`run`] installed it on the Xtensa images; the default VFS on the S31).
pub fn reply(s: &str) {
    use std::io::Write;
    let mut out = std::io::stdout();
    let _ = out.write_all(s.as_bytes());
    let _ = out.flush();
}

/// One byte of input into `line`: a whole line goes to `command` (its
/// answer is written, then the prompt).
#[cfg(esp_idf_esp_console_usb_serial_jtag)]
fn key(line: &mut Vec<u8>, c: u8, command: &mut dyn FnMut(&[&str]) -> String) {
    match c {
        b'\r' | b'\n' => {
            reply("\r\n");
            let text = String::from_utf8_lossy(line).into_owned();
            line.clear();
            let words: Vec<&str> = text.split_whitespace().collect();
            reply(&command(&words));
            reply("> ");
        }
        0x08 | 0x7F => {
            if line.pop().is_some() {
                reply("\x08 \x08");
            }
        }
        c if (0x20..0x7F).contains(&c) && line.len() < 256 => {
            line.push(c);
            reply(core::str::from_utf8(&[c]).unwrap_or(""));
        }
        _ => {}
    }
}

/// ESP32-S31 (the only RISC-V image): reads lines for `command` for good by
/// polling the USB-Serial-JTAG RX FIFO, without the driver and without an
/// interrupt.
///
/// - **Why no driver.** Installing it (`usb_serial_jtag_driver_install`, as
///   the Xtensa images do below) put CPU0 into an interrupt storm on the S31
///   (ESP-IDF v6.1.1, chip revision v0.0): the interrupt watchdog reset the
///   board on every boot, in `_interrupt_handler`, right after the console
///   thread's `esp_intr_alloc`.
/// - **Why not the VFS.** Without the driver, ESP-IDF v6.1.1's VFS cannot
///   read in non-blocking mode (`usb_serial_jtag_get_read_bytes_available`
///   only counts the driver's ring buffer, so every read returns nothing),
///   and its blocking read busy-waits.
/// - **What it does instead.** Like the VFS's own no-driver path
///   (`usb_serial_jtag_ll_read_rxfifo`), it reads `EP1` while
///   `EP1_CONF.SERIAL_OUT_EP_DATA_AVAIL` is set (ESP-IDF v6.1.1
///   `soc/esp32s31/register/soc/usb_serial_jtag_reg.h`, base
///   `DR_REG_USB_SERIAL_JTAG_BASE` from `reg_base.h`), sleeping 20 ms when the
///   FIFO is empty. Output keeps going through the default VFS.
#[cfg(all(esp_idf_esp_console_usb_serial_jtag, target_arch = "riscv32"))]
pub fn run(banner: &str, mut command: impl FnMut(&[&str]) -> String) {
    #[cfg(not(esp32c5))] const USB_SERIAL_JTAG_BASE: usize = 0x2039_1000; #[cfg(esp32c5)] const USB_SERIAL_JTAG_BASE: usize = 0x6000_F000;
    const EP1: *const u32 = USB_SERIAL_JTAG_BASE as *const u32;
    const EP1_CONF: *const u32 = (USB_SERIAL_JTAG_BASE + 0x4) as *const u32;
    const SERIAL_OUT_EP_DATA_AVAIL: u32 = 1 << 2;
    reply(&format!("\r\n{banner} (`help`)\r\n> "));
    let mut line = Vec::new();
    loop {
        // SAFETY: word registers of the S31's USB-Serial-JTAG block, read
        // volatile; reading EP1 pops one received byte. This thread is the
        // only reader (no driver is installed).
        let byte = unsafe {
            (EP1_CONF.read_volatile() & SERIAL_OUT_EP_DATA_AVAIL != 0)
                .then(|| (EP1.read_volatile() & 0xff) as u8)
        };
        match byte {
            Some(c) => key(&mut line, c, &mut command),
            None => std::thread::sleep(std::time::Duration::from_millis(20)),
        }
    }
}

/// Installs the USB-Serial-JTAG driver (stdout and the log through it),
/// then reads lines for `command` for good (on the calling thread). Without
/// the driver: logs why and returns.
#[cfg(all(esp_idf_esp_console_usb_serial_jtag, not(target_arch = "riscv32")))]
pub fn run(banner: &str, mut command: impl FnMut(&[&str]) -> String) {
    use esp_idf_svc::sys;
    let mut cfg = sys::usb_serial_jtag_driver_config_t { tx_buffer_size: 1024, rx_buffer_size: 512 };
    if unsafe { sys::usb_serial_jtag_driver_install(&mut cfg) } != sys::ESP_OK {
        log::warn!("console: no USB-Serial-JTAG driver: no console input");
        return;
    }
    // The console's writes (the log among them) through the driver too.
    #[cfg(esp_idf_version_at_least_6_0_0)]
    unsafe {
        sys::usb_serial_jtag_vfs_use_driver()
    };
    #[cfg(not(esp_idf_version_at_least_6_0_0))]
    unsafe {
        sys::esp_vfs_usb_serial_jtag_use_driver()
    };
    reply(&format!("\r\n{banner} (`help`)\r\n> "));
    let mut line = Vec::new();
    let mut b = [0u8; 1];
    loop {
        // Waits up to 1 s.
        if unsafe { sys::usb_serial_jtag_read_bytes(b.as_mut_ptr().cast(), 1, 1000) } == 1 {
            key(&mut line, b[0], &mut command);
        }
    }
}
