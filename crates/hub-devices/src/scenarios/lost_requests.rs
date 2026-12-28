//! Requests that must not be lost on the way: a repeat the transport
//! refuses, a sequence number used again, a frame that is no answer.

use serde_json::json;

use super::*;
use crate::hub::Purpose;
use crate::testutil::sim::{Sim, SimDevice};
use crate::transport::{CoordError, Sent};
use crate::zcl::{FrameType, TypedValue, ZclType, ZclValue};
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
                .attr(
                    1,
                    6,
                    0,
                    TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(false))),
                )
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

/// The remote made the binding and its answer was lost; the repeat waits for
/// it to wake again.
fn bound_unheard(hub: &mut Hub<MockTransport>, sim: &mut Sim, t: u64) {
    // What its interview left to do.
    wake(hub, sim, t - 30_000);
    sim.run(hub, t - 30_000);
    hub.transport.take();
    hub.binding_change(&bind(REMOTE), false, t).unwrap();
    // Not announced: that has the hub check its configuration again.
    let nwk = sim.dev(REMOTE).nwk;
    hub.on_child_poll(Some(REMOTE), nwk, false, t);
    assert_eq!(asked(hub), 1);
    hub.transport.take();
    sim.dev(REMOTE).bind_table.push(BOUND);
    for n in 1..4 {
        hub.tick(t + n * TIMEOUT);
    }
    assert_eq!(hub.device(&id(REMOTE)).unwrap().wait.queue.len(), 1);
}

fn no_bindings(hub: &Hub<MockTransport>) -> bool {
    let b = &hub.bindings_list(Some(&id(REMOTE)))[0];
    b["table"] == json!([]) && b["pending"] == json!([])
}

#[test]
fn a_binding_deleted_twice_is_deleted() {
    let (mut hub, mut sim) = network();
    let t = T0 + 60_000;
    bound_unheard(&mut hub, &mut sim, t);
    let t = t + 60_000;
    hub.binding_change(&bind(REMOTE), true, t).unwrap();
    hub.binding_change(&bind(REMOTE), true, t).unwrap();
    wake(&mut hub, &mut sim, t);
    sim.run(&mut hub, t);
    assert!(!bound(&mut sim, REMOTE) && no_bindings(&hub));
}

/// That it may have been sent is known after a restart, and after the
/// coordinator refused its repeat.
#[test]
fn a_binding_that_may_be_there_is_deleted() {
    for restart in [true, false] {
        let (mut hub, mut sim) = network();
        let t = T0 + 60_000;
        bound_unheard(&mut hub, &mut sim, t);
        let t = t + 60_000;
        if restart {
            let records: Vec<_> = hub.zg_export().collect();
            let mut again = hub_with(&[]);
            for i in [LIGHT, REMOTE] {
                let d = hub.snapshot_device(&id(i)).unwrap();
                again.restore_device(d, None, t).unwrap();
            }
            for (k, v) in &records {
                again.zg_import(k, v).unwrap();
            }
            hub = again;
        } else {
            hub.transport.fail = Some(CoordError::Busy);
            wake(&mut hub, &mut sim, t);
            hub.transport.fail = None;
        }
        hub.binding_change(&bind(REMOTE), true, t + 30_000).unwrap();
        wake(&mut hub, &mut sim, t + 30_000);
        sim.run(&mut hub, t + 30_000);
        assert!(!bound(&mut sim, REMOTE) && no_bindings(&hub), "{restart}");
    }
}

/// The coordinator refuses a repeat now and then: the tries before count.
#[test]
fn a_refused_repeat_does_not_start_the_count_again() {
    let (mut hub, mut sim) = network();
    let mut t = T0 + 60_000;
    hub.binding_change(&bind(REMOTE), false, t).unwrap();
    let mut sent = 0;
    for _ in 0..10 {
        hub.transport.fail = Some(CoordError::Busy);
        wake(&mut hub, &mut sim, t);
        hub.transport.fail = None;
        t += 60_000;
        hub.tick(t);
        wake(&mut hub, &mut sim, t);
        sent += asked(&hub);
        hub.transport.take();
        for _ in 0..3 {
            t += TIMEOUT;
            hub.tick(t);
        }
        t += 60_000;
    }
    assert_eq!(sent, 3);
    let b = &hub.bindings_list(Some(&id(REMOTE)))[0];
    assert!(b["pending"][0]["error"].is_string(), "{b}");
}

