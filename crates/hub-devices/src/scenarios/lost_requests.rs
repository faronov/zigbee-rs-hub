//! Requests that must not be lost on the way: a repeat the transport
//! refuses, a sequence number used again.

use serde_json::json;

use super::*;
use crate::testutil::sim::{Sim, SimDevice};
use crate::transport::{CoordError, Sent};
use crate::zdo::LogicalType;

const LIGHT: u64 = 0x5A52_5300_0004_0001;
const REMOTE: u64 = 0x5A52_5300_0004_0002;
const TIMEOUT: u64 = 10_000;

fn id(ieee: u64) -> String {
    format!("zb:{ieee:016x}")
}

/// A light and a sleepy remote.
fn network() -> (Hub<MockTransport>, Sim) {
    let mut hub = hub_with(&[]);
    let mut sim = Sim::default();
    for (ieee, nwk, kind, awake) in [
        (LIGHT, 0x2001, LogicalType::Router, true),
        (REMOTE, 0x2002, LogicalType::EndDevice, false),
    ] {
        sim.devices.push(
            SimDevice::new(ieee, nwk, kind, awake, 0x1234)
                .endpoint(1, 0x0104, 0x0100, &[0, 3, 4, 5, 6], &[6])
                .basic("ACME", "SIM", 1),
        );
        sim.join(&mut hub, ieee, T0);
    }
    for s in 1..10 {
        hub.tick(T0 + s * 1000);
        sim.run(&mut hub, T0 + s * 1000);
    }
    hub.transport.take();
    (hub, sim)
}

fn wake(hub: &mut Hub<MockTransport>, sim: &mut Sim, now: u64) {
    let d = sim.dev(REMOTE);
    let annce = crate::zdo::device_annce(1, d.nwk, REMOTE, d.node.mac_capabilities);
    hub.on_aps_indication(d.ind(0, 0, 0x0013, annce), now);
}

fn member(hub: &Hub<MockTransport>, i: usize) -> String {
    let state = &hub.groups_list()[0]["members"][i]["state"];
    state.as_str().unwrap().to_string()
}

/// The coordinator has no room when a request without an answer is sent
/// again: that try is over, and the next one follows.
#[test]
fn a_repeat_the_transport_refuses_is_not_the_last() {
    let (mut hub, mut sim) = network();
    let t = T0 + 60_000;
    hub.group_create("Hall", Some(1), false, t).unwrap();
    hub.group_add_member(1, &id(LIGHT), 1, t).unwrap();
    assert_eq!(hub.transport.take().len(), 1);
    hub.transport.fail = Some(CoordError::Busy);
    hub.tick(t + TIMEOUT);
    assert!(hub.transport.sent.is_empty());
    hub.transport.fail = None;
    hub.tick(t + 2 * TIMEOUT);
    sim.run(&mut hub, t + 2 * TIMEOUT);
    assert_eq!(member(&hub, 0), "ok");

    // Refused each time: it fails like one without an answer.
    hub.group_create("Attic", Some(2), false, t).unwrap();
    let t = t + 60_000;
    hub.group_remove_member(1, &id(LIGHT), 1, false, t).unwrap();
    hub.transport.fail = Some(CoordError::Busy);
    for n in 1..=4 {
        hub.tick(t + n * TIMEOUT);
    }
    assert_eq!(member(&hub, 0), "failed");
}

