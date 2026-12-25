//! Device removal as Zigbee2MQTT's (`devices/remove`, API 1.6): the device
//! is asked to leave and goes once it confirms; a sleepy device when it
//! wakes up; without an answer it stays (`remove_failed`) until `force`.
//! Also the leaves of a previous short address, and a new device's
//! interview waiting for the trust center's authorization.

use hub_coord::JoinKind;
use serde_json::{Value as J, json};

use super::*;
use crate::api::{ApiServer, SessionId};
use crate::testutil::sim::{Sim, SimDevice};
use crate::transport::{ApsDst, Sent};
use crate::zcl::{TypedValue, ZclType, ZclValue};
use crate::zdo::{LogicalType, cluster::MGMT_LEAVE_REQ, cluster::NODE_DESC_REQ};

const PLUG: u64 = 0x0017880100bb0001;
const REMOTE: u64 = 0x0017880100bb0002;
const IDP: &str = "zb:0017880100bb0001";
const IDR: &str = "zb:0017880100bb0002";
const PLUG_NWK: u16 = 0x4001;
const REMOTE_NWK: u16 = 0x4002;

fn plug() -> SimDevice {
    SimDevice::new(PLUG, PLUG_NWK, LogicalType::Router, true, 0x100B)
        .endpoint(1, 0x0104, 0x0051, &[0x0000, 0x0006], &[])
        .basic("ACME", "Plug", 0x01)
        .attr(
            1,
            6,
            0,
            TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(false))),
        )
}

fn remote() -> SimDevice {
    SimDevice::new(REMOTE, REMOTE_NWK, LogicalType::EndDevice, false, 0x100B)
        .endpoint(1, 0x0104, 0x0820, &[0x0000, 0x0001], &[0x0006])
        .basic("ACME", "Remote", 0x03)
}

