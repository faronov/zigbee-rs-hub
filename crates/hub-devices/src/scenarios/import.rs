//! Devices imported from another coordinator (a Zigbee2MQTT or ZHA
//! migration): they appear at once with their entities, nothing is sent
//! until they are heard from (mains devices are probed one at a time), and
//! the configure runs again only when the coordinator IEEE changed.

use super::*;
use crate::device::InterviewStep;
use crate::hub::import::*;
use crate::json;
use crate::testutil::sim::{Sim, SimDevice};
use crate::transport::{ApsRequest, Sent};
use crate::zcl::{TypedValue, ZclType, ZclValue};
use crate::zdo::LogicalType;

const PLUG: u64 = 0x5A52_5300_0000_0001;
const SENSOR: u64 = 0x00158d0001a2b3c4;

fn plug(ieee: u64, nwk: u16) -> SimDevice {
    SimDevice::new(ieee, nwk, LogicalType::Router, true, 0x1234)
        .endpoint(1, 0x0104, 0x0051, &[0x0000, 0x0003, 0x0006], &[])
        .basic("zigbee-rs", "SIM-PLUG", 1)
        .attr(
            1,
            0x0006,
            0x0000,
            TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(true))),
        )
}

fn sensor() -> SimDevice {
    SimDevice::new(SENSOR, 0x4321, LogicalType::EndDevice, false, 0x1037)
        .endpoint(
            1,
            0x0104,
            0x0302,
            &[0x0000, 0x0001, 0x0003, 0x0402],
            &[0x0019],
        )
        .basic("ACME", "TH-1", 0x03)
        .attr(1, 0x0402, 0x0000, TypedValue::int(ZclType::I16, 2137))
}

/// What another coordinator's interview of `dev` recorded.
fn imported(dev: &SimDevice) -> ImportedDevice {
    let mut sim = Sim::default();
    sim.devices.push(dev.clone());
    let mut src = hub_with(&[]);
    sim.join(&mut src, dev.ieee, T0);
    let d = src.devices().next().unwrap();
    ImportedDevice {
        ieee: dev.ieee,
        nwk: dev.nwk,
        name: Some(format!(
            "{} at the source",
            d.k().fp.model_id.clone().unwrap_or_default()
        )),
        fp: d.k().fp.clone(),
        node_desc: d.k().node_desc,
        attrs: Vec::new(),
        partial: false,
    }
}

fn aps(hub: &mut Hub<crate::transport::MockTransport>) -> Vec<ApsRequest> {
    hub.transport
        .take()
        .into_iter()
        .filter_map(|s| match s {
            Sent::Aps(a) => Some(a),
            _ => None,
        })
        .collect()
}

fn binds(sim: &Sim) -> usize {
    sim.aps()
        .iter()
        .filter(|a| a.profile == 0 && a.cluster == 0x0021)
        .count()
}

#[test]
fn an_imported_device_appears_at_once_and_is_silent_until_heard_from() {
    let p = plug(PLUG, 0x5A01);
    let mut hub = hub_with(&[]);
    let id = "zb:5a52530000000001";
    assert_eq!(
        hub.import_device(&imported(&p), IMPORT_VERIFY, T0),
        Ok(ImportAction::New)
    );
    let d = hub.device(id).unwrap();
    assert_eq!(d.record()["interview"], "imported");
    assert_eq!(d.record()["name"], "SIM-PLUG at the source");
    assert!(
        d.entities
            .iter()
            .any(|e| e.uid(&d.id).ends_with(":1:switch")),
        "entities from the fingerprint"
    );
    let events = hub.drain_events();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, HubEvent::DeviceAdded(i) if i == id))
    );
    assert!(aps(&mut hub).is_empty(), "nothing sent at import");
}

#[test]
fn a_mains_device_is_probed_and_verified_without_reconfigure() {
    let p = plug(PLUG, 0x5A01);
    let mut sim = Sim::default();
    sim.devices.push(p.clone());
    let mut hub = hub_with(&[]);
    hub.import_device(&imported(&p), IMPORT_VERIFY, T0).unwrap();
    hub.tick(T0 + 1000);
    // The probe (Basic DateCode/SWBuildID) is the only request.
    let sent = hub.transport.sent.clone();
    assert_eq!(sent.len(), 1, "{sent:?}");
    sim.run(&mut hub, T0 + 1000);
    let d = hub.device("zb:5a52530000000001").unwrap();
    assert_eq!(d.imported, 0, "verified by its answer");
    assert_eq!(d.record()["interview"], "complete");
    assert!(
        d.k().configure_hash.is_some(),
        "the previous coordinator's configure is taken as done"
    );
    assert_eq!(binds(&sim), 0, "same coordinator IEEE: no binds");
    // The unknown on/off state was read.
    let st = d
        .entities
        .iter()
        .find(|e| e.uid(&d.id).ends_with(":1:switch"))
        .unwrap();
    assert_eq!(st.state.value(), crate::expr::Value::Bool(true));
    // A restart keeps it verified.
    let snap = hub.snapshot_device("zb:5a52530000000001").unwrap();
    assert_eq!(snap.imported, 0);
}