/// A request parked for a sleeping device keeps its number; another device's
/// request got the same one since (they wrap). Both have their answer.
#[test]
fn a_parked_request_does_not_take_the_place_of_another() {
    let (mut hub, mut sim) = network();
    let t = T0 + 60_000;
    hub.group_create("Hall", Some(1), false, t).unwrap();
    let bind = |i| json!({"device": id(i), "endpoint": 1, "clusters": [6], "target": {"group": 1}});
    hub.group_add_member(1, &id(REMOTE), 1, t).unwrap();
    hub.binding_change(&bind(REMOTE), false, t).unwrap();
    assert!(hub.transport.sent.is_empty(), "it sleeps");
    for _ in 0..255 {
        hub.next_zcl_tsn();
        hub.next_zdo_tsn();
    }
    hub.group_add_member(1, &id(LIGHT), 1, t).unwrap();
    hub.binding_change(&bind(LIGHT), false, t).unwrap();
    wake(&mut hub, &mut sim, t + 1000);
    let mut numbers: Vec<_> = hub
        .transport
        .sent
        .iter()
        .filter_map(|s| match s {
            Sent::Aps(r) if r.profile == 0 => Some((true, r.payload[0])),
            Sent::Aps(r) => Some((false, r.payload[1])),
            _ => None,
        })
        .collect();
    let sent = numbers.len();
    numbers.sort_unstable();
    numbers.dedup();
    assert!(sent >= 4 && numbers.len() == sent, "{numbers:?}");
    sim.run(&mut hub, t + 1000);
    assert_eq!(
        (member(&hub, 0), member(&hub, 1)),
        ("ok".into(), "ok".into())
    );
    for i in [LIGHT, REMOTE] {
        let b = &hub.bindings_list(Some(&id(i)))[0];
        assert_eq!(b["pending"], json!([]), "{b}");
    }
}

fn bind(ieee: u64) -> serde_json::Value {
    json!({"device": id(ieee), "endpoint": 1, "clusters": [6], "target": {"group": 1}})
}

/// What [`bind`] leaves in the device.
const BOUND: (u8, u16, crate::zdo::BindDst) = (1, 6, crate::zdo::BindDst::Group(1));

fn bound(sim: &mut Sim, ieee: u64) -> bool {
    sim.dev(ieee).bind_table.contains(&BOUND)
}

/// Group and binding requests on their way.
fn asked(hub: &Hub<MockTransport>) -> usize {
    let sent = &hub.transport.sent;
    sent.iter()
        .filter(|s| match s {
            Sent::Aps(r) if r.profile == 0 => matches!(r.cluster, 0x0021 | 0x0022),
            Sent::Aps(r) => r.cluster == 4,
            _ => false,
        })
        .count()
}

/// The last wish before a sleeping device wakes is the only one it hears of.
#[test]
fn a_sleeping_device_gets_the_last_wish_only() {
    let (mut hub, mut sim) = network();
    let mut t = T0 + 60_000;
    hub.group_create("Hall", Some(1), false, t).unwrap();
    let in_group = |sim: &mut Sim| sim.dev(REMOTE).groups.iter().any(|g| g.1 == 1);
    // Added and removed again, five times over: it never joins.
    for _ in 0..5 {
        hub.group_add_member(1, &id(REMOTE), 1, t).unwrap();
        hub.group_add_member(1, &id(REMOTE), 1, t).unwrap();
        hub.group_remove_member(1, &id(REMOTE), 1, false, t)
            .unwrap();
        hub.binding_change(&bind(REMOTE), false, t).unwrap();
        hub.binding_change(&bind(REMOTE), true, t).unwrap();
    }
    wake(&mut hub, &mut sim, t);
    // Only that it is no member: it may be one from before.
    assert_eq!(asked(&hub), 1);
    sim.run(&mut hub, t);
    assert!(!in_group(&mut sim) && !bound(&mut sim, REMOTE));
    assert_eq!(hub.groups_list()[0]["members"], json!([]));

    // Added; then removed and added again: it stays.
    t += 60_000;
    hub.group_add_member(1, &id(REMOTE), 1, t).unwrap();
    hub.binding_change(&bind(REMOTE), false, t).unwrap();
    wake(&mut hub, &mut sim, t);
    sim.run(&mut hub, t);
    assert!(in_group(&mut sim) && bound(&mut sim, REMOTE));
    t += 60_000;
    hub.group_remove_member(1, &id(REMOTE), 1, false, t)
        .unwrap();
    hub.group_add_member(1, &id(REMOTE), 1, t).unwrap();
    hub.binding_change(&bind(REMOTE), true, t).unwrap();
    hub.binding_change(&bind(REMOTE), false, t).unwrap();
    let queue = &hub.device(&id(REMOTE)).unwrap().wait.queue;
    assert!(queue.len() <= 1, "{queue:?}");
    wake(&mut hub, &mut sim, t);
    sim.run(&mut hub, t);
    assert!(in_group(&mut sim) && bound(&mut sim, REMOTE));
    assert_eq!(member(&hub, 0), "ok");
    let b = &hub.bindings_list(Some(&id(REMOTE)))[0];
    assert_eq!(
        (b["table"].as_array().unwrap().len(), &b["pending"]),
        (1, &json!([]))
    );
}

