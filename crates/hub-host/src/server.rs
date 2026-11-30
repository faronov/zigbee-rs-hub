//! The hub's HTTP server on a general-purpose OS (`hubctl serve`, the
//! Linux daemon `zigbee-rs-hub`): the WebSocket JSON API (spec
//! device-support 14) on `/api`, the embedded web UI on `/` and its tab
//! modules on `/ui/<build>/<name>.js`, the web tools on `/zdefc/…` (the
//! paths the firmware serves), and [`ws_call`], a minimal client.
//!
//! One thread per connection. A WebSocket connection's thread reads with a
//! short timeout and sends the app's frames in between; a peer that stops
//! reading is dropped by the write timeout, a silent one by the app's
//! keepalive pings.
//!
//! Home Assistant ingress ([`ServerOptions::trusted_proxy`]): a WebSocket
//! upgrade that carries `X-Ingress-Path` and comes from the Supervisor's
//! proxy address is authenticated already (Home Assistant checked its
//! user), as an in-process session is; any other connection authenticates
//! with the token.

use std::io::{self, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use hub_app::{App, SessionSink};
use tungstenite::protocol::CloseFrame;
use tungstenite::protocol::frame::coding::CloseCode;
use tungstenite::{Message, WebSocket};

/// What the server accepts.
#[derive(Debug, Clone)]
pub struct ServerOptions {
    /// The Home Assistant Supervisor's ingress proxy (`172.30.32.2` in an
    /// add-on): its WebSocket upgrades with `X-Ingress-Path` need no token.
    pub trusted_proxy: Option<IpAddr>,
    /// Connections served at once; more are closed at once.
    pub max_connections: usize,
    /// A WebSocket peer that takes no frame for this long is dropped.
    pub write_timeout: Duration,
}

impl Default for ServerOptions {
    fn default() -> Self {
        Self {
            trusted_proxy: None,
            max_connections: 64,
            write_timeout: Duration::from_secs(30),
        }
    }
}

fn timed_out(e: &tungstenite::Error) -> bool {
    matches!(e, tungstenite::Error::Io(io) if matches!(io.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut))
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
    opts.trusted_proxy.is_some_and(|p| peer == Some(p))
        && head.lines().any(|l| l.starts_with("x-ingress-path:"))
}

/// A plain HTTP request (no WebSocket upgrade): the web UI on `/` and
/// `/ui/…`, the web tools on `/zdefc/…`.
fn http_page(app: &App, stream: &mut TcpStream, opts: &ServerOptions) -> io::Result<Next> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buf = [0u8; 4096];
    let mut n = 0;
    while n < buf.len() {
        n = stream.peek(&mut buf)?;
        if n == 0 || buf[..n].windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    let head = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
    if head
        .lines()
        .any(|l| l.starts_with("upgrade:") && l.contains("websocket"))
    {
        let peer = stream.peer_addr().ok().map(|a| a.ip());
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
    // Consume the peeked request: closing a socket with unread input
    // resets it, which cuts large responses (the web tools) short.
    let _ = io::Read::read(stream, &mut buf[..n]);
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
    let peer = stream
        .peer_addr()
        .map(|a| a.to_string())
        .unwrap_or_default();
    let _ = stream.set_nodelay(true);
    let trusted = match http_page(&app, &mut stream, opts) {
        Ok(Next::Served) => return,
        Ok(Next::Upgrade { trusted }) => trusted,
        Err(e) => {
            log::warn!("http {peer}: {e}");
            return;
        }
    };
    let mut ws = match tungstenite::accept(stream) {
        Ok(ws) => ws,
        Err(e) => {
            log::warn!("ws {peer}: handshake: {e}");
            return;
        }
    };
    let _ = ws
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(20)));
    let _ = ws.get_ref().set_write_timeout(Some(opts.write_timeout));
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
            Err(e) => {
                log::info!("ws {peer}: {e}");
                break;
            }
        }
        while let Ok(out) = rx.try_recv() {
            let sent = match out {
                Out::Text(frame) => ws.send(Message::text(frame)),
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
    let active = Arc::new(AtomicUsize::new(0));
    loop {
        if stop.load(Ordering::Relaxed) || until.is_some_and(|t| Instant::now() >= t) {
            return Ok(());
        }
        match listener.accept() {
            Ok((stream, peer)) => {
                stream.set_nonblocking(false)?;
                if active.load(Ordering::Relaxed) >= opts.max_connections {
                    log::warn!("{peer}: refused, {} connections open", opts.max_connections);
                    continue;
                }
                active.fetch_add(1, Ordering::Relaxed);
                let (app, o, s, a) = (app.clone(), opts.clone(), stop.clone(), active.clone());
                let spawned = thread::Builder::new().name("http".into()).spawn(move || {
                    connection(app, stream, &o, &s);
                    a.fetch_sub(1, Ordering::Relaxed);
                });
                if let Err(e) = spawned {
                    active.fetch_sub(1, Ordering::Relaxed);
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
    }
}
