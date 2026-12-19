//! Home Assistant discovery of the add-on: the Supervisor learns the hub's
//! address and token (`POST http://supervisor/discovery`, service
//! `zigbee_rs_hub`, listed in the add-on's `discovery`), and Home Assistant
//! offers to set the integration up with them. Only when the Supervisor
//! started the daemon (`SUPERVISOR_TOKEN`), and once the radio's session
//! is up and the coordinator's IEEE address known (the integration's
//! unique ID; at most [`READY_WAIT`] after the start, then anyway). The
//! host is the add-on's host name as the Supervisor knows it (its DNS
//! has it, also for an add-on on the host's network, whose own host name
//! is the host's), else the container's.

use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

/// How long the announcement waits for the coordinator's IEEE address.
pub const READY_WAIT: Duration = Duration::from_secs(90);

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

/// GET `path` of the Supervisor's API; the response's body.
fn get(supervisor_token: &str, path: &str) -> io::Result<String> {
    let mut s = TcpStream::connect(("supervisor", 80))?;
    s.set_read_timeout(Some(Duration::from_secs(10)))?;
    // HTTP/1.0: the body is not chunked.
    write!(
        s,
        "GET {path} HTTP/1.0\r\nHost: supervisor\r\nAuthorization: Bearer {supervisor_token}\r\n\r\n"
    )?;
    let mut resp = String::new();
    s.read_to_string(&mut resp)?;
    match resp.split_once("\r\n\r\n") {
        Some((head, body)) if head.split_whitespace().nth(1) == Some("200") => Ok(body.to_string()),
        _ => Err(io::Error::other(
            resp.lines().next().unwrap_or("no response").to_string(),
        )),
    }
}

/// The add-on's own information (`/addons/self/info`'s `data`), when the
/// Supervisor started the daemon (`SUPERVISOR_TOKEN`) and answers.
pub fn addon_info() -> Option<serde_json::Value> {
    let token = std::env::var("SUPERVISOR_TOKEN").ok()?;
    match get(&token, "/addons/self/info") {
        Ok(body) => parse_info(&body),
        Err(e) => {
            log::warn!("Supervisor: /addons/self/info: {e}");
            None
        }
    }
}

/// `data` of an `/addons/self/info` response.
pub fn parse_info(body: &str) -> Option<serde_json::Value> {
    let mut v: serde_json::Value = serde_json::from_str(body).ok()?;
    Some(v.get_mut("data")?.take()).filter(|d| d.is_object())
}

/// The add-on's host name (the Supervisor's DNS has it).
pub fn addon_hostname(info: &serde_json::Value) -> Option<String> {
    info["hostname"]
        .as_str()
        .filter(|h| !h.is_empty())
        .map(String::from)
}