/// A mains Xiaomi device (an Aqara plug) is probed like any other (the
/// lumi devices' identity is re-read only when forced, and the probe
/// forces it): its answer verifies it and its configure runs again.
#[test]
fn a_mains_lumi_device_is_probed_and_configured_again() {
    let p = SimDevice::new(PLUG, 0x5A01, LogicalType::Router, true, 0x115F)
        .endpoint(1, 0x0104, 0x0051, &[0x0000, 0x0003, 0x0006], &[])
        .basic("LUMI", "lumi.plug.maeu01", 1);
    let mut sim = Sim::default();
    sim.devices.push(p.clone());
    let mut hub = hub_with(&[]);
    hub.import_device(&imported(&p), IMPORT_RECONFIGURE, T0)
        .unwrap();
    hub.tick(T0 + 1000);
    let probe: Vec<Vec<u8>> = hub
        .transport
        .aps()
        .iter()
        .filter(|a| a.profile != 0 && a.cluster == 0x0000)
        .map(|a| a.payload[3..].to_vec())
        .collect();
    assert_eq!(probe, [vec![0x06, 0x00, 0x00, 0x40]], "DateCode, SWBuildID");
    let mut t = T0 + 1000;
    for _ in 0..10 {
        sim.run(&mut hub, t);
        t += 1000;
        hub.tick(t);
    }
    assert_eq!(hub.imported_pending(), 0);
    let d = hub.device("zb:5a52530000000001").unwrap();
    assert_eq!((d.interview, d.imported), (InterviewStep::Done, 0));
}

#[test]
fn another_coordinator_ieee_configures_again_two_at_a_time() {
    let mut sim = Sim::default();
    let mut hub = hub_with(&[]);
    for i in 0..5u64 {
        let p = plug(PLUG + i, 0x5A01 + i as u16);
        hub.import_device(&imported(&p), IMPORT_RECONFIGURE, T0)
            .unwrap();
        sim.devices.push(p);
    }
    let _ = hub.drain_events();
    // Every device talks at once (reports): two are configured, the others wait.
    for i in 0..5u64 {
        let dev = sim.dev(PLUG + i).clone();
        let report = dev.report(
            1,
            0x0006,
            None,
            &[(
                0x0000,
                TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(false))),
            )],
        );
        hub.on_aps_indication(report, T0 + 10);
    }
    let configuring = || hub_configuring(&hub);
    assert_eq!(configuring(), IMPORT_SLOTS);
    assert_eq!(hub.import_queue.len(), 5 - IMPORT_SLOTS);
    let mut t = T0 + 10;
    for _ in 0..20 {
        sim.run(&mut hub, t);
        t += 1000;
        hub.tick(t);
        if hub.imported_pending() == 0 {
            break;
        }
    }
    assert_eq!(hub.imported_pending(), 0);
    assert!(
        binds(&sim) >= 5,
        "a bind per device to the new coordinator IEEE"
    );
    for i in 0..5u64 {
        let d = hub.device(&crate::hub::zigbee_id(PLUG + i)).unwrap();
        assert_eq!((d.interview, d.imported), (InterviewStep::Done, 0));
    }
}

