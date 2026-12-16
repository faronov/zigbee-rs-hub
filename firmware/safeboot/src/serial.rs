//! Upload over the USB console (the S3's USB-Serial-JTAG, the port esptool
//! uses), with physical access as the only authorization:
//! `UPLOAD <size> [<sha256 hex>]\n`, the answer `READY\n`, then the image;
//! the answer `OK <version>\n` (the hub boots) or `ERR <reason>\n`. Log
//! lines (`safeboot …`) share the port: `tools/safeboot-upload.py` skips
//! them.

use esp_idf_svc::sys;
use log::{info, warn};

use crate::slot::Writer;
use crate::state::{Phase, ST};

fn read(buf: &mut [u8], ms: u32) -> usize {
    let n = unsafe { sys::usb_serial_jtag_read_bytes(buf.as_mut_ptr().cast(), buf.len() as u32, ms) };
    n.max(0) as usize
}

fn write(s: &str) {
    unsafe { sys::usb_serial_jtag_write_bytes(s.as_ptr().cast(), s.len(), 100) };
}

fn line() -> String {
    let mut l = Vec::new();
    let mut c = [0u8; 1];
    loop {
        if read(&mut c, 1000) == 1 {
            match c[0] {
                b'\n' => return String::from_utf8_lossy(&l).trim().to_string(),
                b'\r' => {}
                b if l.len() < 200 => l.push(b),
                _ => l.clear(),
            }
        }
    }
}

fn upload(size: u32, sha: Option<[u8; 32]>) -> Result<String, String> {
    {
        let mut s = ST.lock().unwrap();
        if s.busy() {
            return Err(format!("busy: {}", s.message));
        }
        s.client(true);
        s.total = size;
        s.done = 0;
        s.release = None;
        s.signature = Some("unauthenticated");
        s.set(Phase::Writing, "receiving an upload on the USB console (unauthenticated: not a signed release)");
    }
    write("READY\n");
    let mut w = Writer::new(Some(size), sha);
    let mut buf = vec![0u8; 4096];
    while w.written() < size {
        let want = ((size - w.written()) as usize).min(buf.len());
        let mut fill = 0;
        while fill < want {
            let n = read(&mut buf[fill..want], 5000);
            if n == 0 {
                return Err(format!("nothing for 5 s after {} of {size} B", w.written() as usize + fill));
            }
            fill += n;
        }
        w.write(&buf[..fill]).map_err(|r| r.message)?;
        ST.lock().unwrap().done = w.written();
    }
    w.finish().map_err(|r| r.message)
}

/// Starts the console reader.
pub fn start() {
    let mut cfg = sys::usb_serial_jtag_driver_config_t { tx_buffer_size: 1024, rx_buffer_size: 4096 };
    if unsafe { sys::usb_serial_jtag_driver_install(&mut cfg) } != sys::ESP_OK {
        warn!("USB console: no driver");
        return;
    }
    // The console's own writes (the log) through the driver too, where the
    // console is this port (on the Egony S3-MG21 it is UART0: the log stays
    // there, the upload is here).
    #[cfg(esp_idf_esp_console_usb_serial_jtag)]
    unsafe { sys::esp_vfs_usb_serial_jtag_use_driver() };
    let spawned = std::thread::Builder::new().stack_size(6144).spawn(|| {
        loop {
            let l = line();
            let mut it = l.split_whitespace();
            if it.next() != Some("UPLOAD") {
                continue;
            }
            let Some(size) = it.next().and_then(|s| s.parse::<u32>().ok()).filter(|n| *n >= 1024) else {
                write("ERR size\n");
                continue;
            };
            let sha = it.next().and_then(hub_update::unhex32);
            info!("USB console: upload of {size} B");
            match upload(size, sha) {
                Ok(v) => match crate::boot_app(&format!("{v} uploaded on the USB console")) {
                    Ok(()) => write(&format!("OK {v}\n")),
                    Err(e) => write(&format!("ERR {v} written, not selected: {e}\n")),
                },
                Err(e) => {
                    warn!("USB console upload: {e}");
                    ST.lock().unwrap().set(Phase::Failed, &e);
                    write(&format!("ERR {e}\n"));
                }
            }
        }
    });
    if let Err(e) = spawned {
        warn!("USB console: {e}");
    }
}
