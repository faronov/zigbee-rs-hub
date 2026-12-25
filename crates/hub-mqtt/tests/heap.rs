//! Heap the bridge's model takes per device (a counting allocator around
//! the snapshot), and the transient peak of building `bridge/devices`.
//! Prints the numbers; asserts generous bounds.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Mutex;
use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};

use hub_app::{App, AppConfig, Pieces};
use hub_devices::api::{ApiServer, Frame};
use hub_devices::hub::{Hub, HubConfig};
use hub_devices::resolve::MemoryCatalog;
use hub_devices::sim_device::{Sim, SimDevice};
use hub_devices::transport::MockTransport;
use hub_devices::zcl::{TypedValue, ZclType, ZclValue};
use hub_devices::zdo::LogicalType;
use hub_mqtt::{
    Bridge, Limits, MemoryStore, MqttConfig, MqttService, Msg, ServiceConfig, SettingsStore,
};
use hub_ncp::sim::SimNcp;
use hub_ncp::store::Store;
use hub_ncp::transport::{Line, pipe};

struct Counting;

static LIVE: AtomicIsize = AtomicIsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
static LARGEST: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let n = LIVE.fetch_add(l.size() as isize, Ordering::Relaxed) + l.size() as isize;
        PEAK.fetch_max(n.max(0) as usize, Ordering::Relaxed);
        LARGEST.fetch_max(l.size(), Ordering::Relaxed);
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LIVE.fetch_sub(l.size() as isize, Ordering::Relaxed);
        unsafe { System.dealloc(p, l) }
    }
}

#[global_allocator]
static A: Counting = Counting;

fn devices(n: u64) -> Vec<SimDevice> {
    (0..n)
        .map(|i| {
            let ieee = 0x00158d0002000000 + i;
            let nwk = 0x2000 + i as u16;
            if i % 2 == 0 {
                SimDevice::new(ieee, nwk, LogicalType::EndDevice, true, 0x115F)
                    .endpoint(
                        1,
                        0x0104,
                        0x0302,
                        &[0x0000, 0x0001, 0x0003, 0x0402, 0x0405],
                        &[0x0003],
                    )
                    .basic("LUMI", "lumi.weather", 3)
                    .attr(1, 0x0001, 0x0021, TypedValue::uint(ZclType::U8, 200))
                    .attr(1, 0x0402, 0x0000, TypedValue::int(ZclType::I16, 2137))
                    .attr(1, 0x0405, 0x0000, TypedValue::uint(ZclType::U16, 5520))
            } else {
                SimDevice::new(ieee, nwk, LogicalType::Router, true, 0x117C)
                    .endpoint(
                        1,
                        0x0104,
                        0x010C,
                        &[0x0000, 0x0003, 0x0004, 0x0005, 0x0006, 0x0008, 0x0300],
                        &[0x0019],
                    )
                    .basic("IKEA of Sweden", "TRADFRI bulb", 1)
                    .attr(
                        1,
                        0x0006,
                        0x0000,
                        TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(true))),
                    )
                    .attr(1, 0x0008, 0x0000, TypedValue::uint(ZclType::U8, 254))
                    .attr(1, 0x0300, 0x0007, TypedValue::uint(ZclType::U16, 370))
                    .attr(1, 0x0300, 0x400A, TypedValue::uint(ZclType::MAP16, 0x0010))
            }
        })
        .collect()
}

/// The tests of this binary one at a time (one heap counter).
static SERIAL: Mutex<()> = Mutex::new(());

fn live() -> isize {
    LIVE.load(Ordering::SeqCst)
}

/// From here on, `PEAK` is the most live since, `LARGEST` the largest
/// block.
fn reset_peak() -> isize {
    let base = live();
    PEAK.store(base.max(0) as usize, Ordering::SeqCst);
    LARGEST.store(0, Ordering::SeqCst);
    base
}

/// A bridge fed the API snapshot of `n` joined devices (not yet
/// connected); the model's heap and the parse peak.
fn bridge(n: u64, limits: Limits) -> (Bridge, isize, isize, usize) {
    let (b, model, parse_peak, snapshot, ..) = bridge_and_hub(n, limits);
    (b, model, parse_peak, snapshot)
}

/// A hub with `n` joined devices.
fn hub_with(n: u64) -> Hub<MockTransport> {
    let mut hub = Hub::new(
        MockTransport::default(),
        HubConfig::default(),
        Box::new(MemoryCatalog::default()),
    );
    let mut sim = Sim::default();
    for d in devices(n) {
        let ieee = d.ieee;
        sim.devices.push(d);
        sim.join(&mut hub, ieee, 1_000_000);
    }
    let _ = hub.drain_events();
    hub
}

