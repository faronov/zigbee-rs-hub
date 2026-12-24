//! The TCP client of a remote radio ([`TcpLink`]) and a backend's end of
//! it ([`TcpPort`]).

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use log::{info, warn};

use crate::radio::TcpAddr;

/// TCP keepalive: a peer that stopped answering (a bridge without power,
/// a Wi-Fi link gone) is noticed after `idle + interval × count`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Keepalive {
    /// Quiet time before the first probe.
    pub idle: Duration,
    /// Between probes.
    pub interval: Duration,
    /// Unanswered probes that end the connection.
    pub count: u32,
}

impl Default for Keepalive {
    fn default() -> Self {
        Keepalive {
            idle: Duration::from_secs(5),
            interval: Duration::from_secs(2),
            count: 3,
        }
    }
}

/// Link parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TcpConfig {
    /// The bridge.
    pub addr: TcpAddr,
    /// One connection attempt (per resolved address).
    pub connect_timeout: Duration,
    /// A send that cannot complete within this ends the connection.
    pub write_timeout: Duration,
    /// TCP keepalive (`None`: off).
    pub keepalive: Option<Keepalive>,
    /// First delay before connecting again.
    pub retry_min: Duration,
    /// Longest delay between attempts.
    pub retry_max: Duration,
    /// A connection that lasts this long and carries valid data (frames
    /// of [`TcpLink::set_frame_source`]; without a source, any byte) resets
    /// the retry delay, and a drop after it connects again at once. One
    /// that ends sooner or without valid data counts as short: the next
    /// attempt waits the growing retry delay, so a bridge that accepts and
    /// closes at once (its only client slot taken) is not hammered.
    pub stable: Duration,
    /// Stack of the connecting thread.
    pub stack_size: usize,
    /// Protocol errors within [`ERROR_WINDOW`] on a connected stream that
    /// raise the warning.
    pub warn_errors: u64,
    /// No connection attempt (no name lookup, no socket) before the first
    /// [`TcpLink::kick`]: a firmware starts the link with its hub, before
    /// its network stack exists, and kicks it once an interface is up.
    pub wait_for_kick: bool,
}

impl TcpConfig {
    /// The defaults for `addr`.
    pub fn new(addr: TcpAddr) -> TcpConfig {
        TcpConfig {
            addr,
            connect_timeout: Duration::from_secs(5),
            write_timeout: Duration::from_secs(3),
            keepalive: Some(Keepalive::default()),
            retry_min: Duration::from_millis(500),
            retry_max: Duration::from_secs(10),
            stable: Duration::from_secs(30),
            stack_size: 6 * 1024,
            warn_errors: 20,
            wait_for_kick: false,
        }
    }
}

/// Resolves a host and a port into the addresses to try, in order
/// ([`TcpLink::start_with`]); without one, the system's resolver
/// (`ToSocketAddrs`). A platform whose resolver lacks something adds it
/// here (the Linux daemon's static binary: multicast DNS for `.local`).
pub type Resolver = Arc<dyn Fn(&str, u16) -> io::Result<Vec<SocketAddr>> + Send + Sync>;

/// The window the protocol-error warning counts in.
pub const ERROR_WINDOW: Duration = Duration::from_secs(60);
/// How long a warning stays in the status after its errors stopped.
pub const WARNING_KEPT: Duration = Duration::from_secs(600);
/// Short connections in a row ([`TcpConfig::stable`]) that raise the
/// warning.
pub const SHORT_WARN: u32 = 5;

/// The connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    /// The first attempt is under way.
    Connecting,
    /// Connected.
    Connected,
    /// Not connected (an attempt failed or the connection dropped); the
    /// next attempt comes after the retry delay.
    Disconnected,
    /// [`TcpLink::shutdown`].
    Stopped,
}

impl LinkState {
    /// `connecting`, `connected`, `disconnected`, `stopped`.
    pub fn as_str(self) -> &'static str {
        match self {
            LinkState::Connecting => "connecting",
            LinkState::Connected => "connected",
            LinkState::Disconnected => "disconnected",
            LinkState::Stopped => "stopped",
        }
    }
}

/// What the link reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkStatus {
    /// `tcp://host:port`.
    pub url: String,
    /// Connection state.
    pub state: LinkState,
    /// Time in this state.
    pub since: Duration,
    /// The address connected to.
    pub peer: Option<SocketAddr>,
    /// Connections made.
    pub connects: u32,
    /// Connections lost.
    pub drops: u32,
    /// Connection attempts that failed.
    pub failed_connects: u32,
    /// Bytes received.
    pub rx_bytes: u64,
    /// Bytes sent.
    pub tx_bytes: u64,
    /// Bytes the backend wrote while not connected (discarded).
    pub tx_discarded: u64,
    /// Why the last attempt failed or the last connection ended.
    pub last_error: Option<String>,
    /// Protocol errors the backend counted since the connection.
    pub protocol_errors: u64,
    /// Connections in a row that ended soon after they were made, or
    /// without valid data ([`TcpConfig::stable`]).
    pub short_connections: u32,
    /// Protocol errors on the stream, or connections the bridge ends at
    /// once (another client on the bridge?).
    pub warning: Option<String>,
}

