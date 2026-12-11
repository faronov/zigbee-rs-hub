//! The heap of the app on each backend of the lite edition, side by side:
//! ZRHP (the hub's own host core, `hub-ncp`, on its simulated NCP), ZNP
//! (`hub-znp` on its simulated Z-Stack) and EZSP (`hub-ezsp` on its
//! simulated EmberZNet 7.4 NCP, `zrh-gw03`), the no-PSRAM limits, a formed
//! network, an API session, then `n` simulated plugs, lights and sensors
//! joined and interviewed. Counted with this test binary's own allocator
//! on the host (64-bit: pointers and `usize` take twice the bytes of the
//! classic ESP32).
//!
//! Every live allocation is attributed to the code that made it (its
//! backtrace: the innermost frame of a hub or zigbee-rs crate), so the
//! simulators' own memory is left out and the rest is broken down by
//! component (`docs/lite-edition.md`, "Where the ZRHP image's RAM goes").
//! Slow (a backtrace per allocation), and with the host threads' stacks
//! the firmware's (too small for a backtrace) unless built with
//! `--cfg fuzzing` (`hub_coord::thread` then gives every thread 1 MiB):
//!
//! ```text
//! RUSTFLAGS="--cfg fuzzing" CARGO_TARGET_DIR=target/heap HUB_HEAP_DEVICES=12 HUB_HEAP_BACKENDS=zrhp \
//!   cargo test -p hub-app --features znp,ezsp,cold-data[,hub-ncp/minimal-link] --test backend_heap -- --ignored --nocapture
//! ```

#![cfg(all(feature = "zrhp", feature = "znp", feature = "ezsp"))]

use std::alloc::{GlobalAlloc, Layout, System};
use std::backtrace::Backtrace;
use std::cell::Cell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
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
use hub_ncp::store::{MemFlash, Store};
use hub_ncp::transport::{Line, pipe};
use serde_json::{Value as J, json};
use zigbee_zrhp::codec::{Reader, Wire};
use zigbee_zrhp::msg::data::{ApsDataRequest, ApsDst as Dst};
use zigbee_zrhp::msg::ids;
use zigbee_zrhp::msg::network::EvtDeviceJoined;
use zigbee_zrhp::types::Ieee;

struct Entry {
    size: usize,
    bt: Backtrace,
}

struct Profiler;

static ON: AtomicBool = AtomicBool::new(false);
static LIVE: Mutex<Option<HashMap<usize, Entry>>> = Mutex::new(None);

thread_local! {
    static INSIDE: Cell<bool> = const { Cell::new(false) };
}

/// Runs `f` unless this thread is already in the profiler (its own
/// allocations are not recorded).
fn guarded(f: impl FnOnce()) {
    let entered = INSIDE.try_with(|i| !i.replace(true)).unwrap_or(false);
    if entered {
        f();
        let _ = INSIDE.try_with(|i| i.set(false));
    }
}

unsafe impl GlobalAlloc for Profiler {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        if !p.is_null() && ON.load(Ordering::Relaxed) {
            guarded(|| {
                let bt = Backtrace::force_capture();
                if let Some(m) = LIVE.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                    m.insert(p as usize, Entry { size: l.size(), bt });
                }
            });
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        guarded(|| {
            if let Some(m) = LIVE.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
                m.remove(&(p as usize));
            }
        });
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        let q = unsafe { System.realloc(p, l, new) };
        if !q.is_null() {
            guarded(|| {
                if let Some(m) = LIVE.lock().unwrap_or_else(|e| e.into_inner()).as_mut()
                    && let Some(mut e) = m.remove(&(p as usize))
                {
                    // Kept where it was first allocated.
                    e.size = new;
                    m.insert(q as usize, e);
                }
            });
        }
        q
    }
}

#[global_allocator]
static A: Profiler = Profiler;

/// Live bytes by owner: the innermost frame of a hub or zigbee-rs crate
/// (`hub_ncp::driver::…`), its module (`hub_ncp::driver`) and its crate.
#[derive(Default)]
struct Snapshot {
    by_fn: HashMap<String, (usize, usize)>,
    by_module: HashMap<String, usize>,
    by_crate: HashMap<String, usize>,
    total: usize,
}

