//! The events of groups while they wait to be told.

use super::*;
use crate::testutil::sim::{Sim, SimDevice};
use crate::zcl::types::{TypedValue, ZclType, ZclValue};
use crate::zdo::LogicalType;

const IEEE: u64 = 0x5A52_5300_0003_0001;

/// A lamp.
fn network() -> (Hub<MockTransport>, Sim) {
    let mut hub = hub_with(&[]);
    let mut sim = Sim::default();
    let mut d = SimDevice::new(IEEE, 0x1001, LogicalType::Router, true, 0x1234)
        .endpoint(1, 0x0104, 0x0100, &[0, 3, 4, 5, 6], &[6])
        .basic("ACME", "SIM", 1);
    d.group_capacity = 64;
    sim.devices.push(d);
    sim.join(&mut hub, IEEE, T0);
    settle(&mut hub, &mut sim, T0 + 1000, 10);
    (hub, sim)
}

fn settle(hub: &mut Hub<MockTransport>, sim: &mut Sim, from: u64, seconds: u64) {
    for s in 0..seconds {
        hub.tick(from + s * 1000);
        sim.run(hub, from + s * 1000);
    }
}

/// One report of a lamp changes every group it is in: the message of each
/// is made when it is told, not kept as a tree (1.5 KB) until then.
#[test]
fn a_lamp_of_many_groups_queues_small_events() {
    let (mut hub, mut sim) = network();
    for g in 1..=16 {
        hub.group_create("Room", Some(g), false, T0).unwrap();
        hub.group_add_member(g, &format!("zb:{IEEE:016x}"), 1, T0)
            .unwrap();
    }
    settle(&mut hub, &mut sim, T0 + 21_000, 40);
    hub.drain_events();
    let mut queued = 0;
    for (n, on) in [true, false, true, false].into_iter().enumerate() {
        let v = TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(on)));
        let ind = sim.dev(IEEE).report(1, 6, None, &[(0, v)]);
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
