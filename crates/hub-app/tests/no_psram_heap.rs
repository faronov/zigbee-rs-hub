//! The app's heap under the no-PSRAM limits (`hub_core::resources`,
//! `docs/no-psram.md`): the ZRHP backend on its simulated NCP, a network of
//! simulated plugs, lights and sensors joined and interviewed, an API
//! session's snapshot. Counted with this test binary's own allocator, on
//! the host (64-bit: pointers and `usize` take twice the bytes of the
//! classic ESP32, so the device needs less than measured here).

#![cfg(feature = "zrhp")]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use hub_app::{App, AppConfig, Backend};
use hub_core::resources::Resources;
use hub_devices::testutil::sim::SimDevice;
use hub_devices::transport::{ApsDst, ApsRequest, TxOptions};
use hub_devices::zcl::{TypedValue, ZclType, ZclValue};
use hub_devices::zdo::LogicalType;
use hub_ncp::lifecycle::{FormRequest, Hub as Ncp, HubConfig, Rng};
use hub_ncp::sim::SimNcp;
use hub_ncp::store::Store;
use hub_ncp::transport::{Line, pipe};
use serde_json::{Value as J, json};
use zigbee_zrhp::codec::{Reader, Wire};
use zigbee_zrhp::msg::data::{ApsDataRequest, ApsDst as Dst};
use zigbee_zrhp::msg::ids;
use zigbee_zrhp::msg::network::EvtDeviceJoined;
use zigbee_zrhp::types::Ieee;

struct Counting;

static LIVE: AtomicIsize = AtomicIsize::new(0);
static PEAK: AtomicIsize = AtomicIsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let live = LIVE.fetch_add(l.size() as isize, Ordering::SeqCst) + l.size() as isize;
        PEAK.fetch_max(live, Ordering::SeqCst);
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LIVE.fetch_sub(l.size() as isize, Ordering::SeqCst);
        unsafe { System.dealloc(p, l) }
    }
}

#[global_allocator]
static A: Counting = Counting;

const T: Duration = Duration::from_secs(20);

/// The tests of this binary one at a time (one heap counter).
static SERIAL: Mutex<()> = Mutex::new(());

fn rng() -> Rng {
    let n = Arc::new(AtomicU32::new(7));
    Arc::new(move |buf: &mut [u8]| {
        for b in buf {
            *b = (n.fetch_add(0x9E37_79B9, Ordering::Relaxed) >> 11) as u8;
        }
    })
}

fn session(app: &App) -> (u64, Receiver<String>) {
    let (tx, rx) = mpsc::channel();
    let sid = app.connect(Box::new(tx)).unwrap();
    rx.recv_timeout(T).unwrap();
    app.text(sid, json!({"type": "auth", "token": "secret"}).to_string());
    let ok: J = serde_json::from_str(&rx.recv_timeout(T).unwrap()).unwrap();
    assert_eq!(ok["type"], "auth_ok", "{ok}");
    (sid, rx)
}

fn call(app: &App, sid: u64, rx: &Receiver<String>, id: u64, mut body: J) -> J {
    body["id"] = id.into();
    app.text(sid, body.to_string());
    loop {
        let f: J = serde_json::from_str(&rx.recv_timeout(T).unwrap()).unwrap();
        if f["type"] == "result" && f["id"] == id {
            return f;
        }
    }
}

