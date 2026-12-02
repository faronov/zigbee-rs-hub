//! The hub's HTTP server on a general-purpose OS (`hubctl serve`, the
//! Linux daemon `zigbee-rs-hub`): the WebSocket JSON API (spec
//! device-support 14) on `/api`, the embedded web UI on `/` and its tab
//! modules on `/ui/<build>/<name>.js`, the web tools on `/zdefc/…` (the
//! paths the firmware serves), and [`ws_call`], a minimal client.
//!
//! One thread per connection. A request head must arrive whole within
//! [`ServerOptions::head_timeout`] (a peer that sends part of one and waits
//! is closed then), a WebSocket session must authenticate within
//! [`ServerOptions::auth_timeout`], and one address holds at most
//! [`ServerOptions::max_per_ip`] connections, so a few slow or stuck
//! clients cannot take every connection. A WebSocket connection's thread
//! reads with a short timeout and sends the app's frames in between; a peer
//! that stops reading is dropped by the write timeout, a silent one by the
//! app's keepalive pings. A message or frame longer than
//! [`ServerOptions::max_message`] closes the session (1009) before it is
//! buffered.
//!
//! Home Assistant ingress ([`ServerOptions::trusted_proxy`]): a WebSocket
//! upgrade that carries `X-Ingress-Path` and comes from the Supervisor's
//! proxy address is authenticated already (Home Assistant checked its
//! user), as an in-process session is; any other connection authenticates
//! with the token. The proxy has [`ServerOptions::ingress_reserve`] of the
//! connections to itself, so other peers cannot lock Home Assistant out.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use hub_app::{App, SessionSink};
use tungstenite::protocol::frame::coding::CloseCode;
use tungstenite::protocol::{CloseFrame, WebSocketConfig};
use tungstenite::{Message, WebSocket};

/// What the server accepts.
#[derive(Debug, Clone)]
pub struct ServerOptions {
    /// The Home Assistant Supervisor's ingress proxy (`172.30.32.2` in an
    /// add-on): its WebSocket upgrades with `X-Ingress-Path` need no token.
    pub trusted_proxy: Option<IpAddr>,
    /// Connections served at once; more are refused (503).
    pub max_connections: usize,
    /// Of [`Self::max_connections`], those only the trusted proxy may take
    /// (none without one): other peers are refused (503) when just these
    /// are left.
    pub ingress_reserve: usize,
    /// Connections from one address at once; more are refused (503). The
    /// trusted proxy's are not counted: every Home Assistant user comes
    /// through it.
    pub max_per_ip: usize,
    /// A request head that has not arrived whole this long after the
    /// connection was accepted closes it (408).
    pub head_timeout: Duration,
    /// A WebSocket session that has not authenticated (`auth_ok`) this long
    /// after its upgrade is closed (1008).
    pub auth_timeout: Duration,
    /// The longest WebSocket message (and frame) taken; a longer one closes
    /// the session (1009). Clients send requests of a few kilobytes (the
    /// firmware takes 16 KiB frames).
    pub max_message: usize,
    /// A WebSocket peer that takes no frame for this long is dropped.
    pub write_timeout: Duration,
}

impl Default for ServerOptions {
    fn default() -> Self {
        Self {
            trusted_proxy: None,
            max_connections: 64,
            ingress_reserve: 8,
            max_per_ip: 16,
            head_timeout: Duration::from_secs(5),
            auth_timeout: Duration::from_secs(10),
            max_message: 64 * 1024,
            write_timeout: Duration::from_secs(30),
        }
    }
}

/// The longest request head taken.
const HEAD_MAX: usize = 8 * 1024;

/// A request head as it arrived.
#[derive(Debug, PartialEq, Eq)]
enum Head {
    /// Up to its empty line, and what followed in the same reads.
    Complete(Vec<u8>),
    /// Not whole by the deadline.
    TimedOut,
    /// Longer than [`HEAD_MAX`].
    TooLarge,
    /// The peer closed the connection first.
    Closed,
}

/// Reads a request head until `deadline`: plain reads under one deadline
/// for the whole head (a peer that trickles bytes gains nothing).
fn read_head(stream: &mut TcpStream, deadline: Instant) -> io::Result<Head> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    loop {
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            return Ok(Head::Complete(buf));
        }
        if buf.len() >= HEAD_MAX {
            return Ok(Head::TooLarge);
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(Head::TimedOut);
        }
        stream.set_read_timeout(Some(left))?;
        match stream.read(&mut chunk) {
            Ok(0) => return Ok(Head::Closed),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) => {}
            Err(e) => return Err(e),
        }
    }
}