impl LinkStatus {
    /// One line: `remote radio tcp://host:port connected (peer)` or
    /// `… disconnected: why`.
    pub fn summary(&self) -> String {
        let mut s = format!("remote radio {} {}", self.url, self.state.as_str());
        match (self.state, &self.peer, &self.last_error) {
            (LinkState::Connected, Some(p), _) => {
                s += &format!(" ({p}, {} s)", self.since.as_secs())
            }
            (LinkState::Disconnected | LinkState::Connecting, _, Some(e)) => {
                s += &format!(" for {} s: {e}", self.since.as_secs())
            }
            _ => {}
        }
        if let Some(w) = &self.warning {
            s += &format!("; {w}");
        }
        s
    }
}

/// A monotonic count of the backend's (protocol errors, valid frames).
type CountSource = Box<dyn Fn() -> u64 + Send + Sync>;

struct Conn {
    stream: Option<Arc<TcpStream>>,
    generation: u64,
    state: LinkState,
    since: Instant,
    peer: Option<SocketAddr>,
    connects: u32,
    drops: u32,
    failed: u32,
    last_error: Option<String>,
    kick: bool,
    /// Short connections in a row ([`TcpConfig::stable`]).
    short: u32,
}

struct Health {
    /// `(when, errors)` samples, the connection's baseline first.
    samples: VecDeque<(Instant, u64)>,
    /// Errors at the connection.
    base: u64,
    warning: Option<(Instant, String)>,
}

#[derive(Default)]
struct Bytes {
    rx: u64,
    tx: u64,
    discarded: u64,
}

struct Shared {
    cfg: TcpConfig,
    resolve: Option<Resolver>,
    url: String,
    conn: Mutex<Conn>,
    cv: Condvar,
    stop: AtomicBool,
    /// Bytes received, sent, discarded (no 64-bit atomics on Xtensa).
    bytes: Mutex<Bytes>,
    errors: Mutex<Option<CountSource>>,
    frames: Mutex<Option<CountSource>>,
    health: Mutex<Health>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Shared {
    fn errors(&self) -> u64 {
        lock(&self.errors).as_ref().map_or(0, |f| f())
    }

    fn frames(&self) -> Option<u64> {
        lock(&self.frames).as_ref().map(|f| f())
    }

    /// The stream of the current connection, waiting for one until
    /// `deadline`.
    fn current_until(&self, deadline: Instant) -> Option<(Arc<TcpStream>, u64)> {
        let mut c = lock(&self.conn);
        loop {
            if self.stop.load(Ordering::Acquire) {
                return None;
            }
            if let Some(s) = &c.stream {
                return Some((s.clone(), c.generation));
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            c = self
                .cv
                .wait_timeout(c, deadline - now)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
    }

    fn current(&self) -> Option<(Arc<TcpStream>, u64)> {
        let c = lock(&self.conn);
        c.stream.as_ref().map(|s| (s.clone(), c.generation))
    }

    /// The connection `generation` ended (`why`): closed, and the
    /// connecting thread starts over. A later generation is left alone.
    fn lost(&self, generation: u64, why: &str) {
        let mut c = lock(&self.conn);
        if c.generation != generation || c.stream.is_none() {
            return;
        }
        if let Some(s) = c.stream.take() {
            let _ = s.shutdown(Shutdown::Both);
        }
        let lived = c.since.elapsed();
        c.drops += 1;
        c.state = LinkState::Disconnected;
        c.since = Instant::now();
        c.peer = None;
        c.last_error = Some(why.to_string());
        // A bridge that ends every connection at once: the first few, then
        // every tenth.
        if lived >= self.cfg.stable || logged(c.short) {
            warn!(
                "{}: connection lost after {} ms: {why}{}",
                self.url,
                lived.as_millis(),
                streak(c.short)
            );
        }
        self.cv.notify_all();
    }
}

/// The TCP client (see the crate docs). Cheap to clone; every clone is the
/// same link.
#[derive(Clone)]
pub struct TcpLink(Arc<Shared>);

impl std::fmt::Debug for TcpLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("TcpLink").field(&self.0.url).finish()
    }
}

/// The NCP health watchdog judges nothing while the link is down: no reset
/// would reach the radio, and the radio is not at fault.
#[cfg(any(
    feature = "zrhp",
    feature = "ezsp",
    feature = "znp",
    feature = "zigate"
))]
impl hub_coord::watchdog::RemoteLink for TcpLink {
    fn down(&self) -> Option<&'static str> {
        (self.state() != LinkState::Connected).then_some("radio link down")
    }

    fn connections(&self) -> u32 {
        lock(&self.0.conn).connects
    }
}

