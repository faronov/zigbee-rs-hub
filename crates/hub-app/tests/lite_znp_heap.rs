//! The heap of the lite edition's ZNP image (`zrh-lite-znp`,
//! `Resources::LITE_ZNP`) through a field report's sequence: an HMG-01 Plus
//! with Koenkk's Z-Stack 3.x.0 on its CC2652P7, five devices paired at once
//! (an OSRAM motion sensor, a Tuya DIN-rail meter, two Aqara sensors and a
//! Tuya scene switch), Home Assistant connected and taking its backup after
//! the joins (`backup_on_change`), the web UI loaded. The hub's minimum
//! free heap came within 3 KiB of running out.
//!
//! The ZNP backend read whole NV tables into RAM for the backup (address
//! manager, TCLK and APS key tables: 285 + 200 + 200 entries on a Koenkk
//! build, ~20 KB on the ESP32 next to the job's 12 KiB stack) and for the
//! NCP device import at every session start (the address manager, ~11 KB).
//! They are read an entry at a time now: these tests hold the backup and the
//! session start to a budget and check that neither grows with the NCP's
//! table sizes.
//!
//! Counted with this test binary's own allocator on the host (64-bit:
//! pointers and `usize` take twice the bytes of the classic ESP32), the
//! harness's own threads left out.

#![cfg(feature = "znp")]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use hub_app::{App, AppConfig, Backend, Pieces, SessionSink};
use hub_core::resources::Resources;
use hub_devices::testutil::sim::SimDevice;
use hub_devices::transport::{ApsDst, ApsRequest, TxOptions};
use hub_devices::zcl::{TypedValue, ZclType, ZclValue};
use hub_devices::zdo::LogicalType;
use serde_json::{Value as J, json};

struct Counting;

static ON: AtomicBool = AtomicBool::new(false);
static LIVE: AtomicIsize = AtomicIsize::new(0);
static PEAK: AtomicIsize = AtomicIsize::new(0);
/// The blocks counted (a block freed that was not counted is not
/// subtracted).
static COUNTED: Mutex<Option<HashSet<usize>>> = Mutex::new(None);

thread_local! {
    /// In the allocator's own bookkeeping.
    static INSIDE: Cell<bool> = const { Cell::new(false) };
    /// The harness's threads (the test, the radio, the clients): not the hub's.
    static HARNESS: Cell<bool> = const { Cell::new(false) };
}

fn harness_thread() {
    HARNESS.with(|h| h.set(true));
}

/// Runs `f` on the set unless this thread is already in the bookkeeping.
fn book(f: impl FnOnce(&mut HashSet<usize>) -> bool) -> bool {
    let entered = INSIDE.try_with(|i| !i.replace(true)).unwrap_or(false);
    if !entered {
        return false;
    }
    let r = f(COUNTED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashSet::new));
    let _ = INSIDE.try_with(|i| i.set(false));
    r
}

fn counted_alloc(p: *mut u8, size: usize) {
    if p.is_null() || !ON.load(Ordering::Relaxed) || HARNESS.try_with(Cell::get).unwrap_or(true) {
        return;
    }
    if book(|s| s.insert(p as usize)) {
        let live = LIVE.fetch_add(size as isize, Ordering::SeqCst) + size as isize;
        PEAK.fetch_max(live, Ordering::SeqCst);
    }
}

fn counted_free(p: *mut u8, size: usize) {
    if book(|s| s.remove(&(p as usize))) {
        LIVE.fetch_sub(size as isize, Ordering::SeqCst);
    }
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        counted_alloc(p, l.size());
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        counted_free(p, l.size());
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        let q = unsafe { System.realloc(p, l, new) };
        if !q.is_null() {
            counted_free(p, l.size());
            counted_alloc(q, new);
        }
        q
    }
}

#[global_allocator]
static A: Counting = Counting;

/// The tests of this binary one at a time (one heap counter).
static SERIAL: Mutex<()> = Mutex::new(());

const T: Duration = Duration::from_secs(20);

/// Starts a phase: its peak is measured from the heap live now.
fn phase() -> isize {
    let live = LIVE.load(Ordering::SeqCst);
    PEAK.store(live, Ordering::SeqCst);
    live
}

/// The phase's peak above its start.
fn peak_since(start: isize) -> isize {
    PEAK.load(Ordering::SeqCst) - start
}

