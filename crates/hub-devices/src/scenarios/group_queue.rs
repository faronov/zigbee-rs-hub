//! Group, scene and binding requests with a limit of how many are out at
//! once ([`HubConfig::group_requests`], the hubs without PSRAM).

use serde_json::json;

use super::*;
use crate::testutil::sim::{Sim, SimDevice};
use crate::transport::{ApsDst, ApsRequest, Sent};
use crate::zcl::types::{TypedValue, ZclType, ZclValue};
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
fn a_device_is_asked_in_the_order_of_the_requests() {
    let (mut hub, mut sim) = network(24, Some(LIMIT));
    let t = T0 + 60_000;
    group(&mut hub, 1, 0..LIMIT as u64, t);
    for g in [9, 4, 7, 2] {
        group(&mut hub, g, [20, 21], t);
    }
    hub.group_remove_member(4, &id(20), 1, false, t).unwrap();
    group(&mut hub, 3, [20], t);
    settle(&mut hub, &mut sim, t, 5);
    let of = |n: u16| -> Vec<_> {
        let all = asked(&sim.log).into_iter();
        all.filter(|a| a.0 == n).map(|a| (a.1, a.2)).collect()
    };
    // Group 4 of device 20 was never asked for: only the removal goes out.
    assert_eq!(of(20), [(0, 9), (0, 7), (0, 2), (3, 4), (0, 3)]);
    assert_eq!(of(21), [(0, 9), (0, 4), (0, 7), (0, 2)]);
    assert!(!sim.dev(ieee(20)).groups.contains(&(1, 4)));
    let g4 = hub
        .groups_list()
        .into_iter()
        .find(|g| g["id"] == 4)
        .unwrap();
    assert_eq!(g4["members"].as_array().unwrap().len(), 1);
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

#[test]
fn scenes_wait_too_and_a_sleeping_device_holds_up_nobody() {
    let (mut hub, mut sim) = network(24, Some(LIMIT));
    let t = T0 + 60_000;
    // The remote sleeps: its requests wait for it.
    for g in 1..=12u16 {
        let v = json!({"device": id(24), "endpoint": 1, "clusters": [6], "target": {"group": g}});
        hub.binding_change(&v, false, t).unwrap();
    }
    assert!(hub.transport.sent.is_empty());
    group(&mut hub, 1, 0..24, t);
    assert_eq!(asked(&hub.transport.sent).len(), LIMIT);
    sim.run(&mut hub, t);
    assert_eq!(states(&hub, "ok"), 24);

    hub.scene_store(1, None, Some("Evening"), t).unwrap();
    assert_eq!(hub.transport.sent.len(), LIMIT);
    // A device removed meanwhile leaves its place.
    hub.forget_device(&id(0));
    settle(&mut hub, &mut sim, t + 1000, 60);
    let scene = &hub.groups_list()[0]["scenes"][0];
    let results = scene["results"].as_object().unwrap();
    assert_eq!(results.len(), 23);
    assert!(results.values().all(|r| r == "ok"), "{scene}");

    // Four wait in the remote's queue; the others follow once it is awake.
    let queued = |hub: &Hub<MockTransport>| {
        let list = hub.bindings_list(Some(&id(24)));
        let queue = &hub.device(&id(24)).unwrap().wait.queue;
        (list[0]["pending"].as_array().unwrap().len(), queue.len())
    };
    assert_eq!(queued(&hub), (12, 4));
    let remote = sim.dev(ieee(24)).clone();
    let annce = crate::zdo::device_annce(1, remote.nwk, ieee(24), 0x80);
    hub.on_aps_indication(remote.ind(0, 0, 0x0013, annce), t + 62_000);
    sim.run(&mut hub, t + 62_000);
    assert_eq!(queued(&hub), (0, 0));
}

/// One report of a lamp changes every group it is in: the message of each
/// is made when it is told, not kept as a tree (1.5 KB) until then.
#[test]
fn a_lamp_of_many_groups_queues_small_events() {
    let (mut hub, mut sim) = network(4, Some(LIMIT));
    for g in 1..=16 {
        group(&mut hub, g, 1..2, T0 + 20_000);
    }
    settle(&mut hub, &mut sim, T0 + 21_000, 40);
    hub.drain_events();
    let mut queued = 0;
    for (n, on) in [true, false, true, false].into_iter().enumerate() {
        let v = TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(on)));
        let ind = sim.dev(ieee(1)).report(1, 6, None, &[(0, v)]);
        let before = super::heap::live();
        hub.on_aps_indication(ind, T0 + 70_000 + n as u64);
        queued = super::heap::live() - before;
        let events = hub.drain_events();
        let mut told = 0;
        for g in &hub.zg_states() {
            let uid = g["uid"].as_str().unwrap();
            let last = super::states(&events, uid).pop();
            told += usize::from(last.is_some_and(|s| s["state"] == if on { "on" } else { "off" }));
        }
        // The first one shows that the lamp has a switch.
        hub.tick(T0 + 71_000);
        assert_eq!(told, if n == 0 { 0 } else { 16 }, "{on}");
    }
    println!("{queued} B queued for 16 groups");
    assert!(queued < 12 * 1024, "{queued}");
}
