//! Mixed WebSocket clients on a hub with real-sized snapshots: one that
//! stops reading, one that pipelines requests faster than the app takes
//! them, one that keeps working. The bytes queued to the clients plateau
//! at the budgets (`ServerOptions::max_queued`, `AppConfig::inbound`); the
//! stalled client is closed (1013 "too far behind") while the app keeps
//! answering and the radio's events keep reaching the working client; the
//! pipelining client is held back, not closed, and gets every answer; the
//! closed client connects again and its new snapshot has what happened
//! meanwhile.

use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use hub_app::{App, AppConfig, Backend, InboundLimits};
use hub_devices::testutil::sim::SimDevice;
use hub_devices::transport::{ApsDst, ApsRequest, TxOptions};
use hub_devices::zcl::{TypedValue, ZclType, ZclValue};
use hub_devices::zdo::LogicalType;
use hub_host::server::{self, ServerOptions, ServerStats};
use hub_ncp::lifecycle::{FormRequest, Hub, HubConfig};
use hub_ncp::sim::SimNcp;
use hub_ncp::store::Store;
use hub_ncp::transport::{Line, pipe};
use serde_json::{Value as J, json};
use tungstenite::Message;
use tungstenite::protocol::frame::coding::CloseCode;
use tungstenite::stream::MaybeTlsStream;
use zigbee_zrhp::codec::{Reader, Wire};
use zigbee_zrhp::msg::data::{ApsDataRequest, ApsDst as Dst};
use zigbee_zrhp::msg::ids;
use zigbee_zrhp::msg::network::EvtDeviceJoined;
use zigbee_zrhp::types::Ieee;

type Ws = tungstenite::WebSocket<MaybeTlsStream<std::net::TcpStream>>;

/// Devices interviewed before the clients come: plugs with metering,
/// colour lights, temperature/humidity sensors.
const DEVICES: u16 = 60;

const T: Duration = Duration::from_secs(30);

fn ieee(i: u16) -> u64 {
    0x5A52_5300_0001_0000 | u64::from(i)
}

fn device(i: u16) -> SimDevice {
    let (ieee, nwk) = (ieee(i), 0x1000 + i);
    match i % 3 {
        0 => SimDevice::new(ieee, nwk, LogicalType::Router, true, 0x1234)
            .endpoint(
                1,
                0x0104,
                0x0051,
                &[0x0000, 0x0003, 0x0004, 0x0005, 0x0006, 0x0702, 0x0B04],
                &[],
            )
            .basic("zigbee-rs", "SIM-PLUG-M", 1)
            .attr(
                1,
                0x0006,
                0x0000,
                TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(false))),
            )
            .attr(1, 0x0702, 0x0000, TypedValue::uint(ZclType::U48, 1234))
            .attr(
                1,
                0x0B04,
                0x050B,
                TypedValue::new(ZclType::I16, ZclValue::Int(42)),
            ),
        1 => SimDevice::new(ieee, nwk, LogicalType::Router, true, 0x1234)
            .endpoint(
                11,
                0x0104,
                0x010D,
                &[0x0000, 0x0003, 0x0004, 0x0005, 0x0006, 0x0008, 0x0300],
                &[],
            )
            .basic("zigbee-rs", "SIM-LIGHT", 1)
            .attr(
                11,
                0x0006,
                0x0000,
                TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(true))),
            )
            .attr(11, 0x0008, 0x0000, TypedValue::uint(ZclType::U8, 128))
            .attr(11, 0x0300, 0x0007, TypedValue::uint(ZclType::U16, 300))
            .attr(11, 0x0300, 0x0008, TypedValue::uint(ZclType::ENUM8, 2)),
        _ => SimDevice::new(ieee, nwk, LogicalType::EndDevice, true, 0x1234)
            .endpoint(
                1,
                0x0104,
                0x0302,
                &[0x0000, 0x0001, 0x0003, 0x0402, 0x0405],
                &[],
            )
            .basic("zigbee-rs", "SIM-TH", 3)
            .attr(1, 0x0001, 0x0021, TypedValue::uint(ZclType::U8, 180))
            .attr(
                1,
                0x0402,
                0x0000,
                TypedValue::new(ZclType::I16, ZclValue::Int(2150)),
            )
            .attr(1, 0x0405, 0x0000, TypedValue::uint(ZclType::U16, 4500)),
    }
}

