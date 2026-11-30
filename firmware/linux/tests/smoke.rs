//! The daemon end to end on its simulated radio: it starts, serves the
//! web UI and the WebSocket API with the token from its data directory,
//! answers what only the ESP hubs have `unsupported`, keeps its data over
//! a restart, and stops on SIGTERM. `ZRH_SMOKE_BIN` runs another build of
//! it (CI: the static musl binary).

use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value as J, json};
use tungstenite::{Message, WebSocket, stream::MaybeTlsStream};

type Ws = WebSocket<MaybeTlsStream<TcpStream>>;

fn binary() -> PathBuf {
    std::env::var_os("ZRH_SMOKE_BIN").map_or_else(
        || PathBuf::from(env!("CARGO_BIN_EXE_zigbee-rs-hub")),
        PathBuf::from,
    )
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

struct Hub {
    child: Child,
    port: u16,
}

impl Hub {
    fn start(data: &std::path::Path, port: u16) -> Hub {
        let child = Command::new(binary())
            .args(["--radio", "sim", "--sim-devices", "--listen"])
            .arg(format!("127.0.0.1:{port}"))
            .arg("--data-dir")
            .arg(data)
            .env_remove("ZRH_CONFIG")
            .stdout(Stdio::null())
            .spawn()
            .expect("zigbee-rs-hub");
        let until = Instant::now() + Duration::from_secs(30);
        while TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(Instant::now() < until, "no HTTP server");
            std::thread::sleep(Duration::from_millis(50));
        }
        Hub { child, port }
    }

    fn connect(&self, token: &str) -> Ws {
        let (mut ws, _) =
            tungstenite::connect(format!("ws://127.0.0.1:{}/api", self.port)).unwrap();
        assert_eq!(next(&mut ws)["type"], "auth_required");
        ws.send(Message::text(
            json!({"type": "auth", "token": token}).to_string(),
        ))
        .unwrap();
        assert_eq!(next(&mut ws)["type"], "auth_ok");
        ws
    }

    /// SIGTERM; the exit status.
    fn stop(mut self) -> std::process::ExitStatus {
        // SAFETY: kill(2) on our own child.
        unsafe { libc::kill(self.child.id() as i32, libc::SIGTERM) };
        let until = Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(st) = self.child.try_wait().unwrap() {
                return st;
            }
            assert!(Instant::now() < until, "still running 15 s after SIGTERM");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

fn next(ws: &mut Ws) -> J {
    loop {
        if let Message::Text(t) = ws.read().unwrap() {
            return serde_json::from_str(&t).unwrap();
        }
    }
}

fn call(ws: &mut Ws, id: u64, req: J) -> J {
    let mut req = req;
    req["id"] = id.into();
    ws.send(Message::text(req.to_string())).unwrap();
    loop {
        let m = next(ws);
        if m["type"] == "result" && m["id"] == id {
            return m;
        }
    }
}

/// `hub/info` once the hub has its three devices.
fn three_devices(ws: &mut Ws) -> J {
    let until = Instant::now() + Duration::from_secs(20);
    for id in 100.. {
        let info = call(ws, id, json!({"type": "hub/info"}));
        if info["result"]["devices"] == 3 {
            return info;
        }
        assert!(Instant::now() < until, "{info}");
        std::thread::sleep(Duration::from_millis(200));
    }
    unreachable!()
}

fn http_get(port: u16, path: &str) -> String {
    use std::io::{Read, Write};
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(s, "GET {path} HTTP/1.1\r\nHost: hub\r\n\r\n").unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).unwrap();
    String::from_utf8_lossy(&out)
        .lines()
        .next()
        .unwrap_or("")
        .to_string()
}

#[test]
fn serves_the_api_keeps_its_data_and_stops_on_sigterm() {
    let data =
        PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("smoke-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    let port = free_port();
    let hub = Hub::start(&data, port);
    assert_eq!(http_get(port, "/"), "HTTP/1.1 200 OK");
    assert_eq!(http_get(port, "/nope"), "HTTP/1.1 404 Not Found");

    let token = std::fs::read_to_string(data.join("token")).unwrap();
    let mut ws = hub.connect(token.trim());
    // The simulated devices are imported once the NCP session is up.
    let info = three_devices(&mut ws);
    let r = &info["result"];
    assert!(r["name"].as_str().unwrap().ends_with("(Linux)"), "{r}");
    let maint: Vec<&str> = r["maintenance"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(J::as_str)
        .collect();
    for f in ["logs", "reboot", "token_rotate", "backup"] {
        assert!(maint.contains(&f), "{f} in {maint:?}");
    }
    for f in ["firmware", "ncp_update", "wifi", "mode"] {
        assert!(!maint.contains(&f), "{f} in {maint:?}");
    }
    let sys = call(&mut ws, 2, json!({"type": "hub/system"}));
    assert_eq!(sys["result"]["mode"], "linux", "{sys}");
    assert_eq!(sys["result"]["radio"]["backend"], "zrhp", "{sys}");
    for (id, ty) in [
        (3, "firmware/status"),
        (4, "ncp/update/begin"),
        (5, "storage/status"),
    ] {
        let r = call(&mut ws, id, json!({"type": ty}));
        assert_eq!(r["error"]["code"], "unsupported", "{ty}: {r}");
    }
    assert_eq!(
        call(&mut ws, 6, json!({"type": "ncp/status"}))["result"]["backend"],
        "zrhp"
    );
    drop(ws);
    assert!(hub.stop().success(), "a clean exit on SIGTERM");

    // The same data directory: the token and the device registry are kept.
    let hub = Hub::start(&data, port);
    let mut ws = hub.connect(token.trim());
    three_devices(&mut ws);
    drop(ws);
    assert!(hub.stop().success());
    let _ = std::fs::remove_dir_all(&data);
}
