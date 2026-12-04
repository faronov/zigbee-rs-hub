//! Heap the bridge's model takes per device (a counting allocator around
//! the snapshot), and the transient peak of building `bridge/devices`.
//! Prints the numbers; asserts generous bounds.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Mutex;
use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};

use hub_devices::api::ApiServer;
use hub_devices::hub::{Hub, HubConfig};
use hub_devices::resolve::MemoryCatalog;
use hub_devices::sim_device::{Sim, SimDevice};
use hub_devices::transport::MockTransport;
use hub_devices::zcl::{TypedValue, ZclType, ZclValue};
use hub_devices::zdo::LogicalType;
use hub_mqtt::{Bridge, Limits, MqttConfig, Msg};

struct Counting;

static LIVE: AtomicIsize = AtomicIsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let n = LIVE.fetch_add(l.size() as isize, Ordering::Relaxed) + l.size() as isize;
        PEAK.fetch_max(n.max(0) as usize, Ordering::Relaxed);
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

/// From here on, `PEAK` is the most live since.
fn reset_peak() -> isize {
    let base = live();
    PEAK.store(base.max(0) as usize, Ordering::SeqCst);
    base
}

/// A bridge fed the API snapshot of `n` joined devices (not yet
/// connected); the model's heap and the parse peak.
fn bridge(n: u64, limits: Limits) -> (Bridge, isize, isize, usize) {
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
    (b, model, parse_peak, snapshot.len())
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