/// [`bridge`], its hub and its API session.
fn bridge_and_hub(
    n: u64,
    limits: Limits,
) -> (
    Bridge,
    isize,
    isize,
    usize,
    Hub<MockTransport>,
    ApiServer,
    u64,
) {
    let mut hub = hub_with(n);
    let mut api = ApiServer::new("zigbee-rs-hub 0.1.8", "t");
    let (sid, hello) = api.connect();
    let mut frames = vec![hello];
    frames.extend(api.handle_text(&mut hub, sid, r#"{"type":"auth","token":"t"}"#, 1_000_000));
    let mut b = Bridge::new(
        MqttConfig {
            enabled: true,
            host: "x".into(),
            discovery: true,
            ..MqttConfig::default()
        },
        limits,
    );
    for f in &frames {
        b.on_api(f);
    }
    let mut snapshot = String::new();
    for q in b.take_api() {
        for f in api.handle_text(&mut hub, sid, &q, 1_000_000) {
            if f.contains("\"topic\":\"snapshot\"") {
                snapshot = f;
            } else {
                b.on_api(&f);
            }
        }
    }
    assert!(!snapshot.is_empty());
    let before = reset_peak();
    b.on_api(&snapshot);
    let model = live() - before;
    let parse_peak = PEAK.load(Ordering::SeqCst) as isize - before;
    assert_eq!(b.devices() as u64, n);
    (b, model, parse_peak, snapshot.len(), hub, api, sid)
}

/// One publication step after another until there is none; each step's
/// peak (beyond what was live before it) with its message.
fn publish_all(b: &mut Bridge) -> Vec<(isize, Msg)> {
    b.on_connected();
    b.tick(10_000);
    let mut out = Vec::new();
    loop {
        let base = reset_peak();
        let Some(m) = b.next_msg() else { break };
        out.push((PEAK.load(Ordering::SeqCst) as isize - base, m));
    }
    out
}

#[test]
fn model_heap_per_device() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    const N: u64 = 40;
    let (mut b, model, parse_peak, snapshot) = bridge(N, Limits::default());
    // Publishing everything once (connect): the transient peak.
    let msgs = publish_all(&mut b);
    let (worst_peak, worst) = msgs.iter().max_by_key(|(p, _)| *p).unwrap();
    let bytes: usize = msgs.iter().map(|(_, m)| m.payload.len()).sum();
    let largest = msgs.iter().map(|(_, m)| m.payload.len()).max().unwrap();
    println!("worst step: {}", worst.topic);
    println!(
        "{N} devices ({} entities): model {model} B ({} B/device), snapshot {snapshot} B, parse peak {parse_peak} B; \
         first publication: {} messages, {bytes} B, largest {largest} B, peak {worst_peak} B",
        b.model().entities.len(),
        model / N as isize,
        msgs.len(),
    );
    assert!(model / (N as isize) < 8 * 1024, "{model}");
}

/// `bridge/devices` and the peak of the step publishing it.
fn devices_msg(msgs: &[(isize, Msg)]) -> Option<(isize, &Msg)> {
    msgs.iter()
        .find(|(_, m)| m.topic == "zigbee2mqtt/bridge/devices")
        .map(|(p, m)| (*p, m))
}

#[test]
fn reduced_bridge_devices_peak() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    const N: u64 = 40;
    let roomy = Limits {
        devices_bytes: 1 << 20,
        ..Limits::default()
    };
    let (mut b, ..) = bridge(N, roomy);
    let msgs = publish_all(&mut b);
    let (full_peak, full) = devices_msg(&msgs).expect("bridge/devices");
    let full_len = full.payload.len();
    // Half of it: published without exposes.
    let cap = full_len / 2;
    let (mut b, ..) = bridge(
        N,
        Limits {
            devices_bytes: cap,
            ..Limits::default()
        },
    );
    let msgs = publish_all(&mut b);
    let (reduced_peak, reduced) = devices_msg(&msgs).expect("bridge/devices");
    let v: serde_json::Value = serde_json::from_slice(&reduced.payload).unwrap();
    let list = v.as_array().unwrap();
    assert_eq!(list.len() as u64, N);
    assert!(
        list.iter()
            .all(|d| d["definition"]["exposes"] == serde_json::json!([]))
    );
    let reduced_len = reduced.payload.len();
    println!(
        "bridge/devices of {N} devices: with exposes {full_len} B, peak {full_peak} B; \
         over {cap} B: without exposes {reduced_len} B, peak {reduced_peak} B"
    );
    assert!(reduced_len <= cap);
    // The payload, in one buffer of its size, and one device's JSON at a
    // time: neither the list with exposes nor a device's exposes built.
    assert!(
        reduced_peak <= reduced_len as isize + 8 * 1024,
        "{reduced_peak} B for {reduced_len} B"
    );
}