#[test]
fn a_sleepy_device_tries_again_at_its_next_wake_when_the_slots_are_busy() {
    let mut sim = Sim::default();
    let mut hub = hub_with(&[]);
    for i in 0..2u64 {
        let p = plug(PLUG + i, 0x5A01 + i as u16);
        hub.import_device(&imported(&p), IMPORT_RECONFIGURE, T0)
            .unwrap();
        sim.devices.push(p);
    }
    let s = sensor();
    hub.import_device(&imported(&s), IMPORT_RECONFIGURE, T0)
        .unwrap();
    sim.devices.push(s.clone());
    let _ = hub.drain_events();
    for i in 0..2u64 {
        let report = sim.dev(PLUG + i).report(
            1,
            0x0006,
            None,
            &[(
                0x0000,
                TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(false))),
            )],
        );
        hub.on_aps_indication(report, T0 + 10);
    }
    let temp = |v| {
        s.report(
            1,
            0x0402,
            None,
            &[(0x0000, TypedValue::int(ZclType::I16, v))],
        )
    };
    hub.on_aps_indication(temp(2000), T0 + 20);
    assert!(
        !hub.transport
            .sent
            .iter()
            .any(|x| matches!(x, Sent::Aps(a) if a.dst == crate::transport::ApsDst::Nwk(0x4321))),
        "its new attributes do not start its configure either"
    );
    assert_eq!(hub_configuring(&hub), IMPORT_SLOTS);
    assert!(
        hub.import_queue.is_empty(),
        "a sleepy device is not queued: it would be asleep when popped"
    );
    let id = "zb:00158d0001a2b3c4";
    let d = hub.device(id).unwrap();
    assert_eq!(
        (d.interview, d.cold.import_contacted),
        (InterviewStep::Done, false)
    );
    let mut t = T0 + 20;
    for _ in 0..20 {
        sim.run(&mut hub, t);
        t += 1000;
        hub.tick(t);
        if hub_configuring(&hub) == 0 {
            break;
        }
    }
    assert_eq!(hub.imported_pending(), 1, "only the sensor is left");
    // Its next report starts its configure.
    t += 600_000;
    hub.on_aps_indication(temp(2100), t);
    assert_eq!(hub.device(id).unwrap().interview, InterviewStep::Configure);
    for _ in 0..20 {
        sim.run(&mut hub, t);
        t += 1000;
        hub.tick(t);
        if hub.imported_pending() == 0 {
            break;
        }
    }
    assert_eq!(hub.imported_pending(), 0);
}

fn hub_configuring(hub: &Hub<crate::transport::MockTransport>) -> usize {
    hub.devices()
        .filter(|d| d.imported != 0 && d.interview == InterviewStep::Configure)
        .count()
}

#[test]
fn mains_probes_are_spaced_and_sleepy_devices_wait_for_their_wake() {
    let mut hub = hub_with(&[]);
    for i in 0..3u64 {
        hub.import_device(
            &imported(&plug(PLUG + i, 0x5A01 + i as u16)),
            IMPORT_VERIFY,
            T0,
        )
        .unwrap();
    }
    let s = sensor();
    hub.import_device(&imported(&s), IMPORT_VERIFY, T0).unwrap();
    let _ = hub.transport.take();
    let mut probes = Vec::new();
    for k in 0..10u64 {
        hub.tick(T0 + k * 1000);
        for a in aps(&mut hub) {
            // A probe's own retries are not new probes.
            if !probes
                .iter()
                .any(|p: &(u64, crate::transport::ApsDst)| p.1 == a.dst)
            {
                probes.push((k, a.dst));
            }
        }
    }
    // Three plugs at 0, 3 and 6 s (none answers here); the sensor never.
    assert_eq!(
        probes.iter().map(|p| p.0).collect::<Vec<_>>(),
        vec![0, 3, 6],
        "{probes:?}"
    );
    assert!(
        !probes
            .iter()
            .any(|p| p.1 == crate::transport::ApsDst::Nwk(0x4321))
    );
    // Its report verifies it.
    let report = s.report(
        1,
        0x0402,
        None,
        &[(0x0000, TypedValue::int(ZclType::I16, 2000))],
    );
    hub.on_aps_indication(report, T0 + 20_000);
    assert_eq!(hub.device("zb:00158d0001a2b3c4").unwrap().imported, 0);
}