/// Frames of the backtrace in its text: the function names.
fn frames(bt: &str) -> impl Iterator<Item = &str> {
    bt.lines().filter_map(|l| {
        let l = l.trim_start();
        let (n, rest) = l.split_once(": ")?;
        n.parse::<u32>().ok()?;
        Some(rest)
    })
}

fn strip_hash(s: &str) -> &str {
    match s.rfind("::h") {
        Some(i) if s.len() - i == 19 => &s[..i],
        _ => s,
    }
}

const OWNERS: &[&str] = &[
    "hub_ncp", "hub_znp", "hub_ezsp", "zigbee_zrhp", "hub_app", "hub_devices", "hub_store", "hub_coord", "hub_core", "hub_vecmap",
    "hub_ota", "zdef",
];

/// The owner of an allocation, `None` for the simulators and this test.
fn owner(bt: &str) -> Option<String> {
    // Made under a simulator (its own codecs' calls included: the ZNP
    // simulator encodes its NV items with `hub_znp::wire`): a frame of a
    // simulator's function, not one generic over its types
    // (`ZnpHost<hub_znp::sim::SimTransport, …>::poll` is the backend's).
    let simulated = |f: &str| {
        let path = f.trim_start_matches('<');
        let path = path.split('<').next().unwrap_or(path);
        path.contains("::sim::") || path.contains("testutil")
    };
    if frames(bt).any(simulated) {
        return None;
    }
    for f in frames(bt) {
        let f = strip_hash(f.trim_start_matches('<'));
        // The profiler's own frames.
        if f.starts_with("backend_heap::Profiler") || f.starts_with("backend_heap::guarded") {
            continue;
        }
        if f.contains("::sim::") || f.contains("testutil") || f.starts_with("backend_heap::") {
            return None;
        }
        // `<T as Trait>::f`: the implementing type's path.
        if OWNERS.iter().any(|o| f.starts_with(&format!("{o}::"))) {
            return Some(f.to_string());
        }
    }
    Some("(std/other)".into())
}

fn snapshot() -> Snapshot {
    ON.store(false, Ordering::SeqCst);
    // Taken out to resolve the backtraces without the lock.
    let taken = LIVE.lock().unwrap().replace(HashMap::new()).unwrap_or_default();
    let mut s = Snapshot::default();
    let mut text = HashMap::<usize, Option<String>>::new();
    for e in taken.values() {
        let key = &e.bt as *const Backtrace as usize;
        let o = text.entry(key).or_insert_with(|| owner(&e.bt.to_string())).clone();
        let Some(f) = o else { continue };
        let module: String = {
            let base = f.split(" as ").next().unwrap_or(&f);
            let parts: Vec<&str> = base.split("::").collect();
            parts[..parts.len().saturating_sub(1).max(1).min(3)].join("::")
        };
        let krate = f.split("::").next().unwrap_or("").to_string();
        let v = s.by_fn.entry(f).or_default();
        v.0 += e.size;
        v.1 += 1;
        *s.by_module.entry(module).or_default() += e.size;
        *s.by_crate.entry(krate).or_default() += e.size;
        s.total += e.size;
    }
    // Back, the snapshot's own memory left out of the next one (the map's
    // own reallocation not recorded: this thread is in the profiler).
    drop(text);
    guarded(|| {
        let mut live = LIVE.lock().unwrap();
        let fresh = live.take().unwrap_or_default();
        let mut merged = taken;
        merged.extend(fresh);
        *live = Some(merged);
    });
    ON.store(true, Ordering::SeqCst);
    s
}

/// Forgets what was recorded (dropped outside the lock: its backtraces'
/// memory goes through the profiler).
fn reset() {
    let old = LIVE.lock().unwrap().replace(HashMap::new());
    drop(old);
}

fn top<K: Clone + Ord>(m: &HashMap<K, usize>, n: usize) -> Vec<(K, usize)> {
    let mut v: Vec<_> = m.iter().map(|(k, b)| (k.clone(), *b)).collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    v.truncate(n);
    v
}