/// A plug with metering (router), a colour light (router) or a
/// temperature/humidity sensor (end device).
fn device(i: u16) -> SimDevice {
    let ieee = 0x5A52_5300_0001_0000 | u64::from(i);
    let nwk = 0x1000 + i;
    match i % 3 {
        0 => SimDevice::new(ieee, nwk, LogicalType::Router, true, 0x1234)
            .endpoint(1, 0x0104, 0x0051, &[0x0000, 0x0003, 0x0004, 0x0005, 0x0006, 0x0702, 0x0B04], &[])
            .basic("zigbee-rs", "SIM-PLUG-M", 1)
            .attr(1, 0x0006, 0x0000, TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(false))))
            .attr(1, 0x0702, 0x0000, TypedValue::uint(ZclType::U48, 1234))
            .attr(1, 0x0B04, 0x050B, TypedValue::new(ZclType::I16, ZclValue::Int(42))),
        1 => SimDevice::new(ieee, nwk, LogicalType::Router, true, 0x1234)
            .endpoint(11, 0x0104, 0x010D, &[0x0000, 0x0003, 0x0004, 0x0005, 0x0006, 0x0008, 0x0300], &[])
            .basic("zigbee-rs", "SIM-LIGHT", 1)
            .attr(11, 0x0006, 0x0000, TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(true))))
            .attr(11, 0x0008, 0x0000, TypedValue::uint(ZclType::U8, 128))
            .attr(11, 0x0300, 0x0007, TypedValue::uint(ZclType::U16, 300))
            .attr(11, 0x0300, 0x0008, TypedValue::uint(ZclType::ENUM8, 2)),
        _ => SimDevice::new(ieee, nwk, LogicalType::EndDevice, true, 0x1234)
            .endpoint(1, 0x0104, 0x0302, &[0x0000, 0x0001, 0x0003, 0x0402, 0x0405], &[])
            .basic("zigbee-rs", "SIM-TH", 3)
            .attr(1, 0x0001, 0x0021, TypedValue::uint(ZclType::U8, 180))
            .attr(1, 0x0402, 0x0000, TypedValue::new(ZclType::I16, ZclValue::Int(2150)))
            .attr(1, 0x0405, 0x0000, TypedValue::uint(ZclType::U16, 4500)),
    }
}

fn join(sim: &SimNcp, d: &SimDevice) {
    let ev = EvtDeviceJoined { nwk: d.nwk, ieee: Ieee::from_u64(d.ieee), parent_nwk: 0, join_type: 0, capability: 0x8E, decision: 0 };
    sim.inject_event(ids::EVT_DEVICE_JOINED, hub_ncp::driver::encode_body(&ev).unwrap());
}

/// The simulated devices answer the hub's unicasts through the simulated NCP.
fn pump(sim: SimNcp, devs: Arc<Mutex<Vec<SimDevice>>>, stop: Arc<AtomicBool>) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        while !stop.load(Ordering::SeqCst) {
            // The simulator's own records are not the hub's memory.
            let raw = sim.with(|s| {
                s.requests = Vec::new();
                s.log = Vec::new();
                std::mem::take(&mut s.aps)
            });
            for p in raw {
                let Ok(r) = ApsDataRequest::read(&mut Reader::new(&p)) else { continue };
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
                let inds = {
                    let mut devs = devs.lock().unwrap();
                    let Some(d) = devs.iter_mut().find(|d| d.nwk == nwk) else { continue };
                    d.answer(&req)
                };
                for i in inds {
                    let p = hub_ncp::sim::indication(i.src_nwk, i.src_ieee.unwrap_or(0), i.src_ep, i.dst_ep, i.profile, i.cluster, &i.payload);
                    sim.inject_event(ids::EVT_APS_DATA_INDICATION, p);
                }
            }
            thread::sleep(Duration::from_millis(2));
        }
    })
}

/// The simulated devices themselves (their descriptors and attributes),
/// measured the same way: subtracted from the app's count.
fn sim_devices_bytes(n: u16) -> isize {
    let before = live();
    let v: Vec<SimDevice> = (0..n).map(device).collect();
    let bytes = live() - before;
    drop(v);
    bytes
}

fn interviewed(app: &App, sid: u64, rx: &Receiver<String>) -> usize {
    let list = call(app, sid, rx, 900, json!({"type": "devices/list"}));
    list["result"].as_array().map_or(0, |a| a.iter().filter(|d| d["interview"] == "complete").count())
}

fn live() -> isize {
    LIVE.load(Ordering::SeqCst)
}

struct Net {
    sim: SimNcp,
    ncp: Ncp,
    app: App,
    stop: Arc<AtomicBool>,
    pump: Option<thread::JoinHandle<()>>,
}

