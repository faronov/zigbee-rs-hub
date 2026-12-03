//! Device knowledge out of RAM (`crate::know`): the same frames, API
//! requests and records whether the devices' knowledge stays in RAM or
//! comes back from their records; no record read in steady state; the
//! least recently used leave first; what is not stored stays; a record
//! that cannot be read leaves the device working.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use serde_json::{Value as J, json};

use super::{T0, hub_with};
use crate::api::{ApiServer, SessionId};
use crate::hub::{Hub, HubEvent};
use crate::know::{DeviceRecords, MemRecords, RECORD_UNREADABLE};
use crate::testutil::sim::{Sim, SimDevice};
use crate::transport::MockTransport;
use crate::zcl::{TypedValue, ZclType, ZclValue};
use crate::zdo::LogicalType;

const PLUG: u64 = 0x5A52_5300_0001_0001;
const LIGHT: u64 = 0x5A52_5300_0001_0002;
const TH: u64 = 0x5A52_5300_0001_0003;
const TRV: u64 = 0xA4C1_3800_0002_0004;
const CO2: u64 = 0x5A52_5300_0001_0005;

fn id(ieee: u64) -> String {
    crate::hub::zigbee_id(ieee)
}

/// A plug with metering, a colour light, a T/H sensor (generic tier), a
/// Tuya TRV and a CO2 monitor (catalog).
fn devices() -> Vec<SimDevice> {
    vec![
        SimDevice::new(PLUG, 0x1001, LogicalType::Router, true, 0x1234)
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
            .attr(1, 0x0702, 0x0301, TypedValue::uint(ZclType::U24, 1))
            .attr(1, 0x0702, 0x0302, TypedValue::uint(ZclType::U24, 100))
            .attr(
                1,
                0x0B04,
                0x050B,
                TypedValue::new(ZclType::I16, ZclValue::Int(42)),
            ),
        SimDevice::new(LIGHT, 0x1002, LogicalType::Router, true, 0x1234)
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
            .attr(11, 0x0300, 0x0008, TypedValue::uint(ZclType::ENUM8, 2))
            .attr(11, 0x0300, 0x400A, TypedValue::uint(ZclType::MAP16, 0x0019)),
        SimDevice::new(TH, 0x1003, LogicalType::EndDevice, true, 0x1234)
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
        SimDevice::new(TRV, 0x2004, LogicalType::EndDevice, true, 0x1002)
            .endpoint(
                1,
                0x0104,
                0x0051,
                &[0x0000, 0x0004, 0x0005, 0xEF00],
                &[0x000A, 0x0019],
            )
            .basic("_TZE200_bvu2wnxz", "TS0601", 0x03),
        SimDevice::new(CO2, 0x1005, LogicalType::Router, true, 0x1234)
            .endpoint(
                1,
                0x0104,
                0x000C,
                &[0x0000, 0x0003, 0x0402, 0x0405, 0x040D],
                &[],
            )
            .basic("EfektaLab", "EFEKTA_CO2_Smart_Monitor", 0x01)
            .attr(
                1,
                0x040D,
                0x0000,
                TypedValue::new(ZclType::SINGLE, ZclValue::Float(f64::from(0.000_412f32))),
            ),
    ]
}

fn hub() -> Hub<MockTransport> {
    hub_with(&["tuya-ts0601-trv-me167", "efekta-co2-smart-monitor"])
}

/// `hub` reading its devices' knowledge from `records`, keeping `cache`
/// devices' in RAM.
fn cold(hub: &mut Hub<MockTransport>, cache: usize, records: Box<dyn DeviceRecords>) {
    hub.cfg.cold_cache = Some(cache);
    hub.set_device_records(records);
}

fn joined(hub: &mut Hub<MockTransport>) -> Sim {
    let mut sim = Sim::default();
    sim.devices = devices();
    for (i, ieee) in [PLUG, LIGHT, TH, TRV, CO2].into_iter().enumerate() {
        sim.join(hub, ieee, T0 + i as u64 * 100);
        hub.drain_events();
    }
    for k in 0..5 {
        let now = T0 + 1000 + k * 1000;
        hub.tick(now);
        sim.run(hub, now);
        hub.drain_events();
    }
    sim
}