fn diff(a: &HashMap<String, usize>, b: &HashMap<String, usize>) -> HashMap<String, usize> {
    let mut out = HashMap::new();
    for (k, v) in b {
        let d = *v as isize - *a.get(k).unwrap_or(&0) as isize;
        if d > 0 {
            out.insert(k.clone(), d as usize);
        }
    }
    out
}

const T: Duration = Duration::from_secs(20);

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

/// The devices of `no_psram_heap.rs`: a plug with metering, a colour light,
/// a temperature/humidity sensor.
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

/// A backend's simulated radio, as the devices see it.
trait Radio: Send + Sync {
    fn join(&self, d: &SimDevice);
    /// The unicasts the hub sent since the last call.
    fn requests(&self) -> Vec<ApsRequest>;
    fn indicate(&self, i: &hub_coord::ApsIndication);
}

struct ZrhpRadio(SimNcp);

impl Radio for ZrhpRadio {
    fn join(&self, d: &SimDevice) {
        let ev = EvtDeviceJoined { nwk: d.nwk, ieee: Ieee::from_u64(d.ieee), parent_nwk: 0, join_type: 0, capability: 0x8E, decision: 0 };
        self.0.inject_event(ids::EVT_DEVICE_JOINED, hub_ncp::driver::encode_body(&ev).unwrap());
    }
    fn requests(&self) -> Vec<ApsRequest> {
        let raw = self.0.with(|s| {
            s.requests = Vec::new();
            s.log = Vec::new();
            std::mem::take(&mut s.aps)
        });
        raw.iter()
            .filter_map(|p| {
                let r = ApsDataRequest::read(&mut Reader::new(p)).ok()?;
                let Dst::Nwk(nwk) = r.dst else { return None };
                Some(ApsRequest {
                    dst: ApsDst::Nwk(nwk),
                    dst_ep: r.dst_ep,
                    src_ep: r.src_ep,
                    profile: r.profile,
                    cluster: r.cluster,
                    payload: r.asdu.to_vec(),
                    options: TxOptions::default(),
                })
            })
            .collect()
    }
    fn indicate(&self, i: &hub_coord::ApsIndication) {
        let p = hub_ncp::sim::indication(i.src_nwk, i.src_ieee.unwrap_or(0), i.src_ep, i.dst_ep, i.profile, i.cluster, &i.payload);
        self.0.inject_event(ids::EVT_APS_DATA_INDICATION, p);
    }
}

struct ZnpRadio {
    sim: hub_znp::sim::Sim,
    seen: Mutex<usize>,
}

impl Radio for ZnpRadio {
    fn join(&self, d: &SimDevice) {
        let ieee = d.ieee.to_le_bytes();
        self.sim.ncp(|n| {
            n.add_device(ieee, d.nwk, false, Some(0));
            n.callback(hub_znp::command::Callback::TcDevice { nwk: d.nwk, ieee, parent: 0 });
            n.announce(ieee, d.nwk, 0x8E, 1);
        });
    }
    fn requests(&self) -> Vec<ApsRequest> {
        use hub_znp::types::addr_mode;
        let mut seen = self.seen.lock().unwrap();
        self.sim.ncp(|n| {
            let sent = n.sent();
            let new = sent.get(*seen..).unwrap_or_default();
            *seen = sent.len();
            new.iter()
                .filter(|d| d.mode == addr_mode::NWK || d.mode == addr_mode::IEEE)
                .map(|d| ApsRequest {
                    dst: ApsDst::Nwk(d.nwk),
                    dst_ep: d.dst_ep,
                    src_ep: d.src_ep,
                    profile: if d.src_ep == 0 { 0 } else { 0x0104 },
                    cluster: d.cluster,
                    payload: d.data.clone(),
                    options: TxOptions::default(),
                })
                .collect()
        })
    }
    fn indicate(&self, i: &hub_coord::ApsIndication) {
        self.sim.ncp(|n| n.incoming(i.src_nwk, i.src_ep, i.dst_ep, i.profile, i.cluster, i.group, &i.payload, i.lqi));
    }
}