/// A platform with much to say in `hub/system`, member by member.
struct Facts;

const FACTS: usize = 12;

impl hub_app::Platform for Facts {
    fn system_parts(&self, put: &mut dyn FnMut(&str, J)) {
        for i in 0..FACTS {
            let facts = (0..22).map(|k| (format!("fact_{k}"), J::from(format!("value {i} {k}"))));
            put(&format!("part_{i}"), J::Object(facts.collect()));
        }
    }
    fn random(&self, buf: &mut [u8]) {
        buf.fill(7);
    }
}

impl Net {
    /// The app with the no-PSRAM profile's limits on a formed network whose
    /// `n` simulated devices answer it (not joined yet).
    fn start(n: u16) -> Net {
        Self::start_on(n, Store::volatile(), true)
    }

    /// [`start`](Self::start) on the records in `store`; `form`: a network
    /// first.
    fn start_on(n: u16, store: Store, form: bool) -> Net {
        let r = Resources::no_psram();
        let (host, ncp_end) = pipe::pair();
        let sim = SimNcp::start(ncp_end);
        let (rx_end, tx_end) = host.split();
        let mut hc = HubConfig::default();
        hc.driver.lines = vec![Line::BR_DEFAULT];
        let ncp = Ncp::start(hc, rx_end, tx_end, None, store, rng());
        assert!(ncp.wait_ready(T));
        if form {
            ncp.form(FormRequest { channel_mask: 1 << 15, ..FormRequest::default() }).unwrap();
        }
        let cfg = AppConfig {
            api_token: "secret".into(),
            builtin_catalog: r.builtin_catalog,
            kept_map_bytes: r.kept_map_bytes,
            max_devices: r.max_devices,
            diag_frames: r.diag_frames,
            diag_frames_bytes: r.diag_frames_bytes,
            #[cfg(feature = "cold-data")]
            cold_cache: r.cold_cache,
            platform: Some(Arc::new(Facts)),
            ..AppConfig::default()
        };
        let app = App::start_backend(Backend::zrhp(ncp.clone()), cfg, None);
        assert!(app.wait(T, |s| s.endpoint_registered));
        let devs = Arc::new(Mutex::new((0..n).map(device).collect::<Vec<_>>()));
        let stop = Arc::new(AtomicBool::new(false));
        let pump = Some(pump(sim.clone(), devs, stop.clone()));
        Net { sim, ncp, app, stop, pump }
    }

    fn finish(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(p) = self.pump.take() {
            p.join().unwrap();
        }
        assert!(self.app.shutdown());
        self.ncp.shutdown();
        self.sim.stop();
    }
}

fn wait_interviewed(app: &App, sid: u64, rx: &Receiver<String>, n: usize) {
    let t = Instant::now();
    while interviewed(app, sid, rx) < n {
        assert!(t.elapsed() < Duration::from_secs(120), "{} of {n} interviewed", interviewed(app, sid, rx));
        thread::sleep(Duration::from_millis(100));
    }
}