#[test]
fn an_unfinished_source_interview_is_interviewed_when_heard_from() {
    let p = plug(PLUG, 0x5A01);
    let unfinished: [(&str, fn(&mut ImportedDevice)); 4] = [
        ("no endpoints", |d| d.fp.endpoints.clear()),
        // ZHA's ZDO_INIT: the simple descriptors were never read.
        ("endpoints without clusters", |d| {
            for e in &mut d.fp.endpoints {
                e.in_clusters.clear();
                e.out_clusters.clear();
            }
        }),
        // Zigbee2MQTT's FAILED interview: Basic was never read.
        ("no model", |d| d.fp.model_id = None),
        ("interviewed: false", |d| d.partial = true),
    ];
    for (case, spoil) in unfinished {
        let mut d = imported(&p);
        spoil(&mut d);
        assert!(d.incomplete(), "{case}");
        let mut sim = Sim::default();
        sim.devices.push(p.clone());
        let mut hub = hub_with(&[]);
        hub.import_device(&d, IMPORT_VERIFY, T0).unwrap();
        let id = "zb:5a52530000000001";
        assert_eq!(hub.device(id).unwrap().record()["interview"], "imported");
        // A restart before it talks keeps it unfinished.
        let snap = hub.snapshot_device(id).unwrap();
        let mut hub = hub_with(&[]);
        hub.restore_device(snap, None, T0 + 5).unwrap();
        let report = p.report(
            1,
            0x0006,
            None,
            &[(
                0x0000,
                TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(true))),
            )],
        );
        hub.on_aps_indication(report, T0 + 10);
        sim.run(&mut hub, T0 + 10);
        let dev = hub.device(id).unwrap();
        assert_eq!(
            (dev.interview, dev.imported, dev.interview_partial),
            (InterviewStep::Done, 0, false),
            "{case}"
        );
        assert_eq!(dev.record()["interview"], "complete", "{case}");
        assert_eq!(dev.k().fp.endpoints[0].in_clusters.len(), 3, "{case}");
        assert_eq!(dev.k().fp.model_id.as_deref(), Some("SIM-PLUG"), "{case}");
        assert_eq!(dev.user_name.as_deref(), Some("SIM-PLUG at the source"));
    }
    assert!(!imported(&p).incomplete());
}

#[test]
fn a_silent_mains_device_is_probed_a_few_times_then_waits() {
    let p = plug(PLUG, 0x5A01);
    let mut hub = hub_with(&[]);
    hub.import_device(&imported(&p), IMPORT_VERIFY, T0).unwrap();
    let id = "zb:5a52530000000001";
    let mut probes = Vec::new();
    let mut t = T0;
    // Nobody answers for a day (the availability check is kept from
    // marking it unavailable, which also ends the probes).
    while t < T0 + 86_400_000 {
        hub.devices.get_mut(id).unwrap().available = true;
        hub.tick(t);
        let _ = hub.transport.take();
        if usize::from(hub.device(id).unwrap().cold.import_probes) > probes.len() {
            probes.push((t - T0) / 60_000);
        }
        t += 60_000;
    }
    // Minutes: at once, then 10, 20 and 40 minutes apart.
    assert_eq!(probes, vec![0, 10, 30, 70]);
    let d = hub.device(id).unwrap();
    assert_eq!(d.cold.import_probes, IMPORT_PROBE_TRIES);
    assert_eq!(d.imported, IMPORT_VERIFY, "still waits to be heard from");
    // Heard from at last: verified.
    let report = p.report(
        1,
        0x0006,
        None,
        &[(
            0x0000,
            TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(true))),
        )],
    );
    hub.on_aps_indication(report, t);
    assert_eq!(hub.device(id).unwrap().imported, 0);
}

#[test]
fn an_unfinished_mains_record_is_probed_with_active_ep_req_and_interviewed() {
    let p = plug(PLUG, 0x5A01);
    let id = "zb:5a52530000000001";
    let unfinished: [fn(&mut ImportedDevice); 2] = [
        |d| d.fp.endpoints.clear(),
        // zigpy's ZDO_INIT: endpoints without clusters.
        |d| {
            for e in &mut d.fp.endpoints {
                e.in_clusters.clear();
                e.out_clusters.clear();
            }
        },
    ];
    for spoil in unfinished {
        let mut d = imported(&p);
        spoil(&mut d);
        let mut sim = Sim::default();
        sim.devices.push(p.clone());
        let mut hub = hub_with(&[]);
        hub.import_device(&d, IMPORT_VERIFY, T0).unwrap();
        let _ = hub.transport.take();
        hub.tick(T0 + 1000);
        let probes: Vec<u16> = hub
            .transport
            .sent
            .iter()
            .filter_map(|s| match s {
                Sent::Aps(a) if a.dst == crate::transport::ApsDst::Nwk(0x5A01) => Some(a.cluster),
                _ => None,
            })
            .collect();
        assert_eq!(probes, vec![0x0005], "Active_EP_req");
        sim.run(&mut hub, T0 + 1000);
        let dev = hub.device(id).unwrap();
        assert_eq!(
            (dev.interview, dev.imported, dev.interview_partial),
            (InterviewStep::Done, 0, false)
        );
        assert_eq!(dev.k().fp.endpoints[0].in_clusters.len(), 3);
    }
    // Silent: as many probes as any other, all Active_EP_req (the
    // availability check's Basic reads aside).
    let mut d = imported(&p);
    d.fp.endpoints.clear();
    let mut hub = hub_with(&[]);
    hub.import_device(&d, IMPORT_VERIFY, T0).unwrap();
    let _ = hub.transport.take();
    let mut clusters = Vec::new();
    let mut t = T0;
    while t < T0 + 86_400_000 {
        hub.devices.get_mut(id).unwrap().available = true;
        hub.tick(t);
        clusters.extend(
            aps(&mut hub)
                .iter()
                .filter(|a| a.dst == crate::transport::ApsDst::Nwk(0x5A01) && a.profile == 0)
                .map(|a| a.cluster),
        );
        t += 60_000;
    }
    assert_eq!(
        hub.device(id).unwrap().cold.import_probes,
        IMPORT_PROBE_TRIES
    );
    assert_eq!(clusters, vec![0x0005; usize::from(IMPORT_PROBE_TRIES)]);
}

