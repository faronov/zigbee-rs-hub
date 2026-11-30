//! Home Assistant discovery of the add-on: the Supervisor learns the hub's
//! address and token (`POST http://supervisor/discovery`, service
//! `zigbee_rs_hub`, listed in the add-on's `discovery`), and Home Assistant
//! offers to set the integration up with them. Only when the Supervisor
//! started the daemon (`SUPERVISOR_TOKEN`).

use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use serde_json::json;

/// The discovery service (the integration's domain).
pub const SERVICE: &str = "zigbee_rs_hub";

fn hostname() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: gethostname writes at most `len` bytes into the buffer.
    if unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } != 0 {
        return String::new();
    }
    let n = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

/// The request's body.
pub fn body(host: &str, port: u16, token: &str) -> String {
    json!({"service": SERVICE, "config": {"host": host, "port": port, "path": "/api", "token": token}}).to_string()
}

fn post(supervisor_token: &str, body: &str) -> io::Result<String> {
    let mut s = TcpStream::connect(("supervisor", 80))?;
    s.set_read_timeout(Some(Duration::from_secs(10)))?;
    write!(
        s,
        "POST /discovery HTTP/1.1\r\nHost: supervisor\r\nAuthorization: Bearer {supervisor_token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )?;
    let mut resp = String::new();
    s.read_to_string(&mut resp)?;
    let status = resp.split_whitespace().nth(1).unwrap_or("");
    if status == "200" {
        Ok(resp)
    } else {
        Err(io::Error::other(format!(
            "HTTP {status}: {}",
            resp.split("\r\n\r\n").nth(1).unwrap_or("").trim()
        )))
    }
}

/// Announces the hub on `port` with `token` (in the background, retried
/// while the Supervisor is not reachable).
pub fn announce(port: u16, token: String) {
    let Ok(supervisor_token) = std::env::var("SUPERVISOR_TOKEN") else {
        return;
    };
    let host = hostname();
    let body = body(&host, port, &token);
    let spawned = std::thread::Builder::new()
        .name("ha-discovery".into())
        .spawn(move || {
            for attempt in 1..=10 {
                match post(&supervisor_token, &body) {
                    Ok(_) => {
                        log::info!("Home Assistant discovery: hub announced as {host}:{port}");
                        return;
                    }
                    Err(e) => {
                        if attempt == 1 || attempt == 10 {
                            log::warn!("Home Assistant discovery: {e}");
                        }
                        std::thread::sleep(Duration::from_secs(15));
                    }
                }
            }
        });
    if let Err(e) = spawned {
        log::warn!("Home Assistant discovery: {e}");
    }
}