/// A list of its groups the lamp sent before it left one says nothing about
/// the wish to have it back.
#[test]
fn an_old_list_of_groups_confirms_no_newer_wish() {
    let (mut hub, mut sim) = network();
    let t = T0 + 60_000;
    hub.group_create("Hall", Some(1), false, t).unwrap();
    hub.group_add_member(1, &id(LIGHT), 1, t).unwrap();
    sim.run(&mut hub, t);
    assert_eq!(member(&hub, 0), "ok");
    hub.zg_request("groups/membership", &json!({"device": id(LIGHT)}), t)
        .unwrap();
    hub.group_remove_member(1, &id(LIGHT), 1, false, t).unwrap();
    hub.group_add_member(1, &id(LIGHT), 1, t).unwrap();
    let mut answers = Vec::new();
    for s in hub.transport.take() {
        if let Sent::Aps(r) = s {
            answers.extend(sim.dev(LIGHT).answer(&r));
        }
    }
    assert_eq!(answers.len(), 2);
    for a in answers {
        hub.on_aps_indication(a, t);
    }
    hub.tick(t + 1000);
    sim.run(&mut hub, t + 1000);
    assert!(sim.dev(LIGHT).groups.contains(&(1, 1)));
    assert_eq!(member(&hub, 0), "ok");
}

#[test]
fn a_device_does_not_join_a_group_a_restore_took_away() {
    let (mut hub, mut sim) = network();
    let t = T0 + 60_000;
    hub.group_create("Hall", Some(1), false, t).unwrap();
    hub.group_add_member(1, &id(REMOTE), 1, t).unwrap();
    hub.zg_replace_groups(&[], t);
    wake(&mut hub, &mut sim, t);
    assert_eq!(asked(&hub), 0);
}

/// Every sequence number waits for an answer: one more request is refused,
/// none of the others loses its place; the last free one is found.
#[test]
fn a_request_without_a_free_number_replaces_none() {
    let (mut hub, mut sim) = network();
    let t = T0 + 60_000;
    let read = |hub: &mut Hub<MockTransport>, p| {
        hub.read_attrs(&id(LIGHT), 1, 6, None, &[0], p, t);
    };
    for _ in 0..255 {
        read(&mut hub, Purpose::Refresh);
    }
    // The one that is left is also the last one given.
    hub.next_zcl_tsn();
    read(&mut hub, Purpose::Command(7));
    assert_eq!((hub.pending.len(), hub.transport.take().len()), (256, 256));
    hub.group_create("Hall", Some(1), false, t).unwrap();
    hub.group_add_member(1, &id(LIGHT), 1, t).unwrap();
    assert_eq!((hub.pending.len(), hub.transport.sent.len()), (256, 0));
    let mut waiting = hub.pending.values();
    assert!(waiting.any(|p| p.purpose == Purpose::Command(7)));
    // It waits as with a full queue.
    hub.pending.retain(|k, _| k.1 != 9);
    hub.tick(t + 1000);
    sim.run(&mut hub, t + 1000);
    assert_eq!(member(&hub, 0), "ok");
}

/// Of the frames with the number of a request only its answer ends it.
#[test]
fn only_its_answer_ends_a_request() {
    let (mut hub, mut sim) = network();
    let t = T0 + 60_000;
    hub.group_create("Hall", Some(1), false, t).unwrap();
    let global = FrameType::Global;
    let add = |hub: &mut Hub<MockTransport>, sim: &mut Sim| {
        hub.group_add_member(1, &id(LIGHT), 1, t).unwrap();
        assert_eq!(member(hub, 0), "pending");
        let Some(Sent::Aps(r)) = hub.transport.take().pop() else {
            panic!("not sent");
        };
        (sim.dev(LIGHT).clone(), r.payload[1])
    };
    let (light, n) = add(&mut hub, &mut sim);
    // The answer to an OTA read, and to a read on the same cluster.
    for cluster in [0x0019, 4] {
        let read = light.zcl(1, cluster, global, None, n, 0x01, vec![2, 0, 0x86]);
        hub.on_aps_indication(read, t);
    }
    // The refusal of an OTA answer that had the device's number.
    hub.on_aps_indication(light.zcl(1, 0x0019, global, None, n, 0x0B, vec![2, 1]), t);
    // A command of its own, as a remote sends it.
    let mut own = light.zcl(1, 4, FrameType::Cluster, None, n, 0, vec![0, 1, 0]);
    own.payload[0] &= !0x08;
    hub.on_aps_indication(own, t);
    assert_eq!((member(&hub, 0), hub.pending.len()), ("pending".into(), 1));
    // Its own answer, from another endpoint.
    let done = light.zcl(2, 4, FrameType::Cluster, None, n, 0, vec![0, 1, 0]);
    hub.on_aps_indication(done, t);
    assert_eq!((member(&hub, 0), hub.pending.len()), ("ok".into(), 0));

    // A Default Response, also from another endpoint or with a wrong
    // direction.
    for (ep, there) in [(1, true), (2, true), (1, false)] {
        hub.group_remove_member(1, &id(LIGHT), 1, true, t).unwrap();
        let (light, n) = add(&mut hub, &mut sim);
        let mut rsp = light.zcl(ep, 4, global, None, n, 0x0B, vec![0, 0x89]);
        if !there {
            rsp.payload[0] &= !0x08;
        }
        hub.on_aps_indication(rsp, t);
        assert_eq!(member(&hub, 0), "failed");
    }
}

