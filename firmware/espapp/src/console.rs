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

/// Writes `s` to the console (stdout: the USB-Serial-JTAG driver once
/// [`run`] installed it).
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

/// Installs the USB-Serial-JTAG driver (stdout and the log through it),
/// then reads lines for `command` for good (on the calling thread). Without
/// the driver: logs why and returns.
#[cfg(esp_idf_esp_console_usb_serial_jtag)]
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