/// What the app holds with the profile's device limit reached: the heap
/// per interviewed device and the peak of a second client's snapshot.
#[test]
fn devices_and_a_snapshot_fit_the_no_psram_budget() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let n = Resources::no_psram().max_devices.unwrap() as u16;
    let before = live();
    let net = Net::start(n);
    let (sid, rx) = session(&net.app);
    thread::sleep(Duration::from_millis(300));
    let started = live() - before - sim_devices_bytes(n);
    for i in 0..n {
        join(&net.sim, &device(i));
    }
    wait_interviewed(&net.app, sid, &rx, usize::from(n));
    // Reads after the interview, registry writes (2 s coalesced), the
    // devices' knowledge out of RAM beyond the cache once stored (feature
    // `cold-data`, the images without PSRAM).
    #[cfg(not(feature = "cold-data"))]
    let knowledge = {
        thread::sleep(Duration::from_secs(2));
        serde_json::Value::Null
    };
    #[cfg(feature = "cold-data")]
    let knowledge = {
        let cache = Resources::no_psram().cold_cache.unwrap();
        let t = Instant::now();
        let k = loop {
            thread::sleep(Duration::from_millis(500));
            let k = call(&net.app, sid, &rx, 901, json!({"type": "hub/system"}))["result"]["app"]["knowledge"].clone();
            if k["in_ram"].as_u64().is_some_and(|r| r <= cache as u64) || t.elapsed() > Duration::from_secs(10) {
                break k;
            }
        };
        assert!(k["in_ram"].as_u64().is_some_and(|r| r <= cache as u64), "{k}");
        assert_eq!(k["failed"], 0, "{k}");
        k
    };
    let with_devices = live() - before - sim_devices_bytes(n);
    let per_device = (with_devices - started) / n as isize;

    // A second client's snapshot (the web UI next to Home Assistant).
    let base = live();
    PEAK.store(base, Ordering::SeqCst);
    let (sid2, rx2) = session(&net.app);
    let sub = call(&net.app, sid2, &rx2, 1, json!({"type": "subscribe", "topics": ["devices", "entities", "groups"]}));
    assert_eq!(sub["success"], true, "{sub}");
    let snap = rx2.recv_timeout(T).unwrap();
    let snapshot_peak = PEAK.load(Ordering::SeqCst) - base;
    eprintln!(
        "no-PSRAM profile, host (64-bit) heap: app started {started} B; {n} devices {with_devices} B ({per_device} B per device, \
         knowledge {knowledge}); snapshot of {} B, peak +{snapshot_peak} B",
        snap.len()
    );
    // Host bounds (64-bit; a 32-bit hub needs about two thirds:
    // docs/no-psram.md has both). About 5.3–5.5 KB per device measured
    // with the profile's 24 devices, 4 of them with their interview
    // knowledge in RAM (`cold-data`; 6.2–6.4 KB with all of it, the network
    // health's link history included; 22 KB before the engine and store
    // memory work): the bound keeps the savings.
    let bound = if cfg!(feature = "cold-data") { 6 * 1024 } else { 7 * 1024 };
    assert!(per_device < bound, "{per_device} B per device");
    assert!(snapshot_peak < 4 * snap.len() as isize, "snapshot peak {snapshot_peak} B");
    drop((rx, rx2, snap));
    net.finish();
}

/// At the device limit joining is refused and a device that joins anyway
/// is not added.
#[test]
fn the_device_limit_refuses_joining_and_further_devices() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let n = Resources::no_psram().max_devices.unwrap() as u16;
    let net = Net::start(n + 1);
    let (sid, rx) = session(&net.app);
    let open = call(&net.app, sid, &rx, 1, json!({"type": "network/permit_join", "duration_s": 60}));
    assert_eq!(open["success"], true, "{open}");
    for i in 0..n {
        join(&net.sim, &device(i));
    }
    wait_interviewed(&net.app, sid, &rx, usize::from(n));
    let refused = call(&net.app, sid, &rx, 2, json!({"type": "network/permit_join", "duration_s": 60}));
    assert_eq!(refused["success"], false, "{refused}");
    assert_eq!(refused["error"]["code"], "device_limit", "{refused}");
    // Closing stays possible.
    let close = call(&net.app, sid, &rx, 3, json!({"type": "network/permit_join", "duration_s": 0}));
    assert_eq!(close["success"], true, "{close}");
    // Through a router still open.
    join(&net.sim, &device(n));
    thread::sleep(Duration::from_millis(500));
    let list = call(&net.app, sid, &rx, 4, json!({"type": "devices/list"}));
    assert_eq!(list["result"].as_array().map(Vec::len), Some(usize::from(n)), "{list}");
    net.finish();
}

/// A connected client that reads everything at once (its frames are not
/// the hub's heap).
struct Reads(Arc<AtomicUsize>);

impl hub_app::SessionSink for Reads {
    fn send(&mut self, text: &str) -> bool {
        self.0.fetch_add(usize::from(text.contains("\"device_added\"")), Ordering::SeqCst);
        true
    }
}

