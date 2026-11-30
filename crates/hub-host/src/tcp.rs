//! A remote radio behind a serial-over-TCP bridge (ESPHome
//! `stream_server`, XZG/ZigStar firmware such as the SLZB-06's, Tasmota):
//! `tcp://host:port`, port 6638 by default, raw bytes.
//!
//! A minimal client until the `hub-link` crate (branch `tcp-radio`) lands;
//! TODO(tcp-radio): replace with `hub_link::TcpLink` and
//! `Backend::remote`, which also report the link in `network/info`.
//!
//! A thread connects (timeout, `TCP_NODELAY`, a write timeout, TCP
//! keepalive: a bridge gone silent is dropped after 5 + 2 × 3 s) and
//! connects again after a failure or a drop: at once after a connection
//! that lasted ([`STABLE`] with bytes from the radio), else with a growing
//! delay (a bridge that accepts and closes at once, or a radio that never
//! answers, is not hammered; the log names every tenth). A drop is a
//! silent NCP, never an error: reads time out empty and writes are
//! discarded until the link is back, so the backend's own link layer
//! (ZRHP's ARQ and session resume, ASH's acknowledgements and resets)
//! recovers the way it does after an NCP reset. There is no hardware reset
//! over TCP. A `….local` host the system's resolver does not know is asked
//! by multicast DNS ([`crate::mdns`]: the static binaries' resolver has
//! none).

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use hub_ncp::transport::{Line, PortRx, PortTx};

/// Connect timeout.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// A bridge that takes no bytes for this long is dropped.
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// Reconnect delays.
const RETRY_MIN: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(30);
/// A connection that lasted this long, with bytes from the radio, is
/// followed by an attempt at once; a shorter one by the growing delay.
pub const STABLE: Duration = Duration::from_secs(10);
/// TCP keepalive: idle time, interval and count of unanswered probes.
const KEEPALIVE: (Duration, Duration, u32) = (Duration::from_secs(5), Duration::from_secs(2), 3);
/// How long a `….local` name is asked by multicast DNS.
const MDNS_TIMEOUT: Duration = Duration::from_secs(2);

struct Shared {
    addr: String,
    /// The connection and its generation (counts connections).
    conn: Mutex<(Option<TcpStream>, u32)>,
    /// Signalled when the connection is lost (the connector) or made
    /// (readers waiting for it).
    changed: Condvar,
    stop: AtomicBool,
    connects: AtomicU32,
    /// Bytes arrived on the current connection.
    heard: AtomicBool,
    /// Why the last connection ended.
    lost_why: Mutex<String>,
}

impl Shared {
    fn drop_conn(&self, generation: u32, why: &dyn std::fmt::Display) {
        let mut c = self.conn.lock().unwrap();
        if c.1 == generation && c.0.is_some() {
            *self.lost_why.lock().unwrap() = why.to_string();
            if let Some(s) = c.0.take() {
                let _ = s.shutdown(std::net::Shutdown::Both);
            }
            self.changed.notify_all();
        }
    }

    /// The current connection's handle for one side, if connected.
    fn current(&self) -> Option<(TcpStream, u32)> {
        let c = self.conn.lock().unwrap();
        let s = c.0.as_ref()?.try_clone().ok()?;
        Some((s, c.1))
    }
}

/// The remote radio's link (see the module docs).
#[derive(Clone)]
pub struct TcpRadio(Arc<Shared>);

impl TcpRadio {
    /// Starts connecting to `addr` (`host:port`).
    pub fn start(addr: &str) -> io::Result<TcpRadio> {
        let shared = Arc::new(Shared {
            addr: addr.to_string(),
            conn: Mutex::new((None, 0)),
            changed: Condvar::new(),
            stop: AtomicBool::new(false),
            connects: AtomicU32::new(0),
            heard: AtomicBool::new(false),
            lost_why: Mutex::new(String::new()),
        });
        let s = shared.clone();
        thread::Builder::new()
            .name("tcp-radio".into())
            .spawn(move || connector(&s))?;
        Ok(TcpRadio(shared))
    }

    /// `host:port`.
    pub fn addr(&self) -> &str {
        &self.0.addr
    }

    /// Whether the bridge is connected now.
    pub fn connected(&self) -> bool {
        self.0.conn.lock().unwrap().0.is_some()
    }