/// A backend's end of a [`TcpLink`]: one reader and one writer at a time
/// (a backend's threads, or a probe's). Cheap to clone.
#[derive(Clone)]
pub struct TcpPort(Arc<Shared>);

impl TcpLink {
    /// Starts the connecting thread; the first attempt is made at once.
    pub fn start(cfg: TcpConfig) -> io::Result<TcpLink> {
        Self::start_with(cfg, None)
    }

    /// [`start`](Self::start), the host's addresses from `resolve` (the
    /// system's resolver when `None`).
    pub fn start_with(cfg: TcpConfig, resolve: Option<Resolver>) -> io::Result<TcpLink> {
        let url = format!("tcp://{}", cfg.addr);
        let stack = cfg.stack_size;
        let sh = Arc::new(Shared {
            cfg,
            resolve,
            url,
            conn: Mutex::new(Conn {
                stream: None,
                generation: 0,
                state: LinkState::Connecting,
                since: Instant::now(),
                peer: None,
                connects: 0,
                drops: 0,
                failed: 0,
                last_error: None,
                kick: false,
                short: 0,
            }),
            cv: Condvar::new(),
            stop: AtomicBool::new(false),
            bytes: Mutex::new(Bytes::default()),
            errors: Mutex::new(None),
            frames: Mutex::new(None),
            health: Mutex::new(Health {
                samples: VecDeque::new(),
                base: 0,
                warning: None,
            }),
        });
        let worker = sh.clone();
        hub_coord::thread::spawn("radio-tcp", stack, move || run(&worker))?;
        Ok(TcpLink(sh))
    }

    /// A backend's end of the link.
    pub fn port(&self) -> TcpPort {
        TcpPort(self.0.clone())
    }

    /// `tcp://host:port`.
    pub fn url(&self) -> &str {
        &self.0.url
    }

    /// The configuration.
    pub fn config(&self) -> &TcpConfig {
        &self.0.cfg
    }

    /// Where the backend's protocol-error count comes from (bad frames,
    /// CRC errors, unexpected responses; monotonic): the status warns when
    /// it grows on a connected stream.
    pub fn set_error_source(&self, f: impl Fn() -> u64 + Send + Sync + 'static) {
        let base = f();
        *lock(&self.0.errors) = Some(Box::new(f));
        let mut h = lock(&self.0.health);
        h.base = base;
        h.samples.clear();
        h.samples.push_back((Instant::now(), base));
    }

    /// Where the count of valid frames the backend received comes from
    /// (responses, acknowledged frames; monotonic): a connection that
    /// carried some for [`TcpConfig::stable`] resets the retry delay.
    /// Without one, any byte received counts.
    pub fn set_frame_source(&self, f: impl Fn() -> u64 + Send + Sync + 'static) {
        *lock(&self.0.frames) = Some(Box::new(f));
    }

    /// Connect now instead of after the retry delay (the hub's network
    /// just came up).
    pub fn kick(&self) {
        lock(&self.0.conn).kick = true;
        self.0.cv.notify_all();
    }

    /// The connection's state.
    pub fn state(&self) -> LinkState {
        lock(&self.0.conn).state
    }

    /// Waits until connected; `false` after `timeout`.
    pub fn wait_connected(&self, timeout: Duration) -> bool {
        self.0.current_until(Instant::now() + timeout).is_some()
    }

    /// Closes the connection and stops connecting; the ports read nothing
    /// and discard what they are given afterwards.
    pub fn shutdown(&self) {
        self.0.stop.store(true, Ordering::Release);
        let mut c = lock(&self.0.conn);
        if let Some(s) = c.stream.take() {
            let _ = s.shutdown(Shutdown::Both);
        }
        c.state = LinkState::Stopped;
        c.since = Instant::now();
        c.peer = None;
        self.0.cv.notify_all();
    }