/// A connection's stream with the bytes read before the WebSocket
/// handshake (the request head) in front: the handshake reads them first.
struct Prefixed {
    pre: Vec<u8>,
    pos: usize,
    stream: TcpStream,
}

impl Prefixed {
    /// The connection.
    fn stream(&self) -> &TcpStream {
        &self.stream
    }
}

impl Read for Prefixed {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos < self.pre.len() {
            let n = buf.len().min(self.pre.len() - self.pos);
            buf[..n].copy_from_slice(&self.pre[self.pos..self.pos + n]);
            self.pos += n;
            return Ok(n);
        }
        self.stream.read(buf)
    }
}

impl Write for Prefixed {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.stream.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

/// Answers `status` without a body and closes (best effort: never waits
/// for a peer that does not read).
fn refuse(stream: &TcpStream, status: &str) {
    let _ = stream.set_nonblocking(true);
    let _ = (&*stream).write_all(
        format!(
            "HTTP/1.1 {status}\r\nConnection: close\r\nRetry-After: 1\r\nContent-Length: 0\r\n\r\n"
        )
        .as_bytes(),
    );
    let _ = stream.shutdown(std::net::Shutdown::Both);
}

fn timed_out(e: &tungstenite::Error) -> bool {
    matches!(e, tungstenite::Error::Io(io) if matches!(io.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut))
}

/// Whether the app's `frame` accepts the session's authentication.
fn auth_ok(frame: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(frame).is_ok_and(|v| v["type"] == "auth_ok")
}

/// A peer's address, an IPv4 one as such on a dual-stack listener.
fn peer_ip(peer: &std::net::SocketAddr) -> IpAddr {
    peer.ip().to_canonical()
}

/// How a connection continues after its request head.
#[derive(Debug, PartialEq, Eq)]
enum Next {
    /// A page was served; the connection is done.
    Served,
    /// A WebSocket upgrade; `trusted`: through the ingress proxy.
    Upgrade { trusted: bool },
}

/// Whether a request (`head`, lower case) from `peer` came through Home
/// Assistant's ingress proxy: from its address, with its header.
fn through_ingress(head: &str, peer: Option<IpAddr>, opts: &ServerOptions) -> bool {
    opts.trusted_proxy
        .is_some_and(|p| peer == Some(p.to_canonical()))
        && head.lines().any(|l| l.starts_with("x-ingress-path:"))
}

/// A plain HTTP request (no WebSocket upgrade) of `head`: the web UI on
/// `/` and `/ui/…`, the web tools on `/zdefc/…`.
fn http_page(
    app: &App,
    stream: &mut TcpStream,
    head: &[u8],
    opts: &ServerOptions,
) -> io::Result<Next> {
    let head = String::from_utf8_lossy(head).to_ascii_lowercase();
    if head
        .lines()
        .any(|l| l.starts_with("upgrade:") && l.contains("websocket"))
    {
        let peer = stream.peer_addr().ok().map(|a| peer_ip(&a));
        return Ok(Next::Upgrade {
            trusted: through_ingress(&head, peer, opts),
        });
    }
    let path = head.split_whitespace().nth(1).unwrap_or("");
    // Query strings do not select anything (cache busting).
    let path = path.split_once('?').map_or(path, |(p, _)| p);
    let inm = head
        .lines()
        .find_map(|l| l.strip_prefix("if-none-match:"))
        .unwrap_or("");
    let mut resp = Vec::new();
    if path == "/" || path == "/index.html" {
        let fresh = hub_web::not_modified(inm);
        write!(
            resp,
            "HTTP/1.1 {}\r\nConnection: close\r\n",
            if fresh { "304 Not Modified" } else { "200 OK" }
        )?;
        for (k, v) in hub_web::HEADERS {
            write!(resp, "{k}: {v}\r\n")?;
        }
        if fresh {
            write!(resp, "\r\n")?;
        } else {
            write!(
                resp,
                "Content-Length: {}\r\n\r\n",
                hub_web::INDEX_HTML_GZ.len()
            )?;
            resp.extend_from_slice(hub_web::INDEX_HTML_GZ);
        }
    } else if let Some(m) = hub_web::module(path) {
        // A tab module of this build (the developer tools only in developer mode).
        if !m.served(app.developer_mode()) {
            write!(
                resp,
                "HTTP/1.1 403 Forbidden\r\nConnection: close\r\nCache-Control: no-store\r\nContent-Length: 0\r\n\r\n"
            )?;
        } else if hub_web::matches(inm, m.etag) {
            write!(
                resp,
                "HTTP/1.1 304 Not Modified\r\nConnection: close\r\nETag: {}\r\nCache-Control: {}\r\n\r\n",
                m.etag,
                m.cache_control()
            )?;
        } else {
            write!(resp, "HTTP/1.1 200 OK\r\nConnection: close\r\n")?;
            for (k, v) in m.headers() {
                write!(resp, "{k}: {v}\r\n")?;
            }
            write!(resp, "Content-Length: {}\r\n\r\n", m.gz.len())?;
            resp.extend_from_slice(m.gz);
        }
    } else if let Some(name) = path.strip_prefix("/zdefc/") {
        // Web tools from hubdata (the definition compiler of the web UI).
        app.web().serve(name, |f| -> io::Result<()> {
            match f {
                Some(f) => {
                    write!(resp, "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: {}\r\nContent-Encoding: gzip\r\nCache-Control: no-cache\r\nETag: {}\r\nContent-Length: {}\r\n\r\n", f.content_type, f.etag, f.data.len())?;
                    resp.extend_from_slice(f.data);
                }
                None => write!(resp, "HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")?,
            }
            Ok(())
        })?;
    } else {
        write!(
            resp,
            "HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
        )?;
    }
    stream.write_all(&resp)?;
    let _ = stream.shutdown(std::net::Shutdown::Write);
    Ok(Next::Served)
}

/// What the app hands a connection's thread.
enum Out {
    Text(String),
    Ping,
    Close,
}

/// The app's end of a WebSocket connection.
struct Sink {
    tx: mpsc::Sender<Out>,
    open: Arc<AtomicBool>,
}

impl SessionSink for Sink {
    fn send(&mut self, text: &str) -> bool {
        self.tx.send(Out::Text(text.to_string())).is_ok()
    }
    fn send_owned(&mut self, text: String) -> bool {
        self.tx.send(Out::Text(text)).is_ok()
    }
    fn alive(&self) -> bool {
        self.open.load(Ordering::Relaxed)
    }
    fn keepalive(&mut self) -> bool {
        self.tx.send(Out::Ping).is_ok()
    }
    fn close(&mut self) {
        let _ = self.tx.send(Out::Close);
    }
}

/// One connection: the web UI, or text frames to the app and the app's
/// frames back.
fn connection(app: App, mut stream: TcpStream, opts: &ServerOptions, stop: &AtomicBool) {
    let deadline = Instant::now() + opts.head_timeout;
    let peer = stream
        .peer_addr()
        .map(|a| a.to_string())
        .unwrap_or_default();
    let _ = stream.set_nodelay(true);
    let _ = stream.set_write_timeout(Some(opts.write_timeout));
    let buf = match read_head(&mut stream, deadline) {
        Ok(Head::Complete(buf)) => buf,
        Ok(Head::TimedOut) => {
            log::debug!("http {peer}: no request within {:?}", opts.head_timeout);
            return refuse(&stream, "408 Request Timeout");
        }
        Ok(Head::TooLarge) => return refuse(&stream, "431 Request Header Fields Too Large"),
        Ok(Head::Closed) => return,
        Err(e) => {
            log::debug!("http {peer}: {e}");
            return;
        }
    };
    let end = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map_or(buf.len(), |i| i + 4);
    let trusted = match http_page(&app, &mut stream, &buf[..end], opts) {
        Ok(Next::Served) => return,
        Ok(Next::Upgrade { trusted }) => trusted,
        Err(e) => {
            log::warn!("http {peer}: {e}");
            return;
        }
    };
    // The handshake reads the head again from the buffer; what is left of
    // the deadline bounds anything more it waits for.
    let left = deadline
        .saturating_duration_since(Instant::now())
        .max(Duration::from_millis(1));
    let _ = stream.set_read_timeout(Some(left));
    let prefixed = Prefixed {
        pre: buf,
        pos: 0,
        stream,
    };
    let config = WebSocketConfig::default()
        .max_message_size(Some(opts.max_message))
        .max_frame_size(Some(opts.max_message));
    let mut ws = match tungstenite::accept_with_config(prefixed, Some(config)) {
        Ok(ws) => ws,
        Err(e) => {
            log::warn!("ws {peer}: handshake: {e}");
            return;
        }
    };
    let _ = ws
        .get_ref()
        .stream()
        .set_read_timeout(Some(Duration::from_millis(20)));
    let (tx, rx) = mpsc::channel::<Out>();
    let open = Arc::new(AtomicBool::new(true));
    let sink = Box::new(Sink {
        tx,
        open: open.clone(),
    });
    let Some(sid) = (if trusted {
        app.connect_trusted(sink)
    } else {
        app.connect(sink)
    }) else {
        return;
    };
    log::info!(
        "ws {peer}: session {sid}{}",
        if trusted { " (ingress)" } else { "" }
    );
    let mut authed = trusted;
    let auth_by = Instant::now() + opts.auth_timeout;
    'conn: loop {
        if stop.load(Ordering::Relaxed) {
            // What the app answered last (a `hub/reboot`) goes first.
            while let Ok(Out::Text(frame)) = rx.try_recv() {
                let _ = ws.send(Message::text(frame));
            }
            let _ = ws.close(Some(CloseFrame {
                code: CloseCode::Away,
                reason: "the hub stops".into(),
            }));
            let _ = ws.flush();
            break;
        }
        match ws.read() {
            Ok(Message::Text(t)) => app.text(sid, t.to_string()),
            Ok(Message::Close(_)) => break,
            Ok(_) => {}
            Err(e) if timed_out(&e) => {}
            Err(tungstenite::Error::Capacity(e)) => {
                log::warn!("ws {peer}: {e}");
                let _ = ws.close(Some(CloseFrame {
                    code: CloseCode::Size,
                    reason: "message too long".into(),
                }));
                let _ = ws.flush();
                break;
            }
            Err(e) => {
                log::info!("ws {peer}: {e}");
                break;
            }
        }
        while let Ok(out) = rx.try_recv() {
            let sent = match out {
                Out::Text(frame) => {
                    if !authed && auth_ok(&frame) {
                        authed = true;
                    }
                    ws.send(Message::text(frame))
                }
                Out::Ping => ws.send(Message::Ping(Vec::new().into())),
                Out::Close => {
                    let _ = ws.close(Some(CloseFrame {
                        code: CloseCode::Again,
                        reason: "too far behind".into(),
                    }));
                    let _ = ws.flush();
                    break 'conn;
                }
            };
            if let Err(e) = sent {
                log::info!("ws {peer}: {e}");
                break 'conn;
            }
        }
        if !authed && Instant::now() >= auth_by {
            log::info!(
                "ws {peer}: not authenticated within {:?}",
                opts.auth_timeout
            );
            let _ = ws.close(Some(CloseFrame {
                code: CloseCode::Policy,
                reason: "authentication timed out".into(),
            }));
            let _ = ws.flush();
            break;
        }
    }
    open.store(false, Ordering::Relaxed);
    app.disconnect(sid);
    log::info!("ws {peer}: closed");
}