/// The frame that wakes a device came before what is then sent to it.
#[test]
fn the_frame_that_wakes_a_device_is_no_answer() {
    let (mut hub, mut sim) = network();
    let t = T0 + 60_000;
    hub.group_create("Hall", Some(1), false, t).unwrap();
    hub.group_add_member(1, &id(REMOTE), 1, t).unwrap();
    let n = hub.device(&id(REMOTE)).unwrap().wait.queue[0].tsn;
    let remote = sim.dev(REMOTE).clone();
    let old = remote.zcl(1, 4, FrameType::Cluster, None, n, 0, vec![0, 1, 0]);
    hub.on_aps_indication(old, t);
    assert_eq!((asked(&hub), member(&hub, 0)), (1, "pending".into()));
    sim.run(&mut hub, t);
    assert_eq!(member(&hub, 0), "ok");
}

/// Who waits for an answer of a device that is removed gets an error, also
/// for what only waits for it to wake.
#[test]
fn a_removed_device_ends_its_requests() {
    for i in [LIGHT, REMOTE] {
        let (mut hub, mut sim) = network();
        // Its first report shows that it has a switch.
        let on = TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(true)));
        let report = sim.dev(i).report(1, 6, None, &[(0, on)]);
        hub.on_aps_indication(report, T0 + 20_000);
        for s in 21..25 {
            hub.tick(T0 + s * 1000);
            sim.run(&mut hub, T0 + s * 1000);
        }
        let t = T0 + 60_000;
        let uid = hub.device(&id(i)).unwrap().entities.iter();
        let mut uid = uid.map(|e| e.uid(&id(i)));
        let uid = uid.find(|u| u.ends_with(":switch") || u.ends_with(":light"));
        let command = hub.entity_command(&uid.unwrap(), "turn_off", &json!({}), t);
        let command = command.unwrap().ticket;
        let tuya = hub.new_ticket();
        hub.ticket_wait_tuya(tuya, &id(i), &[1, 2], t + 600_000);
        hub.entity_reporting(None, Some(&id(i)), true, t).unwrap();
        #[cfg(feature = "advanced")]
        let console = {
            let op = crate::console::ConsoleOp::Read(vec![0]);
            let (device, ep, cluster, mfr) = (id(i), 1, 6, None);
            let req = crate::console::ConsoleReq {
                device,
                ep,
                cluster,
                mfr,
                op,
            };
            hub.console(req, t).unwrap().ticket
        };
        hub.drain_events();
        hub.forget_device(&id(i));
        let (mut ended, mut reporting) = (Vec::new(), 0);
        for e in hub.drain_events() {
            match e {
                HubEvent::CommandResult { ticket, result } => {
                    assert_eq!(result.unwrap_err().code, "not_found");
                    ended.push(ticket);
                }
                HubEvent::Answer { result, .. } => {
                    assert_eq!(result.unwrap_err().code, "not_found");
                    reporting += 1;
                }
                HubEvent::EntityReporting(b) => {
                    assert_eq!(b["status"], "failed");
                    reporting += 1;
                }
                #[cfg(feature = "advanced")]
                HubEvent::ConsoleResult { ticket, result } => {
                    assert_eq!(
                        (ticket, result.unwrap_err().code),
                        (console, "not_found".into())
                    );
                    ended.push(0);
                }
                _ => {}
            }
        }
        ended.sort_unstable();
        let console = cfg!(feature = "advanced").then_some(0);
        let expected: Vec<_> = console.into_iter().chain([command, tuya]).collect();
        assert_eq!((ended, reporting), (expected, 1));
        assert!(hub.pending.is_empty() && hub.tickets.is_empty());
    }
}