/// `hub/system` is written member by member: its reply takes the heap of its
/// text and of one member's tree, not of all of them (20 KB on an ESP32,
/// while clients ask for it every few seconds).
#[test]
fn hub_system_needs_no_tree_of_everything() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let net = Net::start(0);
    let (sid, rx) = session(&net.app);
    call(&net.app, sid, &rx, 1, json!({"type": "hub/system"}));
    let base = live();
    PEAK.store(base, Ordering::SeqCst);
    net.app.text(sid, json!({"id": 2, "type": "hub/system"}).to_string());
    let text = loop {
        let f = rx.recv_timeout(T).unwrap();
        if f.contains("\"id\":2") {
            break f;
        }
    };
    let peak = PEAK.load(Ordering::SeqCst) - base;
    let v: J = text.parse().unwrap();
    let v = &v["result"];
    assert_eq!(v["part_11"]["fact_21"], "value 11 21");
    for k in ["app", "store", "ncp", "time", "time_synced", "boot_id"] {
        assert!(!v[k].is_null(), "{k}: {v}");
    }
    eprintln!("hub/system of {} B: {peak} B of heap", text.len());
    assert!(peak < 40 * 1024, "{peak} B");
    net.finish();
}

/// The stored devices load after the start (their records adopted) with a
/// client subscribed: what this takes besides the devices themselves does
/// not grow with their number.
#[test]
fn adopting_the_devices_needs_little_heap_besides_theirs() {
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let n = Resources::no_psram().max_devices.unwrap() as u16;
    let mut store = Store::volatile();
    let mut sim = hub_devices::testutil::sim::Sim::default();
    let mut src = hub_devices::Hub::new(
        hub_devices::transport::MockTransport::default(),
        hub_devices::HubConfig::default(),
        Box::new(hub_devices::resolve::MemoryCatalog::default()),
    );
    for i in 0..n {
        let d = device(i);
        let ieee = d.ieee;
        sim.devices.push(d);
        sim.join(&mut src, ieee, 1_000);
        let id = hub_devices::hub::zigbee_id(ieee);
        store.kv_put(&format!("dev/{id}"), &hub_app::registry::encode(&src.snapshot_device(&id).unwrap())).unwrap();
    }
    drop((src, sim));
    // Another backend's records: hidden until they are adopted.
    let tag = hub_coord::OwnerTag::new(hub_coord::BackendKind::Ezsp, None);
    store.kv_put(hub_store::OWNER_KEY, tag.encode().as_bytes()).unwrap();
    let net = Net::start_on(0, store, false);
    let app = &net.app;
    let added = Arc::new(AtomicUsize::new(0));
    let reader = app.connect(Box::new(Reads(added.clone()))).unwrap();
    app.text(reader, json!({"type": "auth", "token": "secret"}).to_string());
    app.text(reader, json!({"id": 1, "type": "subscribe", "topics": ["devices", "entities"]}).to_string());
    let (sid, rx) = session(app);
    call(app, sid, &rx, 1, json!({"type": "hub/info"}));
    let base = live();
    PEAK.store(base, Ordering::SeqCst);
    let r = call(app, sid, &rx, 2, json!({"type": "network/registry/adopt", "confirm": true}));
    assert_eq!(r["result"]["restored"], n, "{r}");
    // Told a few events at a time.
    let t = std::time::Instant::now();
    while added.load(Ordering::SeqCst) < usize::from(n) && t.elapsed() < Duration::from_secs(10) {
        thread::sleep(Duration::from_millis(20));
    }
    call(app, sid, &rx, 3, json!({"type": "hub/info"}));
    let (peak, after) = (PEAK.load(Ordering::SeqCst), live());
    eprintln!("adopting {n} devices: the hub holds {} B more, at the peak {} B more than that", after - base, peak - after);
    assert_eq!(added.load(Ordering::SeqCst), usize::from(n));
    // 24.5 KB measured (64-bit); 213 KB with every device's events queued
    // and the clients' frames made before the first was sent.
    assert!(peak - after < 40 * 1024, "{} B besides the devices", peak - after);
    net.finish();
}
