//! A Z-Stack radio behind a serial-over-TCP bridge (the simulated
//! coordinator behind `hub_link`'s loopback bridge): `hubctl --tcp … probe`
//! tells what it runs, as JSON, and `hubctl --backend znp --tcp … serve`
//! runs the hub on it.

use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use hub_link::bridge::{Bridge, ZnpSim};
use serde_json::{Value as J, json};
use tungstenite::Message;

#[test]
fn probe_and_serve_a_z_stack_radio_over_tcp() {
    let (sim, transport, _clock) = hub_znp::sim::Sim::new(hub_znp::sim::SimConfig::default());
    sim.set_pace(Some(1));
    let bridge = Bridge::start(ZnpSim(transport));
    let radio = bridge.addr().to_string();

    let out = Command::new(env!("CARGO_BIN_EXE_hubctl"))
        .args(["--tcp", &radio, "--baud", "115200", "probe"])
        .stderr(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let v: J = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!((&v["backend"], &v["ieee"]), (&json!("znp"), &json!("00124b00a1b2c3d4")), "{v}");
    assert_eq!(v["version"]["revision"], 20250321, "{v}");
    assert_eq!(v["firmware"], "Z-Stack 3.x.0 20250321 (MT 2.7.1, transport 2)", "{v}");
    assert_eq!(sim.ncp(|n| n.resets()), 0, "the probe resets nothing");

    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut hub = Command::new(env!("CARGO_BIN_EXE_hubctl"))
        .args(["--backend", "znp", "--tcp", &radio, "serve", "--token", "znp-tcp-token", "--for", "60", "--listen"])
        .arg(format!("127.0.0.1:{port}"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let until = Instant::now() + Duration::from_secs(30);
    let mut ws = loop {
        if let Ok((ws, _)) = tungstenite::connect(format!("ws://127.0.0.1:{port}/api")) {
            break ws;
        }
        assert!(Instant::now() < until, "no API");
        thread::sleep(Duration::from_millis(100));
    };
    let next = |ws: &mut tungstenite::WebSocket<_>| -> J {
        loop {
            if let Message::Text(t) = ws.read().unwrap() {
                return serde_json::from_str(&t).unwrap();
            }
        }
    };
    assert_eq!(next(&mut ws)["type"], "auth_required");
    ws.send(Message::text(json!({"type": "auth", "token": "znp-tcp-token"}).to_string())).unwrap();
    assert_eq!(next(&mut ws)["type"], "auth_ok");
    let mut id = 0;
    let info = loop {
        id += 1;
        ws.send(Message::text(json!({"id": id, "type": "hub/info"}).to_string())).unwrap();
        let r = loop {
            let f = next(&mut ws);
            if f["type"] == "result" && f["id"] == id {
                break f["result"].clone();
            }
        };
        if r["coordinator_ieee"] == "00124b00a1b2c3d4" {
            break r;
        }
        assert!(Instant::now() < until, "{r}");
        thread::sleep(Duration::from_millis(200));
    };
    assert_eq!((&info["radio"]["backend"], &info["radio"]["state"]), (&json!("znp"), &json!("connected")), "{info}");
    assert!(info["ncp_fw"].as_str().is_some_and(|f| f.starts_with("Z-Stack 3.x.0 20250321")), "{info}");
    let _ = hub.kill();
    let _ = hub.wait();
}