/// A light did what it was asked, and its answer was lost. The opposite is
/// wanted before the request is sent again: that never happens, and what is
/// wanted is asked for once the request has ended.
#[test]
fn an_old_request_does_not_undo_a_newer_wish() {
    let (mut hub, mut sim) = network();
    let t = T0 + 60_000;
    hub.group_create("Hall", Some(1), false, t).unwrap();
    hub.group_add_member(1, &id(LIGHT), 1, t).unwrap();
    hub.binding_change(&bind(LIGHT), false, t).unwrap();
    assert_eq!(asked(&hub), 2);
    hub.transport.take();
    sim.dev(LIGHT).groups.insert((1, 1));
    sim.dev(LIGHT).bind_table.push(BOUND);
    hub.group_remove_member(1, &id(LIGHT), 1, false, t + 1000)
        .unwrap();
    hub.binding_change(&bind(LIGHT), true, t + 1000).unwrap();
    for n in 0..6 {
        hub.tick(t + n * TIMEOUT);
        sim.run(&mut hub, t + n * TIMEOUT);
    }
    assert!(sim.dev(LIGHT).groups.is_empty() && !bound(&mut sim, LIGHT));
    assert_eq!(hub.groups_list()[0]["members"], json!([]));
    let b = &hub.bindings_list(Some(&id(LIGHT)))[0];
    assert_eq!((&b["table"], &b["pending"]), (&json!([]), &json!([])));

    // The other way round.
    let t = t + 120_000;
    hub.group_add_member(1, &id(LIGHT), 1, t).unwrap();
    hub.binding_change(&bind(LIGHT), false, t).unwrap();
    sim.run(&mut hub, t);
    assert_eq!(member(&hub, 0), "ok");
    hub.group_remove_member(1, &id(LIGHT), 1, false, t).unwrap();
    hub.binding_change(&bind(LIGHT), true, t).unwrap();
    assert_eq!(asked(&hub), 2);
    hub.transport.take();
    sim.dev(LIGHT).groups.clear();
    sim.dev(LIGHT).bind_table.retain(|b| *b != BOUND);
    hub.group_add_member(1, &id(LIGHT), 1, t + 1000).unwrap();
    hub.binding_change(&bind(LIGHT), false, t + 1000).unwrap();
    assert_eq!(asked(&hub), 0, "the first requests are out");
    for n in 0..6 {
        hub.tick(t + n * TIMEOUT);
        sim.run(&mut hub, t + n * TIMEOUT);
    }
    assert!(sim.dev(LIGHT).groups.contains(&(1, 1)) && bound(&mut sim, LIGHT));
    assert_eq!(member(&hub, 0), "ok");
}

/// The same wish again is no second request, awake or asleep; a binding
/// table the radio had no room to ask for is no endless read.
#[test]
fn a_wish_is_asked_for_once() {
    let (mut hub, _) = network();
    let t = T0 + 60_000;
    hub.group_create("Hall", Some(1), false, t).unwrap();
    for i in [LIGHT, REMOTE] {
        for _ in 0..5 {
            hub.group_add_member(1, &id(i), 1, t).unwrap();
            hub.binding_change(&bind(i), false, t).unwrap();
            hub.bindings_read(&id(i), t).unwrap();
        }
    }
    assert_eq!(asked(&hub), 2);
    assert_eq!(hub.device(&id(REMOTE)).unwrap().wait.queue.len(), 3);

    let t = t + 300_000;
    let (mut hub, _) = network();
    hub.transport.fail = Some(CoordError::Busy);
    hub.bindings_read(&id(LIGHT), t).unwrap();
    hub.tick(t + 1000);
    let b = &hub.bindings_list(Some(&id(LIGHT)))[0];
    assert!(b["reading"] == false && b["error"].is_string(), "{b}");
}