struct EzspRadio {
    sim: hub_ezsp::sim::Sim,
    seen: Mutex<usize>,
}

impl Radio for EzspRadio {
    fn join(&self, d: &SimDevice) {
        use hub_ezsp::ezsp::command::Callback;
        use hub_ezsp::ezsp::{DeviceUpdate, Eui64, JoinDecision};
        self.sim.ncp(|n| {
            n.callback(Callback::TrustCenterJoin {
                new_node_id: d.nwk,
                new_node_eui64: Eui64::from_u64(d.ieee),
                status: DeviceUpdate::STANDARD_SECURITY_UNSECURED_JOIN,
                policy_decision: JoinDecision::USE_PRECONFIGURED_KEY,
                parent_of_new_node_id: 0,
            })
        });
        let annce = hub_devices::zdo::device_annce(1, d.nwk, d.ieee, 0x8E);
        self.indicate(&hub_coord::ApsIndication {
            src_nwk: d.nwk,
            src_ieee: Some(d.ieee),
            src_ep: 0,
            dst_ep: 0,
            group: None,
            profile: 0,
            cluster: 0x0013,
            payload: annce,
            lqi: 255,
            rssi: -40,
            last_hop: None,
            broadcast: false,
        });
    }
    fn requests(&self) -> Vec<ApsRequest> {
        use hub_ezsp::ezsp::OutgoingMessageType;
        use hub_ezsp::ezsp::command::Command;
        let mut seen = self.seen.lock().unwrap();
        self.sim.ncp(|n| {
            let sent = n.sent();
            let new = sent.get(*seen..).unwrap_or_default();
            *seen = sent.len();
            new.iter()
                .filter_map(|m| match &m.command {
                    Command::SendUnicast { kind, index_or_destination, aps, message, .. } if *kind == OutgoingMessageType::DIRECT => {
                        Some(ApsRequest {
                            dst: ApsDst::Nwk(*index_or_destination),
                            dst_ep: aps.destination_endpoint,
                            src_ep: aps.source_endpoint,
                            profile: aps.profile_id,
                            cluster: aps.cluster_id,
                            payload: message.clone(),
                            options: TxOptions::default(),
                        })
                    }
                    _ => None,
                })
                .collect()
        })
    }
    fn indicate(&self, i: &hub_coord::ApsIndication) {
        use hub_ezsp::ezsp::command::Callback;
        use hub_ezsp::ezsp::{ApsFrame, ApsOptions, IncomingMessageType};
        let aps = ApsFrame {
            profile_id: i.profile,
            cluster_id: i.cluster,
            source_endpoint: i.src_ep,
            destination_endpoint: i.dst_ep,
            options: ApsOptions::NONE,
            group_id: 0,
            sequence: 0,
        };
        self.sim.ncp(|n| {
            let mut cb = n.incoming_message(IncomingMessageType::UNICAST, aps, i.src_nwk, &i.payload);
            if let Callback::IncomingMessage { info, .. } = &mut cb {
                (info.last_hop_lqi, info.last_hop_rssi) = (i.lqi, i.rssi);
            }
            n.callback(cb);
        });
    }
}

fn pump(radio: Arc<dyn Radio>, devs: Arc<Mutex<Vec<SimDevice>>>, stop: Arc<AtomicBool>) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        while !stop.load(Ordering::SeqCst) {
            for req in radio.requests() {
                let ApsDst::Nwk(nwk) = req.dst else { continue };
                let inds = {
                    let mut devs = devs.lock().unwrap();
                    let Some(d) = devs.iter_mut().find(|d| d.nwk == nwk) else { continue };
                    d.answer(&req)
                };
                for i in inds {
                    radio.indicate(&i);
                }
            }
            thread::sleep(Duration::from_millis(2));
        }
    })
}

fn interviewed(app: &App, sid: u64, rx: &Receiver<String>) -> usize {
    let list = call(app, sid, rx, 900, json!({"type": "devices/list"}));
    list["result"].as_array().map_or(0, |a| a.iter().filter(|d| d["interview"] == "complete").count())
}