    /// Connections made so far.
    pub fn connects(&self) -> u32 {
        self.0.connects.load(Ordering::Relaxed)
    }

    /// Waits up to `timeout` for a connection.
    pub fn wait_connected(&self, timeout: Duration) -> bool {
        let c = self.0.conn.lock().unwrap();
        let (c, _) = self
            .0
            .changed
            .wait_timeout_while(c, timeout, |c| c.0.is_none())
            .unwrap();
        c.0.is_some()
    }

    /// A backend's end of the link (one per user: each keeps its own
    /// handle on the connection).
    pub fn port(&self) -> TcpPort {
        TcpPort {
            link: self.0.clone(),
            rx: None,
        }
    }

    /// Stops reconnecting and closes the connection.
    pub fn stop(&self) {
        self.0.stop.store(true, Ordering::Relaxed);
        let mut c = self.0.conn.lock().unwrap();
        if let Some(s) = c.0.take() {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
        self.0.changed.notify_all();
    }
}

/// The addresses of `addr` (`host:port`) by the system's resolver; a
/// `….local` host it does not know, by multicast DNS (the static binaries'
/// resolver has none; Home Assistant's DNS answers `.local` names for its
/// add-ons).
fn resolve(addr: &str) -> io::Result<Vec<SocketAddr>> {
    let err = match addr.to_socket_addrs() {
        Ok(a) => {
            let all: Vec<SocketAddr> = a.collect();
            if !all.is_empty() {
                return Ok(all);
            }
            io::Error::new(io::ErrorKind::NotFound, "no address")
        }
        Err(e) => e,
    };
    let Some((host, port)) = addr
        .rsplit_once(':')
        .filter(|(h, _)| crate::mdns::is_local(h))
    else {
        return Err(err);
    };
    let port: u16 = port
        .parse()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "a bad port"))?;
    match crate::mdns::resolve_v4(host, MDNS_TIMEOUT) {
        Ok(found) => {
            log::debug!("{host}: {found:?} (multicast DNS)");
            Ok(found
                .into_iter()
                .map(|a| SocketAddr::from((a, port)))
                .collect())
        }
        Err(m) => Err(io::Error::new(
            err.kind(),
            format!("{err}; {m} (name the bridge by its IP address)"),
        )),
    }
}

