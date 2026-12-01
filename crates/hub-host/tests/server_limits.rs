//! The HTTP server against clients that send part of a request and wait:
//! they are closed when the request head's deadline passes (the server
//! waits in reads, it does not spin), so they cannot keep every connection
//! busy, and one address holds at most its share of the connections. A
//! WebSocket session that does not authenticate is closed at its deadline,
//! and an oversized message closes its session unread.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use hub_app::{App, AppConfig, Backend};
use hub_host::server::{self, ServerOptions};
use hub_ncp::lifecycle::{Hub, HubConfig};
use hub_ncp::sim::SimNcp;
use hub_ncp::store::Store;
use hub_ncp::transport::{Line, pipe};
use tungstenite::Message;
use tungstenite::protocol::frame::coding::CloseCode;

/// One test at a time: the first measures the process's CPU time.
static ONE: Mutex<()> = Mutex::new(());

struct Running {
    app: App,
    ncp: Hub,
    sim: SimNcp,
    port: u16,
    stop: Arc<AtomicBool>,
    server: Option<thread::JoinHandle<std::io::Result<()>>>,
}

impl Running {
    fn start(opts: ServerOptions) -> Running {
        let (host, ncp_end) = pipe::pair();
        let sim = SimNcp::start(ncp_end);
        let (rx, tx) = host.split();
        let mut hc = HubConfig::default();
        hc.driver.lines = vec![Line::BR_DEFAULT];
        let rng: hub_ncp::lifecycle::Rng = Arc::new(|b: &mut [u8]| b.fill(0x5a));
        let ncp = Hub::start(hc, rx, tx, None, Store::volatile(), rng);
        assert!(ncp.wait_ready(Duration::from_secs(20)));
        let cfg = AppConfig {
            api_token: "secret".into(),
            ..AppConfig::default()
        };
        let app = App::start_backend(Backend::zrhp(ncp.clone()), cfg, None);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let server = {
            let (app, stop) = (app.clone(), stop.clone());
            thread::spawn(move || server::run(&app, listener, opts, stop, None))
        };
        Running {
            app,
            ncp,
            sim,
            port,
            stop,
            server: Some(server),
        }
    }

    /// A connection that sends part of a request head and waits.
    fn partial(&self) -> TcpStream {
        let mut s = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        s.write_all(b"GET / HTTP/1.1\r\nHost: hub\r\n").unwrap();
        s
    }

    /// The status line of `GET path`.
    fn get(&self, path: &str) -> String {
        let mut s = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let _ = write!(s, "GET {path} HTTP/1.1\r\nHost: hub\r\n\r\n");
        let mut out = Vec::new();
        let _ = s.read_to_end(&mut out);
        String::from_utf8_lossy(&out)
            .lines()
            .next()
            .unwrap_or("")
            .to_string()
    }

    fn finish(mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        self.server.take().unwrap().join().unwrap().unwrap();
        assert!(self.app.shutdown());
        self.ncp.shutdown();
        self.sim.stop();
    }
}