#[test]
fn an_unavailable_imported_device_is_not_probed() {
    let p = plug(PLUG, 0x5A01);
    let mut hub = hub_with(&[]);
    hub.import_device(&imported(&p), IMPORT_VERIFY, T0).unwrap();
    hub.on_device_left(PLUG, T0);
    let _ = hub.transport.take();
    for k in 0..5 {
        hub.tick(T0 + k * 1000);
    }
    assert!(
        !aps(&mut hub)
            .iter()
            .any(|a| a.dst == crate::transport::ApsDst::Nwk(0x5A01)),
        "a device that left is not probed"
    );
}

#[test]
fn a_restart_mid_reconfigure_verifies_again() {
    let p = plug(PLUG, 0x5A01);
    let mut hub = hub_with(&[]);
    hub.import_device(&imported(&p), IMPORT_RECONFIGURE, T0)
        .unwrap();
    let report = p.report(
        1,
        0x0006,
        None,
        &[(
            0x0000,
            TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(true))),
        )],
    );
    hub.on_aps_indication(report, T0 + 10);
    let id = "zb:5a52530000000001";
    assert_eq!(hub.device(id).unwrap().interview, InterviewStep::Configure);
    let snap = hub.snapshot_device(id).unwrap();
    assert!(
        snap.interviewed && snap.imported == IMPORT_RECONFIGURE,
        "{snap:?}"
    );
    let mut again = hub_with(&[]);
    again.restore_device(snap, None, T0 + 100).unwrap();
    let d = again.device(id).unwrap();
    assert_eq!(
        (d.interview, d.imported, d.cold.import_contacted),
        (InterviewStep::Done, IMPORT_RECONFIGURE, false)
    );
    assert_eq!(d.record()["interview"], "imported");
}

#[test]
fn imported_groups_join_the_hubs_without_device_traffic() {
    let mut hub = hub_with(&[]);
    for i in 0..2u64 {
        hub.import_device(
            &imported(&plug(PLUG + i, 0x5A01 + i as u16)),
            IMPORT_VERIFY,
            T0,
        )
        .unwrap();
    }
    let _ = hub.transport.take();
    let members = serde_json::json!([
        {"device": "zb:5a52530000000001", "endpoint": 1, "state": "ok"},
        {"device": "zb:5a52530000000002", "endpoint": 1, "state": "ok"}
    ]);
    let groups = [serde_json::json!({"id": 0x1001, "name": "Living room", "members": members})];
    assert_eq!(hub.zg_merge_groups(&groups, T0), 1);
    let g = hub.zg.groups.iter().find(|g| g.id == 0x1001).unwrap();
    assert_eq!(
        (g.name.as_str(), g.members.len(), g.hub_member),
        ("Living room", 2, true)
    );
    let sent = hub.transport.take();
    assert!(
        sent.iter().all(|s| !matches!(s, Sent::Aps(_))),
        "the members hold the group already: {sent:?}"
    );
    assert!(
        sent.iter().any(|s| matches!(s, Sent::Group(1, 0x1001))),
        "the hub endpoint joins it"
    );
    // The same import again changes nothing; a group the hub has keeps its name.
    assert_eq!(hub.zg_merge_groups(&groups, T0 + 1), 0);
    let renamed = [serde_json::json!({"id": 0x1001, "name": "Other", "members": []})];
    assert_eq!(hub.zg_merge_groups(&renamed, T0 + 2), 0);
    assert_eq!(hub.zg.groups[0].name, "Living room");
}

