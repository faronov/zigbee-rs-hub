//! Group and binding requests with a limit of how many are out at once
//! ([`HubConfig::group_requests`], the hubs without PSRAM).

use serde_json::json;

use super::*;
use crate::testutil::sim::{Sim, SimDevice};
use crate::transport::{ApsDst, ApsRequest, Sent};
use crate::zcl::{TypedValue, ZclType, ZclValue};
use crate::zdo::LogicalType;

const LIMIT: usize = 8;

fn ieee(i: u64) -> u64 {
    0x5A52_5300_0003_0000 | i
}

fn id(i: u64) -> String {
    format!("zb:{:016x}", ieee(i))
}

/// `n` lights; device `n` is a sleepy remote.
fn network(n: u64, limit: Option<usize>) -> (Hub<MockTransport>, Sim) {
    let mut hub = hub_with(&[]);
    hub.cfg.group_requests = limit;
    let mut sim = Sim::default();
    for i in 0..=n {
        let (kind, awake) = if i == n {
            (LogicalType::EndDevice, false)
        } else {
            (LogicalType::Router, true)
        };
        let mut d = SimDevice::new(ieee(i), 0x1000 + i as u16, kind, awake, 0x1234)
            .endpoint(1, 0x0104, 0x0100, &[0, 3, 4, 5, 6], &[6])
            .basic("ACME", "SIM", 1);
        d.group_capacity = 64;
        sim.devices.push(d);
        sim.join(&mut hub, ieee(i), T0 + i);
    }
    settle(&mut hub, &mut sim, T0 + 1000, 10);
    hub.drain_events();
    sim.log.clear();
    (hub, sim)
}

fn settle(hub: &mut Hub<MockTransport>, sim: &mut Sim, from: u64, seconds: u64) {
    for s in 0..seconds {
        hub.tick(from + s * 1000);
        sim.run(hub, from + s * 1000);
    }
}

/// Add Group (0x00) and Remove Group (0x03) requests of `sent`: the
/// device's number, the command, the group.
fn asked<'a>(sent: impl IntoIterator<Item = &'a Sent>) -> Vec<(u16, u8, u16)> {
    let one = |r: &ApsRequest| {
        let ApsDst::Nwk(nwk) = r.dst else { return None };
        let p = &r.payload;
        (r.cluster == 4 && matches!(p.get(2), Some(0 | 3)))
            .then(|| (nwk - 0x1000, p[2], u16::from_le_bytes([p[3], p[4]])))
    };
    sent.into_iter()
        .filter_map(|s| match s {
            Sent::Aps(r) => one(r),
            _ => None,
        })
        .collect()
}

fn group(hub: &mut Hub<MockTransport>, g: u16, members: impl IntoIterator<Item = u64>, now: u64) {
    if !hub.zg.groups.iter().any(|x| x.id == g) {
        hub.group_create("Room", Some(g), false, now).unwrap();
    }
    for i in members {
        hub.group_add_member(g, &id(i), 1, now).unwrap();
    }
}

fn states(hub: &Hub<MockTransport>, s: &str) -> usize {
    hub.groups_list()
        .iter()
        .flat_map(|g| g["members"].as_array().unwrap().clone())
        .filter(|m| m["state"] == s)
        .count()
}

fn wake(hub: &mut Hub<MockTransport>, sim: &mut Sim, i: u64, now: u64) {
    let d = sim.dev(ieee(i)).clone();
    let annce = crate::zdo::device_annce(1, d.nwk, ieee(i), 0x80);
    hub.on_aps_indication(d.ind(0, 0, 0x0013, annce), now);
    sim.run(hub, now);
}