/// Both devices joined and interviewed at `T0`; an API session subscribed
/// to `devices`.
fn setup() -> (Hub<MockTransport>, Sim, ApiServer, SessionId) {
    let mut hub = hub_with(&[]);
    let mut sim = Sim::default();
    sim.devices.extend([plug(), remote()]);
    for d in [PLUG, REMOTE] {
        sim.join(&mut hub, d, T0);
    }
    hub.drain_events();
    sim.log.clear();
    let mut api = ApiServer::new("hub", "secret");
    let (s, _) = api.connect();
    api.handle_text(&mut hub, s, r#"{"type": "auth", "token": "secret"}"#, T0);
    let sub = json!({"id": 100, "type": "subscribe", "topics": ["devices"]});
    api.handle_text(&mut hub, s, &sub.to_string(), T0);
    api.pump(&mut hub);
    (hub, sim, api, s)
}

fn send(
    api: &mut ApiServer,
    hub: &mut Hub<MockTransport>,
    s: SessionId,
    body: J,
    now: u64,
) -> Vec<J> {
    api.handle_text(hub, s, &body.to_string(), now)
        .iter()
        .map(|f| serde_json::from_str(f).unwrap())
        .collect()
}

/// What the API sends now: the deferred answers and the `device_removal`
/// events.
fn sent_now(api: &mut ApiServer, hub: &mut Hub<MockTransport>) -> (Vec<J>, Vec<J>) {
    let frames: Vec<J> = api
        .pump(hub)
        .iter()
        .map(|(_, f)| serde_json::from_str::<J>(f).unwrap())
        .collect();
    let answers = frames
        .iter()
        .filter(|f| f["type"] == "result")
        .cloned()
        .collect();
    let outcomes = frames
        .iter()
        .filter(|f| f["event"]["topic"] == "device_removal")
        .map(|f| f["event"].clone())
        .collect();
    (answers, outcomes)
}

fn answers(api: &mut ApiServer, hub: &mut Hub<MockTransport>) -> Vec<J> {
    sent_now(api, hub).0
}

fn leaves(sim: &Sim) -> Vec<(ApsDst, Vec<u8>)> {
    sim.aps()
        .into_iter()
        .filter(|a| a.profile == 0 && a.cluster == MGMT_LEAVE_REQ)
        .map(|a| (a.dst, a.payload.clone()))
        .collect()
}

fn record(hub: &Hub<MockTransport>, id: &str) -> J {
    hub.device_record(hub.device(id).unwrap())
}

fn purged(sim: &Sim, ieee: u64) -> bool {
    sim.log
        .iter()
        .any(|s| matches!(s, Sent::Remove(i) if *i == ieee))
}

fn battery(sim: &mut Sim) -> crate::transport::ApsIndication {
    sim.dev(REMOTE).report(
        1,
        0x0001,
        None,
        &[(0x0021, TypedValue::uint(ZclType::U8, 180))],
    )
}

/// A mains device answers the leave request: removed, the request's
/// answer says so, and so does the event `device_removal`.
#[test]
fn a_mains_device_that_confirms_its_leave_is_removed() {
    let (mut hub, mut sim, mut api, s) = setup();
    let t = T0 + 60_000;
    let r = send(
        &mut api,
        &mut hub,
        s,
        json!({"id": 1, "type": "devices/remove", "device": IDP}),
        t,
    );
    assert!(r.is_empty(), "the answer waits for the device: {r:?}");
    let rec = record(&hub, IDP);
    assert_eq!(rec["removal"], "removing");
    assert_eq!(rec["removal_deadline"], crate::device::ts(t + 15_000));
    sim.run(&mut hub, t);
    let l = leaves(&sim);
    assert_eq!(l.len(), 1);
    assert_eq!(l[0].0, ApsDst::Nwk(PLUG_NWK));
    assert_eq!(
        l[0].1[1..10],
        [&PLUG.to_le_bytes()[..], &[0x00]].concat()[..],
        "rejoin false, children kept"
    );
    assert!(hub.device(IDP).is_none());
    assert!(
        purged(&sim, PLUG),
        "the coordinator purges it after the answer"
    );
    assert_eq!(hub.take_removed(), [PLUG]);
    let (a, ev) = sent_now(&mut api, &mut hub);
    assert_eq!(a.len(), 1, "{a:?}");
    assert_eq!(
        (a[0]["id"].as_u64(), a[0]["success"].as_bool()),
        (Some(1), Some(true))
    );
    assert_eq!(a[0]["result"]["status"], "removed");
    assert_eq!(
        ev,
        [json!({"topic": "device_removal", "device": IDP, "status": "removed"})]
    );
}

/// A sleeping device's leave request waits for it to wake up, first in
/// its queue; the request is answered `removing` at once (`wait` true:
/// with the outcome). It confirms when awake, then it is removed.
#[test]
fn a_sleepy_device_is_removed_when_it_wakes_up() {
    let (mut hub, mut sim, mut api, s) = setup();
    let t = T0 + 120_000; // the remote's awake window after joining is over
    hub.zg_request(
        "bindings/create",
        &json!({"device": IDR, "endpoint": 1, "clusters": [6], "target": {"device": IDP, "endpoint": 1}}),
        t,
    )
    .unwrap();
    let r = send(
        &mut api,
        &mut hub,
        s,
        json!({"id": 2, "type": "devices/remove", "device": IDR}),
        t,
    );
    let deadline = crate::device::ts(t + 3_600_000);
    assert_eq!(
        r[0]["result"],
        json!({"status": "removing", "deadline": deadline}),
        "{r:?}"
    );
    let r = send(
        &mut api,
        &mut hub,
        s,
        json!({"id": 3, "type": "devices/remove", "device": IDR, "wait": true}),
        t,
    );
    assert!(r.is_empty(), "{r:?}");
    sim.run(&mut hub, t);
    assert!(leaves(&sim).is_empty(), "queued while it sleeps");
    let rec = record(&hub, IDR);
    assert_eq!(
        (rec["removal"].as_str(), rec["sleepy"].as_bool()),
        (Some("removing"), Some(true))
    );
    assert_eq!(rec["removal_deadline"], deadline);
    hub.tick(t + 1_800_000);
    assert!(answers(&mut api, &mut hub).is_empty(), "it waits");

    // A button press: awake, the leave request goes first.
    let wake = t + 1_800_000;
    let b = battery(&mut sim);
    hub.on_aps_indication(b, wake);
    let first = hub.transport.sent.iter().find_map(|x| match x {
        Sent::Aps(a) if a.dst == ApsDst::Nwk(REMOTE_NWK) => Some(a.cluster),
        _ => None,
    });
    assert_eq!(first, Some(MGMT_LEAVE_REQ));
    sim.run(&mut hub, wake);
    assert!(hub.device(IDR).is_none());
    assert!(purged(&sim, REMOTE));
    let (a, ev) = sent_now(&mut api, &mut hub);
    assert_eq!(
        (a[0]["id"].as_u64(), a[0]["result"]["status"].as_str()),
        (Some(3), Some("removed"))
    );
    assert_eq!(ev[0]["status"], "removed");
}

/// By default the answer waits only while the leave request is on its
/// way, at most 15 s: an awake sleepy device that does not answer gets
/// `removing` then, and its removal goes on.
#[test]
fn a_default_answer_waits_at_most_15_s() {
    let (mut hub, mut sim, mut api, s) = setup();
    sim.dev(REMOTE).zdo_silent.insert(MGMT_LEAVE_REQ);
    let t = T0 + 2_000; // awake: it just answered its interview
    let r = send(
        &mut api,
        &mut hub,
        s,
        json!({"id": 4, "type": "devices/remove", "device": IDR}),
        t,
    );
    assert!(r.is_empty(), "sent now: it waits: {r:?}");
    sim.run(&mut hub, t);
    assert_eq!(leaves(&sim).len(), 1);
    hub.tick(t + 14_999);
    assert!(answers(&mut api, &mut hub).is_empty());
    hub.tick(t + 15_000);
    let a = answers(&mut api, &mut hub);
    assert_eq!(
        (a[0]["id"].as_u64(), a[0]["result"]["status"].as_str()),
        (Some(4), Some("removing"))
    );
    assert_eq!(a[0]["result"]["deadline"], crate::device::ts(t + 3_600_000));
    assert_eq!(record(&hub, IDR)["removal"], "removing");
}

/// An offline mains device does not answer: within 15 s the device stays
/// with `remove_failed` and the reason, the request fails, the event says
/// so; `force` then removes it at once (the leave request and the
/// coordinator's removal still go out).
#[test]
fn an_offline_device_stays_until_it_is_forced_out() {
    let (mut hub, mut sim, mut api, s) = setup();
    sim.dev(PLUG).responsive = false;
    hub.device_mut(IDP).unwrap().available = false;
    let t = T0 + 60_000;
    send(
        &mut api,
        &mut hub,
        s,
        json!({"id": 5, "type": "devices/remove", "device": IDP}),
        t,
    );
    sim.run(&mut hub, t);
    hub.tick(t + 8_001);
    sim.run(&mut hub, t + 8_001);
    assert_eq!(leaves(&sim).len(), 2, "one more try");
    hub.tick(t + 14_999);
    assert!(answers(&mut api, &mut hub).is_empty());
    hub.tick(t + 15_000);
    let rec = record(&hub, IDP);
    assert_eq!(rec["removal"], "remove_failed");
    assert_eq!(rec["removal_reason"], "no_response");
    assert_eq!(rec["removal_message"], "no answer from the device");
    assert!(!purged(&sim, PLUG));
    let (a, ev) = sent_now(&mut api, &mut hub);
    assert_eq!(
        (a[0]["id"].as_u64(), a[0]["success"].as_bool()),
        (Some(5), Some(false))
    );
    assert_eq!(a[0]["error"]["code"], "remove_failed");
    assert_eq!(
        ev,
        [
            json!({"topic": "device_removal", "device": IDP, "status": "remove_failed", "reason": "no_response", "message": "no answer from the device"})
        ]
    );
    assert!(hub.take_removed().is_empty());

    let r = send(
        &mut api,
        &mut hub,
        s,
        json!({"id": 6, "type": "devices/remove", "device": IDP, "force": true}),
        t + 20_000,
    );
    assert_eq!(r[0]["result"]["status"], "removed", "{r:?}");
    assert!(hub.device(IDP).is_none());
    sim.run(&mut hub, t + 20_000);
    assert_eq!(leaves(&sim).len(), 3, "asked once more, without waiting");
    assert!(purged(&sim, PLUG));
    assert_eq!(hub.take_removed(), [PLUG]);
}

/// A device that refuses to leave: `remove_failed` with the status; when
/// the coordinator later reports it left, the removal completes.
#[test]
fn a_refused_removal_completes_when_the_device_leaves() {
    let (mut hub, mut sim, mut api, s) = setup();
    sim.dev(PLUG).zdo_failing.insert(MGMT_LEAVE_REQ);
    let t = T0 + 60_000;
    send(
        &mut api,
        &mut hub,
        s,
        json!({"id": 7, "type": "devices/remove", "device": IDP}),
        t,
    );
    sim.run(&mut hub, t);
    let rec = record(&hub, IDP);
    assert_eq!(
        (rec["removal"].as_str(), rec["removal_reason"].as_str()),
        (Some("remove_failed"), Some("refused"))
    );
    assert_eq!(
        rec["removal_message"],
        "the device refused to leave (status 0x84 NOT_SUPPORTED)"
    );
    assert_eq!(
        answers(&mut api, &mut hub)[0]["error"]["code"],
        "remove_failed"
    );
    hub.on_leave(PLUG, PLUG_NWK, Some(false), false, false, t + 5_000);
    assert!(hub.device(IDP).is_none());
    assert_eq!(hub.take_removed(), [PLUG]);
}

/// The coordinator reports that a sleepy device left (or aged out of the
/// NCP's child table) before it answered: removed.
#[test]
fn a_leave_or_child_timeout_completes_a_removal() {
    for aged_out in [false, true] {
        let (mut hub, mut sim, mut api, s) = setup();
        let t = T0 + 120_000;
        let r = send(
            &mut api,
            &mut hub,
            s,
            json!({"id": 8, "type": "devices/remove", "device": IDR}),
            t,
        );
        assert_eq!(r[0]["result"]["status"], "removing");
        hub.on_leave(REMOTE, REMOTE_NWK, Some(false), false, aged_out, t + 1_000);
        assert!(hub.device(IDR).is_none(), "aged out {aged_out}");
        sim.run(&mut hub, t + 1_000);
        assert!(purged(&sim, REMOTE));
        let (a, ev) = sent_now(&mut api, &mut hub);
        assert!(a.is_empty(), "answered before: {a:?}");
        assert_eq!(ev[0]["status"], "removed");
    }
}

/// `cancel` ends a removal: the device stays as it was, its queued leave
/// request is dropped, the waiting request is answered `cancelled`.
/// `wait: false` answers at once.
#[test]
fn a_removal_can_be_cancelled() {
    let (mut hub, mut sim, mut api, s) = setup();
    let t = T0 + 120_000;
    let r = send(
        &mut api,
        &mut hub,
        s,
        json!({"id": 9, "type": "devices/remove", "device": IDR, "wait": false}),
        t,
    );
    assert_eq!(
        r[0]["result"],
        json!({"status": "removing", "deadline": crate::device::ts(t + 3_600_000)})
    );
    let r = send(
        &mut api,
        &mut hub,
        s,
        json!({"id": 10, "type": "devices/remove", "device": IDR, "wait": true}),
        t,
    );
    assert!(r.is_empty(), "joins the removal that waits");
    let r = send(
        &mut api,
        &mut hub,
        s,
        json!({"id": 11, "type": "devices/remove", "device": IDR, "cancel": true}),
        t + 1,
    );
    assert_eq!(r[0]["result"]["status"], "cancelled");
    let (a, ev) = sent_now(&mut api, &mut hub);
    assert_eq!(
        (a[0]["id"].as_u64(), a[0]["error"]["code"].as_str()),
        (Some(10), Some("cancelled"))
    );
    assert_eq!(ev[0]["status"], "cancelled");
    assert_eq!(record(&hub, IDR).get("removal"), None);
    let b = battery(&mut sim);
    hub.on_aps_indication(b, t + 60_000);
    sim.run(&mut hub, t + 60_000);
    assert!(leaves(&sim).is_empty());
    assert!(hub.device(IDR).is_some());
    let r = send(
        &mut api,
        &mut hub,
        s,
        json!({"id": 12, "type": "devices/remove", "device": IDR, "cancel": true}),
        t + 60_000,
    );
    assert_eq!(r[0]["error"]["code"], "invalid_value");
}

/// A sleeping device's removal that waits for it ends with `force` at
/// once: the device goes, the request that waited for the outcome is
/// answered `removed`, the leave request queued for it is dropped and one
/// goes out now (its parent holds it for its next poll), the coordinator
/// removes it and its IEEE is remembered as removed. Nothing of the
/// removal is left to fail at its deadline.
#[test]
fn a_waiting_removal_of_a_sleepy_device_can_be_forced() {
    let (mut hub, mut sim, mut api, s) = setup();
    let t = T0 + 120_000;
    let r = send(
        &mut api,
        &mut hub,
        s,
        json!({"id": 13, "type": "devices/remove", "device": IDR, "wait": false}),
        t,
    );
    assert_eq!(r[0]["result"]["status"], "removing", "{r:?}");
    let r = send(
        &mut api,
        &mut hub,
        s,
        json!({"id": 14, "type": "devices/remove", "device": IDR, "wait": true}),
        t,
    );
    assert!(r.is_empty(), "{r:?}");
    sim.run(&mut hub, t);
    assert!(leaves(&sim).is_empty(), "queued while it sleeps");

    let r = send(
        &mut api,
        &mut hub,
        s,
        json!({"id": 15, "type": "devices/remove", "device": IDR, "force": true}),
        t + 1_000,
    );
    assert_eq!(r[0]["result"]["status"], "removed", "{r:?}");
    assert!(hub.device(IDR).is_none());
    let (a, ev) = sent_now(&mut api, &mut hub);
    assert_eq!(
        (
            a.len(),
            a[0]["id"].as_u64(),
            a[0]["result"]["status"].as_str()
        ),
        (1, Some(14), Some("removed")),
        "{a:?}"
    );
    assert_eq!(
        ev,
        [json!({"topic": "device_removal", "device": IDR, "status": "removed"})]
    );
    sim.run(&mut hub, t + 1_000);
    let l = leaves(&sim);
    assert_eq!(l.len(), 1, "one leave request, not the queued one too");
    assert_eq!(l[0].0, ApsDst::Nwk(REMOTE_NWK));
    assert_eq!(
        l[0].1[1..10],
        [&REMOTE.to_le_bytes()[..], &[0x00]].concat()[..],
        "rejoin false"
    );
    assert!(purged(&sim, REMOTE));
    assert_eq!(hub.take_removed(), [REMOTE]);

    hub.tick(t + 3_600_000);
    sim.run(&mut hub, t + 3_600_000);
    assert_eq!(leaves(&sim).len(), 1);
    assert_eq!(sent_now(&mut api, &mut hub), (vec![], vec![]));
}

/// A sleepy device is reset and paired again while its removal still waits
/// for it to wake up: the pairing ends the removal, the leave request that
/// waited does not go to the device paired again. A rejoin is no pairing:
/// the removal stays.
#[test]
fn a_new_pairing_ends_a_waiting_removal() {
    for kind in [JoinKind::Association, JoinKind::SecuredRejoin] {
        let paired = kind == JoinKind::Association;
        let (mut hub, mut sim, mut api, s) = setup();
        let t = T0 + 120_000;
        let r = send(
            &mut api,
            &mut hub,
            s,
            json!({"id": 13, "type": "devices/remove", "device": IDR, "wait": false}),
            t,
        );
        assert_eq!(r[0]["result"]["status"], "removing", "{r:?}");
        sent_now(&mut api, &mut hub);
        sim.run(&mut hub, t);
        assert!(leaves(&sim).is_empty(), "queued while it sleeps");

        hub.on_join(REMOTE, REMOTE_NWK, kind, t + 60_000);
        sim.run(&mut hub, t + 60_000);
        assert_eq!(leaves(&sim).is_empty(), paired, "{kind:?}");
        assert_eq!(hub.device(IDR).is_some(), paired, "{kind:?}");
        let status = if paired { "cancelled" } else { "removed" };
        let (_, ev) = sent_now(&mut api, &mut hub);
        assert!(
            ev.contains(&json!({"topic": "device_removal", "device": IDR, "status": status})),
            "{ev:?}"
        );
        if paired {
            assert!(record(&hub, IDR).get("removal").is_none_or(J::is_null));
            hub.tick(t + 7_200_000);
            sim.run(&mut hub, t + 7_200_000);
            assert!(leaves(&sim).is_empty());
            assert!(!purged(&sim, REMOTE));
        }
    }
}

/// Forgotten with an Add Group waiting for it to wake up, by its own leave
/// or by `devices/remove`, a device is in no group and has nothing in
/// flight: made again, the same request reaches it. A group being deleted
/// goes with its last member.
#[test]
fn a_forgotten_device_leaves_no_group_request_behind() {
    const SLEEPER: u64 = 0x0017880100bb0003;
    let id = crate::hub::zigbee_id(SLEEPER);
    let sleeper = SimDevice::new(SLEEPER, 0x4003, LogicalType::EndDevice, false, 0x100B)
        .endpoint(1, 0x0104, 0x0100, &[0x0000, 0x0004, 0x0006], &[])
        .basic("ACME", "Lamp", 0x03);
    for own in [true, false] {
        let (mut hub, mut sim, _api, _s) = setup();
        sim.devices.push(sleeper.clone());
        sim.join(&mut hub, SLEEPER, T0);
        let t = T0 + 120_000;
        hub.group_create("A", Some(1), false, t).unwrap();
        hub.group_create("B", Some(2), false, t).unwrap();
        for g in [1, 2] {
            hub.group_add_member(g, &id, 1, t).unwrap();
        }
        hub.group_delete(2, false, t).unwrap();
        assert_eq!(hub.groups_list().len(), 2, "asleep: it waits");
        if own {
            assert!(hub.leaves_for_good(SLEEPER, 0x4003, Some(false)));
            hub.leave_for_good(SLEEPER, 0x4003, t);
        } else {
            hub.remove_device(&id, true, t).unwrap();
        }
        let groups = hub.groups_list();
        assert_eq!(
            (groups.len(), &groups[0]["members"]),
            (1, &json!([])),
            "own {own}"
        );
        sim.join(&mut hub, SLEEPER, t + 1_000);
        hub.group_add_member(1, &id, 1, t + 2_000).unwrap();
        sim.run(&mut hub, t + 2_000);
        assert_eq!(
            hub.groups_list()[0]["members"][0]["state"],
            "ok",
            "own {own}"
        );
    }
}

/// A device a cancelled removal had asked to leave does not leave by
/// itself, until it joins again; one asked nothing (its request was still
/// queued) does.
#[test]
fn a_leave_the_hub_asked_for_is_not_the_devices_own() {
    let (mut hub, mut sim, mut api, s) = setup();
    let t = T0 + 120_000;
    let mut cancelled = |hub: &mut Hub<MockTransport>, id: &str| {
        for req in [json!({"wait": false}), json!({"cancel": true})] {
            let mut r = json!({"id": 1, "type": "devices/remove", "device": id});
            r.as_object_mut()
                .unwrap()
                .extend(req.as_object().unwrap().clone());
            send(&mut api, hub, s, r, t);
        }
    };
    assert!(hub.leaves_for_good(PLUG, PLUG_NWK, Some(false)));
    cancelled(&mut hub, IDP);
    cancelled(&mut hub, IDR);
    assert!(!hub.leaves_for_good(PLUG, PLUG_NWK, Some(false)), "asked");
    assert!(
        hub.leaves_for_good(REMOTE, REMOTE_NWK, Some(false)),
        "asleep: never sent"
    );
    sim.run(&mut hub, t);
    hub.on_join(PLUG, PLUG_NWK, JoinKind::Association, t + 1_000);
    assert!(
        hub.leaves_for_good(PLUG, PLUG_NWK, Some(false)),
        "joined again"
    );
}

/// A leave reported for a short address the device no longer has (it
/// rejoined under a new one, the report of the old one came after) leaves
/// it available; a leave of its current address does not. A rejoin makes
/// a device available again, whatever made it unavailable.
#[test]
fn a_leave_of_a_previous_address_does_not_make_a_rejoined_device_unavailable() {
    let (mut hub, _sim, _api, _s) = setup();
    let t = T0 + 60_000;
    hub.on_join(REMOTE, 0x5555, JoinKind::SecuredRejoin, t);
    hub.on_leave(REMOTE, REMOTE_NWK, Some(false), false, false, t + 500);
    let d = hub.device(IDR).unwrap();
    assert!(d.available && !d.left);
    let log = hub.network_events();
    let last = log.as_array().unwrap().last().unwrap().clone();
    assert_eq!(
        (last["event"].as_str(), last["nwk"].as_u64()),
        (Some("left"), Some(u64::from(REMOTE_NWK))),
        "logged"
    );
    hub.on_leave(REMOTE, 0x5555, Some(false), false, false, t + 1_000);
    assert_eq!(record(&hub, IDR)["unavailable_reason"], "left");

    // Silent past its availability timeout, then a rejoin: available.
    let late = t + 26 * 3_600_000;
    hub.on_aps_indication(
        SimDevice::new(REMOTE, 0x5555, LogicalType::EndDevice, false, 0).ind(
            1,
            0x0104,
            0x0001,
            vec![0x18, 1, 0x0A],
        ),
        t + 2_000,
    );
    hub.tick(late);
    assert_eq!(record(&hub, IDR)["unavailable_reason"], "timeout");
    hub.on_join(REMOTE, 0x5556, JoinKind::TcRejoin, late + 1_000);
    let rec = record(&hub, IDR);
    assert_eq!(
        (rec["available"].as_bool(), rec.get("unavailable_reason")),
        (Some(true), None)
    );
}

fn node_descs(hub: &Hub<MockTransport>, nwk: u16) -> usize {
    hub.transport
        .sent
        .iter()
        .filter(|s| matches!(s, Sent::Aps(a) if a.cluster == NODE_DESC_REQ && a.dst == ApsDst::Nwk(nwk)))
        .count()
}

/// With a backend that reports authorizations (ZRHP), a new device's
/// interview starts when the trust center authorizes it, when it
/// announces itself, or 5 s after its join (an older NCP); a secured
/// rejoin is authorized already.
#[test]
fn a_new_device_is_interviewed_once_authorized() {
    let mut hub = hub_with(&[]);
    hub.cfg.authorize_wait_ms = Some(5_000);
    hub.on_join(PLUG, PLUG_NWK, JoinKind::Association, T0);
    assert!(hub.device(IDP).is_some(), "listed at once");
    assert_eq!(
        hub.device_record(hub.device(IDP).unwrap())["interview"],
        "in_progress"
    );
    hub.tick(T0 + 4_000);
    assert_eq!(node_descs(&hub, PLUG_NWK), 0);
    hub.on_authorized(PLUG, PLUG_NWK, T0 + 4_500);
    assert_eq!(node_descs(&hub, PLUG_NWK), 1);
    hub.on_authorized(PLUG, PLUG_NWK, T0 + 4_600);
    hub.tick(T0 + 10_000);
    assert_eq!(node_descs(&hub, PLUG_NWK), 1, "once");

    // No authorization (an NCP before 0.1.5): after 5 s.
    hub.on_join(REMOTE, REMOTE_NWK, JoinKind::TcRejoin, T0);
    hub.tick(T0 + 4_999);
    assert_eq!(node_descs(&hub, REMOTE_NWK), 0);
    hub.tick(T0 + 5_000);
    assert_eq!(node_descs(&hub, REMOTE_NWK), 1);

    // Its announcement.
    let (a, an) = (0x0017880100bb0003, 0x4003);
    hub.on_join(a, an, JoinKind::Association, T0);
    let annce = crate::zdo::device_annce(1, an, a, 0x80);
    hub.on_aps_indication(
        SimDevice::new(a, an, LogicalType::EndDevice, false, 0).ind(0, 0, 0x0013, annce),
        T0 + 300,
    );
    assert_eq!(node_descs(&hub, an), 1);

    // A secured rejoin of a device the hub does not know.
    let (b, bn) = (0x0017880100bb0004, 0x4004);
    hub.on_join(b, bn, JoinKind::SecuredRejoin, T0);
    assert_eq!(node_descs(&hub, bn), 1);
}
