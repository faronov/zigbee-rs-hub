//! The lite edition's retained RAM per device, on a 32-bit target (the
//! classic ESP32's layouts: `wasm32-wasip1-threads` under wasmtime, as in
//! CI's `lite-retained` job), and its gate (docs/lite-edition.md,
//! "Retained RAM per device").
//!
//! A fixed mix of 30 devices, five of each — a temperature/humidity sensor
//! with a battery (SONOFF SNZB-02), a metering plug (Innr SP 120), a colour
//! light (Gledopto GL-C-008), a LUMI switch (Aqara WXKG11LM), a Tuya EF00
//! radiator valve (AVATTO ME167) and an IAS contact zone (SONOFF SNZB-04,
//! enrolled with its zone ID) — joins the app on each simulated
//! coordinator of the lite images (ZNP: zrh-lite-znp, zrh-gw90; EZSP:
//! zrh-gw03; ZRHP: zrh-lite), with the `LITE*` profile's limits. Their
//! definitions are the current catalog's (`tests/lite_retained/*.yaml`,
//! from faronov/zigbee-rs-definitions), fetched on demand as the web UI
//! does (a signed manifest, the shards of the missing devices). The
//! devices report, the hub writes its records, and the app's heap is
//! counted:
//!
//! - fixed: the app started on a formed network, no device;
//! - per device: the heap the 30 devices added, and the part of it each
//!   kind of memory holds, taken apart on the app thread
//!   (`App::retained_breakdown`, feature `mem-bench`); what is left is
//!   the backend's own tables and what the cuts do not reach.
//!
//! Only the hub's allocations count: the simulators' (their threads, their
//! work inside the coordinator's UART calls) and this test's are left out.
//! The heap is counted by the bytes asked for, without the allocator's
//! overhead. On the host (64-bit) the figures are printed, not gated.
//!
//! ```text
//! cargo test -p hub-app --no-default-features --features zrhp,znp,ezsp,ota,health-extras,cold-data,mem-bench \
//!   --test lite_retained --target wasm32-wasip1-threads -- --exact znp --nocapture
//! ```
//! (`CARGO_TARGET_WASM32_WASIP1_THREADS_RUNNER="wasmtime run -W threads=y -S threads=y --"`,
//! wasmtime 36, the last with WASI threads; one backend a process: the
//! string interner is the process's.) On the host `HUB_RETAINED_TRACE=1`
//! lists what the cuts left by the code that allocated it.

#![cfg(all(feature = "mem-bench", feature = "cold-data", feature = "zrhp", feature = "znp", feature = "ezsp"))]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine as _;
use hub_app::catalog::data::{DataFlash, MemData, SharedFlash};
use hub_app::{App, AppConfig, Backend, Breakdown, CatalogSetup, Growth};
use hub_core::resources::Resources;
use hub_devices::testutil::sim::SimDevice;
use hub_devices::transport::{ApsDst, ApsRequest, TxOptions};
use hub_devices::zcl::{TypedValue, ZclType, ZclValue};
use hub_devices::zdo::LogicalType;
use hub_ncp::lifecycle::{FormRequest, Hub as Ncp, HubConfig, Rng};
use hub_ncp::sim::SimNcp;
use hub_ncp::transport::{Line, pipe};
use hub_store::{MemFlash, Store};
use serde_json::{Value as J, json};
use zdefc::bank::{BankParams, Item, SigningKey};
use zigbee_zrhp::codec::{Reader, Wire};
use zigbee_zrhp::msg::data::{ApsDataRequest, ApsDst as Dst};
use zigbee_zrhp::msg::ids;
use zigbee_zrhp::msg::network::EvtDeviceJoined;
use zigbee_zrhp::types::Ieee;

// ---- The gate --------------------------------------------------------------

/// Measured on wasm32 (bytes): the app started with no device, and the
/// heap per device of the mix (the budgets and the shared definitions
/// amortized over the 30 devices included). Lower them with a change that
/// saves memory; a change that needs more raises them in its own commit,
/// with its reason.
///
/// Started +80, +70 and +50 B (in this order): the state of the Green Power settings.
/// Started +834, +794 and +876 B: main's drift since they were last measured (+650, +610 and
/// +724 B, at 111beff6), and #415's own +184, +184 and +152 B (when each event was received).
// Sorted, one entry per line: additions from parallel pull requests merge
// without conflicts (CONTRIBUTING.md, "Registries and lists").
const BASELINE: &[(&str, isize, isize)] = &[
    ("ezsp", 18_814, 2_711),
    ("znp", 17_744, 2_717),
    ("zrhp", 26_086, 2_711),
];

/// Above the baseline by more than 1 % and `slack` fails (threads and
/// timing move a few allocations: ±50 B per device run to run).
fn over(measured: isize, base: isize, slack: isize) -> bool {
    measured > base + base / 100 + slack
}

// ---- The counting allocator -------------------------------------------------

struct Counting;

static ON: AtomicBool = AtomicBool::new(false);
static LIVE: AtomicIsize = AtomicIsize::new(0);
/// The most of [`LIVE`] since it was last set.
static PEAK: AtomicIsize = AtomicIsize::new(0);
/// Live allocations counted (each costs the ESP32's heap a block header).
static BLOCKS: AtomicIsize = AtomicIsize::new(0);
/// The live allocations counted, by address: their size.
static COUNTED: Mutex<Option<HashMap<usize, usize>>> = Mutex::new(None);
static TRACE: AtomicBool = AtomicBool::new(false);
static BT: Mutex<Option<HashMap<usize, std::backtrace::Backtrace>>> = Mutex::new(None);