/// A WebSocket client of the ESP hubs' server: snapshots in the profile's
/// pieces, at most its budget queued, read at once by a client thread that
/// keeps the results and drops the events.
struct EspSink {
    tx: mpsc::Sender<(String, bool)>,
    queued: Arc<AtomicIsize>,
}

impl EspSink {
    fn put(&mut self, text: String, last: bool) -> bool {
        let q = self.queued.load(Ordering::SeqCst);
        if q > 0 && q as usize + text.len() > Resources::LITE_ZNP.ws_client_bytes {
            return false;
        }
        self.queued.fetch_add(text.len() as isize, Ordering::SeqCst);
        self.tx.send((text, last)).is_ok()
    }
}

impl SessionSink for EspSink {
    fn send(&mut self, text: &str) -> bool {
        self.put(text.to_string(), true)
    }
    fn send_owned(&mut self, text: String) -> bool {
        self.put(text, true)
    }
    fn pieces(&self) -> Option<Pieces> {
        let r = Resources::LITE_ZNP;
        Some(Pieces {
            size: r.snapshot_chunk_bytes,
            backlog: r.ws_client_bytes / 2 - r.snapshot_chunk_bytes,
            held: r.ws_client_bytes,
        })
    }
    fn backlog(&self) -> usize {
        self.queued.load(Ordering::SeqCst).max(0) as usize
    }
    fn send_piece(&mut self, text: String, _first: bool, last: bool) -> bool {
        self.put(text, last)
    }
}

fn session(app: &App) -> (u64, Receiver<String>) {
    let (tx, raw) = mpsc::channel::<(String, bool)>();
    let (fwd, rx) = mpsc::channel();
    let queued = Arc::new(AtomicIsize::new(0));
    let q = queued.clone();
    thread::spawn(move || {
        harness_thread();
        let mut whole = String::new();
        while let Ok((piece, last)) = raw.recv() {
            q.fetch_sub(piece.len() as isize, Ordering::SeqCst);
            whole.push_str(&piece);
            drop(piece);
            if last {
                let m = std::mem::take(&mut whole);
                if !m.contains("\"type\":\"event\"") && fwd.send(m).is_err() {
                    break;
                }
            }
        }
    });
    let sid = app.connect(Box::new(EspSink { tx, queued })).unwrap();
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
        let m = rx
            .recv_timeout(T)
            .unwrap_or_else(|_| panic!("no answer to {body}"));
        let Ok(f) = serde_json::from_str::<J>(&m) else {
            continue;
        };
        if f["type"] == "result" && f["id"] == id {
            return f;
        }
    }
}

/// The app with the lite ZNP image's limits on a simulated Z-Stack with
/// the given address manager, TCLK and APS key data table sizes, and
/// `known` devices already in its address manager (paired before). The
/// heap is counted from the app's start (the simulator's NV is not the
/// hub's); also returns what was live then.
fn start(tables: (u16, u16, u16), known: &[(u64, u16)]) -> (App, hub_znp::sim::Sim, isize) {
    let r = Resources::LITE_ZNP;
    let sc = hub_znp::sim::SimConfig {
        addr_mgr: tables.0,
        tclk_table: tables.1,
        aps_key_table: tables.2,
        devices: known
            .iter()
            .map(|(ieee, nwk)| (ieee.to_le_bytes(), *nwk, true))
            .collect(),
        ..Default::default()
    };
    let (sim, transport, clock) = hub_znp::sim::Sim::new(sc);
    sim.set_pace(Some(1));
    let store = hub_store::Store::open(Box::new(hub_store::MemFlash::new(32, 4096))).unwrap();
    ON.store(true, Ordering::SeqCst);
    let live = phase();
    let backend = Backend::znp(
        transport,
        clock,
        hub_znp::coord::ZnpOptions::default(),
        store,
    );
    let cfg = AppConfig {
        api_token: "secret".into(),
        builtin_catalog: r.builtin_catalog,
        kept_map_bytes: r.kept_map_bytes,
        passive_paths: r.passive_paths,
        paths_reply_bytes: r.paths_reply_bytes(),
        health_devices: r.health_devices,
        health_hours: r.health_hours,
        max_devices: r.max_devices,
        diag_frames: r.diag_frames,
        diag_frames_bytes: r.diag_frames_bytes,
        #[cfg(feature = "cold-data")]
        cold_cache: r.cold_cache,
        inbound: hub_app::InboundLimits::of(&r),
        job_worker: r.job_worker,
        ..AppConfig::default()
    };
    let app = App::start_backend(backend, cfg, None);
    assert!(app.wait(T, |s| s.endpoint_registered), "no ZNP session");
    (app, sim, live)
}