#[derive(Clone, Copy, Debug)]
enum Kind {
    Zrhp,
    Znp,
    Ezsp,
}

struct Measured {
    started: Snapshot,
    devices: Snapshot,
}

fn store() -> Store {
    // The journal's flash is the device's `hubdata`, not RAM: made before
    // the profiler runs, its index and caches counted.
    Store::open(Box::new(MemFlash::new(32, 4096))).unwrap()
}

fn measure(kind: Kind, n: u16) -> Measured {
    let r = Resources::LITE;
    let ncp_store = store();
    let (backend, radio, zrhp): (Backend, Arc<dyn Radio>, Option<(Ncp, SimNcp)>) = match kind {
        Kind::Zrhp => {
            let (host, ncp_end) = pipe::pair();
            ON.store(true, Ordering::SeqCst);
            let sim = SimNcp::start(ncp_end);
            let (rx_end, tx_end) = host.split();
            let mut hc = HubConfig::default();
            hc.driver.lines = vec![Line::BR_DEFAULT];
            let ncp = Ncp::start(hc, rx_end, tx_end, None, ncp_store, rng());
            assert!(ncp.wait_ready(T));
            ncp.form(FormRequest { channel_mask: 1 << 15, ..FormRequest::default() }).unwrap();
            (Backend::zrhp(ncp.clone()), Arc::new(ZrhpRadio(sim.clone())), Some((ncp, sim)))
        }
        Kind::Ezsp => {
            ON.store(true, Ordering::SeqCst);
            // EmberZNet 7.4 (EZSP 13), the version zrh-gw03's radio runs.
            let mut c = hub_ezsp::sim::SimConfig { ezsp_version: 13, network_formed: true, ..Default::default() };
            c.network.extended_pan_id = [0xDD; 8];
            // The hub's own network (a stick's foreign one stays down).
            let mut ncp_store = ncp_store;
            let own = hub_coord::NetworkIdentity {
                ext_pan_id: c.network.extended_pan_id,
                key_id: None,
                pan_id: c.network.pan_id,
                channel: c.network.radio_channel,
                key_seq: 0,
                coordinator_ieee: c.effective_eui64().0,
            };
            hub_app::NcpNvRecords::own_simulated(&mut ncp_store, hub_coord::BackendKind::Ezsp, own).unwrap();
            let (sim, transport, clock) = hub_ezsp::sim::Sim::new(c, hub_ezsp::sim::Faults::none());
            sim.set_pace(Some(1));
            let backend = Backend::ezsp(transport, clock, hub_ezsp::coord::EzspOptions::default(), ncp_store);
            (backend, Arc::new(EzspRadio { sim, seen: Mutex::new(0) }), None)
        }
        Kind::Znp => {
            ON.store(true, Ordering::SeqCst);
            let (sim, transport, clock) = hub_znp::sim::Sim::new(hub_znp::sim::SimConfig::default());
            sim.set_pace(Some(1));
            let backend = Backend::znp(transport, clock, hub_znp::coord::ZnpOptions::default(), ncp_store);
            (backend, Arc::new(ZnpRadio { sim, seen: Mutex::new(0) }), None)
        }
    };
    let cfg = AppConfig {
        api_token: "secret".into(),
        builtin_catalog: r.builtin_catalog,
        kept_map_bytes: r.kept_map_bytes,
        max_devices: r.max_devices,
        diag_frames: r.diag_frames,
        diag_frames_bytes: r.diag_frames_bytes,
        #[cfg(feature = "cold-data")]
        cold_cache: r.cold_cache,
        ..AppConfig::default()
    };
    let app = App::start_backend(backend, cfg, None);
    assert!(app.wait(T, |s| s.endpoint_registered), "{kind:?}: no session");
    let (sid, rx) = session(&app);
    thread::sleep(Duration::from_secs(3));
    let started = snapshot();

    let devs = Arc::new(Mutex::new((0..n).map(device).collect::<Vec<_>>()));
    let stop = Arc::new(AtomicBool::new(false));
    let p = pump(radio.clone(), devs.clone(), stop.clone());
    let open = call(&app, sid, &rx, 1, json!({"type": "network/permit_join", "duration_s": 254}));
    assert_eq!(open["success"], true, "{open}");
    for i in 0..n {
        radio.join(&device(i));
        thread::sleep(Duration::from_millis(50));
    }
    let t = Instant::now();
    while interviewed(&app, sid, &rx) < usize::from(n) {
        assert!(t.elapsed() < Duration::from_secs(180), "{kind:?}: {} of {n} interviewed", interviewed(&app, sid, &rx));
        thread::sleep(Duration::from_millis(200));
    }
    let close = call(&app, sid, &rx, 2, json!({"type": "network/permit_join", "duration_s": 0}));
    assert_eq!(close["success"], true, "{close}");
    // Registry writes (2 s coalesced), knowledge out of RAM beyond the cache.
    thread::sleep(Duration::from_secs(6));
    let devices = snapshot();
    ON.store(false, Ordering::SeqCst);

    stop.store(true, Ordering::SeqCst);
    p.join().unwrap();
    drop(rx);
    assert!(app.shutdown());
    if let Some((ncp, sim)) = zrhp {
        ncp.shutdown();
        sim.stop();
    }
    reset();
    Measured { started, devices }
}