thread_local! {
    /// In the allocator's own bookkeeping.
    static INSIDE: Cell<bool> = const { Cell::new(false) };
    /// 0: not decided yet, 1: the hub's thread, 2: not counted (this test,
    /// the pump, a simulator).
    static WHOSE: Cell<u8> = const { Cell::new(0) };
    /// In a simulator's call on a hub thread (its UART).
    static SIM: Cell<bool> = const { Cell::new(false) };
}

fn not_counted_thread() {
    WHOSE.with(|w| w.set(2));
}

/// Runs `f` unless this thread is in the bookkeeping already.
fn guarded<R>(f: impl FnOnce() -> R) -> Option<R> {
    let entered = INSIDE.try_with(|i| !i.replace(true)).unwrap_or(false);
    if !entered {
        return None;
    }
    let r = f();
    let _ = INSIDE.try_with(|i| i.set(false));
    Some(r)
}

/// Whether an allocation made now is the hub's.
fn hubs() -> bool {
    if !ON.load(Ordering::Relaxed) || SIM.try_with(Cell::get).unwrap_or(true) {
        return false;
    }
    match WHOSE.try_with(Cell::get) {
        Ok(1) => true,
        Ok(0) => {
            // The ZRHP simulator's thread is named; the others are the hub's.
            let sim = thread::current().name() == Some("sim-ncp");
            let _ = WHOSE.try_with(|w| w.set(if sim { 2 } else { 1 }));
            !sim
        }
        _ => false,
    }
}

fn count(p: *mut u8, size: usize) {
    guarded(|| {
        if hubs() {
            COUNTED.lock().unwrap().get_or_insert_with(HashMap::new).insert(p as usize, size);
            grown(size);
            BLOCKS.fetch_add(1, Ordering::SeqCst);
            if TRACE.load(Ordering::Relaxed) && size >= 40 {
                let bt = std::backtrace::Backtrace::force_capture();
                BT.lock().unwrap().get_or_insert_with(HashMap::new).insert(p as usize, bt);
            }
        }
    });
}

fn grown(size: usize) {
    let live = LIVE.fetch_add(size as isize, Ordering::SeqCst) + size as isize;
    PEAK.fetch_max(live, Ordering::SeqCst);
}

fn uncount(p: *mut u8) -> bool {
    guarded(|| {
        let size = COUNTED.lock().unwrap().as_mut().and_then(|m| m.remove(&(p as usize)));
        if let Some(s) = size {
            LIVE.fetch_sub(s as isize, Ordering::SeqCst);
            BLOCKS.fetch_sub(1, Ordering::SeqCst);
        }
        size.is_some()
    })
    .unwrap_or(false)
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        if !p.is_null() {
            count(p, l.size());
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        uncount(p);
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        // Out of the count before the block can move: once `System.realloc`
        // frees `p`, another thread may be handed it and count it.
        let was = uncount(p);
        let q = unsafe { System.realloc(p, l, new) };
        if q.is_null() {
            // `p` is still the block it was.
            if was {
                recount(p, l.size());
            }
        } else if was || hubs() {
            // Still the hub's if it was; the hub's growth of another's.
            recount(q, new);
        }
        q
    }
}

/// Counts `p` as the hub's whatever the thread (a block it already had).
fn recount(p: *mut u8, size: usize) {
    guarded(|| {
        COUNTED.lock().unwrap().get_or_insert_with(HashMap::new).insert(p as usize, size);
        grown(size);
        BLOCKS.fetch_add(1, Ordering::SeqCst);
    });
}

#[global_allocator]
static A: Counting = Counting;

fn live() -> isize {
    LIVE.load(Ordering::SeqCst)
}

/// A simulator's UART: its work in the coordinator's calls is not the hub's.
struct SimUart<T>(T);

impl<T> SimUart<T> {
    fn sim<R>(f: impl FnOnce() -> R) -> R {
        let was = SIM.with(|s| s.replace(true));
        let r = f();
        SIM.with(|s| s.set(was));
        r
    }
}

impl<T: hub_znp::host::Transport> hub_znp::host::Transport for SimUart<T> {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        Self::sim(|| self.0.write_all(data))
    }
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        Self::sim(|| self.0.read(buf, timeout))
    }
    fn reset_radio(&mut self) -> io::Result<bool> {
        Self::sim(|| self.0.reset_radio())
    }
}

impl<T: hub_ezsp::host::Transport> hub_ezsp::host::Transport for SimUart<T> {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        Self::sim(|| self.0.write_all(data))
    }
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        Self::sim(|| self.0.read(buf, timeout))
    }
}

// ---- The devices ------------------------------------------------------------

const KINDS: usize = 6;
const EACH: u16 = 5;
const N: u16 = EACH * KINDS as u16;

fn b(v: bool) -> TypedValue {
    TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(v)))
}

fn i16v(v: i64) -> TypedValue {
    TypedValue::new(ZclType::I16, ZclValue::Int(v))
}