/// The port the Supervisor's ingress proxy connects to (`ingress_port`,
/// assigned by the Supervisor when the add-on's is 0), when ingress is on.
pub fn ingress_port(info: &serde_json::Value) -> Option<u16> {
    if info["ingress"] != serde_json::Value::Bool(true) {
        return None;
    }
    info["ingress_port"]
        .as_u64()
        .and_then(|p| u16::try_from(p).ok())
        .filter(|p| *p != 0)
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

/// Waits until `ready` holds (polled every `step`) or `wait` passed;
/// whether it held.
fn wait_ready(ready: &dyn Fn() -> bool, wait: Duration, step: Duration) -> bool {
    let until = Instant::now() + wait;
    loop {
        if ready() {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(step);
    }
}

/// Once `ready` holds (or `wait` passed), `post` until it succeeds (at
/// most `tries` times, `retry` apart); whether it did.
fn announce_when(
    ready: &dyn Fn() -> bool,
    wait: Duration,
    tries: u32,
    retry: Duration,
    post: &mut dyn FnMut() -> io::Result<()>,
) -> bool {
    if !wait_ready(ready, wait, Duration::from_millis(250).min(wait)) {
        log::warn!(
            "Home Assistant discovery: the coordinator's IEEE address is not known {} s after the start (is the radio up?); announcing the hub anyway",
            wait.as_secs()
        );
    }
    for attempt in 1..=tries {
        match post() {
            Ok(()) => return true,
            Err(e) => {
                if attempt == 1 || attempt == tries {
                    log::warn!("Home Assistant discovery: {e}");
                }
                if attempt < tries {
                    std::thread::sleep(retry);
                }
            }
        }
    }
    false
}

/// Announces the hub on `port` with `token` in the background, once
/// `ready` (the coordinator's IEEE address is known) or after
/// [`READY_WAIT`]; retried while the Supervisor is not reachable. `info`:
/// [`addon_info`].
pub fn announce(
    port: u16,
    token: String,
    ready: Box<dyn Fn() -> bool + Send>,
    info: Option<&serde_json::Value>,
) {
    let Ok(supervisor_token) = std::env::var("SUPERVISOR_TOKEN") else {
        return;
    };
    let host = info.and_then(addon_hostname).unwrap_or_else(hostname);
    let body = body(&host, port, &token);
    let spawned = std::thread::Builder::new()
        .name("ha-discovery".into())
        .spawn(move || {
            let mut send = || post(&supervisor_token, &body).map(drop);
            if announce_when(&*ready, READY_WAIT, 10, Duration::from_secs(15), &mut send) {
                log::info!("Home Assistant discovery: hub announced as {host}:{port}");
            }
        });
    if let Err(e) = spawned {
        log::warn!("Home Assistant discovery: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn announced_once_the_coordinator_is_known() {
        let known = Arc::new(AtomicBool::new(false));
        let ready = {
            let k = known.clone();
            move || k.load(Ordering::SeqCst)
        };
        let setter = {
            let k = known.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(400));
                k.store(true, Ordering::SeqCst);
            })
        };
        let t0 = Instant::now();
        let mut posted = None;
        let mut post = || {
            posted = Some(known.load(Ordering::SeqCst));
            Ok(())
        };
        let ms = Duration::from_millis;
        assert!(announce_when(
            &ready,
            Duration::from_secs(10),
            3,
            ms(10),
            &mut post
        ));
        assert_eq!(posted, Some(true), "not before the IEEE address");
        assert!(t0.elapsed() >= ms(400) && t0.elapsed() < Duration::from_secs(5));
        setter.join().unwrap();
    }

    #[test]
    fn the_supervisors_host_name_and_ingress_port() {
        let info = parse_info(
            r#"{"result": "ok", "data": {"name": "zigbee-rs hub", "hostname": "a0d7b954-zigbee-rs-hub",
                "host_network": true, "ingress": true, "ingress_port": 63210}}"#,
        )
        .unwrap();
        assert_eq!(
            addon_hostname(&info).as_deref(),
            Some("a0d7b954-zigbee-rs-hub")
        );
        assert_eq!(ingress_port(&info), Some(63210));
        let none =
            parse_info(r#"{"result": "ok", "data": {"ingress": false, "ingress_port": 8080}}"#)
                .unwrap();
        assert_eq!((addon_hostname(&none), ingress_port(&none)), (None, None));
        assert!(parse_info("<html>").is_none());
        assert!(parse_info(r#"{"result": "error"}"#).is_none());
    }

    #[test]
    fn announced_anyway_after_the_wait_and_retried() {
        let ms = Duration::from_millis;
        let t0 = Instant::now();
        let mut tries = 0;
        let mut post = || {
            tries += 1;
            if tries < 3 {
                Err(io::Error::other("supervisor not reachable"))
            } else {
                Ok(())
            }
        };
        assert!(announce_when(&|| false, ms(300), 5, ms(10), &mut post));
        assert_eq!(tries, 3);
        assert!(t0.elapsed() >= ms(300));
        let mut post = || Err(io::Error::other("down"));
        assert!(!announce_when(&|| true, ms(300), 2, ms(10), &mut post));
    }
}