/// Serve on `addr` until `until` (forever if `None`), with the default
/// [`ServerOptions`] (`hubctl serve`).
pub fn serve(app: &App, addr: &str, until: Option<Instant>) -> io::Result<()> {
    let listener = TcpListener::bind(addr)?;
    log::info!("web UI on http://{addr}/, WebSocket JSON API on ws://{addr}/api");
    run(
        app,
        listener,
        ServerOptions::default(),
        Arc::new(AtomicBool::new(false)),
        until,
    )
}

/// Serve the connections of `listener` until `stop` is set (open
/// WebSocket connections are closed then, "going away") or `until`.
pub fn run(
    app: &App,
    listener: TcpListener,
    opts: ServerOptions,
    stop: Arc<AtomicBool>,
    until: Option<Instant>,
) -> io::Result<()> {
    listener.set_nonblocking(true)?;
    let opts = Arc::new(opts);
    let slots = Arc::new(Slots::default());
    let mut refused = Refused::default();
    loop {
        if stop.load(Ordering::Relaxed) || until.is_some_and(|t| Instant::now() >= t) {
            return Ok(());
        }
        match listener.accept() {
            Ok((stream, peer)) => {
                let ip = peer_ip(&peer);
                let counted = opts.trusted_proxy.map(|p| p.to_canonical()) != Some(ip);
                let Some(slot) = slots.take(ip, counted, &opts) else {
                    refuse(&stream, "503 Service Unavailable");
                    refused.note(&peer, &opts);
                    continue;
                };
                stream.set_nonblocking(false)?;
                let (app, o, s) = (app.clone(), opts.clone(), stop.clone());
                let spawned = thread::Builder::new().name("http".into()).spawn(move || {
                    connection(app, stream, &o, &s);
                    drop(slot);
                });
                if let Err(e) = spawned {
                    log::warn!("{peer}: no thread: {e}");
                }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(50))
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => {
                // Out of descriptors and the like: wait, do not end the server.
                log::warn!("accept: {e}");
                thread::sleep(Duration::from_millis(500));
            }
        }
    }
}