/// Device `i` of the mix (kind `i % 6`), its descriptors as the real ones
/// announce them.
fn device(i: u16) -> SimDevice {
    let nwk = 0x3000 + i;
    let n = u64::from(i);
    match i as usize % KINDS {
        // SONOFF SNZB-02 (eWeLink TH01): temperature, humidity, battery.
        0 => SimDevice::new(0x00_124B_0001_0000 | n, nwk, LogicalType::EndDevice, false, 0x0000)
            .endpoint(1, 0x0104, 0x0302, &[0x0000, 0x0003, 0x0402, 0x0405, 0x0001], &[0x0003])
            .basic("eWeLink", "TH01", 3)
            .attr(1, 0x0001, 0x0020, TypedValue::uint(ZclType::U8, 30))
            .attr(1, 0x0001, 0x0021, TypedValue::uint(ZclType::U8, 200))
            .attr(1, 0x0402, 0x0000, i16v(2150))
            .attr(1, 0x0405, 0x0000, TypedValue::uint(ZclType::U16, 4500)),
        // Innr SP 120: on/off, metering, electrical measurement.
        1 => SimDevice::new(0x00_158D_0002_0000 | n, nwk, LogicalType::Router, true, 0x1166)
            .endpoint(1, 0x0104, 0x0051, &[0x0000, 0x0003, 0x0004, 0x0005, 0x0006, 0x0702, 0x0B04], &[0x000A, 0x0019])
            .basic("innr", "SP 120", 1)
            .attr(1, 0x0006, 0x0000, b(true))
            .attr(1, 0x0702, 0x0000, TypedValue::uint(ZclType::U48, 123_456))
            .attr(1, 0x0702, 0x0301, TypedValue::uint(ZclType::U24, 1))
            .attr(1, 0x0702, 0x0302, TypedValue::uint(ZclType::U24, 100))
            .attr(1, 0x0B04, 0x0505, TypedValue::uint(ZclType::U16, 231))
            .attr(1, 0x0B04, 0x0508, TypedValue::uint(ZclType::U16, 420))
            .attr(1, 0x0B04, 0x050B, i16v(92)),
        // Gledopto GL-C-008 (RGB+CCT controller).
        2 => SimDevice::new(0x00_1788_0003_0000 | n, nwk, LogicalType::Router, true, 0x1189)
            .endpoint(11, 0xC05E, 0x0210, &[0x0000, 0x0003, 0x0004, 0x0005, 0x0006, 0x0008, 0x0300], &[])
            .endpoint(13, 0xC05E, 0xE15E, &[0x1000], &[0x1000])
            .basic("GLEDOPTO", "GL-C-008", 1)
            .attr(11, 0x0006, 0x0000, b(true))
            .attr(11, 0x0008, 0x0000, TypedValue::uint(ZclType::U8, 200))
            .attr(11, 0x0300, 0x0003, TypedValue::uint(ZclType::U16, 24939))
            .attr(11, 0x0300, 0x0004, TypedValue::uint(ZclType::U16, 24701))
            .attr(11, 0x0300, 0x0007, TypedValue::uint(ZclType::U16, 370))
            .attr(11, 0x0300, 0x0008, TypedValue::uint(ZclType::ENUM8, 2))
            .attr(11, 0x0300, 0x400A, TypedValue::uint(ZclType::MAP16, 0x0019)),
        // Aqara WXKG11LM (lumi.sensor_switch.aq2).
        3 => SimDevice::new(0x00_158D_0004_0000 | n, nwk, LogicalType::EndDevice, false, 0x115F)
            .endpoint(1, 0x0104, 0x5F01, &[0x0000, 0x0012, 0x0006], &[0x0000])
            .basic("LUMI", "lumi.sensor_switch.aq2", 3),
        // AVATTO ME167 (Tuya TS0601 thermostat, EF00).
        4 => SimDevice::new(0xA4_C138_0005_0000 | n, nwk, LogicalType::EndDevice, false, 0x1002)
            .endpoint(1, 0x0104, 0x0051, &[0x0000, 0x0004, 0x0005, 0xEF00], &[0x000A, 0x0019])
            .basic("_TZE200_bvu2wnxz", "TS0601", 3),
        // SONOFF SNZB-04 (eWeLink DS01): an IAS contact zone, enrolled.
        _ => SimDevice::new(0x00_124B_0006_0000 | n, nwk, LogicalType::EndDevice, false, 0x0000)
            .endpoint(1, 0x0104, 0x0402, &[0x0000, 0x0003, 0x0500, 0x0001], &[0x0003])
            .basic("eWeLink", "DS01", 3)
            .attr(1, 0x0001, 0x0020, TypedValue::uint(ZclType::U8, 30))
            .attr(1, 0x0001, 0x0021, TypedValue::uint(ZclType::U8, 200))
            .attr(1, 0x0500, 0x0000, TypedValue::uint(ZclType::ENUM8, 0))
            .attr(1, 0x0500, 0x0001, TypedValue::uint(ZclType::ENUM16, 0x0015))
            .attr(1, 0x0500, 0x0002, TypedValue::uint(ZclType::MAP16, 0)),
    }
}

/// What device `i` reports once it runs (round `k`): its measurements, the
/// switch's press, the valve's datapoints.
fn reports(d: &SimDevice, i: u16, k: u16) -> Vec<hub_coord::ApsIndication> {
    let k = i64::from(k);
    let v = |x: i64| TypedValue::uint(ZclType::U16, x as u64);
    match i as usize % KINDS {
        0 => vec![
            d.report(1, 0x0402, None, &[(0x0000, i16v(2150 + k))]),
            d.report(1, 0x0405, None, &[(0x0000, v(4500 + k))]),
            d.report(1, 0x0001, None, &[(0x0020, TypedValue::uint(ZclType::U8, 29)), (0x0021, TypedValue::uint(ZclType::U8, 190))]),
        ],
        1 => vec![
            d.report(1, 0x0006, None, &[(0x0000, b(k % 2 == 0))]),
            d.report(1, 0x0B04, None, &[(0x050B, i16v(90 + k)), (0x0505, v(230)), (0x0508, v(400 + k))]),
            d.report(1, 0x0702, None, &[(0x0000, TypedValue::uint(ZclType::U48, (123_456 + k) as u64))]),
        ],
        2 => vec![
            d.report(11, 0x0006, None, &[(0x0000, b(true))]),
            d.report(11, 0x0008, None, &[(0x0000, TypedValue::uint(ZclType::U8, (100 + k) as u64))]),
            d.report(11, 0x0300, None, &[(0x0003, v(24000 + k)), (0x0004, v(24500)), (0x0007, v(300)), (0x0008, TypedValue::uint(ZclType::ENUM8, 1))]),
        ],
        3 => vec![d.report(1, 0x0006, None, &[(0x0000, b(k % 2 == 0))])],
        // A Zone Status Change Notification (the door opens, closes) and
        // the battery.
        5 => vec![
            d.zcl(1, 0x0500, hub_devices::zcl::FrameType::Cluster, None, (0x40 + k) as u8, 0x00, vec![(k % 2 == 0).into(), 0, 0, 0, 0, 0]),
            d.report(1, 0x0001, None, &[(0x0020, TypedValue::uint(ZclType::U8, 29)), (0x0021, TypedValue::uint(ZclType::U8, 190))]),
        ],
        _ => {
            let val = |x: i32| x.to_be_bytes().to_vec();
            vec![d.tuya_frame(
                0x02,
                (0x100 + k) as u16,
                &[(2, 4, vec![1]), (3, 4, vec![1]), (4, 2, val(215)), (5, 2, val(198 + k as i32)), (7, 1, vec![0]), (47, 2, val(0)), (101, 2, val(30))],
            )]
        }
    }
}