/// A Koenkk CC2652P build's tables (its address manager: 285 entries, read
/// on a stick) and the simulator's small ones.
const KOENKK: (u16, u16, u16) = (285, 200, 200);
const SMALL: (u16, u16, u16) = (40, 40, 8);

/// The heap the session start (with the NCP's device import) and a backup
/// with keys take above what was live before each.
fn start_and_backup(tables: (u16, u16, u16)) -> (isize, isize) {
    let known: Vec<(u64, u16)> = (0..5u64)
        .map(|i| (0x00AA_BB00_0000_0010 + i, 0x3000 + i as u16))
        .collect();
    let (app, _sim, s) = start(tables, &known);
    let (sid, rx) = session(&app);
    // The NCP's devices imported (the import read the address manager).
    let t = Instant::now();
    loop {
        let l = call(&app, sid, &rx, 1, json!({"type": "devices/list"}));
        if l["result"].as_array().map_or(0, Vec::len) == known.len() {
            break;
        }
        assert!(t.elapsed() < T, "the NCP's devices were not imported: {l}");
        thread::sleep(Duration::from_millis(100));
    }
    let started = peak_since(s);
    thread::sleep(Duration::from_millis(500));
    let s = phase();
    let b = call(
        &app,
        sid,
        &rx,
        2,
        json!({"type": "network/backup", "keys": true}),
    );
    assert_eq!(b["success"], true, "{b}");
    assert_eq!(
        b["result"]["devices"].as_array().map(Vec::len),
        Some(known.len()),
        "{b}"
    );
    let backup = peak_since(s);
    ON.store(false, Ordering::SeqCst);
    drop(rx);
    assert!(app.shutdown());
    (started, backup)
}

#[test]
fn the_backup_and_the_session_start_do_not_hold_the_ncp_tables() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    harness_thread();
    // Once before: what the first app of the process makes once (interned
    // names, the logger) is not the tables'.
    start_and_backup(SMALL);
    let (small_start, small_backup) = start_and_backup(SMALL);
    let (start, backup) = start_and_backup(KOENKK);
    eprintln!("session start: {small_start} B ({SMALL:?} tables), {start} B ({KOENKK:?})");
    eprintln!("backup with keys: {small_backup} B ({SMALL:?} tables), {backup} B ({KOENKK:?})");
    // Read whole, the larger tables took ~13 KB more at the session start
    // and ~25 KB more for a backup on the host (64-bit).
    assert!(
        start - small_start < 3 * 1024,
        "the session start grows with the address manager: {small_start} → {start} B"
    );
    assert!(
        backup - small_backup < 3 * 1024,
        "the backup grows with the NCP's tables: {small_backup} → {backup} B"
    );
    // 35 KB with the tables read whole.
    assert!(
        backup < 16 * 1024,
        "a backup with keys took {backup} B of heap"
    );
}