/// What the server sent within `wait` before closing (or nothing yet).
fn answer(s: &mut TcpStream, wait: Duration) -> String {
    s.set_read_timeout(Some(wait)).unwrap();
    let mut out = Vec::new();
    let mut b = [0u8; 256];
    while let Ok(n) = s.read(&mut b) {
        if n == 0 {
            break;
        }
        out.extend_from_slice(&b[..n]);
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// User and system CPU time of this process.
fn cpu_time() -> Duration {
    // SAFETY: getrusage fills the zeroed struct.
    let ru = unsafe {
        let mut ru: libc::rusage = std::mem::zeroed();
        assert_eq!(libc::getrusage(libc::RUSAGE_SELF, &mut ru), 0);
        ru
    };
    let tv = |t: libc::timeval| Duration::new(t.tv_sec as u64, t.tv_usec as u32 * 1000);
    tv(ru.ru_utime) + tv(ru.ru_stime)
}

#[test]
fn partial_requests_are_closed_at_their_deadline() {
    let _one = ONE.lock().unwrap_or_else(|p| p.into_inner());
    let head_timeout = Duration::from_millis(1500);
    let r = Running::start(ServerOptions {
        head_timeout,
        max_per_ip: 64,
        ..ServerOptions::default()
    });
    assert_eq!(r.get("/"), "HTTP/1.1 200 OK");

    // Every connection the server serves: part of a request each.
    let t0 = Instant::now();
    let mut partial: Vec<TcpStream> = (0..64).map(|_| r.partial()).collect();
    thread::sleep(Duration::from_millis(200));
    // Full: a 65th is refused at once.
    assert_eq!(r.get("/"), "HTTP/1.1 503 Service Unavailable");
    // The server waits in reads meanwhile.
    let (cpu0, wall0) = (cpu_time(), Instant::now());
    thread::sleep(Duration::from_millis(600));
    let (cpu, wall) = (cpu_time() - cpu0, wall0.elapsed());
    assert!(
        cpu < wall / 4,
        "{cpu:?} of CPU in {wall:?} with 64 requests waiting"
    );

    // Served once the partial requests' deadline passed.
    loop {
        let status = r.get("/");
        if status == "HTTP/1.1 200 OK" {
            break;
        }
        assert_eq!(status, "HTTP/1.1 503 Service Unavailable");
        assert!(
            t0.elapsed() < head_timeout + Duration::from_secs(3),
            "still refused {:?} after the partial requests",
            t0.elapsed()
        );
        thread::sleep(Duration::from_millis(50));
    }
    assert!(t0.elapsed() >= head_timeout - Duration::from_millis(300));
    // Each of them was answered 408 and closed.
    for s in &mut partial {
        assert!(answer(s, Duration::from_secs(2)).starts_with("HTTP/1.1 408"));
    }

    // A WebSocket upgrade (its head read before the handshake) still works.
    let (mut ws, _) = tungstenite::connect(format!("ws://127.0.0.1:{}/api", r.port)).unwrap();
    let first = loop {
        if let Message::Text(t) = ws.read().unwrap() {
            break t.to_string();
        }
    };
    assert!(first.contains("auth_required"), "{first}");
    drop(ws);
    r.finish();
}

#[test]
fn one_address_holds_at_most_its_share() {
    let _one = ONE.lock().unwrap_or_else(|p| p.into_inner());
    let opts = ServerOptions {
        head_timeout: Duration::from_secs(2),
        max_per_ip: 4,
        ..ServerOptions::default()
    };
    let r = Running::start(opts.clone());
    let mut held: Vec<TcpStream> = (0..4).map(|_| r.partial()).collect();
    thread::sleep(Duration::from_millis(100));
    let mut fifth = r.partial();
    assert!(answer(&mut fifth, Duration::from_millis(500)).starts_with("HTTP/1.1 503"));
    for s in &mut held {
        assert_eq!(answer(s, Duration::from_millis(50)), "", "not refused");
    }
    drop(held);
    thread::sleep(Duration::from_millis(100));
    assert_eq!(r.get("/"), "HTTP/1.1 200 OK");
    r.finish();

    // The trusted proxy (Home Assistant's ingress) is not limited by address.
    let r = Running::start(ServerOptions {
        trusted_proxy: Some("127.0.0.1".parse().unwrap()),
        ..opts
    });
    let mut held: Vec<TcpStream> = (0..6).map(|_| r.partial()).collect();
    thread::sleep(Duration::from_millis(100));
    for s in &mut held {
        assert_eq!(answer(s, Duration::from_millis(50)), "", "refused");
    }
    r.finish();
}

type Ws = tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<TcpStream>>;

/// A WebSocket session of `r` (its `auth_required` read), reading with a
/// short timeout.
fn session(r: &Running) -> Ws {
    let (mut ws, _) = tungstenite::connect(format!("ws://127.0.0.1:{}/api", r.port)).unwrap();
    if let tungstenite::stream::MaybeTlsStream::Plain(s) = ws.get_ref() {
        s.set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
    }
    let first = next(&mut ws, Duration::from_secs(5)).unwrap();
    assert!(first.contains("auth_required"), "{first}");
    ws
}

/// The session's next text frame within `wait`: `Err` with the close code
/// (`None`: closed without one, or reset) when it ends first.
fn next(ws: &mut Ws, wait: Duration) -> Result<String, Option<CloseCode>> {
    let until = Instant::now() + wait;
    loop {
        match ws.read() {
            Ok(Message::Text(t)) => return Ok(t.to_string()),
            Ok(Message::Close(f)) => return Err(f.map(|f| f.code)),
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                assert!(Instant::now() < until, "nothing within {wait:?}");
            }
            Err(_) => return Err(None),
        }
    }
}

/// The result of request `id` (other frames skipped).
fn result(ws: &mut Ws, id: u64) -> Result<serde_json::Value, Option<CloseCode>> {
    loop {
        let v: serde_json::Value =
            serde_json::from_str(&next(ws, Duration::from_secs(10))?).unwrap();
        if v["type"] == "result" && v["id"] == id {
            return Ok(v);
        }
    }
}

fn send(ws: &mut Ws, v: serde_json::Value) {
    ws.send(Message::text(v.to_string())).unwrap();
}

#[test]
fn sessions_that_do_not_authenticate_are_closed() {
    let _one = ONE.lock().unwrap_or_else(|p| p.into_inner());
    let auth_timeout = Duration::from_millis(1500);
    let r = Running::start(ServerOptions {
        auth_timeout,
        ..ServerOptions::default()
    });
    let t0 = Instant::now();
    let mut idle = session(&r);
    let mut wrong = session(&r);
    send(
        &mut wrong,
        serde_json::json!({"type": "auth", "token": "guess"}),
    );
    let mut ok = session(&r);
    send(
        &mut ok,
        serde_json::json!({"type": "auth", "token": "secret"}),
    );
    let answer = next(&mut ok, Duration::from_secs(5)).unwrap();
    assert!(answer.contains("\"auth_ok\""), "{answer}");

    assert_eq!(
        next(&mut idle, Duration::from_secs(5)),
        Err(Some(CloseCode::Policy))
    );
    assert!(t0.elapsed() >= auth_timeout - Duration::from_millis(200));
    let closed = loop {
        match next(&mut wrong, Duration::from_secs(5)) {
            Ok(frame) => assert!(frame.contains("auth_invalid"), "{frame}"),
            Err(code) => break code,
        }
    };
    assert!(
        matches!(closed, Some(CloseCode::Policy) | None),
        "{closed:?}"
    );

    // The authenticated one is served past the deadline.
    thread::sleep(Duration::from_millis(500));
    send(&mut ok, serde_json::json!({"id": 1, "type": "hub/info"}));
    assert_eq!(result(&mut ok, 1).unwrap()["success"], true);
    drop(ok);
    r.finish();
}

#[test]
fn oversized_messages_close_the_session() {
    let _one = ONE.lock().unwrap_or_else(|p| p.into_inner());
    let r = Running::start(ServerOptions {
        max_message: 32 * 1024,
        ..ServerOptions::default()
    });
    let mut ws = session(&r);
    send(
        &mut ws,
        serde_json::json!({"type": "auth", "token": "secret"}),
    );
    assert!(
        next(&mut ws, Duration::from_secs(5))
            .unwrap()
            .contains("auth_ok")
    );
    // A request of the size the firmware takes is served.
    let pad = "x".repeat(15 * 1024);
    send(
        &mut ws,
        serde_json::json!({"id": 1, "type": "hub/info", "pad": pad}),
    );
    assert_eq!(result(&mut ws, 1).unwrap()["success"], true);
    // A longer one than the limit ends the session unanswered.
    let pad = "x".repeat(40 * 1024);
    let _ = ws.send(Message::text(
        serde_json::json!({"id": 2, "type": "hub/info", "pad": pad}).to_string(),
    ));
    let end = result(&mut ws, 2).unwrap_err();
    assert!(matches!(end, Some(CloseCode::Size) | None), "{end:?}");
    // The server goes on.
    let mut again = session(&r);
    send(
        &mut again,
        serde_json::json!({"type": "auth", "token": "secret"}),
    );
    assert!(
        next(&mut again, Duration::from_secs(5))
            .unwrap()
            .contains("auth_ok")
    );
    drop(again);
    r.finish();
}