/// The stored devices load and a migration's follow in one call (an import
/// that opens the records): held back, the events are the same ones, in
/// the same order, a few at a time.
#[test]
fn held_events_of_a_load_are_the_same_in_batches() {
    const N: u16 = 33;
    let at = |i: u16| (PLUG + u64::from(i), 0x5A01 + i);
    let gone = "zb:00158d0001a2b3c4";
    let sources: Vec<ImportedDevice> = (0..N).map(|i| imported(&plug(at(i).0, at(i).1))).collect();
    let stored: Vec<_> = {
        let mut hub = hub_with(&[]);
        for d in &sources {
            hub.import_device(d, IMPORT_VERIFY, T0).unwrap();
        }
        let ids: Vec<String> = hub.devices().map(|d| d.id.clone()).collect();
        ids.iter()
            .map(|i| hub.snapshot_device(i).unwrap())
            .collect()
    };
    let group = json!({"id": 7, "name": "Desk", "members": [
        {"device": "zb:5a52530000000001", "ep": 1}, {"device": "zb:5a52530000000002", "ep": 1}], "scenes": []});
    let load = |held: bool| {
        let mut hub = hub_with(&[]);
        // Known before: a device the load removes, one it replaces with
        // another entity.
        hub.import_device(&imported(&sensor()), IMPORT_VERIFY, T0)
            .unwrap();
        let mut other = sources[3].clone();
        other.fp.endpoints[0].in_clusters = vec![0, 3, 0x0402];
        hub.import_device(&other, IMPORT_VERIFY, T0).unwrap();
        hub.drain_events();
        // A client of every topic: what it is sent.
        let mut api = crate::api::ApiServer::new("hub", "secret");
        api.connect_as(1);
        let topics = ["devices", "entities", "groups", "network"];
        for m in [
            json!({"type": "auth", "token": "secret"}),
            json!({"id": 1, "type": "subscribe", "topics": topics}),
        ] {
            api.handle_text(&mut hub, 1, &m.to_string(), T0);
        }
        hub.network_event(json!({"topic": "before"}));
        hub.hold_events(held);
        for s in &stored {
            hub.restore_device(s.clone(), None, T0).unwrap();
        }
        hub.forget_device(gone);
        hub.zg_merge_groups(std::slice::from_ref(&group), T0);
        hub.hold_events(false);
        hub.network_event(json!({"topic": "after"}));
        let (mut out, mut most) = (Vec::new(), 0);
        loop {
            let more = hub.release_events(16);
            let events = hub.drain_events();
            most = most.max(events.len());
            out.extend(api.pump_events(&mut hub, events));
            if !more {
                break;
            }
        }
        (out, most)
    };
    let (at_once, all) = load(false);
    let (batches, most) = load(true);
    assert!(all > 33 * 5, "{all} events");
    assert!(most < 32, "{most} events at once");
    assert!(at_once.len() > 33 * 5, "{} frames", at_once.len());
    assert_eq!(batches, at_once);
}

/// A device whose events are still held is removed: nothing says it is
/// there afterwards.
#[test]
fn a_device_removed_before_its_held_events_go_is_not_announced() {
    let mut hub = hub_with(&[]);
    hub.hold_events(true);
    for i in 0..4 {
        hub.import_device(
            &imported(&plug(PLUG + i, 0x5A01 + i as u16)),
            IMPORT_VERIFY,
            T0,
        )
        .unwrap();
    }
    hub.hold_events(false);
    assert!(hub.release_events(1));
    hub.drain_events();
    let last = "zb:5a52530000000004";
    hub.forget_device(last);
    let mut events = Vec::new();
    while hub.release_events(1) {
        events.extend(hub.drain_events());
    }
    events.extend(hub.drain_events());
    let of_last: Vec<bool> = events
        .iter()
        .filter_map(|e| match e {
            HubEvent::EntityRemoved(uid) if uid.starts_with(last) => Some(true),
            HubEvent::DeviceRemoved(id) if id == last => Some(true),
            HubEvent::EntityAdded(uid) | HubEvent::EntityUpdated(uid) if uid.starts_with(last) => {
                Some(false)
            }
            HubEvent::DeviceAdded(id) | HubEvent::DeviceUpdated(id) if id == last => Some(false),
            _ => None,
        })
        .collect();
    assert!(
        of_last.len() > 1 && of_last.iter().all(|gone| *gone),
        "{of_last:?}"
    );
}