/// The connections open, in all and by address.
#[derive(Default)]
struct Slots {
    active: AtomicUsize,
    by_ip: Mutex<HashMap<IpAddr, usize>>,
}

impl Slots {
    /// A slot for a connection from `ip` (`counted`: not the trusted
    /// proxy's, so against its address's limit and outside the proxy's
    /// reserve); `None` when the server or the address is full.
    fn take(self: &Arc<Self>, ip: IpAddr, counted: bool, opts: &ServerOptions) -> Option<Slot> {
        let mut by_ip = self.by_ip.lock().unwrap_or_else(|p| p.into_inner());
        let reserve = if counted && opts.trusted_proxy.is_some() {
            opts.ingress_reserve.min(opts.max_connections)
        } else {
            0
        };
        if self.active.load(Ordering::Relaxed) + reserve >= opts.max_connections {
            return None;
        }
        if counted {
            let n = by_ip.entry(ip).or_insert(0);
            if *n >= opts.max_per_ip {
                return None;
            }
            *n += 1;
        }
        self.active.fetch_add(1, Ordering::Relaxed);
        Some(Slot {
            slots: self.clone(),
            ip: counted.then_some(ip),
        })
    }
}

/// A connection's slot, given back when it ends.
struct Slot {
    slots: Arc<Slots>,
    ip: Option<IpAddr>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut by_ip = self.slots.by_ip.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(ip) = self.ip
            && let Some(n) = by_ip.get_mut(&ip)
        {
            *n -= 1;
            if *n == 0 {
                by_ip.remove(&ip);
            }
        }
        self.slots.active.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Refused connections, logged at most every 10 s.
#[derive(Default)]
struct Refused {
    since_log: u32,
    logged: Option<Instant>,
}

impl Refused {
    fn note(&mut self, peer: &std::net::SocketAddr, opts: &ServerOptions) {
        self.since_log += 1;
        if self
            .logged
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(10))
        {
            log::warn!(
                "{peer}: refused ({} refused since the last warning; at most {} connections, {} per address, {} kept for ingress)",
                self.since_log,
                opts.max_connections,
                opts.max_per_ip,
                if opts.trusted_proxy.is_some() {
                    opts.ingress_reserve
                } else {
                    0
                }
            );
            self.since_log = 0;
            self.logged = Some(Instant::now());
        }
    }
}