/// A request too long for one radio message is sent once at most and its
/// error names the reason and what to do, whether `submit` refuses it or
/// the radio does; a sleeping device's is not kept for its next frame.
/// Other refusals keep their reason and are repeated.
#[cfg(feature = "advanced")]
#[test]
fn a_request_that_is_too_long_is_not_repeated() {
    use crate::console::{ConsoleOp, ConsoleReq};
    use crate::transport::Terminal;
    let code = hub_coord::Code {
        backend: hub_coord::BackendKind::Zrhp,
        value: 9,
        text: None,
    };
    let long = CoordError::too_long(code, 93, 82);
    let read = |hub: &mut Hub<MockTransport>, ieee, now| {
        let req = ConsoleReq {
            device: id(ieee),
            ep: 1,
            cluster: 0,
            mfr: None,
            op: ConsoleOp::Read((0..45).collect()),
        };
        hub.console(req, now).unwrap().ticket
    };
    let error = |hub: &mut Hub<MockTransport>, ticket| {
        let mut events = hub.drain_events().into_iter();
        events.find_map(|e| match e {
            HubEvent::ConsoleResult { ticket: t, result } if t == ticket => result.err(),
            _ => None,
        })
    };
    let (mut hub, mut sim) = network();
    let t = T0 + 60_000;
    let refused = |hub: &mut Hub<MockTransport>, e: &CoordError, now| {
        assert_eq!(hub.transport.take().len(), 1);
        let rid = hub.transport.last_id().unwrap();
        hub.on_outcome(rid, Terminal::Refused(e.clone()).into(), now);
    };
    let text = "the request is too long for one radio message (93 bytes, the radio takes 82): ask for fewer attributes at once, or send less data";

    // Refused by `submit`.
    hub.transport.fail = Some(long.clone());
    let ticket = read(&mut hub, LIGHT, t);
    let e = error(&mut hub, ticket).expect("failed at once");
    assert_eq!(
        (e.code.as_str(), e.message.as_str()),
        ("invalid_value", text)
    );
    hub.transport.fail = None;

    // Refused by the radio.
    let ticket = read(&mut hub, LIGHT, t);
    refused(&mut hub, &long, t + 10);
    let e = error(&mut hub, ticket).expect("failed at once");
    assert_eq!(
        (e.code.as_str(), e.message.as_str()),
        ("invalid_value", text)
    );
    assert!(hub.transport.take().is_empty());

    // The same for a device that sleeps again.
    let ticket = read(&mut hub, REMOTE, t);
    wake(&mut hub, &mut sim, t + 1000);
    hub.transport
        .sent
        .retain(|s| matches!(s, Sent::Aps(r) if r.cluster == 0));
    refused(&mut hub, &long, t + 1010);
    let e = error(&mut hub, ticket).expect("failed at once");
    assert_eq!(e.message, text);
    assert!(hub.device(&id(REMOTE)).unwrap().wait.queue.is_empty());

    // A full queue: once more, then its own reason.
    let ticket = read(&mut hub, LIGHT, t + 2000);
    refused(&mut hub, &CoordError::Busy, t + 2010);
    assert!(error(&mut hub, ticket).is_none(), "sent again");
    refused(&mut hub, &CoordError::Busy, t + 2020);
    let e = error(&mut hub, ticket).unwrap();
    assert_eq!(e.code, "not_delivered");
    assert_eq!(
        e.message,
        "not sent: the radio's queue is full, try again in a moment"
    );
}

/// How a request the radio took ends without an answer.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Lost {
    NoAck,
    NoAnswer,
    Unknown,
    /// Never sent: the coordinator refused it later.
    Refused,
}

