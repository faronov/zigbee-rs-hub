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