fn report(kind: Kind, n: u16, m: &Measured) {
    let per = |b: usize| b as f64 / f64::from(n);
    eprintln!("\n===== {kind:?}: started {} B, with {n} devices {} B", m.started.total, m.devices.total);
    eprintln!("-- started, by crate");
    for (k, b) in top(&m.started.by_crate, 20) {
        eprintln!("{b:>8}  {k}");
    }
    eprintln!("-- started, by module");
    for (k, b) in top(&m.started.by_module, 40) {
        eprintln!("{b:>8}  {k}");
    }
    let fns: HashMap<String, usize> = m.started.by_fn.iter().map(|(k, v)| (format!("{k} (x{})", v.1), v.0)).collect();
    eprintln!("-- started, by function (allocations)");
    for (k, b) in top(&fns, 60) {
        eprintln!("{b:>8}  {k}");
    }
    eprintln!("-- per device, by crate (B / device)");
    for (k, b) in top(&diff(&m.started.by_crate, &m.devices.by_crate), 20) {
        eprintln!("{:>8.0}  {k}", per(b));
    }
    eprintln!("-- per device, by module (B / device)");
    for (k, b) in top(&diff(&m.started.by_module, &m.devices.by_module), 40) {
        eprintln!("{:>8.0}  {k}", per(b));
    }
    let a: HashMap<String, usize> = m.started.by_fn.iter().map(|(k, v)| (k.clone(), v.0)).collect();
    let b: HashMap<String, usize> = m.devices.by_fn.iter().map(|(k, v)| (k.clone(), v.0)).collect();
    eprintln!("-- per device, by function (B / device)");
    for (k, b) in top(&diff(&a, &b), 40) {
        eprintln!("{:>8.0}  {k}", per(b));
    }
}

#[test]
#[ignore = "slow: a backtrace per allocation; run with --ignored --nocapture"]
fn backend_heap_breakdown() {
    reset();
    let n = std::env::var("HUB_HEAP_DEVICES").ok().and_then(|v| v.parse().ok()).unwrap_or(12u16);
    // One backend a process (`zrhp`, `znp` or `ezsp`) leaves the other's interned
    // names out of its figures (the interner is the process's).
    let which = std::env::var("HUB_HEAP_BACKENDS").unwrap_or_else(|_| "zrhp,znp".into());
    let kinds: Vec<Kind> = which
        .split(',')
        .map(|k| match k.trim() {
            "zrhp" => Kind::Zrhp,
            "znp" => Kind::Znp,
            "ezsp" => Kind::Ezsp,
            other => panic!("HUB_HEAP_BACKENDS: {other}"),
        })
        .collect();
    let measured: Vec<_> = kinds.iter().map(|&k| (k, measure(k, n))).collect();
    for (k, m) in &measured {
        report(*k, n, m);
    }
}