/// Sends `command` to a light of `ieee` while every try is lost; the
/// frames of cluster 6 that went out, and the result.
fn tries(ieee: u64, command: &str, lost: Lost) -> (Vec<u8>, Result<String, crate::hub::ApiError>) {
    use crate::transport::{Outcome, Terminal};
    let (mut hub, mut sim) = network();
    let mut t = T0 + 60_000;
    let keys = keys(&hub, &id(ieee));
    let key = keys
        .iter()
        .find(|k| k.starts_with("1:light") || k.starts_with("1:switch"));
    let uid = format!("{}:{}", id(ieee), key.unwrap_or_else(|| panic!("{keys:?}")));
    wake(&mut hub, &mut sim, t);
    hub.transport.take();
    let ticket = hub
        .entity_command(&uid, command, &json!({}), t)
        .unwrap()
        .ticket;
    let (mut frames, mut result) = (Vec::new(), None);
    for _ in 0..12 {
        let (sent, last) = (hub.transport.take(), hub.transport.last_id());
        for (i, s) in sent.iter().rev().enumerate() {
            // A cluster command, not a read or a configuration.
            if let Sent::Aps(r) = s
                && r.cluster == 6
                && r.profile != 0
                && r.payload[0] & 3 == 1
            {
                frames.push(r.payload[2]);
                let e = CoordError::NoAck(hub_coord::Code {
                    backend: hub_coord::BackendKind::Zrhp,
                    value: 0xA7,
                    text: None,
                });
                let end = match lost {
                    Lost::NoAck => Terminal::NotDelivered(e),
                    Lost::NoAnswer => Terminal::Delivered,
                    Lost::Unknown => Terminal::Unknown(CoordError::DeliveryUnknown),
                    Lost::Refused => Terminal::Refused(CoordError::Busy),
                };
                let rid = hub_coord::RequestId(last.unwrap().0 - i as u32);
                hub.on_outcome(rid, Outcome::Done(end), t);
            }
        }
        t += 25_000;
        hub.tick(t);
        if ieee == REMOTE {
            wake(&mut hub, &mut sim, t);
        }
        result = result.or(result_of(&hub.drain_events(), ticket));
    }
    (frames, result.expect("a result"))
}

/// A toggle the radio took may have been done, whatever became of its ACK
/// or its answer: sent again it would be done twice.
#[test]
fn a_toggle_the_radio_took_is_not_sent_again() {
    let mut twice = Vec::new();
    for ieee in [LIGHT, REMOTE] {
        for lost in [Lost::NoAck, Lost::NoAnswer, Lost::Unknown] {
            let (toggles, r) = tries(ieee, "toggle", lost);
            assert!(r.is_err());
            if toggles != [2] {
                twice.push((ieee == REMOTE, lost, toggles.len()));
            }
            // The same state again is harmless.
            let (on, _) = tries(ieee, "turn_on", lost);
            assert!(
                on.len() > 1 && on.iter().all(|c| *c == 1),
                "{ieee:x} {lost:?} {on:?}"
            );
        }
        assert!(
            tries(ieee, "toggle", Lost::Refused).0.len() > 1,
            "never sent"
        );
    }
    assert_eq!(twice, [], "(sleepy, lost, sent)");
}

/// #535: the coordinator runs another network. What was sent to a device's
/// old address ends, and nothing more goes there, a wish neither.
#[test]
fn a_device_without_an_address_ends_its_requests() {
    let (mut hub, _) = network();
    let t = T0 + 60_000;
    hub.group_create("Hall", Some(1), false, t).unwrap();
    hub.group_create("Attic", Some(2), false, t).unwrap();
    hub.group_add_member(1, &id(LIGHT), 1, t).unwrap();
    assert_eq!(hub.transport.take().len(), 1);
    hub.set_address(LIGHT, None, t);
    assert_eq!(member(&hub, 0), "failed");
    hub.group_add_member(2, &id(LIGHT), 1, t).unwrap();
    let attic = hub.groups_list()[1]["members"][0]["state"].clone();
    assert_eq!(attic, "failed");
    for n in 1..=6 {
        hub.tick(t + n * TIMEOUT);
    }
    assert_eq!(hub.transport.take(), []);
    assert_eq!(hub.device(&id(LIGHT)).unwrap().nwk(), None);
}

/// Any frame that names its IEEE, and its poll, tells the address again.
#[test]
fn a_device_without_an_address_is_found_by_its_ieee() {
    let (mut hub, mut sim) = network();
    let t = T0 + 60_000;
    for ieee in [LIGHT, REMOTE] {
        hub.set_address(ieee, None, t);
    }
    let off = [(
        0,
        TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(false))),
    )];
    let mut report = sim.dev(LIGHT).report(1, 6, None, &off);
    let src = report.src_ieee.take();
    hub.on_aps_indication(report.clone(), t);
    assert_eq!(hub.device(&id(LIGHT)).unwrap().nwk(), None, "whose is it?");
    report.src_ieee = src;
    hub.on_aps_indication(report, t);
    hub.on_child_poll(Some(REMOTE), 0xFFFE, false, t);
    assert_eq!(hub.device(&id(REMOTE)).unwrap().nwk(), None);
    hub.on_child_poll(Some(REMOTE), 0x2002, false, t);
    let nwk = |i| hub.device(&id(i)).unwrap().nwk();
    assert_eq!((nwk(LIGHT), nwk(REMOTE)), (Some(0x2001), Some(0x2002)));
}