/// A bridge that fell behind takes the hub's snapshot again: what that
/// costs next to its model, a no-PSRAM hub's piece size.
#[test]
fn a_resync_holds_no_second_model() {
    const PIECE: usize = 4 * 1024;
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (mut b, model, _, snapshot, mut hub, mut api, sid) = bridge_and_hub(24, Limits::default());
    let count = |b: &Bridge| (b.devices(), b.model().entities.len());
    let before = count(&b);
    b.api_reset();
    let base = reset_peak();
    let sub = r#"{"id":9,"type":"subscribe","topics":["devices","entities","events","network"]}"#;
    for f in api.handle_text_frames(&mut hub, sid, sub, 1_000_000, None) {
        match f {
            Frame::Text(t) => b.on_api(&t),
            Frame::Snapshot(mut s) => {
                let mut first = true;
                while let Some((piece, last)) = s.next_piece(&mut hub, 1_000_000, PIECE) {
                    assert!(!b.ready());
                    b.on_api_piece(&piece, first, last);
                    // A command from MQTT finds every entity all the time.
                    assert_eq!(count(&b), before);
                    first = false;
                }
            }
        }
    }
    let (peak, largest) = (
        PEAK.load(Ordering::SeqCst) as isize - base,
        LARGEST.load(Ordering::SeqCst),
    );
    println!(
        "resync of 24 devices: model {model} B, snapshot {snapshot} B, peak {peak} B, largest block {largest} B"
    );
    assert!(b.ready());
    assert_eq!(count(&b), before);
    assert!(peak < model / 4 && peak < snapshot as isize / 4, "{peak}");
    assert!(largest <= 2 * PIECE, "{largest}");

    // What the next one does not name is gone: an entity, all entities of a
    // device, a device.
    let mut text = String::new();
    for f in api.handle_text_frames(&mut hub, sid, sub, 1_000_000, None) {
        if let Frame::Snapshot(mut s) = f {
            while let Some((piece, _)) = s.next_piece(&mut hub, 1_000_000, PIECE) {
                text += &piece;
            }
        }
    }
    let mut v: serde_json::Value = serde_json::from_str(&text).unwrap();
    let id = |v: &serde_json::Value, i: usize| v["event"]["devices"][i]["id"].clone();
    let (none, gone) = (id(&v, 0), id(&v, 1));
    let of = |uid: &serde_json::Value, d: &serde_json::Value| {
        uid.as_str().unwrap().starts_with(d.as_str().unwrap())
    };
    let event = &mut v["event"];
    event["devices"].as_array_mut().unwrap().remove(1);
    let entities = event["entities"].as_array_mut().unwrap();
    let last = entities.pop().unwrap()["uid"].clone();
    entities.retain(|e| !of(&e["uid"], &none) && !of(&e["uid"], &gone));
    let left = entities.len();
    b.api_reset();
    let list = |k: &str| v["event"][k].to_string();
    let (d, e, st) = (list("devices"), list("entities"), list("states"));
    b.on_api(&format!(
        r#"{{"id":9,"type":"event","event":{{"topic":"snapshot","devices":{d},"entities":{e},"states":{st}}}}}"#
    ));
    assert_eq!(count(&b), (before.0 - 1, left));
    assert!(b.ready() && !b.model().entities.contains_key(last.as_str().unwrap()));
}

/// The service asks the hub for pieces: starting it with two dozen devices
/// takes no block near the size of their snapshot.
#[test]
fn the_service_takes_the_snapshot_in_pieces() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (.., snapshot, hub, _, _) = bridge_and_hub(24, Limits::default());
    let mut store = Store::volatile();
    for d in hub.devices() {
        let record = hub_devices::record::encode(&hub.snapshot_device(&d.id).unwrap());
        store.kv_put(&format!("dev/{}", d.id), &record).unwrap();
    }
    let (host, ncp_end) = pipe::pair();
    let sim = SimNcp::start(ncp_end);
    let (rx, tx) = host.split();
    let mut cfg = hub_ncp::lifecycle::HubConfig::default();
    cfg.driver.lines = vec![Line::BR_DEFAULT];
    let ncp = hub_ncp::lifecycle::Hub::start(
        cfg,
        rx,
        tx,
        None,
        store,
        std::sync::Arc::new(|b: &mut [u8]| b.fill(7)),
    );
    let wait = std::time::Duration::from_secs(20);
    assert!(ncp.wait_ready(wait));
    let app = App::start(ncp.clone(), AppConfig::default());
    assert!(app.wait(wait, |s| s.devices == 24));

    let settings = std::sync::Arc::new(MemoryStore::default());
    let on = MqttConfig {
        enabled: true,
        // Nobody there: only the hub's side matters.
        host: "127.0.0.1".into(),
        port: 1,
        ..MqttConfig::default()
    };
    settings.save(&on.to_store()).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(500));
    reset_peak();
    let piece = 2 * 1024;
    let svc = MqttService::start(
        &app,
        settings,
        std::sync::Arc::new(|| Box::new(hub_mqtt::tcp::TcpTransport::new())),
        ServiceConfig {
            // Its thread's stack is no heap here.
            pieces: Pieces {
                size: piece,
                backlog: piece,
                held: 16 * 1024,
            },
            ..ServiceConfig::default()
        },
    );
    let until = std::time::Instant::now() + wait;
    while svc.status().devices < 24 || svc.status().state == "waiting_for_hub" {
        assert!(std::time::Instant::now() < until, "{:?}", svc.status());
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let largest = LARGEST.load(Ordering::SeqCst);
    println!("the service with 24 devices: snapshot {snapshot} B, largest block {largest} B");
    assert_eq!(svc.status().api_resyncs, 0);
    assert!(largest <= 16 * 1024 && largest < snapshot / 2, "{largest}");
    svc.stop();
    app.shutdown();
    ncp.shutdown();
    sim.stop();
}