    /// The link's status. Also samples the backend's protocol errors for
    /// the warning: call it regularly (the application does once a
    /// second).
    pub fn status(&self) -> LinkStatus {
        let sh = &*self.0;
        let errors = sh.errors();
        let now = Instant::now();
        let c = lock(&sh.conn);
        let connected = c.state == LinkState::Connected;
        let mut h = lock(&sh.health);
        let mut protocol_errors = 0;
        if connected {
            protocol_errors = errors.saturating_sub(h.base);
            h.samples.push_back((now, errors));
            while h.samples.len() > 2
                && h.samples
                    .get(1)
                    .is_some_and(|(t, _)| now.duration_since(*t) >= ERROR_WINDOW)
            {
                h.samples.pop_front();
            }
            let recent = h
                .samples
                .front()
                .map_or(0, |(_, e)| errors.saturating_sub(*e));
            if recent >= sh.cfg.warn_errors {
                let text = format!(
                    "{recent} protocol errors on the stream in the last minute: another client connected to the bridge \
                     (Zigbee2MQTT, ZHA, a second hub), or a bridge UART rate that does not match the radio's"
                );
                if h.warning.is_none() {
                    warn!("{}: {text}", sh.url);
                }
                h.warning = Some((now, text));
            }
        }
        if h.warning
            .as_ref()
            .is_some_and(|(t, _)| now.duration_since(*t) >= WARNING_KEPT)
        {
            h.warning = None;
        }
        let b = lock(&sh.bytes);
        LinkStatus {
            url: sh.url.clone(),
            state: c.state,
            since: now.duration_since(c.since),
            peer: c.peer,
            connects: c.connects,
            drops: c.drops,
            failed_connects: c.failed,
            rx_bytes: b.rx,
            tx_bytes: b.tx,
            tx_discarded: b.discarded,
            last_error: c.last_error.clone(),
            protocol_errors,
            short_connections: c.short,
            // The streak's, while it lasts (a stable connection ends it,
            // also while it is up), else the protocol errors' (kept).
            warning: short_warning(c.short).or_else(|| h.warning.as_ref().map(|(_, w)| w.clone())),
        }
    }
}