/// The five devices of the report, their descriptors as the real ones
/// announce them.
fn field_devices() -> Vec<SimDevice> {
    vec![
        // OSRAM SMART+ Motion Sensor (AC01353010G).
        SimDevice::new(
            0x8418_2600_000A_0001,
            0x2001,
            LogicalType::EndDevice,
            false,
            0xBBAA,
        )
        .endpoint(
            1,
            0x0104,
            0x0402,
            &[0x0000, 0x0001, 0x0003, 0x0020, 0x0402, 0x0500, 0x0B05],
            &[0x0019],
        )
        .basic("OSRAM", "Motion Sensor-A", 3)
        .attr(1, 0x0001, 0x0020, TypedValue::uint(ZclType::U8, 29))
        .attr(
            1,
            0x0402,
            0x0000,
            TypedValue::new(ZclType::I16, ZclValue::Int(2210)),
        )
        .attr(1, 0x0500, 0x0000, TypedValue::uint(ZclType::ENUM8, 1))
        .attr(1, 0x0500, 0x0001, TypedValue::uint(ZclType::ENUM16, 0x000D))
        .attr(1, 0x0500, 0x0002, TypedValue::uint(ZclType::MAP16, 0)),
        // A Tuya DIN-rail switch with metering (TO-Q-SY2-163JZT, TS011F).
        SimDevice::new(
            0xA4C1_3800_000B_0002,
            0x2002,
            LogicalType::Router,
            true,
            0x1141,
        )
        .endpoint(
            1,
            0x0104,
            0x0051,
            &[
                0x0000, 0x0003, 0x0004, 0x0005, 0x0006, 0x0702, 0x0B04, 0xE000, 0xE001,
            ],
            &[0x0019, 0x000A],
        )
        .basic("_TZ3000_cayepv1a", "TS011F", 1)
        .attr(
            1,
            0x0006,
            0x0000,
            TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(true))),
        )
        .attr(1, 0x0702, 0x0000, TypedValue::uint(ZclType::U48, 1234))
        .attr(1, 0x0702, 0x0301, TypedValue::uint(ZclType::U24, 1))
        .attr(1, 0x0702, 0x0302, TypedValue::uint(ZclType::U24, 100))
        .attr(1, 0x0B04, 0x0505, TypedValue::uint(ZclType::U16, 230))
        .attr(1, 0x0B04, 0x0508, TypedValue::uint(ZclType::U16, 420))
        .attr(
            1,
            0x0B04,
            0x050B,
            TypedValue::new(ZclType::I16, ZclValue::Int(92)),
        ),
        // Aqara vibration sensor (DJT11LM).
        SimDevice::new(
            0x0015_8D00_000C_0003,
            0x2003,
            LogicalType::EndDevice,
            false,
            0x115F,
        )
        .endpoint(
            1,
            0x0104,
            0x000A,
            &[0x0000, 0x0003, 0x0019, 0x0101],
            &[0x0000, 0x0004, 0x0003, 0x0005, 0x0019, 0x0101],
        )
        .basic("LUMI", "lumi.vibration.aq1", 3),
        // Tuya 4-button scene switch (TS0044).
        SimDevice::new(
            0xA4C1_3800_000D_0004,
            0x2004,
            LogicalType::EndDevice,
            false,
            0x1141,
        )
        .endpoint(
            1,
            0x0104,
            0x0000,
            &[0x0000, 0x0001, 0x0006],
            &[0x0019, 0x000A],
        )
        .endpoint(2, 0x0104, 0x0000, &[0x0001, 0x0006], &[])
        .endpoint(3, 0x0104, 0x0000, &[0x0001, 0x0006], &[])
        .endpoint(4, 0x0104, 0x0000, &[0x0001, 0x0006], &[])
        .basic("_TZ3000_a4xycprs", "TS0044", 3)
        .attr(1, 0x0001, 0x0020, TypedValue::uint(ZclType::U8, 30)),
        // Aqara temperature/humidity/pressure sensor (WSDCGQ11LM).
        SimDevice::new(
            0x0015_8D00_000E_0005,
            0x2005,
            LogicalType::EndDevice,
            false,
            0x115F,
        )
        .endpoint(
            1,
            0x0104,
            0x5F01,
            &[0x0000, 0x0003, 0xFFFF, 0x0402, 0x0403, 0x0405],
            &[0x0000, 0x0004, 0xFFFF],
        )
        .basic("LUMI", "lumi.weather", 3)
        .attr(
            1,
            0x0402,
            0x0000,
            TypedValue::new(ZclType::I16, ZclValue::Int(2150)),
        )
        .attr(
            1,
            0x0403,
            0x0000,
            TypedValue::new(ZclType::I16, ZclValue::Int(1013)),
        )
        .attr(1, 0x0405, 0x0000, TypedValue::uint(ZclType::U16, 4500)),
    ]
}