// ---- The simulated radios -----------------------------------------------------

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
        let ev = EvtDeviceJoined { nwk: d.nwk, ieee: Ieee::from_u64(d.ieee), parent_nwk: 0, join_type: 0, capability: 0x80 | if d.node.mac_capabilities & 0x08 != 0 { 0x0E } else { 0 }, decision: 0 };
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
        let cap = d.node.mac_capabilities;
        self.sim.ncp(|n| {
            n.add_device(ieee, d.nwk, cap & 0x02 == 0, Some(0));
            n.callback(hub_znp::command::Callback::TcDevice { nwk: d.nwk, ieee, parent: 0 });
            n.announce(ieee, d.nwk, cap, 1);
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
        let annce = hub_devices::zdo::device_annce(1, d.nwk, d.ieee, d.node.mac_capabilities);
        self.indicate(&d.ind(0, 0, 0x0013, annce));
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

/// The devices answer the hub's unicasts (this thread is not counted).
fn pump(radio: Arc<dyn Radio>, devs: Arc<Mutex<Vec<SimDevice>>>, stop: Arc<AtomicBool>) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        not_counted_thread();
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

// ---- The catalog ------------------------------------------------------------

fn key() -> SigningKey {
    SigningKey::from_seed([7; 32])
}

/// The current catalog's definitions of the mix, as a signed release:
/// its manifest and shards.
fn release() -> (Vec<u8>, Vec<(u8, Vec<u8>)>) {
    let sources = [
        include_str!("lite_retained/sonoff-snzb-02.yaml"),
        include_str!("lite_retained/innr-sp-120.yaml"),
        include_str!("lite_retained/gledopto-gl-c-008-1id.yaml"),
        include_str!("lite_retained/aqara-wxkg11lm.yaml"),
        include_str!("lite_retained/tuya-ts0601-thermostat-3.yaml"),
        include_str!("lite_retained/sonoff-snzb-04.yaml"),
    ];
    let items: Vec<Item> = sources
        .iter()
        .enumerate()
        .map(|(i, src)| {
            let c = zdefc::compile_str(src, zdefc::Format::Yaml, &zdefc::Options::default()).unwrap();
            Item::new(&format!("def-{i}"), c.cbor).unwrap()
        })
        .collect();
    let refs: Vec<&Item> = items.iter().collect();
    let (shards, digest) = zdefc::bank::build_shards(&refs).unwrap();
    let params = BankParams { generation: 1, catalog_date: 20261217, catalog_serial: 1, max_size: 256 * 1024, ..Default::default() };
    let m = zdefc::bank::manifest(&params, &[], &shards, vec![], Some(digest), vec![]);
    (key().cose_sign1(&m.encode(), false), shards.into_iter().collect())
}

// ---- The API ------------------------------------------------------------------

const T: Duration = Duration::from_secs(30);

fn session(app: &App) -> (u64, Receiver<String>) {
    let (tx, rx) = mpsc::channel();
    let sid = app.connect(Box::new(tx)).unwrap();
    rx.recv_timeout(T).unwrap();
    app.text(sid, json!({"type": "auth", "token": "secret"}).to_string());
    let ok: J = serde_json::from_str(&rx.recv_timeout(T).unwrap()).unwrap();
    assert_eq!(ok["type"], "auth_ok", "{ok}");
    (sid, rx)
}

struct Api {
    sid: u64,
    rx: Receiver<String>,
    id: u64,
}

impl Api {
    fn call(&mut self, app: &App, mut body: J) -> J {
        self.id += 1;
        body["id"] = self.id.into();
        app.text(self.sid, body.to_string());
        loop {
            let f: J = serde_json::from_str(&self.rx.recv_timeout(T).unwrap()).unwrap();
            if f["type"] == "result" && f["id"] == self.id {
                return f;
            }
        }
    }

    fn upload(&mut self, app: &App, target: &str, bytes: &[u8], extra: J) -> J {
        for (i, c) in bytes.chunks(4096).enumerate() {
            let mut req = json!({"type": "catalog/upload_chunk", "target": target, "offset": i * 4096,
                "data": base64::engine::general_purpose::STANDARD.encode(c)});
            if i == 0 {
                req["size"] = bytes.len().into();
            }
            let r = self.call(app, req);
            assert_eq!(r["success"], true, "{r}");
        }
        let mut req = json!({"type": "catalog/commit", "target": target});
        if let J::Object(m) = extra {
            for (k, v) in m {
                req[k] = v;
            }
        }
        self.call(app, req)
    }

    fn devices(&mut self, app: &App) -> Vec<J> {
        self.call(app, json!({"type": "devices/list"}))["result"].as_array().cloned().unwrap_or_default()
    }
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool, mut why: impl FnMut() -> String) {
    let t = Instant::now();
    while !done() {
        assert!(t.elapsed() < Duration::from_secs(120), "{what}: not within 120 s: {}", why());
        thread::sleep(Duration::from_millis(250));
    }
}

/// Waits until the hub's heap has not moved for `quiet` (at most a minute).
fn settle(quiet: Duration) {
    let t = Instant::now();
    let (mut last, mut since) = (live(), Instant::now());
    while since.elapsed() < quiet && t.elapsed() < Duration::from_secs(60) {
        thread::sleep(Duration::from_millis(100));
        let now = live();
        if now != last {
            (last, since) = (now, Instant::now());
        }
    }
}

// ---- The run ------------------------------------------------------------------

fn rng() -> Rng {
    let n = Arc::new(AtomicU32::new(7));
    Arc::new(move |buf: &mut [u8]| {
        for b in buf {
            *b = (n.fetch_add(0x9E37_79B9, Ordering::Relaxed) >> 11) as u8;
        }
    })
}

struct Measured {
    started: isize,
    devices: isize,
    /// Live allocations the devices added.
    blocks: isize,
    parts: Breakdown,
}

/// The lite image's profile of `backend`, with room for the mix (the
/// figures are per device; the caps are the images').
fn profile(backend: &str) -> Resources {
    let r = match backend {
        "znp" => Resources::LITE_ZNP,
        "ezsp" => Resources::LITE_EZSP,
        _ => Resources::LITE,
    };
    let room = usize::from(N) + 8;
    Resources { max_devices: Some(usize::from(N)), passive_paths: r.passive_paths.max(room), health_devices: r.health_devices.max(room), ..r }
}

/// The simulated radio's end.
enum Sim {
    Zrhp(SimNcp, Option<pipe::End>),
    Znp(hub_znp::sim::Sim, Option<(hub_znp::sim::SimTransport, hub_znp::sim::SimClock)>),
    Ezsp(hub_ezsp::sim::Sim, Option<(hub_ezsp::sim::SimTransport, hub_ezsp::sim::SimClock)>, hub_coord::NetworkIdentity),
}

/// The app with the mix running on it, its records written.
struct Net {
    app: App,
    api: Api,
    sim: Sim,
    zrhp: Option<Ncp>,
    stop: Arc<AtomicBool>,
    pump: Option<thread::JoinHandle<()>>,
    base: isize,
    started: isize,
    started_blocks: isize,
}

impl Net {
    /// The radio's pump (not counted) is done.
    fn still(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(p) = self.pump.take() {
            p.join().unwrap();
        }
    }

    /// The app is stopped, the count ends.
    fn finish(mut self) {
        self.still();
        drop(self.api);
        assert!(self.app.shutdown());
        ON.store(false, Ordering::SeqCst);
        if let Some(ncp) = self.zrhp {
            ncp.shutdown();
        }
        if let Sim::Zrhp(s, _) = self.sim {
            s.stop();
        }
    }
}

fn mix(backend: &str) -> Net {
    not_counted_thread();
    let r = profile(backend);
    // Flash (`hubdata`, the host store's sectors): not RAM, made before
    // anything is counted.
    let hubdata: SharedFlash = Arc::new(Mutex::new(Box::new(MemData::new(256 * 1024)) as Box<dyn DataFlash>));
    let host_flash = Box::new(MemFlash::new(32, 4096));
    let (manifest, shards) = release();
    let mut setup = CatalogSetup::new(hubdata);
    setup.extra_keys = vec![key().public()];
    setup.full_default = false;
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
        cold_cache: r.cold_cache,
        inbound: hub_app::InboundLimits::of(&r),
        job_worker: r.job_worker,
        admin_stack: r.admin_stack,
        ..AppConfig::default()
    };
    // The simulators, before the count.
    let mut sim = match backend {
        "znp" => {
            let (sim, t, c) = hub_znp::sim::Sim::new(hub_znp::sim::SimConfig::default());
            sim.set_pace(Some(1));
            Sim::Znp(sim, Some((t, c)))
        }
        "ezsp" => {
            // EmberZNet 7.4 (EZSP 13), the version zrh-gw03's radio runs.
            let mut c = hub_ezsp::sim::SimConfig { ezsp_version: 13, network_formed: true, ..Default::default() };
            c.network.extended_pan_id = [0xDD; 8];
            let own = hub_coord::NetworkIdentity {
                ext_pan_id: c.network.extended_pan_id,
                key_id: None,
                pan_id: c.network.pan_id,
                channel: c.network.radio_channel,
                key_seq: 0,
                coordinator_ieee: c.effective_eui64().0,
            };
            let (sim, t, clock) = hub_ezsp::sim::Sim::new(c, hub_ezsp::sim::Faults::none());
            sim.set_pace(Some(1));
            Sim::Ezsp(sim, Some((t, clock)), own)
        }
        _ => {
            let (host, ncp_end) = pipe::pair();
            Sim::Zrhp(SimNcp::start(ncp_end), Some(host))
        }
    };

    // The app started on a formed network.
    ON.store(true, Ordering::SeqCst);
    WHOSE.with(|w| w.set(1));
    TRACE.store(std::env::var_os("HUB_RETAINED_TRACE").is_some(), Ordering::SeqCst);
    let base = live();
    let base_blocks = BLOCKS.load(Ordering::SeqCst);
    let mut store = Store::open(host_flash).unwrap();
    let mut zrhp = None;
    let (backend_, radio): (Backend, Arc<dyn Radio>) = match &mut sim {
        Sim::Znp(s, parts) => {
            let (t, c) = parts.take().unwrap();
            (Backend::znp(SimUart(t), c, hub_znp::coord::ZnpOptions::default(), store), Arc::new(ZnpRadio { sim: s.clone(), seen: Mutex::new(0) }))
        }
        Sim::Ezsp(s, parts, own) => {
            hub_app::NcpNvRecords::own_simulated(&mut store, hub_coord::BackendKind::Ezsp, *own).unwrap();
            let (t, c) = parts.take().unwrap();
            let b = Backend::ezsp(SimUart(t), c, hub_ezsp::coord::EzspOptions::default(), store);
            (b, Arc::new(EzspRadio { sim: s.clone(), seen: Mutex::new(0) }))
        }
        Sim::Zrhp(s, host) => {
            let (rx_end, tx_end) = host.take().unwrap().split();
            let mut hc = HubConfig::default();
            hc.driver.lines = vec![Line::BR_DEFAULT];
            let ncp = Ncp::start(hc, rx_end, tx_end, None, store, rng());
            assert!(ncp.wait_ready(T));
            ncp.form(FormRequest { channel_mask: 1 << 15, ..FormRequest::default() }).unwrap();
            zrhp = Some(ncp.clone());
            (Backend::zrhp(ncp), Arc::new(ZrhpRadio(s.clone())))
        }
    };
    let app = App::start_backend(backend_, cfg, Some(setup));
    assert!(app.wait(T, |s| s.endpoint_registered), "{backend}: no session");
    not_counted_thread();
    let (sid, rx) = session(&app);
    let mut api = Api { sid, rx, id: 0 };
    let m = api.upload(&app, "manifest", &manifest, json!({}));
    assert_eq!(m["success"], true, "{m}");
    thread::sleep(Duration::from_secs(2));
    settle(Duration::from_secs(2));
    let started = live() - base;
    let started_blocks = BLOCKS.load(Ordering::SeqCst) - base_blocks;

    // The devices join, are interviewed, their definitions fetched.
    let devs = Arc::new(Mutex::new((0..N).map(device).collect::<Vec<_>>()));
    let stop = Arc::new(AtomicBool::new(false));
    let p = pump(radio.clone(), devs.clone(), stop.clone());
    let open = api.call(&app, json!({"type": "network/permit_join", "duration_s": 254}));
    assert_eq!(open["success"], true, "{open}");
    for i in 0..N {
        radio.join(&device(i));
        thread::sleep(Duration::from_millis(100));
    }
    let api = std::cell::RefCell::new(api);
    let list = || api.borrow_mut().devices(&app);
    let summary = |l: Vec<J>| {
        l.iter().map(|d| format!("{} {} {} {}", d["id"], d["model"], d["interview"], d["definition"])).collect::<Vec<_>>().join("\n")
    };
    // Nothing is fetched before the interviews are done (the baseline's
    // flow): their configure waits out its wait for the definitions
    // (`hub_devices::hub::DEFINITION_WAIT_MS`, a sleepy device's while it
    // is awake) and configures them generically first.
    wait_for("interviews", || list().iter().filter(|d| d["interview"] == "complete").count() == usize::from(N), || summary(list()));
    let mut api = api.into_inner();
    let close = api.call(&app, json!({"type": "network/permit_join", "duration_s": 0}));
    assert_eq!(close["success"], true, "{close}");
    let missing = api.call(&app, json!({"type": "catalog/missing"}));
    let wanted: Vec<u64> = missing["result"]["shards"].as_array().cloned().unwrap_or_default().iter().filter_map(J::as_u64).collect();
    assert!(!wanted.is_empty(), "{missing}");
    for n in wanted {
        let bytes = &shards.iter().find(|(s, _)| u64::from(*s) == n).unwrap().1;
        let s = api.upload(&app, "shard", bytes, json!({"shard": n}));
        assert_eq!(s["success"], true, "{s}");
    }
    let from_catalog = |d: &J| d["definition"].as_array().is_some_and(|l| l.iter().any(|l| l["source"] == "fetched"));
    let api = std::cell::RefCell::new(api);
    let list = || api.borrow_mut().devices(&app);
    wait_for("definitions", || list().iter().filter(|d| from_catalog(d)).count() == usize::from(N), || summary(list()));
    let mut api = api.into_inner();
    // The contact zones are enrolled (each with its zone ID).
    let zoned = devs.lock().unwrap().iter().filter(|d| d.attrs.contains_key(&(1, 0x0500, 0x0011, None))).count();
    assert_eq!(zoned, usize::from(EACH), "enrolled zones");
    // They run: reports, two rounds.
    for k in 0..2 {
        for i in 0..N {
            let d = device(i);
            for ind in reports(&d, i, k) {
                radio.indicate(&ind);
            }
            thread::sleep(Duration::from_millis(20));
        }
        thread::sleep(Duration::from_secs(2));
    }
    // The registry's records and the last values, as within the first
    // hours.
    assert!(app.retained_flush(T));
    settle(Duration::from_secs(3));
    let list = api.devices(&app);
    assert_eq!(list.len(), usize::from(N));
    assert!(list.iter().all(from_catalog), "{list:?}");
    settle(Duration::from_secs(1));
    Net { app, api, sim, zrhp, stop, pump: Some(p), base, started, started_blocks: base_blocks + started_blocks }
}

fn measure(backend: &str) -> Measured {
    let mut net = mix(backend);
    let started = net.started;
    let devices = live() - net.base - started;
    let blocks = BLOCKS.load(Ordering::SeqCst) - net.started_blocks;
    net.still();
    // What the app holds now is taken apart.
    let parts = net.app.retained_breakdown(live, T).expect("breakdown");
    if TRACE.load(Ordering::Relaxed) {
        guarded(left_after_breakdown);
    }
    net.finish();
    Measured { started, devices, blocks, parts }
}

// ---- The import -----------------------------------------------------------------

/// A client that reads everything at once (its frames are not the hub's).
struct Reads;

impl hub_app::SessionSink for Reads {
    fn send(&mut self, _: &str) -> bool {
        true
    }
}

/// Device `i` as an import document names it.
fn entry(i: u16) -> J {
    let d = device(i);
    let ep = d.endpoints[0].endpoint;
    let basic = |a: u16| match d.attrs.get(&(ep, 0, a, None)).map(|v| v.value.clone()) {
        Some(ZclValue::String(s)) => J::from(s),
        _ => J::Null,
    };
    let router = d.node.logical_type == LogicalType::Router;
    let endpoints: Vec<J> = d
        .endpoints
        .iter()
        .map(|e| json!({"id": e.endpoint, "profile": e.profile, "device_id": e.device_id, "in": e.in_clusters, "out": e.out_clusters}))
        .collect();
    json!({"ieee": format!("{:016x}", d.ieee), "nwk": d.nwk, "name": format!("Device {i}"), "type": if router { "router" } else { "end_device" },
        "manufacturer": basic(4), "model": basic(5), "power_source": if router { 1 } else { 3 },
        "node_descriptor": {"logical_type": if router { 1 } else { 2 }, "mac_capabilities": d.node.mac_capabilities,
            "manufacturer_code": d.node.manufacturer_code, "max_buffer_size": 82, "max_incoming_transfer": 82, "server_mask": 0, "max_outgoing_transfer": 82},
        "endpoints": endpoints, "interviewed": true})
}

/// The most heap above what was held before: clearing the mix's records,
/// and importing `n` of its devices over another network, as the web UI
/// does (requests of about 5.5 KB) with a second client subscribed; and
/// what the imported devices keep.
struct Loaded {
    clear: isize,
    import: isize,
    kept: isize,
    /// What the hub took it to keep and to need at its peak when it
    /// admitted it.
    estimate: (isize, isize),
}

fn import(backend: &str, entries: &[J]) -> Loaded {
    let mut net = mix(backend);
    let sid = net.app.connect(Box::new(Reads)).unwrap();
    net.app.text(sid, json!({"type": "auth", "token": "secret"}).to_string());
    net.app.text(sid, json!({"id": 1, "type": "subscribe", "topics": ["devices", "entities", "groups", "network"]}).to_string());
    settle(Duration::from_secs(1));
    let before = live();
    PEAK.store(before, Ordering::SeqCst);
    let r = net.api.call(&net.app, json!({"type": "network/registry/clear", "confirm": true}));
    assert_eq!(r["success"], true, "{r}");
    let _ = net.api.call(&net.app, json!({"type": "network/jobs"}));
    let clear = PEAK.load(Ordering::SeqCst) - before;
    let backup = net.api.call(&net.app, json!({"type": "network/backup"}));
    let mut network = backup["result"].get("backup").unwrap_or(&backup["result"]).clone();
    assert!(network["network_key"].is_object(), "{backup}");
    network["extended_pan_id"] = "a1a1a1a1a1a1a1a1".into();
    network["devices"] = json!([]);
    drop(backup);
    settle(Duration::from_secs(2));
    let empty = live();
    PEAK.store(empty, Ordering::SeqCst);
    let doc = json!({"format": "zigbee-rs-hub/import", "version": 1, "source": {"kind": "z2m", "name": "Mix"}, "network": network});
    let mut requests = vec![json!({"document": doc, "force": true, "confirm": true})];
    let mut bytes = usize::MAX;
    let n = entries.len();
    for e in entries {
        let len = e.to_string().len();
        if bytes.saturating_add(len) > 5500 {
            requests.push(json!({"devices": []}));
            bytes = 0;
        }
        bytes += len;
        requests.last_mut().unwrap()["devices"].as_array_mut().unwrap().push(e.clone());
    }
    let last = requests.len() - 1;
    let (mut most, mut staged) = (0, 0);
    for (k, mut b) in requests.into_iter().enumerate() {
        b["type"] = "network/import".into();
        if k < last {
            b["more"] = true.into();
        }
        let size = b.to_string().len();
        PEAK.store(live(), Ordering::SeqCst);
        let r = net.api.call(&net.app, b);
        assert_eq!(r["success"], true, "{r}");
        // Told to its end (a whole device list for a plain sink is larger
        // than what is measured).
        let _ = net.api.call(&net.app, json!({"type": "network/jobs"}));
        let peak = PEAK.load(Ordering::SeqCst) - empty;
        most = most.max(peak);
        if k < last {
            staged = live() - empty;
        }
        eprintln!("   request {k} ({size} B): peak {peak} B, then {} B held", live() - empty);
        if k == last {
            let got = (r["result"]["devices"]["new"].as_u64(), r["result"]["stored"].as_bool());
            assert_eq!(got, (Some(n as u64), Some(true)), "{r}");
        }
    }
    assert_eq!(net.api.devices(&net.app).len(), n);
    let import = most;
    assert!(net.app.retained_flush(T));
    settle(Duration::from_secs(1));
    let kept = live() - empty;
    net.finish();
    let (keeps, peak) = *hub_app::admin::ESTIMATED.lock().unwrap();
    // The staged devices are taken when it is made.
    let estimate = (keeps as isize, peak as isize + staged);
    Loaded { clear, import, kept, estimate }
}

/// Imports of the mix's models (definitions the hub has), of generic
/// devices of as many models as devices, and of one large device: none
/// takes more than the estimate the hub admits it by, on a 32-bit hub.
#[test]
fn ezsp_import() {
    let _s = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    let n = std::env::var("HUB_IMPORT_N").ok().and_then(|n| n.parse().ok()).unwrap_or(24);
    let run = |what: &str, entries: Vec<J>| {
        let m = import("ezsp", &entries);
        let (keeps, peak) = m.estimate;
        eprintln!(
            "== ezsp: {what}, {} devices: peak {} B of {peak} B estimated, kept {} B of {keeps} B; clearing {N} devices: peak {} B",
            entries.len(), m.import, m.kept, m.clear
        );
        if cfg!(target_pointer_width = "32") {
            assert!(m.import < peak && m.kept < keeps, "{what}: {} of {peak} B, kept {} of {keeps} B", m.import, m.kept);
            assert!(m.clear < 8 * 1024, "clearing {N} devices: {} B", m.clear);
        }
        m
    };
    let mix = run("mix", (0..n).map(entry).collect());
    if cfg!(target_pointer_width = "32") {
        // With 24 devices. zrh-gw03 has about 110 KB free before its
        // clients connect; 0.7.4 took 283 KB (190 KB for 14 devices) and
        // restarted with the network imported and no device.
        assert!(mix.import < 64 * 1024, "importing {n} devices: {} B", mix.import);
    }
    let generic = |i: u16| {
        let mut e = entry(i);
        e["model"] = format!("Unknown {i}").into();
        e
    };
    run("generic", (0..n).map(generic).collect());
    for eps in [16, 64] {
        let mut e = entry(0);
        e["model"] = "Unknown".into();
        let ep = |i: u8| json!({"id": i, "profile": 260, "device_id": 81, "in": [0, 3, 6, 0x0702, 0x0B04], "out": []});
        e["endpoints"] = (1..=eps).map(ep).collect();
        run(&format!("{eps} endpoints"), vec![e]);
    }
}

/// `HUB_RETAINED_TRACE=1` (host only: wasm has no backtraces): what the
/// cuts left, by the hub's innermost frames that allocated it (blocks of
/// 40 B or more; slow, and the threads need room for a backtrace:
/// `RUSTFLAGS="--cfg fuzzing"`, as `tests/backend_heap.rs`).
fn left_after_breakdown() {
    let counted = COUNTED.lock().unwrap().clone().unwrap_or_default();
    let bts = BT.lock().unwrap();
    let mut by: HashMap<String, (usize, usize)> = HashMap::new();
    for (p, size) in counted {
        let Some(bt) = bts.as_ref().and_then(|m| m.get(&p)) else { continue };
        let text = bt.to_string();
        let frames: Vec<&str> = text
            .lines()
            .filter(|l| l.trim_start().starts_with(|c: char| c.is_ascii_digit()))
            .map(|l| l.split_once(": ").map_or(l, |x| x.1))
            .filter(|f| (f.contains("hub_") || f.contains("zigbee_")) && !f.contains("lite_retained"))
            .take(4)
            .collect();
        let e = by.entry(frames.join(" < ")).or_default();
        e.0 += size;
        e.1 += 1;
    }
    let mut v: Vec<_> = by.into_iter().collect();
    v.sort_by_key(|a| std::cmp::Reverse(a.1.0));
    for (k, (b, n)) in v.iter().take(40) {
        eprintln!("{b:>8} {n:>5}  {k}");
    }
}

fn report(backend: &str, m: &Measured) -> (isize, isize) {
    let n = N as isize;
    let p = &m.parts;
    let sum: isize = p.parts.iter().map(|x| x.bytes).sum();
    let budgets: isize = p.parts.iter().filter(|x| x.growth == Growth::Budget).map(|x| x.bytes).sum();
    let rest = m.devices - sum;
    let per = m.devices / n;
    let bits = if cfg!(target_pointer_width = "32") { "32-bit" } else { "64-bit host, not gated" };
    eprintln!("\n== {backend} ({bits}): app started {} B; {n} devices {} B = {per} B per device", m.started, m.devices);
    eprintln!(
        "   {} entities ({} definitions), {} endpoints; host store keys {:?}",
        p.entities, p.definitions, p.endpoints, p.keys
    );
    eprintln!("   {:<28} {:>8} {:>9}", "kind", "bytes", "B/device");
    for x in &p.parts {
        let how = match x.growth {
            Growth::PerDevice => "",
            Growth::Budget => "  (budget: fixed)",
            Growth::Shared => "  (shared: once per model)",
        };
        eprintln!("   {:<28} {:>8} {:>9}{how}", x.name, x.bytes, x.bytes / n);
    }
    eprintln!("   {:<28} {:>8} {:>9}", "backend, unattributed", rest, rest / n);
    let shared: isize = p.parts.iter().filter(|x| x.growth == Growth::Shared).map(|x| x.bytes).sum();
    eprintln!(
        "   per device without the budgets: {} B; without the shared definitions too: {} B ({} models: {} B each); {} allocations per device",
        (m.devices - budgets) / n,
        (m.devices - budgets - shared) / n,
        KINDS,
        shared / KINDS as isize,
        m.blocks / n
    );
    (m.started, per)
}

fn run(backend: &str) {
    let m = measure(backend);
    let (started, per) = report(backend, &m);
    assert!(m.parts.devices == usize::from(N), "{} devices taken apart", m.parts.devices);
    if !cfg!(target_pointer_width = "32") {
        return;
    }
    let &(_, base_started, base_per) = BASELINE.iter().find(|b| b.0 == backend).unwrap();
    assert!(!over(per, base_per, 24), "{backend}: {per} B per device, baseline {base_per} B (tests/lite_retained.rs BASELINE)");
    assert!(!over(started, base_started, 512), "{backend}: app started {started} B, baseline {base_started} B");
    eprintln!("   gate: {per} B/device (baseline {base_per}), started {started} B (baseline {base_started})");
}

/// One counter for the process: the tests one at a time.
static SERIAL: Mutex<()> = Mutex::new(());

#[test]
fn znp() {
    let _s = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    run("znp");
}

#[test]
fn ezsp() {
    let _s = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    run("ezsp");
}

#[test]
fn zrhp() {
    let _s = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    run("zrhp");
}