impl TcpPort {
    /// Waits up to `timeout` for bytes; `Ok(0)` on timeout and while not
    /// connected (never an error: a drop is a silent NCP).
    pub fn recv(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let sh = &*self.0;
        let deadline = Instant::now() + timeout;
        loop {
            let Some((s, generation)) = sh.current_until(deadline) else {
                return Ok(0);
            };
            let left = deadline
                .saturating_duration_since(Instant::now())
                .max(Duration::from_millis(1));
            if let Err(e) = s.set_read_timeout(Some(left)) {
                sh.lost(generation, &format!("receive: {e}"));
                continue;
            }
            match (&*s).read(buf) {
                Ok(0) => sh.lost(generation, "closed by the bridge"),
                Ok(n) => {
                    lock(&sh.bytes).rx += n as u64;
                    return Ok(n);
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    return Ok(0);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => sh.lost(generation, &format!("receive: {e}")),
            }
            if Instant::now() >= deadline {
                return Ok(0);
            }
        }
    }

    /// Sends every byte; while not connected, or when the send fails (the
    /// connection then ends), the bytes are discarded.
    pub fn send(&mut self, data: &[u8]) -> io::Result<()> {
        let sh = &*self.0;
        let n = data.len() as u64;
        match sh.current() {
            Some((s, generation)) => match (&*s).write_all(data) {
                Ok(()) => lock(&sh.bytes).tx += n,
                Err(e) => {
                    sh.lost(generation, &format!("send: {e}"));
                    lock(&sh.bytes).discarded += n;
                }
            },
            None => lock(&sh.bytes).discarded += n,
        }
        Ok(())
    }

    /// Drops what has arrived until the stream has been quiet for 20 ms
    /// (at most 64 reads): stale bytes before a reset.
    pub fn drain(&mut self) {
        let mut buf = [0u8; 256];
        for _ in 0..64 {
            if self.recv(&mut buf, Duration::from_millis(20)).unwrap_or(0) == 0 {
                return;
            }
        }
    }

    /// The link.
    pub fn link(&self) -> TcpLink {
        TcpLink(self.0.clone())
    }
}

/// The warning of `short` short connections in a row.
fn short_warning(short: u32) -> Option<String> {
    (short >= SHORT_WARN).then(|| {
        format!(
            "the bridge ended {short} connections in a row soon after they were made, without valid data: \
             another client may hold its only client slot (Zigbee2MQTT, ZHA, a second hub), or its serial side is down"
        )
    })
}

/// Logged in a streak of `n` short connections or failed attempts so far:
/// the first three, then every tenth.
fn logged(n: u32) -> bool {
    n < 3 || n.is_multiple_of(10)
}

fn streak(short: u32) -> String {
    if short >= 3 {
        format!(" ({short} short connections in a row)")
    } else {
        String::new()
    }
}

/// Waits `d`, a kick or the stop.
fn pause<'a>(sh: &'a Shared, mut c: MutexGuard<'a, Conn>, d: Duration) -> MutexGuard<'a, Conn> {
    let until = Instant::now() + d;
    while !c.kick && !sh.stop.load(Ordering::Acquire) {
        let now = Instant::now();
        if now >= until {
            break;
        }
        c = sh
            .cv
            .wait_timeout(c, until - now)
            .unwrap_or_else(|p| p.into_inner())
            .0;
    }
    c.kick = false;
    c
}

/// The connection the connecting thread made: when, the valid frames and
/// bytes received until then, and whether it proved stable.
struct Made {
    at: Instant,
    frames: Option<u64>,
    rx: u64,
    stable: bool,
}

impl Made {
    /// Valid data since the connection (frames of the source, else bytes).
    fn carried(&self, sh: &Shared) -> bool {
        match (self.frames, sh.frames()) {
            (Some(before), Some(now)) => now > before,
            _ => lock(&sh.bytes).rx > self.rx,
        }
    }
}

/// How often a connection that lasted [`TcpConfig::stable`] without valid
/// data yet is looked at again.
const STABLE_CHECK: Duration = Duration::from_secs(1);

/// The connecting thread. The retry delay grows after every failed
/// attempt and every short connection ([`TcpConfig::stable`]) and starts
/// over once a connection proved stable, while it is still up (the short
/// connections' warning ends then); after a stable one's drop it connects
/// again at once.
fn run(sh: &Shared) {
    let mut delay = sh.cfg.retry_min;
    if sh.cfg.wait_for_kick {
        let mut c = lock(&sh.conn);
        c.last_error = Some("waiting for the network".into());
        while !c.kick && !sh.stop.load(Ordering::Acquire) {
            c = sh.cv.wait(c).unwrap_or_else(|p| p.into_inner());
        }
        c.kick = false;
        c.last_error = None;
    }
    let mut failures_in_a_row = 0u32;
    let mut made: Option<Made> = None;
    loop {
        {
            let mut c = lock(&sh.conn);
            while c.stream.is_some() && !sh.stop.load(Ordering::Acquire) {
                let Some(m) = made.as_mut().filter(|m| !m.stable) else {
                    c = sh.cv.wait(c).unwrap_or_else(|p| p.into_inner());
                    continue;
                };
                let due = m.at + sh.cfg.stable;
                let now = Instant::now();
                if now < due {
                    c = sh
                        .cv
                        .wait_timeout(c, due - now)
                        .unwrap_or_else(|p| p.into_inner())
                        .0;
                    continue;
                }
                // The backend's counters are read without the link's lock.
                drop(c);
                let carried = m.carried(sh);
                c = lock(&sh.conn);
                if carried {
                    m.stable = true;
                    if c.short > 0 {
                        info!("{}: connection stable after {} short ones", sh.url, c.short);
                    }
                    c.short = 0;
                    delay = sh.cfg.retry_min;
                } else {
                    c = sh
                        .cv
                        .wait_timeout(c, STABLE_CHECK)
                        .unwrap_or_else(|p| p.into_inner())
                        .0;
                }
            }
        }
        if sh.stop.load(Ordering::Acquire) {
            return;
        }
        if let Some(m) = made.take() {
            let stable = m.stable || (m.at.elapsed() >= sh.cfg.stable && m.carried(sh));
            let mut c = lock(&sh.conn);
            if stable {
                c.short = 0;
                delay = sh.cfg.retry_min;
            } else {
                c.short = c.short.saturating_add(1);
                if c.short == SHORT_WARN
                    && let Some(w) = short_warning(c.short)
                {
                    warn!("{}: {w}", sh.url);
                }
                drop(pause(sh, c, delay));
                delay = (delay * 2).min(sh.cfg.retry_max);
                if sh.stop.load(Ordering::Acquire) {
                    return;
                }
            }
        }
        match connect(&sh.cfg, sh.resolve.as_ref()) {
            Ok((stream, peer)) => {
                let base = sh.errors();
                let frames = sh.frames();
                let mut c = lock(&sh.conn);
                if sh.stop.load(Ordering::Acquire) {
                    let _ = stream.shutdown(Shutdown::Both);
                    return;
                }
                {
                    let mut h = lock(&sh.health);
                    h.base = base;
                    h.samples.clear();
                    h.samples.push_back((Instant::now(), base));
                }
                made = Some(Made {
                    at: Instant::now(),
                    frames,
                    rx: lock(&sh.bytes).rx,
                    stable: false,
                });
                c.stream = Some(Arc::new(stream));
                c.generation += 1;
                c.state = LinkState::Connected;
                c.since = Instant::now();
                c.peer = Some(peer);
                c.connects += 1;
                c.kick = false;
                if logged(c.short) {
                    info!("{}: connected to {peer}{}", sh.url, streak(c.short));
                }
                failures_in_a_row = 0;
                sh.cv.notify_all();
            }
            Err(e) => {
                failures_in_a_row += 1;
                // The first failure, then every tenth (a bridge that is off
                // for hours does not fill the log).
                if failures_in_a_row % 10 == 1 {
                    warn!(
                        "{}: {e} (attempt {failures_in_a_row}; next in {} ms)",
                        sh.url,
                        delay.as_millis()
                    );
                }
                let mut c = lock(&sh.conn);
                c.failed += 1;
                if c.state != LinkState::Disconnected {
                    c.state = LinkState::Disconnected;
                    c.since = Instant::now();
                }
                c.last_error = Some(e);
                drop(pause(sh, c, delay));
                delay = (delay * 2).min(sh.cfg.retry_max);
            }
        }
    }
}

/// Resolves the configured host and connects to the first of its
/// addresses that accepts.
fn connect(cfg: &TcpConfig, resolve: Option<&Resolver>) -> Result<(TcpStream, SocketAddr), String> {
    let host = cfg.addr.host.as_str();
    let addrs: Vec<SocketAddr> = match resolve {
        Some(r) => r(host, cfg.addr.port),
        None => (host, cfg.addr.port)
            .to_socket_addrs()
            .map(Iterator::collect),
    }
    .map_err(|e| format!("{host}: {e}"))?;
    let mut last = format!("{}: no address", cfg.addr.host);
    for a in addrs {
        match TcpStream::connect_timeout(&a, cfg.connect_timeout) {
            Ok(s) => {
                configure(&s, cfg);
                return Ok((s, a));
            }
            Err(e) => last = format!("{a}: {e}"),
        }
    }
    Err(last)
}

fn configure(s: &TcpStream, cfg: &TcpConfig) {
    if let Err(e) = s.set_nodelay(true) {
        warn!("tcp://{}: TCP_NODELAY: {e}", cfg.addr);
    }
    if let Err(e) = s.set_write_timeout(Some(cfg.write_timeout)) {
        warn!("tcp://{}: send timeout: {e}", cfg.addr);
    }
    if let Some(k) = &cfg.keepalive
        && let Err(e) = keepalive(s, k)
    {
        warn!("tcp://{}: keepalive: {e}", cfg.addr);
    }
}

#[cfg(unix)]
fn keepalive(s: &TcpStream, k: &Keepalive) -> io::Result<()> {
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
                core::mem::size_of::<libc::c_int>() as libc::socklen_t,
            )
        };
        if r == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
    let fd = s.as_raw_fd();
    let secs = |d: Duration| d.as_secs().clamp(1, u64::from(u32::MAX)) as u32;
    set(fd, libc::SOL_SOCKET, libc::SO_KEEPALIVE, 1)?;
    #[cfg(target_vendor = "apple")]
    set(fd, libc::IPPROTO_TCP, libc::TCP_KEEPALIVE, secs(k.idle))?;
    #[cfg(not(target_vendor = "apple"))]
    set(fd, libc::IPPROTO_TCP, libc::TCP_KEEPIDLE, secs(k.idle))?;
    set(fd, libc::IPPROTO_TCP, libc::TCP_KEEPINTVL, secs(k.interval))?;
    set(fd, libc::IPPROTO_TCP, libc::TCP_KEEPCNT, k.count)
}