/// The simulated radio as the devices see it: their joins, the hub's
/// unicasts answered.
fn radio(
    sim: hub_znp::sim::Sim,
    devs: Arc<Mutex<Vec<SimDevice>>>,
    stop: Arc<AtomicBool>,
) -> thread::JoinHandle<()> {
    use hub_znp::types::addr_mode;
    thread::spawn(move || {
        harness_thread();
        for d in devs.lock().unwrap().iter() {
            let ieee = d.ieee.to_le_bytes();
            let cap = if d.nwk == 0x2002 { 0x8E } else { 0x80 };
            sim.ncp(|n| {
                n.add_device(ieee, d.nwk, false, Some(0));
                n.callback(hub_znp::command::Callback::TcDevice {
                    nwk: d.nwk,
                    ieee,
                    parent: 0,
                });
                n.announce(ieee, d.nwk, cap, 1);
            });
        }
        let mut seen = 0;
        while !stop.load(Ordering::SeqCst) {
            let reqs: Vec<ApsRequest> = sim.ncp(|n| {
                let sent = n.sent();
                let new = sent.get(seen..).unwrap_or_default();
                seen = sent.len();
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
            });
            for req in reqs {
                let ApsDst::Nwk(nwk) = req.dst else { continue };
                let inds = devs
                    .lock()
                    .unwrap()
                    .iter_mut()
                    .find(|d| d.nwk == nwk)
                    .map(|d| d.answer(&req))
                    .unwrap_or_default();
                for i in inds {
                    sim.ncp(|n| {
                        n.incoming(
                            i.src_nwk, i.src_ep, i.dst_ep, i.profile, i.cluster, i.group,
                            &i.payload, i.lqi,
                        )
                    });
                }
            }
            thread::sleep(Duration::from_millis(2));
        }
    })
}

/// The report's sequence: Home Assistant connected, five devices paired at
/// once and interviewed, its backup after the joins, the web UI's page
/// loaded. The backup's heap stays within its budget while the devices'
/// interviews and the clients' traffic go on.
#[test]
fn five_devices_paired_with_home_assistant_backing_up() {
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    harness_thread();
    let (app, sim, idle) = start(KOENKK, &[]);
    let topics = json!([
        "devices", "entities", "network", "gp", "catalog", "groups", "ota"
    ]);
    let (ha, ha_rx) = session(&app);
    assert_eq!(
        call(
            &app,
            ha,
            &ha_rx,
            1,
            json!({"type": "subscribe", "topics": topics})
        )["success"],
        true
    );
    let (ui, ui_rx) = session(&app);
    assert_eq!(
        call(
            &app,
            ui,
            &ui_rx,
            2,
            json!({"type": "subscribe", "topics": topics})
        )["success"],
        true
    );
    thread::sleep(Duration::from_millis(500));
    let started = LIVE.load(Ordering::SeqCst) - idle;

    let devs = Arc::new(Mutex::new(field_devices()));
    let stop = Arc::new(AtomicBool::new(false));
    let open = call(
        &app,
        ui,
        &ui_rx,
        3,
        json!({"type": "network/permit_join", "duration_s": 254}),
    );
    assert_eq!(open["success"], true, "{open}");
    let r = radio(sim.clone(), devs.clone(), stop.clone());
    let s = phase();
    let t = Instant::now();
    loop {
        let l = call(&app, ui, &ui_rx, 4, json!({"type": "devices/list"}));
        let done = l["result"].as_array().map_or(0, |a| {
            a.iter().filter(|d| d["interview"] == "complete").count()
        });
        if done == 5 {
            break;
        }
        assert!(
            t.elapsed() < Duration::from_secs(60),
            "{done} of 5 interviewed"
        );
        thread::sleep(Duration::from_millis(100));
    }
    let joined = peak_since(s);

    let s = phase();
    let b = call(
        &app,
        ha,
        &ha_rx,
        5,
        json!({"type": "network/backup", "keys": true}),
    );
    assert_eq!(b["success"], true, "{b}");
    let backup = peak_since(s);

    let s = phase();
    let (page, page_rx) = session(&app);
    for (i, ty) in [
        "hub/system",
        "hub/info",
        "network/events",
        "network/jobs",
        "catalog/status",
    ]
    .iter()
    .enumerate()
    {
        call(&app, page, &page_rx, 10 + i as u64, json!({"type": ty}));
    }
    assert_eq!(
        call(
            &app,
            page,
            &page_rx,
            20,
            json!({"type": "subscribe", "topics": topics})
        )["success"],
        true
    );
    thread::sleep(Duration::from_millis(500));
    let loaded = peak_since(s);
    ON.store(false, Ordering::SeqCst);

    eprintln!("started (app, NCP session, HA and web UI subscribed) {started} B");
    eprintln!(
        "5 devices joined and interviewed: peak +{joined} B; HA's backup: peak +{backup} B; a page load: peak +{loaded} B"
    );
    stop.store(true, Ordering::SeqCst);
    r.join().unwrap();
    drop((ha_rx, ui_rx, page_rx));
    assert!(app.shutdown());
    // 35 KB with the NCP's tables read whole.
    assert!(backup < 16 * 1024, "HA's backup took {backup} B of heap");
}