fn join(sim: &SimNcp, ieee: u64, nwk: u16) {
    let ev = EvtDeviceJoined {
        nwk,
        ieee: Ieee::from_u64(ieee),
        parent_nwk: 0,
        join_type: 0,
        capability: 0x8E,
        decision: 0,
    };
    sim.inject_event(
        ids::EVT_DEVICE_JOINED,
        hub_ncp::driver::encode_body(&ev).unwrap(),
    );
}

/// The simulated devices answer the hub's unicasts through the simulated
/// NCP until `stop`.
fn answer(sim: SimNcp, devs: Vec<SimDevice>, stop: Arc<AtomicBool>) -> thread::JoinHandle<()> {
    let mut devs = devs;
    thread::spawn(move || {
        while !stop.load(Ordering::SeqCst) {
            let raw = sim.with(|s| {
                s.requests = Vec::new();
                s.log = Vec::new();
                std::mem::take(&mut s.aps)
            });
            for p in raw {
                let Ok(r) = ApsDataRequest::read(&mut Reader::new(&p)) else {
                    continue;
                };
                let Dst::Nwk(nwk) = r.dst else { continue };
                let req = ApsRequest {
                    dst: ApsDst::Nwk(nwk),
                    dst_ep: r.dst_ep,
                    src_ep: r.src_ep,
                    profile: r.profile,
                    cluster: r.cluster,
                    payload: r.asdu.to_vec(),
                    options: TxOptions::default(),
                };
                let Some(d) = devs.iter_mut().find(|d| d.nwk == nwk) else {
                    continue;
                };
                for i in d.answer(&req) {
                    let p = hub_ncp::sim::indication(
                        i.src_nwk,
                        i.src_ieee.unwrap_or(0),
                        i.src_ep,
                        i.dst_ep,
                        i.profile,
                        i.cluster,
                        &i.payload,
                    );
                    sim.inject_event(ids::EVT_APS_DATA_INDICATION, p);
                }
            }
            thread::sleep(Duration::from_millis(2));
        }
    })
}

/// Holds the app thread for a moment (`test/stall`).
struct Stall;

impl hub_app::RequestHook for Stall {
    fn prefix(&self) -> &'static str {
        "test/"
    }

    fn request(&mut self, _: &str, _: &J) -> Result<J, hub_devices::hub::ApiError> {
        thread::sleep(Duration::from_millis(300));
        Ok(json!(true))
    }
}

/// Devices whose interview is complete.
fn interviewed(ws: &mut Ws) -> usize {
    send(ws, json!({"id": 900, "type": "devices/list"}));
    loop {
        let v = next(ws);
        if v["type"] == "result" && v["id"] == 900 {
            return v["result"].as_array().map_or(0, |a| {
                a.iter().filter(|d| d["interview"] == "complete").count()
            });
        }
    }
}

fn connect(port: u16) -> Ws {
    let (mut ws, _) = tungstenite::connect(format!("ws://127.0.0.1:{port}/api")).unwrap();
    if let MaybeTlsStream::Plain(s) = ws.get_ref() {
        s.set_read_timeout(Some(T)).unwrap();
    }
    assert_eq!(next(&mut ws)["type"], "auth_required");
    send(&mut ws, json!({"type": "auth", "token": "secret"}));
    assert_eq!(next(&mut ws)["type"], "auth_ok");
    ws
}

fn send(ws: &mut Ws, v: J) {
    ws.send(Message::text(v.to_string())).unwrap();
}

fn next(ws: &mut Ws) -> J {
    loop {
        match ws.read().unwrap() {
            Message::Text(t) => return serde_json::from_str(&t).unwrap(),
            Message::Close(c) => panic!("closed: {c:?}"),
            _ => {}
        }
    }
}

/// Subscribes and reads the snapshot: its size and the snapshot.
fn subscribe(ws: &mut Ws, id: u64) -> (usize, J) {
    send(
        ws,
        json!({"id": id, "type": "subscribe", "topics": ["devices", "entities", "network"]}),
    );
    loop {
        let Message::Text(t) = ws.read().unwrap() else {
            continue;
        };
        let v: J = serde_json::from_str(&t).unwrap();
        if v["type"] == "event" && v["event"]["topic"] == "snapshot" {
            return (t.len(), v["event"].clone());
        }
    }
}

fn count(snapshot: &J) -> usize {
    snapshot["devices"].as_array().unwrap().len()
}