fn connect(addr: &str) -> io::Result<TcpStream> {
    let mut last = io::Error::new(io::ErrorKind::NotFound, "no address");
    for a in resolve(addr)? {
        match TcpStream::connect_timeout(&a, CONNECT_TIMEOUT) {
            Ok(s) => {
                s.set_nodelay(true)?;
                s.set_write_timeout(Some(WRITE_TIMEOUT))?;
                if let Err(e) = keepalive(&s) {
                    log::warn!("remote radio {addr}: keepalive: {e}");
                }
                return Ok(s);
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// TCP keepalive ([`KEEPALIVE`]): a bridge that lost power or its Wi-Fi is
/// noticed in seconds, not at the next write.
#[cfg(unix)]
fn keepalive(s: &TcpStream) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    fn set(fd: libc::c_int, level: libc::c_int, name: libc::c_int, value: u32) -> io::Result<()> {
        let v = value.min(i32::MAX as u32) as libc::c_int;
        // SAFETY: a valid socket descriptor and a c_int option value.
        let r = unsafe {
            libc::setsockopt(
                fd,
                level,
                name,
                (&v as *const libc::c_int).cast(),
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            )
        };
        if r == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
    let fd = s.as_raw_fd();
    let (idle, interval, count) = KEEPALIVE;
    set(fd, libc::SOL_SOCKET, libc::SO_KEEPALIVE, 1)?;
    #[cfg(target_vendor = "apple")]
    set(
        fd,
        libc::IPPROTO_TCP,
        libc::TCP_KEEPALIVE,
        idle.as_secs() as u32,
    )?;
    #[cfg(not(target_vendor = "apple"))]
    set(
        fd,
        libc::IPPROTO_TCP,
        libc::TCP_KEEPIDLE,
        idle.as_secs() as u32,
    )?;
    set(
        fd,
        libc::IPPROTO_TCP,
        libc::TCP_KEEPINTVL,
        interval.as_secs() as u32,
    )?;
    set(fd, libc::IPPROTO_TCP, libc::TCP_KEEPCNT, count)
}

#[cfg(not(unix))]
fn keepalive(_: &TcpStream) -> io::Result<()> {
    Ok(())
}

/// Waits `delay` unless the link stops first.
fn pause(s: &Shared, delay: Duration) {
    let c = s.conn.lock().unwrap();
    let _ = s
        .changed
        .wait_timeout_while(c, delay, |_| !s.stop.load(Ordering::Relaxed))
        .unwrap();
}

fn connector(s: &Shared) {
    let mut delay = RETRY_MIN;
    let mut failures = 0u32;
    // Connections in a row that did not last (see `STABLE`).
    let mut short = 0u32;
    while !s.stop.load(Ordering::Relaxed) {
        match connect(&s.addr) {
            Ok(stream) => {
                let mut c = s.conn.lock().unwrap();
                if s.stop.load(Ordering::Relaxed) {
                    return;
                }
                c.1 = c.1.wrapping_add(1);
                c.0 = Some(stream);
                s.heard.store(false, Ordering::Relaxed);
                s.connects.fetch_add(1, Ordering::Relaxed);
                if short == 0 {
                    log::info!("remote radio {}: connected", s.addr);
                } else {
                    log::debug!("remote radio {}: connected", s.addr);
                }
                failures = 0;
                s.changed.notify_all();
                let since = Instant::now();
                // Until the connection is lost.
                let c = s
                    .changed
                    .wait_while(c, |c| c.0.is_some() && !s.stop.load(Ordering::Relaxed))
                    .unwrap();
                drop(c);
                if s.stop.load(Ordering::Relaxed) {
                    return;
                }
                let lasted = since.elapsed();
                let why = s.lost_why.lock().unwrap().clone();
                if lasted >= STABLE && s.heard.load(Ordering::Relaxed) {
                    log::warn!(
                        "remote radio {}: connection lost ({why}) after {} s",
                        s.addr,
                        lasted.as_secs()
                    );
                    short = 0;
                    delay = RETRY_MIN;
                    continue;
                }
                short += 1;
                // The first, then every tenth: a bridge that accepts and
                // closes at once fills no log.
                if short == 1 || short.is_multiple_of(10) {
                    log::warn!(
                        "remote radio {}: connection lost ({why}) after {:.1} s{}; {short} short connection{} in a row, next attempt in {} s",
                        s.addr,
                        lasted.as_secs_f32(),
                        if s.heard.load(Ordering::Relaxed) {
                            ""
                        } else {
                            ", nothing received"
                        },
                        if short == 1 { "" } else { "s" },
                        delay.as_secs()
                    );
                }
                pause(s, delay);
                delay = (delay * 2).min(RETRY_MAX);
            }
            Err(e) => {
                failures += 1;
                // The first failure and then every tenth: a radio that is
                // off fills no log.
                if failures == 1 || failures.is_multiple_of(10) {
                    log::warn!(
                        "remote radio {}: {e} (retrying every {} s at most)",
                        s.addr,
                        RETRY_MAX.as_secs()
                    );
                }
                pause(s, delay);
                delay = (delay * 2).min(RETRY_MAX);
            }
        }
    }
}

/// One backend's end of a [`TcpRadio`].
pub struct TcpPort {
    link: Arc<Shared>,
    /// The receive handle of the current connection.
    rx: Option<(TcpStream, u32)>,
}

impl TcpPort {
    /// Waits up to `timeout` for at least one byte; `Ok(0)` on timeout or
    /// without a connection.
    pub fn recv(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        let current = self.link.conn.lock().unwrap().1;
        if self.rx.as_ref().is_none_or(|(_, g)| *g != current) {
            self.rx = self.link.current();
        }
        let Some((stream, generation)) = self.rx.as_mut() else {
            let c = self.link.conn.lock().unwrap();
            let _ = self.link.changed.wait_timeout_while(c, timeout, |c| {
                c.0.is_none() && !self.link.stop.load(Ordering::Relaxed)
            });
            return Ok(0);
        };
        let _ = stream.set_read_timeout(Some(timeout.max(Duration::from_millis(1))));
        match stream.read(buf) {
            Ok(0) => {
                self.link.drop_conn(*generation, &"closed by the bridge");
                self.rx = None;
                Ok(0)
            }
            Ok(n) => {
                self.link.heard.store(true, Ordering::Relaxed);
                Ok(n)
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) =>
            {
                Ok(0)
            }
            Err(e) => {
                self.link.drop_conn(*generation, &e);
                self.rx = None;
                Ok(0)
            }
        }
    }

    /// Sends `data`, or discards it without a connection.
    pub fn send(&mut self, data: &[u8]) -> io::Result<()> {
        let Some((mut stream, generation)) = self.link.current() else {
            return Ok(());
        };
        if let Err(e) = stream.write_all(data) {
            self.link.drop_conn(generation, &e);
        }
        Ok(())
    }

    /// Discards what arrived and was not read yet.
    pub fn drain(&mut self) {
        let mut buf = [0u8; 256];
        while matches!(self.recv(&mut buf, Duration::from_millis(1)), Ok(n) if n > 0) {}
    }
}

impl PortRx for TcpPort {
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        self.recv(buf, timeout)
    }
    fn clear_input(&mut self) -> io::Result<()> {
        self.drain();
        Ok(())
    }
}

impl PortTx for TcpPort {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        self.send(data)
    }
    fn set_line(&mut self, _line: Line) -> io::Result<()> {
        // The bridge's UART rate is the bridge's.
        Ok(())
    }
    fn line_rate(&self, line: Line) -> u32 {
        line.baud
    }
}

impl hub_ezsp::Transport for TcpPort {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        self.send(data)
    }
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        self.recv(buf, timeout)
    }
    fn discard_input(&mut self) -> io::Result<()> {
        self.drain();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::time::Instant;

    fn recv_exact(p: &mut TcpPort, n: usize) -> Vec<u8> {
        let mut out = Vec::new();
        let until = Instant::now() + Duration::from_secs(5);
        while out.len() < n && Instant::now() < until {
            let mut b = [0u8; 64];
            let got = p.recv(&mut b, Duration::from_millis(50)).unwrap();
            out.extend_from_slice(&b[..got]);
        }
        out
    }

    #[test]
    fn a_dropped_bridge_is_a_silent_radio_until_it_is_back() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let link = TcpRadio::start(&addr).unwrap();
        let mut port = link.port();

        let (mut bridge, _) = listener.accept().unwrap();
        assert!(link.wait_connected(Duration::from_secs(5)));
        port.send(b"ping").unwrap();
        let mut b = [0u8; 4];
        bridge.read_exact(&mut b).unwrap();
        assert_eq!(&b, b"ping");
        bridge.write_all(b"pong").unwrap();
        assert_eq!(recv_exact(&mut port, 4), b"pong");

        // The bridge drops the connection: reads end empty, writes vanish.
        drop(bridge);
        assert_eq!(port.recv(&mut b, Duration::from_millis(200)).unwrap(), 0);
        assert!(!link.connected());
        port.send(b"lost").unwrap();

        // It accepts again: the same port carries the new connection.
        let (mut bridge, _) = listener.accept().unwrap();
        assert!(link.wait_connected(Duration::from_secs(5)));
        assert_eq!(link.connects(), 2);
        bridge.write_all(b"back").unwrap();
        assert_eq!(recv_exact(&mut port, 4), b"back");
        port.send(b"next").unwrap();
        bridge.read_exact(&mut b).unwrap();
        assert_eq!(&b, b"next");
        link.stop();
    }

    #[test]
    fn a_bridge_that_closes_at_once_is_not_hammered() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let link = TcpRadio::start(&addr).unwrap();
        // A backend reading (it notices the drops).
        let mut port = link.port();
        let reader = std::thread::spawn(move || {
            let mut b = [0u8; 16];
            let until = Instant::now() + Duration::from_secs(4);
            while Instant::now() < until {
                let _ = port.recv(&mut b, Duration::from_millis(20));
            }
        });
        // Accepts and closes every connection, for 3.5 s.
        listener.set_nonblocking(true).unwrap();
        let mut accepted = 0;
        let until = Instant::now() + Duration::from_millis(3500);
        while Instant::now() < until {
            match listener.accept() {
                Ok((s, _)) => {
                    accepted += 1;
                    drop(s);
                }
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        link.stop();
        reader.join().unwrap();
        // At 0, 1 and 3 s (delays 1, 2, 4 s); without them, hundreds.
        assert!(
            (2..=4).contains(&accepted),
            "{accepted} connections in 3.5 s"
        );
    }
}