#[cfg(not(unix))]
fn keepalive(_: &TcpStream, _: &Keepalive) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "not on this platform",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::atomic::AtomicU64;

    fn listener() -> (TcpListener, TcpAddr) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        (
            l,
            TcpAddr {
                host: "127.0.0.1".into(),
                port,
            },
        )
    }

    fn quick(addr: TcpAddr) -> TcpConfig {
        TcpConfig {
            retry_min: Duration::from_millis(20),
            retry_max: Duration::from_millis(100),
            ..TcpConfig::new(addr)
        }
    }

    #[test]
    fn a_resolver_of_the_platform_names_the_bridge() {
        let (l, addr) = listener();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let a = asked.clone();
        let resolve: Resolver = Arc::new(move |host: &str, port: u16| {
            a.lock().unwrap().push(format!("{host}:{port}"));
            Ok(vec![SocketAddr::from(([127, 0, 0, 1], port))])
        });
        let cfg = quick(TcpAddr {
            host: "bridge.local".into(),
            port: addr.port,
        });
        let link = TcpLink::start_with(cfg, Some(resolve)).unwrap();
        let _peer = l.accept().unwrap();
        assert!(link.wait_connected(Duration::from_secs(5)));
        assert_eq!(
            *asked.lock().unwrap(),
            [format!("bridge.local:{}", addr.port)]
        );
        assert_eq!(link.url(), format!("tcp://bridge.local:{}", addr.port));
        link.shutdown();

        // Its error is the attempt's.
        let fail: Resolver =
            Arc::new(|_: &str, _: u16| Err(io::Error::new(io::ErrorKind::NotFound, "no answer")));
        let link = TcpLink::start_with(
            quick(TcpAddr {
                host: "gone.local".into(),
                port: 1,
            }),
            Some(fail),
        )
        .unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        while link.status().last_error.is_none() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            link.status().last_error.as_deref(),
            Some("gone.local: no answer")
        );
        link.shutdown();
    }

    #[test]
    fn bytes_flow_both_ways_and_a_drop_reconnects() {
        let (l, addr) = listener();
        let link = TcpLink::start(quick(addr)).unwrap();
        let mut port = link.port();
        let (mut peer, _) = l.accept().unwrap();
        assert!(link.wait_connected(Duration::from_secs(5)));
        assert_eq!(link.status().state, LinkState::Connected);
        port.send(b"ping").unwrap();
        let mut buf = [0u8; 4];
        peer.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"ping");
        peer.write_all(b"pong").unwrap();
        let mut got = Vec::new();
        while got.len() < 4 {
            let n = port.recv(&mut buf, Duration::from_secs(2)).unwrap();
            assert!(n > 0, "nothing received");
            got.extend_from_slice(&buf[..n]);
        }
        assert_eq!(got, b"pong");

        // The bridge closes: reads end empty, writes are discarded, and
        // the link connects again by itself.
        drop(peer);
        assert_eq!(port.recv(&mut buf, Duration::from_millis(300)).unwrap(), 0);
        let (mut peer, _) = l.accept().unwrap();
        assert!(link.wait_connected(Duration::from_secs(5)));
        let st = link.status();
        assert_eq!((st.connects, st.drops), (2, 1));
        assert_eq!(st.last_error.as_deref(), Some("closed by the bridge"));
        port.send(b"again").unwrap();
        let mut five = [0u8; 5];
        peer.read_exact(&mut five).unwrap();
        assert_eq!(&five, b"again");
        assert!(
            link.status()
                .summary()
                .starts_with(&format!("remote radio {} connected", link.url()))
        );
        link.shutdown();
        assert_eq!(link.status().state, LinkState::Stopped);
        assert_eq!(port.recv(&mut buf, Duration::from_millis(50)).unwrap(), 0);
    }

    #[test]
    fn waits_for_the_kick_when_asked() {
        let (l, addr) = listener();
        l.set_nonblocking(true).unwrap();
        let link = TcpLink::start(TcpConfig {
            wait_for_kick: true,
            ..quick(addr)
        })
        .unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(l.accept().is_err(), "connected before the kick");
        let st = link.status();
        assert_eq!(
            (st.state, st.last_error.as_deref()),
            (LinkState::Connecting, Some("waiting for the network"))
        );
        link.kick();
        assert!(link.wait_connected(Duration::from_secs(5)));
        link.shutdown();
    }

    #[test]
    fn nothing_listening_is_retried_and_reported() {
        let (l, addr) = listener();
        drop(l);
        let link = TcpLink::start(quick(addr)).unwrap();
        let mut port = link.port();
        std::thread::sleep(Duration::from_millis(300));
        let st = link.status();
        assert_eq!(st.state, LinkState::Disconnected);
        assert!(st.failed_connects >= 2, "{st:?}");
        assert!(st.last_error.is_some());
        assert!(st.summary().contains("disconnected"), "{}", st.summary());
        port.send(b"lost").unwrap();
        assert_eq!(link.status().tx_discarded, 4);
        link.shutdown();
    }

    /// A bridge whose only client slot is taken accepts and closes at once:
    /// the retry delay grows over such short connections (no hot reconnect
    /// loop) and the status warns; a stable connection with data resets it,
    /// and its drop is followed by a connection at once.
    #[test]
    fn a_bridge_that_closes_at_once_is_not_hammered() {
        use std::sync::atomic::AtomicBool;
        let (l, addr) = listener();
        let keep = Arc::new(AtomicBool::new(false));
        let accepts = Arc::new(Mutex::new(Vec::<Instant>::new()));
        {
            let (keep, accepts) = (keep.clone(), accepts.clone());
            std::thread::spawn(move || {
                for s in l.incoming() {
                    let Ok(mut s) = s else { return };
                    accepts.lock().unwrap().push(Instant::now());
                    if keep.load(Ordering::SeqCst) {
                        let _ = s.write_all(b"frame");
                        std::thread::sleep(Duration::from_millis(600));
                    }
                }
            });
        }
        let link = TcpLink::start(TcpConfig {
            retry_min: Duration::from_millis(100),
            retry_max: Duration::from_secs(1),
            stable: Duration::from_millis(300),
            ..TcpConfig::new(addr)
        })
        .unwrap();
        // The backend's reader: it sees every close.
        let stop = Arc::new(AtomicBool::new(false));
        let reader = {
            let (mut port, stop) = (link.port(), stop.clone());
            std::thread::spawn(move || {
                let mut buf = [0u8; 64];
                while !stop.load(Ordering::SeqCst) {
                    let _ = port.recv(&mut buf, Duration::from_millis(50));
                }
            })
        };
        let t0 = Instant::now();
        std::thread::sleep(Duration::from_secs(4));
        let at = accepts.lock().unwrap().clone();
        // 0, 0.1, 0.3, 0.7, 1.5, 2.5, 3.5 s: about one a second once the
        // delay reached its maximum.
        assert!(
            (5..=9).contains(&at.len()),
            "{} connections in 4 s",
            at.len()
        );
        let late = at
            .iter()
            .filter(|t| t.duration_since(t0) >= Duration::from_secs(2))
            .count();
        assert!(late <= 3, "{late} connections in the last 2 s");
        let st = link.status();
        assert!(st.short_connections >= SHORT_WARN, "{st:?}");
        assert!(
            st.warning
                .as_deref()
                .is_some_and(|w| w.contains("client slot")),
            "{st:?}"
        );

        // The slot is free again: a connection that carries data for the
        // stable period resets the delay; after its drop the link connects
        // at once, not a second later.
        keep.store(true, Ordering::SeqCst);
        let n = accepts.lock().unwrap().len();
        let t = Instant::now();
        while accepts.lock().unwrap().len() < n + 2 {
            assert!(t.elapsed() < Duration::from_secs(5), "no reconnect");
            std::thread::sleep(Duration::from_millis(10));
        }
        let at = accepts.lock().unwrap().clone();
        let gap = at[n + 1].duration_since(at[n]);
        assert!(
            gap < Duration::from_millis(850),
            "{gap:?} between a stable connection and the next"
        );
        assert_eq!(link.status().short_connections, 0);
        stop.store(true, Ordering::SeqCst);
        reader.join().unwrap();
        link.shutdown();
    }

    /// The slot freed (Zigbee2MQTT stopped): the warning of the short
    /// connections ends once the live connection proved stable, not when
    /// it ends.
    #[test]
    fn the_busy_warning_ends_on_a_stable_live_connection() {
        use std::sync::atomic::AtomicBool;
        let (l, addr) = listener();
        let held = Arc::new(Mutex::new(Vec::new()));
        {
            let held = held.clone();
            std::thread::spawn(move || {
                for (n, s) in l.incoming().enumerate() {
                    let Ok(mut s) = s else { return };
                    // The first five closed at once, then the slot is free.
                    if n >= SHORT_WARN as usize {
                        let _ = s.write_all(b"frame");
                        held.lock().unwrap().push(s);
                    }
                }
            });
        }
        let link = TcpLink::start(TcpConfig {
            retry_min: Duration::from_millis(10),
            retry_max: Duration::from_millis(40),
            stable: Duration::from_millis(400),
            ..TcpConfig::new(addr)
        })
        .unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let reader = {
            let (mut port, stop) = (link.port(), stop.clone());
            std::thread::spawn(move || {
                let mut buf = [0u8; 64];
                while !stop.load(Ordering::SeqCst) {
                    let _ = port.recv(&mut buf, Duration::from_millis(50));
                }
            })
        };
        let wait = |what: &str, f: &dyn Fn(&LinkStatus) -> bool| {
            let t = Instant::now();
            loop {
                let st = link.status();
                if f(&st) {
                    return st;
                }
                assert!(t.elapsed() < Duration::from_secs(5), "{what}: {st:?}");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let st = wait("the live connection", &|st| {
            st.state == LinkState::Connected && held.lock().unwrap().len() == 1
        });
        assert_eq!(st.short_connections, SHORT_WARN, "{st:?}");
        assert!(
            st.warning
                .as_deref()
                .is_some_and(|w| w.contains("client slot")),
            "{st:?}"
        );
        let st = wait("the warning's end", &|st| st.warning.is_none());
        assert_eq!(
            (st.state, st.short_connections, st.connects, st.drops),
            (LinkState::Connected, 0, 6, 5),
            "{st:?}"
        );
        stop.store(true, Ordering::SeqCst);
        reader.join().unwrap();
        link.shutdown();
    }

    #[test]
    fn protocol_errors_on_a_connected_stream_raise_the_warning() {
        let (l, addr) = listener();
        let link = TcpLink::start(TcpConfig {
            warn_errors: 8,
            ..quick(addr)
        })
        .unwrap();
        let errors = Arc::new(AtomicU64::new(100));
        let e = errors.clone();
        link.set_error_source(move || e.load(Ordering::Relaxed));
        let _peer = l.accept().unwrap();
        assert!(link.wait_connected(Duration::from_secs(5)));
        // Errors counted before the connection do not count.
        assert_eq!(link.status().protocol_errors, 0);
        assert_eq!(link.status().warning, None);
        errors.fetch_add(3, Ordering::Relaxed);
        assert_eq!(link.status().warning, None);
        errors.fetch_add(5, Ordering::Relaxed);
        let st = link.status();
        assert_eq!(st.protocol_errors, 8);
        assert!(
            st.warning
                .as_deref()
                .is_some_and(|w| w.contains("another client")),
            "{st:?}"
        );
        assert!(st.summary().contains("another client"));
        link.shutdown();
    }
}
