//! Heap of the automations (a hub without PSRAM has ~300 KB in all):
//! counted with this test binary's own allocator.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicIsize, Ordering};

use std::sync::Mutex;

use hub_app::automations::{Automations, Clock, Reply, World, rule};
use hub_devices::hub::{ApiError, HubEvent};
use serde_json::{Value as J, json};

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

/// One test at a time: the counters are the process's.
static SERIAL: Mutex<()> = Mutex::new(());

struct W;

impl World for W {
    fn state(&self, uid: &str) -> Option<J> {
        Some(json!({"uid": uid, "state": 20, "attributes": {}}))
    }
    fn available(&self, _: &str) -> Option<bool> {
        Some(true)
    }
    fn command(&mut self, _: &str, _: &str, _: &J) -> Result<(u64, &'static str), ApiError> {
        Ok((1, "pending"))
    }
    fn request(&mut self, _: &J) -> Result<(u64, Option<J>), ApiError> {
        Ok((1, Some(J::Null)))
    }
}

/// A typical rule: a threshold trigger, a time window, light on, delay, off.
fn typical(i: usize) -> J {
    let dev = |n: usize| format!("zb:00158d00{n:08x}");
    json!({"id": format!("rule{i}"), "name": format!("Rule {i}"),
        "triggers": [{"type": "state", "uid": format!("{}:1:temperature", dev(i)), "op": "above", "value": 25}],
        "conditions": [{"type": "time", "after": "18:00", "before": "07:00"}],
        "actions": [{"type": "command", "uid": format!("{}:11:light", dev(i + 100)), "command": "turn_on", "params": {"brightness": 120}},
            {"type": "delay", "s": 90}, {"type": "command", "uid": format!("{}:11:light", dev(i + 100)), "command": "turn_off"}]})
}

#[test]
fn rules_and_traces_fit_a_hub_without_psram() {
    let _one = SERIAL.lock().unwrap();
    // 20:00 UTC: inside the rules' time window.
    let clk = Clock { mono_ms: 1, now_ms: 1, wall_s: Some(1_795_291_200), tz_offset_s: 0 };
    let before = LIVE.load(Ordering::SeqCst);
    let mut a = Automations::default();
    let mut w = W;
    for i in 0..32 {
        a.request(1, "automations/create", &json!({"rule": typical(i)}), &mut w, &clk).unwrap().unwrap();
    }
    let json: usize = a.rules().map(|r| r.src.len()).sum();
    a.events.clear();
    a.dirty.clear();
    let rules = LIVE.load(Ordering::SeqCst) - before;
    // 20 runs: 16 wait in their delay, 4 are refused (busy); 20 traces.
    for i in 0..20 {
        let uid = format!("zb:00158d00{i:08x}:1:temperature");
        let ev = HubEvent::EntityState(json!({"uid": uid, "state": 30, "attributes": {}}));
        a.observe(&[ev], &mut w, &clk);
    }
    a.events.clear();
    assert_eq!(a.next_wake(), Some(90_001));
    let all = LIVE.load(Ordering::SeqCst) - before;
    eprintln!("32 rules ({json} B of JSON): {rules} B of heap; with 20 traces and 16 waiting runs: {all} B");
    // Measured: 37.9 KB and 25.4 KB (about 1.2 KB per rule, per trace with
    // its waiting run).
    assert!(rules < 44 * 1024, "{rules} B");
    assert!(all - rules < 30 * 1024, "{} B", all - rules);
}


/// The heap `f` takes at its peak above what there was before.
fn peak<R>(f: impl FnOnce() -> R) -> (isize, R) {
    let before = LIVE.load(Ordering::SeqCst);
    PEAK.store(before, Ordering::SeqCst);
    let r = f();
    (PEAK.load(Ordering::SeqCst) - before, r)
}

/// `automations/list` and `automations/traces` with all the rules a hub
/// takes (no more bytes of them, no more of them, none longer): a rule at a
/// time, for two clients at once. As one tree the list took 9 KB for each
/// typical rule on an ESP32: with 12 of them a hub without PSRAM restarted
/// whenever Home Assistant connected.
#[test]
fn lists_of_the_most_rules_need_little_heap() {
    let _one = SERIAL.lock().unwrap();
    let clk = Clock { mono_ms: 1, now_ms: 1, wall_s: Some(1_795_291_200), tz_offset_s: 0 };
    let small = |i: usize| json!({"id": format!("r{i}"), "actions": [{"type": "command", "uid": format!("zb:00158d00{i:08x}:1:switch"), "command": "toggle"}]});
    let long = |i: usize| {
        let on = |k: usize| json!({"type": "state", "uid": format!("zb:00158d00{i:08x}:1:sensor_{k}"), "op": "reported"});
        let act = |k: usize| json!({"type": "command", "uid": format!("zb:00158d00{i:08x}:{k}:light_{}", "x".repeat(60)), "command": "turn_on", "params": {"brightness": 120, "transition": 2}});
        json!({"id": format!("r{i}"), "triggers": (0..rule::MAX_TRIGGERS).map(on).collect::<Vec<_>>(), "actions": (0..15).map(act).collect::<Vec<_>>()})
    };
    let kinds: [(&str, &dyn Fn(usize) -> J, usize); 3] = [("typical", &typical, 30), ("small", &small, rule::MAX_RULES), ("long", &long, 4)];
    for (kind, make, least) in kinds {
        let (mut a, mut w) = (Automations::default(), W);
        let mut most = 0;
        let mut n = 0;
        loop {
            let v = json!({"rule": make(n)});
            let (p, r) = peak(|| a.request(1, "automations/create", &v, &mut w, &clk).unwrap());
            match r {
                Ok(_) => n += 1,
                Err(e) => break assert_eq!(e.code, "no_space"),
            }
            a.events.clear();
            most = most.max(p);
        }
        for i in 0..20 {
            let v = json!({"automation": format!("{}{}", if kind == "typical" { "rule" } else { "r" }, i % n)});
            a.request(1, "automations/run", &v, &mut w, &clk).unwrap().unwrap();
        }
        a.events.clear();
        let bytes: usize = a.rules().map(|r| r.src.len()).sum();
        let longest = a.rules().map(|r| r.src.len()).max().unwrap();
        assert!(n >= least, "{n} {kind} rules, {bytes} B");
        let mut got = Vec::new();
        for list in ["automations/list", "automations/traces"] {
            let (p, sizes) = peak(|| {
                let mut open: Vec<_> = (0..2)
                    .map(|_| match a.request(7, list, &J::Null, &mut W, &clk).unwrap().unwrap() {
                        Reply::Stream(l) => l,
                        Reply::Json(_) => panic!("{list} made whole"),
                    })
                    .collect();
                let mut sizes = [0; 2];
                // 3 KiB: a piece of the hub without PSRAM.
                while open.iter_mut().zip(&mut sizes).map(|(l, n)| l.next_piece(&a, &clk, 3072).map(|p| *n += p.0.len()).is_some()).fold(false, |a, b| a | b) {}
                sizes
            });
            assert!(sizes[0] == sizes[1] && sizes[0] > 0);
            got.push((p, sizes[0]));
        }
        eprintln!("{n} {kind} rules, {bytes} B, the longest {longest} B: list {} B, traces {} B; for two clients at once a peak of {} and {} B of heap; making one: {most} B", got[0].1, got[1].1, got[0].0, got[1].0);
        for (p, _) in got {
            assert!(p < 16 * 1024, "{kind}: {p} B");
        }
    }
}