#[test]
fn a_few_requests_are_out_at_a_time() {
    for (limit, first) in [(Some(LIMIT), LIMIT), (None, 72)] {
        let (mut hub, mut sim) = network(24, limit);
        let t = T0 + 60_000;
        for g in 1..=3 {
            group(&mut hub, g, 0..24, t);
        }
        // Only an answer lets the next one out.
        let mut out = hub.transport.take();
        assert_eq!(asked(&out).len(), first);
        hub.tick(t + 1000);
        assert!(hub.transport.take().is_empty());
        let mut done = 0;
        while !out.is_empty() {
            let Sent::Aps(r) = out.remove(0) else {
                continue;
            };
            let n = asked([&Sent::Aps(r.clone())])[0].0;
            for a in sim.devices[usize::from(n)].answer(&r) {
                hub.on_aps_indication(a, t + 1000);
            }
            done += 1;
            out.extend(hub.transport.take());
            assert!(out.len() <= first);
        }
        assert_eq!((done, states(&hub, "ok")), (72, 72));
    }
}

#[test]
fn silent_members_do_not_hold_up_the_others() {
    let (mut hub, mut sim) = network(24, Some(LIMIT));
    let t = T0 + 60_000;
    // More than the limit never answer, and they are asked first.
    sim.devices.drain(..12);
    group(&mut hub, 1, 0..24, t);
    settle(&mut hub, &mut sim, t, 180);
    assert_eq!((states(&hub, "ok"), states(&hub, "failed")), (12, 12));
    // Their places are free again.
    group(&mut hub, 2, 12..24, t + 200_000);
    assert_eq!(asked(&hub.transport.sent).len(), LIMIT);
}

#[test]
fn unconfirmed_members_are_asked_a_few_at_a_time_after_a_restart() {
    let (mut hub, mut sim) = network(24, Some(LIMIT));
    let t = T0 + 60_000;
    for g in 1..=4 {
        group(&mut hub, g, 0..24, t);
    }
    let records: Vec<_> = hub.zg_export().collect();
    let mut again = hub_with(&[]);
    again.cfg.group_requests = Some(LIMIT);
    for i in 0..24 {
        let s = hub.snapshot_device(&id(i)).unwrap();
        again.restore_device(s, None, t).unwrap();
    }
    for (k, v) in &records {
        again.zg_import(k, v).unwrap();
    }
    assert_eq!(states(&again, "pending"), 96);
    again.tick(t + 1000);
    assert_eq!(asked(&again.transport.sent).len(), LIMIT);
    settle(&mut again, &mut sim, t + 1000, 5);
    assert_eq!(states(&again, "ok"), 96);
}

/// Also of those that waited: a full group table has room only after them.
#[test]
fn removals_go_before_additions() {
    let (mut hub, mut sim) = network(24, Some(LIMIT));
    let t = T0 + 60_000;
    sim.devices[20].group_capacity = 1;
    group(&mut hub, 9, [20], t);
    settle(&mut hub, &mut sim, t, 2);
    group(&mut hub, 1, 0..LIMIT as u64, t + 5000);
    group(&mut hub, 2, [20], t + 5000);
    hub.group_remove_member(9, &id(20), 1, false, t + 5000)
        .unwrap();
    assert_eq!(asked(&hub.transport.sent).len(), LIMIT);
    settle(&mut hub, &mut sim, t + 5000, 5);
    assert_eq!(sim.devices[20].groups.iter().collect::<Vec<_>>(), [&(1, 2)]);
    assert_eq!(states(&hub, "ok"), LIMIT + 1);
}

#[test]
fn a_sleeping_device_has_a_few_waiting_and_holds_up_nobody() {
    let (mut hub, mut sim) = network(24, Some(LIMIT));
    let t = T0 + 60_000;
    for g in 1..=12u16 {
        let v = json!({"device": id(24), "endpoint": 1, "clusters": [6], "target": {"group": g}});
        hub.binding_change(&v, false, t).unwrap();
    }
    let queued = |hub: &Hub<MockTransport>| {
        let list = hub.bindings_list(Some(&id(24)));
        let queue = &hub.device(&id(24)).unwrap().wait.queue;
        (list[0]["pending"].as_array().unwrap().len(), queue.len())
    };
    assert_eq!((queued(&hub), hub.transport.sent.len()), ((12, 4), 0));

    // The others have all their places, and a device that is removed gives
    // its one back.
    group(&mut hub, 1, 0..24, t);
    assert_eq!(asked(&hub.transport.sent).len(), LIMIT);
    hub.transport.take();
    hub.forget_device(&id(0));
    hub.tick(t + 1000);
    assert_eq!(asked(&hub.transport.sent).len(), 1);

    // The rest follows while it is awake.
    wake(&mut hub, &mut sim, 24, t + 2000);
    assert_eq!(queued(&hub), (0, 0));
}