/// The state of entity `uid` in a snapshot.
fn state<'a>(snapshot: &'a J, uid: &str) -> &'a J {
    let states = snapshot["states"].as_array().unwrap();
    &states
        .iter()
        .find(|s| s["uid"] == uid)
        .unwrap_or_else(|| panic!("no {uid}: {:?}", &states[..3]))["state"]
}

#[test]
fn a_stalled_client_is_closed_while_the_others_go_on() {
    let (host, ncp_end) = pipe::pair();
    let sim = SimNcp::start(ncp_end);
    let (rx, tx) = host.split();
    let mut hc = HubConfig::default();
    hc.driver.lines = vec![Line::BR_DEFAULT];
    let rng: hub_ncp::lifecycle::Rng = Arc::new(|b: &mut [u8]| b.fill(0x5a));
    let ncp = Hub::start(hc, rx, tx, None, Store::volatile(), rng);
    assert!(ncp.wait_ready(T));
    ncp.form(FormRequest {
        channel_mask: 1 << 15,
        ..FormRequest::default()
    })
    .unwrap();
    let inbound = InboundLimits {
        session_bytes: 8 * 1024,
        total_bytes: 32 * 1024,
    };
    let cfg = AppConfig {
        api_token: "secret".into(),
        inbound,
        ..AppConfig::default()
    };
    let app = App::start_backend(Backend::zrhp(ncp.clone()), cfg, None);
    assert!(app.wait(T, |s| s.endpoint_registered));
    let stop_devices = Arc::new(AtomicBool::new(false));
    let devices = answer(
        sim.clone(),
        (0..DEVICES).map(device).collect(),
        stop_devices.clone(),
    );

    let opts = ServerOptions {
        max_queued: 64 * 1024,
        max_queued_total: 256 * 1024,
        snapshot_piece: 8 * 1024,
        ..ServerOptions::default()
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let stats = Arc::new(ServerStats::default());
    let server = {
        let (app, stop, stats, opts) = (app.clone(), stop.clone(), stats.clone(), opts.clone());
        thread::spawn(move || server::run_with(&app, listener, opts, stop, None, stats))
    };

    // The working client: its snapshot, then an answer within a second
    // whenever it asks, and the devices that join meanwhile.
    let mut a = connect(port);
    for i in 0..DEVICES {
        let d = device(i);
        join(&sim, d.ieee, d.nwk);
    }
    let t = Instant::now();
    while interviewed(&mut a) < usize::from(DEVICES) {
        assert!(t.elapsed() < Duration::from_secs(120), "interviews");
        thread::sleep(Duration::from_millis(200));
    }
    eprintln!("{DEVICES} devices interviewed in {:?}", t.elapsed());
    let (size, snap) = subscribe(&mut a, 1);
    let n = count(&snap);
    assert_eq!(n, usize::from(DEVICES));
    eprintln!("snapshot of {n} devices: {size} B");
    assert!(size > 200 * 1024, "a real-sized snapshot: {size} B");
    let done = Arc::new(AtomicBool::new(false));
    // The slowest answer, answers, devices added, states.
    let seen = Arc::new(Mutex::new((Duration::ZERO, 0usize, 0usize, 0usize)));
    let worker = {
        let (done, seen) = (done.clone(), seen.clone());
        thread::spawn(move || {
            if let MaybeTlsStream::Plain(s) = a.get_ref() {
                s.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
            }
            let mut id = 10;
            let mut asked: Option<(u64, Instant)> = None;
            while !done.load(Ordering::SeqCst) {
                if asked.is_none() {
                    id += 1;
                    send(&mut a, json!({"id": id, "type": "hub/info"}));
                    asked = Some((id, Instant::now()));
                }
                let Ok(Message::Text(t)) = a.read() else {
                    continue;
                };
                let v: J = serde_json::from_str(&t).unwrap();
                let mut s = seen.lock().unwrap();
                if let Some((want, at)) = asked
                    && v["type"] == "result"
                    && v["id"] == want
                {
                    s.0 = s.0.max(at.elapsed());
                    s.1 += 1;
                    asked = None;
                } else if v["type"] == "event" && v["event"]["topic"] == "device_added" {
                    s.2 += 1;
                } else if v["type"] == "event" && v["event"]["topic"] == "entity_state" {
                    s.3 += 1;
                }
            }
            a
        })
    };

    // The stalled client subscribes, again and again, and reads nothing.
    let mut b = connect(port);
    for _ in 0..20 {
        send(
            &mut b,
            json!({"id": 1, "type": "subscribe", "topics": ["devices", "entities"]}),
        );
    }
    // Devices join and the sensors report meanwhile (the radio's events).
    let joined = 20u16;
    let sensors: Vec<SimDevice> = (0..DEVICES).filter(|i| i % 3 == 2).map(device).collect();
    let mut peak = 0;
    let until = Instant::now() + T;
    let (mut j, mut reports) = (0, 0i64);
    while stats.closed_behind() == 0 || j < joined {
        assert!(
            Instant::now() < until,
            "the stalled client was not closed: {} B queued",
            stats.queued()
        );
        if j < joined {
            join(&sim, ieee(DEVICES + j), 0x3000 + j);
            j += 1;
        }
        for d in &sensors {
            reports += 1;
            let i = d.report(
                1,
                0x0402,
                None,
                &[(
                    0x0000,
                    TypedValue::new(ZclType::I16, ZclValue::Int(1000 + reports)),
                )],
            );
            let p = hub_ncp::sim::indication(
                i.src_nwk,
                i.src_ieee.unwrap_or(0),
                i.src_ep,
                i.dst_ep,
                i.profile,
                i.cluster,
                &i.payload,
            );
            sim.inject_event(ids::EVT_APS_DATA_INDICATION, p);
        }
        peak = peak.max(stats.queued());
        thread::sleep(Duration::from_millis(20));
    }
    let last = 1000 + reports;
    assert!(peak <= opts.max_queued_total, "{peak} B");
    assert!(
        stats.high_water() <= opts.max_queued_total,
        "{} B",
        stats.high_water()
    );

    // The pipelining client: while the app thread is busy, bursts larger
    // than its room for requests.
    app.add_hook(Box::new(Stall));
    let mut c = connect(port);
    let refused0 = app.inbound().refused;
    for burst in 0..3u64 {
        let ids: Vec<u64> = (0..=200).map(|i| 1000 * (burst + 1) + i).collect();
        send(&mut c, json!({"id": ids[0], "type": "test/stall"}));
        for id in &ids[1..] {
            send(
                &mut c,
                json!({"id": id, "type": "unsubscribe", "subscription": 999}),
            );
        }
        let mut got = Vec::new();
        while got.len() < ids.len() {
            let v = next(&mut c);
            if v["type"] == "result" {
                assert!(
                    v["id"] == ids[0] || v["error"]["code"] == "not_found",
                    "{v}"
                );
                got.push(v["id"].as_u64().unwrap());
            }
        }
        assert_eq!(got, ids, "every answer, in order");
    }
    assert!(
        app.inbound().refused > refused0,
        "held back: {:?}",
        app.inbound()
    );
    assert!(
        app.inbound().high_water <= inbound.total_bytes,
        "{:?}",
        app.inbound()
    );

    // The stalled client reads again: what was written, then 1013.
    if let MaybeTlsStream::Plain(s) = b.get_ref() {
        s.set_read_timeout(Some(T)).unwrap();
    }
    let code = loop {
        match b.read() {
            Ok(Message::Close(c)) => break c.map(|c| c.code),
            Ok(_) => {}
            Err(e) => panic!("{e}"),
        }
    };
    assert_eq!(code, Some(CloseCode::Again));
    // It connects again: the devices that joined while it stalled are in
    // its new snapshot.
    let mut b = connect(port);
    let wanted = usize::from(DEVICES + joined);
    let (_, snap) = subscribe(&mut b, 1);
    assert_eq!(count(&snap), wanted);
    let sensor = format!("zb:{:016x}:1:temperature", sensors.last().unwrap().ieee);
    assert_eq!(
        state(&snap, &sensor).as_f64(),
        Some(last as f64 / 100.0),
        "the last report"
    );

    done.store(true, Ordering::SeqCst);
    let a = worker.join().unwrap();
    let (slowest, answers, added, states) = *seen.lock().unwrap();
    assert!(
        answers > 5 && slowest < Duration::from_secs(2),
        "{answers} answers, the slowest after {slowest:?}"
    );
    assert_eq!(
        added,
        usize::from(joined),
        "the radio's events reached the working client"
    );
    assert!(states > sensors.len(), "{states} states");
    drop((a, b, c));
    let t = Instant::now();
    while stats.queued() > 0 && t.elapsed() < T {
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(stats.queued(), 0, "every queued byte given back");
    stop.store(true, Ordering::SeqCst);
    server.join().unwrap().unwrap();
    stop_devices.store(true, Ordering::SeqCst);
    devices.join().unwrap();
    assert!(app.shutdown());
    ncp.shutdown();
    sim.stop();
}