fn next_text(
    ws: &mut WebSocket<tungstenite::stream::MaybeTlsStream<TcpStream>>,
) -> Result<String, String> {
    loop {
        match ws.read().map_err(|e| e.to_string())? {
            Message::Text(t) => return Ok(t.to_string()),
            Message::Close(_) => return Err("closed".into()),
            _ => {}
        }
    }
}

/// Authenticate, send each request (an `id` is added when missing), print
/// every frame until all results arrived, then for `listen` more seconds.
pub fn ws_call(
    url: &str,
    token: &str,
    requests: &[String],
    listen: Duration,
) -> Result<(), String> {
    let (mut ws, _) = tungstenite::connect(url).map_err(|e| format!("{url}: {e}"))?;
    println!("{}", next_text(&mut ws)?);
    ws.send(Message::text(
        serde_json::json!({"type": "auth", "token": token}).to_string(),
    ))
    .map_err(|e| e.to_string())?;
    let ok = next_text(&mut ws)?;
    println!("{ok}");
    if !ok.contains("\"auth_ok\"") {
        return Err("authentication failed".into());
    }
    let mut waiting = Vec::new();
    for (i, r) in requests.iter().enumerate() {
        let mut v: serde_json::Value = serde_json::from_str(r).map_err(|e| format!("{r}: {e}"))?;
        if v.get("id").is_none() {
            v["id"] = (i as u64 + 1).into();
        }
        waiting.push(v["id"].clone());
        ws.send(Message::text(v.to_string()))
            .map_err(|e| e.to_string())?;
    }
    while !waiting.is_empty() {
        let t = next_text(&mut ws)?;
        println!("{t}");
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&t)
            && v["type"] == "result"
        {
            waiting.retain(|id| *id != v["id"]);
        }
    }
    if let tungstenite::stream::MaybeTlsStream::Plain(s) = ws.get_ref() {
        let _ = s.set_read_timeout(Some(Duration::from_millis(200)));
    }
    let until = Instant::now() + listen;
    while Instant::now() < until {
        match ws.read() {
            Ok(Message::Text(t)) => println!("{t}"),
            Ok(Message::Close(_)) => break,
            Ok(_) => {}
            Err(e) if timed_out(&e) => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    let _ = ws.close(None);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_ingress_proxy_skips_the_token() {
        let proxy: IpAddr = "172.30.32.2".parse().unwrap();
        let lan: IpAddr = "192.168.1.20".parse().unwrap();
        let opts = ServerOptions {
            trusted_proxy: Some(proxy),
            ..Default::default()
        };
        let ingress = "get /api http/1.1\r\nupgrade: websocket\r\nx-ingress-path: /api/hassio_ingress/abc\r\n\r\n";
        let direct = "get /api http/1.1\r\nupgrade: websocket\r\n\r\n";
        assert!(through_ingress(ingress, Some(proxy), &opts));
        assert!(
            !through_ingress(direct, Some(proxy), &opts),
            "the proxy's address without its header"
        );
        assert!(
            !through_ingress(ingress, Some(lan), &opts),
            "the header from another address"
        );
        assert!(!through_ingress(ingress, None, &opts));
        assert!(
            !through_ingress(ingress, Some(proxy), &ServerOptions::default()),
            "no proxy configured"
        );
        let mapped: std::net::SocketAddr = "[::ffff:172.30.32.2]:40000".parse().unwrap();
        assert!(
            through_ingress(ingress, Some(peer_ip(&mapped)), &opts),
            "the proxy on a dual-stack listener"
        );
    }

    #[test]
    fn other_peers_leave_the_ingress_reserve() {
        let proxy: IpAddr = "172.30.32.2".parse().unwrap();
        let lan = |i: u8| IpAddr::from([192, 168, 1, i]);
        let opts = ServerOptions {
            trusted_proxy: Some(proxy),
            max_connections: 6,
            ingress_reserve: 2,
            ..Default::default()
        };
        let slots = Arc::new(Slots::default());
        let mut held: Vec<Slot> = (1..=4)
            .map(|i| slots.take(lan(i), true, &opts).expect("a LAN slot"))
            .collect();
        assert!(
            slots.take(lan(9), true, &opts).is_none(),
            "into the reserve"
        );
        held.push(slots.take(proxy, false, &opts).expect("the proxy's"));
        held.push(slots.take(proxy, false, &opts).expect("the proxy's"));
        assert!(slots.take(proxy, false, &opts).is_none(), "all taken");
        held.truncate(3);
        assert!(
            slots.take(lan(9), true, &opts).is_some(),
            "a LAN slot again"
        );

        // Without a proxy nothing is kept.
        let opts = ServerOptions {
            trusted_proxy: None,
            ..opts
        };
        let slots = Arc::new(Slots::default());
        let held: Vec<Slot> = (1..=6)
            .map(|i| slots.take(lan(i), true, &opts).expect("a slot"))
            .collect();
        assert_eq!(held.len(), 6);
        assert!(slots.take(lan(9), true, &opts).is_none());
    }

    #[test]
    fn auth_ok_is_recognised() {
        assert!(auth_ok(
            r#"{"type":"auth_ok","hub":"zigbee-rs-hub","api_version":"1.10","zdef_versions":[1],"features":[]}"#
        ));
        assert!(!auth_ok(
            r#"{"type":"auth_required","hub":"x","api_version":"1.10"}"#
        ));
        assert!(!auth_ok(r#"{"type":"auth_invalid","message":"auth_ok"}"#));
        assert!(!auth_ok("auth_ok"));
    }
}