#[test]
fn a_scene_stored_again_waits_once_for_a_sleeping_member() {
    let (mut hub, mut sim) = network(1, Some(LIMIT));
    let t = T0 + 60_000;
    group(&mut hub, 1, [1], t);
    wake(&mut hub, &mut sim, 1, t);
    assert_eq!(states(&hub, "ok"), 1);
    let t = t + 60_000;
    hub.tick(t);
    hub.scene_store(1, Some(1), Some("Evening"), t).unwrap();
    hub.scene_store(1, Some(1), Some("Night"), t).unwrap();
    assert_eq!(hub.device(&id(1)).unwrap().wait.queue.len(), 1);
    wake(&mut hub, &mut sim, 1, t + 1000);
    let scene = &hub.groups_list()[0]["scenes"][0];
    assert_eq!(scene["name"], "Night");
    let results = scene["results"].as_object().unwrap();
    assert!(results.values().all(|r| r == "ok"), "{scene}");
}

/// Each scene is an entity: a list holds one of them at a time, not all of
/// a group.
#[cfg(feature = "green-power")]
#[test]
fn a_list_holds_one_entity_of_a_group_at_a_time() {
    let (mut hub, mut sim) = network(1, Some(LIMIT));
    let t = T0 + 60_000;
    group(&mut hub, 1, [0], t);
    // Its first report shows that the lamp has a switch.
    let on = TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(true)));
    let report = sim.dev(ieee(0)).report(1, 6, None, &[(0, on)]);
    hub.on_aps_indication(report, t);
    settle(&mut hub, &mut sim, t, 4);
    let mut api = crate::api::ApiServer::new("groups", "t");
    let (session, _) = api.connect();
    api.handle_text(&mut hub, session, r#"{"type":"auth","token":"t"}"#, t);
    let list = json!({"id": 1, "type": "entities/list", "device": "grp:0001"});
    let mut peaks = Vec::new();
    for scenes in [2, 32] {
        for s in 1..=scenes {
            hub.scene_store(1, Some(s), None, t + 5000).unwrap();
            sim.run(&mut hub, t + 5000);
        }
        let (cost, text) = super::api_heap::route(&mut api, &mut hub, session, &list);
        let reply: serde_json::Value = serde_json::from_str(&text[0]).unwrap();
        let entities = reply["result"].as_array().unwrap();
        assert_eq!(entities.len(), usize::from(scenes) + 1);
        peaks.push(cost.peak);
    }
    println!("{peaks:?} B at most for a list of 3 and 33 entities");
    // The keys of 33, 30 B each, are there from the start.
    assert!(peaks[1] < peaks[0] + 4096, "{peaks:?}");
}

/// The hub looks at every group each second and with every report of a
/// member: for one that did not change it makes no message.
#[test]
fn a_group_that_did_not_change_costs_little() {
    let (mut hub, mut sim) = network(1, None);
    let t = T0 + 60_000;
    for g in 1..=16 {
        group(&mut hub, g, [0], t);
    }
    let on = TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(true)));
    let report = sim.dev(ieee(0)).report(1, 6, None, &[(0, on)]);
    hub.on_aps_indication(report.clone(), t);
    settle(&mut hub, &mut sim, t, 4);
    assert!(hub.zg_states().iter().all(|s| s["state"] == "on"));
    hub.drain_events();
    let (_, tick) = super::heap::peak_of(|| hub.tick(t + 5000));
    let (_, again) = super::heap::peak_of(|| hub.on_aps_indication(report, t + 5000));
    println!("{tick} B at most for a tick, {again} B for a report");
    let told = hub.drain_events();
    assert!(!told.iter().any(|e| matches!(e, HubEvent::GroupState(_))));
    assert!(tick < 1024, "{tick}");
}