/// Frames of every kind the devices send in steady state.
fn reports(sim: &Sim, n: u32) -> Vec<crate::transport::ApsIndication> {
    let d = |ieee| sim.devices.iter().find(|d| d.ieee == ieee).unwrap();
    let mut v = Vec::new();
    for k in 0..n {
        v.push(d(PLUG).report(
            1,
            0x0702,
            None,
            &[(0x0000, TypedValue::uint(ZclType::U48, u64::from(2000 + k)))],
        ));
        v.push(d(PLUG).report(
            1,
            0x0006,
            None,
            &[(
                0x0000,
                TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(k % 2 == 0))),
            )],
        ));
        v.push(d(PLUG).report(
            1,
            0x0B04,
            None,
            &[(
                0x050B,
                TypedValue::new(ZclType::I16, ZclValue::Int(i64::from(k))),
            )],
        ));
        v.push(d(LIGHT).report(
            11,
            0x0008,
            None,
            &[(0x0000, TypedValue::uint(ZclType::U8, u64::from(k % 254)))],
        ));
        v.push(d(LIGHT).report(
            11,
            0x0300,
            None,
            &[(0x0007, TypedValue::uint(ZclType::U16, u64::from(200 + k)))],
        ));
        v.push(d(TH).report(
            1,
            0x0402,
            None,
            &[(
                0x0000,
                TypedValue::new(ZclType::I16, ZclValue::Int(i64::from(2000 + k))),
            )],
        ));
        v.push(d(TH).report(
            1,
            0x0001,
            None,
            &[(0x0021, TypedValue::uint(ZclType::U8, 150))],
        ));
        v.push(d(TRV).tuya_frame(
            0x02,
            k as u16,
            &[(1, 2, (200 + k as i32 % 50).to_be_bytes().to_vec())],
        ));
        v.push(d(CO2).report(
            1,
            0x040D,
            None,
            &[(
                0x0000,
                TypedValue::new(ZclType::SINGLE, ZclValue::Float(f64::from(0.0005f32))),
            )],
        ));
    }
    v
}

