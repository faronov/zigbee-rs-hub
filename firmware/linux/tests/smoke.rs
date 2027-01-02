//! The daemon end to end on its simulated radio: it starts, serves the
//! web UI and the WebSocket API with the token from its data directory,
//! answers what only the ESP hubs have `unsupported`, keeps its data over
//! a restart, reports the previous run's panic (`hub/crash`), and stops on
//! SIGTERM; the same on the simulated Z-Stack NCP (`--backend znp`); the
//! Matter bridge bridges the devices of every backend, and turns off.
//! `ZRH_SMOKE_BIN` runs another build of it (CI: the static musl binary).
//! `ZRH_SMOKE_ARCH` checks its update target. `ZRH_SMOKE_QEMU` can name
//! a user-mode emulator on Linux without binfmt handlers.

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

/// A UDP port for the Matter bridge (each daemon its own: the tests run
/// at once).
fn free_udp_port() -> u16 {
    std::net::UdpSocket::bind("0.0.0.0:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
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
        Hub::start_with(data, port, &[])
    }

    fn start_with(data: &std::path::Path, port: u16, extra: &[&str]) -> Hub {
        let mut command = if let Some(qemu) = std::env::var_os("ZRH_SMOKE_QEMU") {
            let mut cmd = Command::new(qemu);
            cmd.arg(binary());
            cmd
        } else {
            Command::new(binary())
        };
        let child = command
            .args(extra)
            .args(["--matter-port", &free_udp_port().to_string()])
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

/// The daemon binds its HTTP port, hashes its executable for crash reports,
/// then writes the token. Allow for a large debug binary or an emulated CPU.
fn token(data: &std::path::Path) -> String {
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        if let Ok(t) = std::fs::read_to_string(data.join("token"))
            && !t.trim().is_empty()
        {
            return t.trim().to_string();
        }
        assert!(Instant::now() < until, "no token in {}", data.display());
        std::thread::sleep(Duration::from_millis(50));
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

    let token = token(&data);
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
    // A ZRHP radio is updated over its own link (`ncp_update`).
    for f in [
        "logs",
        "reboot",
        "token_rotate",
        "backup",
        "ncp_update",
        "updates",
    ] {
        assert!(maint.contains(&f), "{f} in {maint:?}");
    }
    for f in ["firmware", "wifi", "mode"] {
        assert!(!maint.contains(&f), "{f} in {maint:?}");
    }
    // The generated token went to stderr only, not into `hub/logs`.
    let logs = call(&mut ws, 20, json!({"type": "hub/logs"})).to_string();
    assert!(logs.contains("API token generated"), "{logs}");
    assert!(!logs.contains(token.trim()), "{logs}");
    let sys = call(&mut ws, 2, json!({"type": "hub/system"}));
    assert_eq!(sys["result"]["mode"], "linux", "{sys}");
    assert_eq!(sys["result"]["radio"]["backend"], "zrhp", "{sys}");
    // The data directory's file system, the update settings in effect.
    assert!(
        sys["result"]["disk"]["available_kib"].as_u64() > Some(0),
        "{sys}"
    );
    assert_eq!(sys["result"]["updates"]["ota"], "store", "{sys}");
    // The hub's own update is off unless configured: its status says why.
    let r = call(&mut ws, 3, json!({"type": "firmware/status"}));
    if let Ok(arch) = std::env::var("ZRH_SMOKE_ARCH") {
        let version = env!("CARGO_PKG_VERSION");
        assert_eq!(r["result"]["board"], format!("linux-{arch}"), "{r}");
        assert_eq!(
            r["result"]["asset"],
            format!("zigbee-rs-hub-{version}-linux-{arch}"),
            "{r}"
        );
    }
    assert_eq!(
        (
            r["result"]["method"].as_str(),
            r["result"]["allowed"].as_bool()
        ),
        (Some("linux"), Some(false)),
        "{r}"
    );
    assert!(
        r["result"]["why_not"]
            .as_str()
            .unwrap()
            .contains("self_update"),
        "{r}"
    );
    for (id, ty) in [(8, "firmware/update"), (5, "storage/status")] {
        let r = call(&mut ws, id, json!({"type": ty}));
        assert_eq!(r["error"]["code"], "unsupported", "{ty}: {r}");
    }
    let r = call(&mut ws, 9, json!({"type": "updates/set", "ota": "stream"}));
    assert_eq!(r["result"]["restart_required"], true, "{r}");
    assert_eq!(r["result"]["next"]["ota"], "stream", "{r}");
    // The simulated NCP is no zigbee-rs NCP of a known board: no FW_*.
    let r = call(&mut ws, 4, json!({"type": "ncp/update/status"}));
    assert_eq!(r["result"]["zrhp"]["supported"], false, "{r}");
    let r = call(
        &mut ws,
        7,
        json!({"type": "ncp/update/begin", "size": 1000}),
    );
    assert_eq!(r["error"]["code"], "unsupported", "{r}");
    assert_eq!(
        call(&mut ws, 6, json!({"type": "ncp/status"}))["result"]["backend"],
        "zrhp"
    );
    drop(ws);
    assert!(hub.stop().success(), "a clean exit on SIGTERM");

    // The same data directory: the token and the device registry are kept.
    // The run before ended in a panic (its record as the panic hook writes
    // it): reported once, as the ESP hubs' crashes are, without the token.
    let panic = json!({
        "panic": "thread 'hub-app' panicked at crates/hub-app/src/app.rs:1:1: smoke",
        "thread": "hub-app",
        "firmware": {"version": "zigbee-rs-hub-0.0.1", "commit": "", "elf_sha256": "ab".repeat(32), "release": false},
        "boot_id": "0badf00d",
        "uptime_s": 42,
        "time": null,
        "log": [format!("a client sent {}", token.trim()), "the last line before the panic"],
    });
    std::fs::write(data.join("crash.json"), panic.to_string()).unwrap();
    let hub = Hub::start(&data, port);
    let mut ws = hub.connect(token.trim());
    three_devices(&mut ws);
    let sys = call(&mut ws, 7, json!({"type": "hub/system"}));
    assert_eq!(sys["result"]["crash"]["crashed"], true, "{sys}");
    // The update settings stored before: no image store, its file gone.
    assert_eq!(sys["result"]["updates"]["ota"], "stream", "{sys}");
    assert!(!data.join("ota.bin").exists());
    assert_eq!(sys["result"]["crash"]["unacked"], 1, "{sys}");
    let info = call(&mut ws, 8, json!({"type": "hub/info"}));
    assert!(
        info["result"]["maintenance"]
            .as_array()
            .unwrap()
            .contains(&json!("crash")),
        "{info}"
    );
    let c = call(&mut ws, 9, json!({"type": "hub/crash", "record": 1}));
    let rec = &c["result"]["records"][0];
    assert_eq!(rec["panic"], panic["panic"], "{c}");
    assert_eq!(
        (&rec["task"], &rec["boot_id"], &rec["running"]),
        (&json!("hub-app"), &json!("0badf00d"), &json!(false)),
        "{c}"
    );
    assert_eq!(
        rec["log"],
        json!(["a client sent <redacted>", "the last line before the panic"]),
        "{c}"
    );
    assert!(
        c["result"]["firmware"]["version"]
            .as_str()
            .unwrap()
            .starts_with("zigbee-rs-hub-"),
        "{c}"
    );
    assert_eq!(c["result"]["coredump"], J::Null, "{c}");
    let dump = call(&mut ws, 10, json!({"type": "hub/crash/coredump"}));
    assert_eq!(dump["error"]["code"], "not_found", "{dump}");
    assert!(!data.join("crash.json").exists(), "handed over once");
    drop(ws);
    assert!(hub.stop().success());
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn runs_on_the_simulated_z_stack_radio() {
    let data = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("smoke-znp-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    let port = free_port();
    let hub = Hub::start_with(&data, port, &["--backend", "znp"]);
    let token = token(&data);
    let mut ws = hub.connect(token.trim());
    three_devices(&mut ws);
    let sys = call(&mut ws, 2, json!({"type": "hub/system"}));
    assert_eq!(sys["result"]["radio"]["backend"], "znp", "{sys}");
    let net = call(&mut ws, 3, json!({"type": "network/info"}));
    assert_eq!(net["result"]["state"], "up", "{net}");
    drop(ws);
    assert!(hub.stop().success());
    let _ = std::fs::remove_dir_all(&data);
}

fn maintenance(ws: &mut Ws, id: u64) -> Vec<String> {
    let info = call(ws, id, json!({"type": "hub/info"}));
    info["result"]["maintenance"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .collect()
}

/// `matter/status` once the bridge has the three devices on endpoints.
fn bridged(ws: &mut Ws) -> J {
    let until = Instant::now() + Duration::from_secs(20);
    for id in 200.. {
        let st = call(ws, id, json!({"type": "matter/status"}));
        let r = &st["result"];
        if r["devices"] == 3 && r["endpoints"].as_u64().unwrap_or(0) >= 3 {
            return st;
        }
        assert!(Instant::now() < until, "{st}");
        std::thread::sleep(Duration::from_millis(200));
    }
    unreachable!()
}

#[test]
fn matter_bridge_on_every_backend_and_off() {
    for backend in ["zrhp", "ezsp", "znp"] {
        let data = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("smoke-matter-{backend}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&data);
        let port = free_port();
        let hub = Hub::start_with(&data, port, &["--backend", backend]);
        let token = token(&data);
        let mut ws = hub.connect(token.trim());
        three_devices(&mut ws);
        assert!(maintenance(&mut ws, 1).contains(&"matter".to_string()));
        let st = bridged(&mut ws);
        assert_eq!(st["result"]["enabled"], true, "{backend}: {st}");
        assert_eq!(st["result"]["fabrics"], 0, "{backend}: {st}");
        let p = call(&mut ws, 2, json!({"type": "matter/pairing"}));
        let code = p["result"]["manual_code"].as_str().unwrap().to_string();
        assert_eq!(code.len(), 13, "{p}");
        assert!(p["result"]["qr_code"].as_str().unwrap().starts_with("MT:"));
        assert!(p["result"]["qr_svg"].as_str().unwrap().starts_with("<svg"));
        // Its state in the data directory: the same code after a restart.
        assert!(data.join("matter/code").exists() && data.join("matter/kv").is_dir());
        if backend != "zrhp" {
            drop(ws);
            assert!(hub.stop().success());
            let _ = std::fs::remove_dir_all(&data);
            continue;
        }
        let r = call(&mut ws, 3, json!({"type": "matter/reset"}));
        assert_eq!(r["error"]["code"], "invalid_value", "{r}");
        let r = call(
            &mut ws,
            4,
            json!({"type": "matter/config/set", "enabled": false}),
        );
        assert_eq!(r["result"]["restart_required"], true, "{r}");
        drop(ws);
        assert!(hub.stop().success());
        // Off: the requests answer, no Matter thread, no pairing.
        let hub = Hub::start(&data, port);
        let mut ws = hub.connect(token.trim());
        let st = call(&mut ws, 5, json!({"type": "matter/status"}));
        assert_eq!(
            (&st["result"]["enabled"], &st["result"]["state"]),
            (&json!(false), &json!("disabled")),
            "{st}"
        );
        let p = call(&mut ws, 6, json!({"type": "matter/pairing"}));
        assert_eq!(p["result"]["manual_code"], code.as_str(), "{p}");
        let r = call(&mut ws, 7, json!({"type": "matter/commissioning/open"}));
        assert_eq!(r["error"]["code"], "unavailable", "{r}");
        // Reset while off: no Matter thread, the stored state is erased here
        // (a fabric's blob, the endpoint map).
        assert!(data.join("matter/epmap").exists());
        std::fs::write(data.join("matter/kv/k_0001"), b"fabric").unwrap();
        let r = call(
            &mut ws,
            10,
            json!({"type": "matter/reset", "confirm": true}),
        );
        assert_eq!(r["result"]["reset"], true, "{r}");
        assert!(!data.join("matter/kv/k_0001").exists());
        assert!(data.join("matter/kv").is_dir());
        assert!(!data.join("matter/epmap").exists());
        drop(ws);
        assert!(hub.stop().success());
        // `matter = false`: no bridge at all.
        let hub = Hub::start_with(&data, port, &["--matter", "false"]);
        let mut ws = hub.connect(token.trim());
        assert!(!maintenance(&mut ws, 8).contains(&"matter".to_string()));
        let r = call(&mut ws, 9, json!({"type": "matter/status"}));
        assert_eq!(r["error"]["code"], "unsupported", "{r}");
        drop(ws);
        assert!(hub.stop().success());
        let _ = std::fs::remove_dir_all(&data);
    }
}