fn session(hub: &mut Hub<MockTransport>) -> (ApiServer, SessionId) {
    let mut api = ApiServer::new("cold", "secret");
    let (s, _) = api.connect();
    api.handle_text(hub, s, r#"{"type":"auth","token":"secret"}"#, T0);
    (api, s)
}

/// What the engine shows of the devices: API answers, a subscription
/// snapshot, the records and last values.
fn shown(hub: &mut Hub<MockTransport>, api: &mut ApiServer, s: SessionId, now: u64) -> Vec<String> {
    let mut out = Vec::new();
    let mut ask = |hub: &mut Hub<MockTransport>, api: &mut ApiServer, body: J| {
        out.extend(api.handle_text(hub, s, &body.to_string(), now));
    };
    ask(
        hub,
        api,
        json!({"id": 1, "type": "subscribe", "topics": ["devices", "entities", "groups"]}),
    );
    ask(hub, api, json!({"id": 2, "type": "devices/list"}));
    for (n, ieee) in [PLUG, LIGHT, TH, TRV, CO2].into_iter().enumerate() {
        let n = n as u64 * 10;
        ask(
            hub,
            api,
            json!({"id": 10 + n, "type": "devices/get", "device": id(ieee)}),
        );
        ask(
            hub,
            api,
            json!({"id": 12 + n, "type": "devices/diagnostics", "device": id(ieee)}),
        );
        ask(
            hub,
            api,
            json!({"id": 13 + n, "type": "definitions/scaffold", "device": id(ieee)}),
        );
        ask(
            hub,
            api,
            json!({"id": 14 + n, "type": "entities/list", "device": id(ieee)}),
        );
    }
    ask(hub, api, json!({"id": 90, "type": "groups/endpoints"}));
    let ids: Vec<String> = hub.devices().map(|d| d.id.clone()).collect();
    for i in &ids {
        out.push(format!("{:?}", hub.snapshot_device(i)));
        out.push(format!("{:?}", hub.last_values(i)));
    }
    out
}

/// The run of [`same_frames_answers_and_records_with_the_knowledge_out_of_ram`].
fn run(cache: Option<usize>) -> (Vec<String>, Vec<String>) {
    let mut hub = hub();
    let mem = Arc::new(MemRecords::default());
    if let Some(c) = cache {
        cold(&mut hub, c, Box::new(mem.clone()));
    }
    let mut sim = joined(&mut hub);
    let mut events: Vec<String> = Vec::new();
    let mut now = T0 + 10_000;
    for ind in reports(&sim, 3) {
        now += 50;
        hub.on_aps_indication(ind, now);
        sim.run(&mut hub, now);
        events.extend(hub.drain_events().iter().map(|e| format!("{e:?}")));
    }
    let (mut api, s) = session(&mut hub);
    let mut shown_all = shown(&mut hub, &mut api, s, now);
    // User settings and a configure, a rejoin, a re-interview.
    for (n, body) in [
        json!({"type": "devices/update", "device": id(PLUG), "name": "Desk plug"}),
        json!({"type": "devices/reconfigure", "device": id(TH)}),
        json!({"type": "devices/reinterview", "device": id(LIGHT)}),
    ]
    .into_iter()
    .enumerate()
    {
        let mut b = body;
        b["id"] = (100 + n as u64).into();
        shown_all.extend(api.handle_text(&mut hub, s, &b.to_string(), now));
        sim.run(&mut hub, now);
        events.extend(hub.drain_events().iter().map(|e| format!("{e:?}")));
    }
    hub.on_device_joined(TRV, 0x2104, now + 100);
    sim.dev(TRV).nwk = 0x2104;
    sim.run(&mut hub, now + 100);
    for k in 0..3 {
        hub.tick(now + 1000 * k);
        sim.run(&mut hub, now + 1000 * k);
    }
    events.extend(hub.drain_events().iter().map(|e| format!("{e:?}")));
    shown_all.extend(shown(&mut hub, &mut api, s, now + 5000));
    (events, shown_all)
}

#[test]
fn same_frames_answers_and_records_with_the_knowledge_out_of_ram() {
    let kept = run(None);
    let cold = run(Some(0));
    assert_eq!(kept.0.len(), cold.0.len());
    for (a, b) in kept.0.iter().zip(&cold.0) {
        assert_eq!(a, b);
    }
    assert_eq!(kept.1.len(), cold.1.len());
    for (a, b) in kept.1.iter().zip(&cold.1) {
        assert_eq!(a, b);
    }
    // And with a few devices' knowledge in RAM.
    assert_eq!(run(Some(2)), kept);
}

#[test]
fn the_identity_in_ram_gives_the_catalog_index_keys() {
    let mut hub = hub();
    let _sim = joined(&mut hub);
    for d in hub.devices() {
        assert_eq!(
            d.ident().index_keys(),
            crate::bankcat::fingerprint_keys(&d.k().fp),
            "{}",
            d.id
        );
    }
}

#[test]
fn steady_state_frames_and_the_snapshot_read_no_record() {
    let mut hub = hub();
    let mem = Arc::new(MemRecords::default());
    cold(&mut hub, 0, Box::new(mem.clone()));
    let mut sim = joined(&mut hub);
    // The first frames after the interviews: done configuring.
    for ind in reports(&sim, 1) {
        hub.on_aps_indication(ind, T0 + 9_000);
        sim.run(&mut hub, T0 + 9_000);
    }
    hub.drain_events();
    assert_eq!(hub.cold_stats().resident, 0, "{:?}", hub.cold_stats());
    let before = (mem.reads.load(Ordering::Relaxed), hub.cold_stats());
    let mut now = T0 + 10_000;
    for ind in reports(&sim, 20) {
        now += 100;
        hub.on_aps_indication(ind, now);
        sim.run(&mut hub, now);
        hub.drain_events();
    }
    for k in 0..30 {
        hub.tick(now + k * 1000);
        sim.run(&mut hub, now + k * 1000);
        hub.drain_events();
    }
    let (mut api, s) = session(&mut hub);
    let snap = api.handle_text(
        &mut hub,
        s,
        r#"{"id":1,"type":"subscribe","topics":["devices","entities","groups"]}"#,
        now,
    );
    assert!(snap.iter().map(String::len).sum::<usize>() > 5000);
    api.handle_text(&mut hub, s, r#"{"id":2,"type":"devices/list"}"#, now);
    let after = hub.cold_stats();
    assert_eq!(mem.reads.load(Ordering::Relaxed), before.0, "{after:?}");
    assert_eq!((after.loads, after.reads), (before.1.loads, before.1.reads));
    assert_eq!(after.resident, 0);
}

#[test]
fn the_least_recently_used_knowledge_leaves_ram_first() {
    let mut hub = hub();
    let mem = Arc::new(MemRecords::default());
    cold(&mut hub, 2, Box::new(mem.clone()));
    let _sim = joined(&mut hub);
    let resident = |hub: &Hub<MockTransport>| {
        let mut v: Vec<String> = hub
            .devices()
            .filter(|d| d.know.resident())
            .map(|d| d.id.clone())
            .collect();
        v.sort();
        v
    };
    assert_eq!(resident(&hub).len(), 2);
    for ieee in [TH, PLUG, CO2, LIGHT] {
        hub.device_mut(&id(ieee)).unwrap().k_mut();
    }
    hub.trim_cold();
    let mut want = vec![id(CO2), id(LIGHT)];
    want.sort();
    assert_eq!(resident(&hub), want);
    // A use keeps it: PLUG is read for a change, LIGHT leaves.
    hub.device_mut(&id(PLUG)).unwrap().k_mut();
    hub.device(&id(CO2)).unwrap().k();
    hub.trim_cold();
    let mut want = vec![id(CO2), id(PLUG)];
    want.sort();
    assert_eq!(resident(&hub), want);
    // Read for one use: not kept.
    let loads = hub.cold_stats().loads;
    let fp = hub.device(&id(TH)).unwrap().k().fp.model_id.clone();
    assert_eq!(fp.as_deref(), Some("SIM-TH"));
    assert_eq!(resident(&hub).len(), 2);
    assert_eq!(hub.cold_stats().loads, loads);
    assert!(hub.cold_stats().evictions >= 5);
}

/// Records the registry has not written (`holds` false).
#[derive(Default)]
struct Unstored(Arc<MemRecords>);

impl DeviceRecords for Unstored {
    fn read(&self, id: &str) -> Option<Vec<u8>> {
        self.0.read(id)
    }
    fn holds(&self, _: &str, _: &[u8]) -> bool {
        false
    }
}

#[test]
fn knowledge_the_store_does_not_hold_stays_in_ram() {
    let mut hub = hub();
    cold(&mut hub, 1, Box::new(Unstored::default()));
    let _sim = joined(&mut hub);
    assert_eq!(hub.cold_stats().resident, 5);
    let mut unsaved = hub.trim_cold();
    unsaved.sort();
    let mut all: Vec<String> = [PLUG, LIGHT, TH, TRV, CO2].into_iter().map(id).collect();
    all.sort();
    // The least recently used four are the registry's to write first.
    assert_eq!(unsaved.len(), 4, "{unsaved:?}");
    assert!(unsaved.iter().all(|u| all.contains(u)));
    assert_eq!(hub.cold_stats().evictions, 0);
    // Stored by the registry (as `trim_cold_with` is told): out.
    hub.trim_cold_with(&|_, _| true);
    assert_eq!(hub.cold_stats().resident, 1);
}

#[test]
fn a_device_whose_record_cannot_be_read_keeps_working_and_is_interviewed_again() {
    let mut hub = hub();
    let mem = Arc::new(MemRecords::default());
    cold(&mut hub, 0, Box::new(mem.clone()));
    let mut sim = joined(&mut hub);
    let th = id(TH);
    assert!(!hub.device(&th).unwrap().know.resident());
    // Damaged in the store.
    let good = mem.records.lock().unwrap().get(&th).cloned().unwrap();
    mem.records
        .lock()
        .unwrap()
        .insert(th.clone(), good[..good.len() / 2].to_vec());

    // Its reports still update its entity.
    let d = sim.devices.iter().find(|d| d.ieee == TH).unwrap();
    let ind = d.report(
        1,
        0x0402,
        None,
        &[(0x0000, TypedValue::new(ZclType::I16, ZclValue::Int(1999)))],
    );
    hub.on_aps_indication(ind, T0 + 20_000);
    let ev = hub.drain_events();
    assert!(
        super::states(&ev, &format!("{th}:1:temperature"))
            .iter()
            .any(|s| s["state"] == json!(19.99)),
        "{ev:?}"
    );
    // Its record and entities as before; what the record held is missing.
    let (mut api, s) = session(&mut hub);
    let get = api.handle_text(
        &mut hub,
        s,
        &json!({"id": 1, "type": "devices/get", "device": th}).to_string(),
        T0 + 20_000,
    );
    let get: J = serde_json::from_str(&get[0]).unwrap();
    assert_eq!(get["result"]["model"], "SIM-TH", "{get}");
    assert_eq!(
        get["result"]["endpoints"][0]["in_clusters"],
        json!([]),
        "{get}"
    );
    assert!(
        hub.snapshot_device(&th).is_none(),
        "not written from what is left"
    );
    assert!(hub.cold_stats().failed > 0);
    let entities = hub.device(&th).unwrap().entities.len();
    hub.resolve_device(&th, T0 + 20_000);
    assert_eq!(hub.device(&th).unwrap().entities.len(), entities, "kept");

    // Needed for a change (an identity read): its interview again.
    hub.refresh_identity(&th, true, T0 + 21_000);
    sim.run(&mut hub, T0 + 21_000);
    assert!(hub.device(&th).unwrap().know.degraded());
    hub.tick(T0 + 22_000);
    let d = hub.device(&th).unwrap();
    assert!(d.cold.warnings.iter().any(|w| w == RECORD_UNREADABLE));
    assert_eq!(d.record()["interview"], "in_progress");
    assert!(
        hub.snapshot_device(&th).is_none(),
        "not written until the interview again is done"
    );
    hub.trim_cold();
    assert!(
        hub.device(&th).unwrap().know.resident(),
        "kept in RAM until then"
    );
    sim.run(&mut hub, T0 + 22_000);
    for k in 0..3 {
        hub.tick(T0 + 23_000 + k * 1000);
        sim.run(&mut hub, T0 + 23_000 + k * 1000);
    }
    let ev = hub.drain_events();
    assert!(
        ev.iter()
            .any(|e| matches!(e, HubEvent::DeviceUpdated(i) if *i == th))
    );
    let d = hub.device(&th).unwrap();
    assert_eq!(d.record()["interview"], "complete");
    assert!(!d.cold.warnings.iter().any(|w| w == RECORD_UNREADABLE));
    let s = hub.snapshot_device(&th).expect("written again");
    assert!(s.fp.endpoints[0].in_clusters.contains(&0x0402));
    assert_eq!(hub.device(&th).unwrap().entities.len(), entities);
}

#[test]
fn a_record_unreadable_for_a_moment_gives_the_knowledge_back_without_an_interview() {
    let mut hub = hub();
    let mem = Arc::new(MemRecords::default());
    cold(&mut hub, 0, Box::new(mem.clone()));
    let mut sim = joined(&mut hub);
    let th = id(TH);
    assert!(!hub.device(&th).unwrap().know.resident());
    let good = mem.records.lock().unwrap().remove(&th).unwrap();

    // Needed for a change while the store does not give the record.
    hub.refresh_identity(&th, true, T0 + 21_000);
    sim.run(&mut hub, T0 + 21_000);
    assert!(hub.device(&th).unwrap().know.degraded());
    assert!(hub.snapshot_device(&th).is_none());

    // The store gives it again: read back whole at the next tick.
    mem.records.lock().unwrap().insert(th.clone(), good);
    hub.tick(T0 + 22_000);
    let d = hub.device(&th).unwrap();
    assert!(!d.know.degraded());
    assert!(!d.cold.warnings.iter().any(|w| w == RECORD_UNREADABLE));
    assert_eq!(d.record()["interview"], "complete");
    let s = hub
        .snapshot_device(&th)
        .expect("written from the record's knowledge");
    assert!(s.fp.endpoints[0].in_clusters.contains(&0x0402));
}

#[test]
fn a_store_that_hides_the_records_keeps_the_device_waiting_and_its_changes() {
    use crate::know::Ep;
    use std::sync::atomic::Ordering;
    let mut hub = hub();
    let mem = Arc::new(MemRecords::default());
    cold(&mut hub, 0, Box::new(mem.clone()));
    let mut sim = joined(&mut hub);
    let th = id(TH);
    assert!(!hub.device(&th).unwrap().know.resident());
    let flags = |hub: &Hub<MockTransport>| {
        hub.device(&th)
            .unwrap()
            .know
            .ident()
            .eps()
            .map(|e| e.has(Ep::BASIC))
            .collect::<Vec<_>>()
    };
    let before = flags(&hub);
    assert!(before.contains(&true));

    // Another network's records: the store gives none until adopted.
    mem.closed.store(true, Ordering::Relaxed);
    hub.device_mut(&th).unwrap().k_mut().fp.sw_build_id = Some("2.0-ota".into());
    assert!(hub.device(&th).unwrap().know.degraded());
    assert_eq!(flags(&hub), before, "the endpoints' flags stay");
    for k in 0..5 {
        hub.tick(T0 + 22_000 + k * 1000);
        sim.run(&mut hub, T0 + 22_000 + k * 1000);
        let d = hub.device(&th).unwrap();
        assert!(d.know.degraded(), "waits for the store");
        assert!(!d.cold.warnings.iter().any(|w| w == RECORD_UNREADABLE));
        assert_eq!(d.record()["interview"], "complete", "not interviewed again");
        assert!(hub.snapshot_device(&th).is_none());
    }

    assert_eq!(
        hub.reinterview(&th, T0 + 28_000).unwrap_err().code,
        "busy",
        "not interviewed while its record is hidden"
    );

    // Adopted: read back whole, with the change made meanwhile.
    mem.closed.store(false, Ordering::Relaxed);
    hub.tick(T0 + 30_000);
    let d = hub.device(&th).unwrap();
    assert!(!d.know.degraded());
    assert_eq!(d.know.ident().sw_build_id(), Some("2.0-ota"));
    let s = hub.snapshot_device(&th).expect("written again");
    assert!(s.fp.endpoints[0].in_clusters.contains(&0x0402));
    assert_eq!(s.fp.sw_build_id.as_deref(), Some("2.0-ota"));
}
