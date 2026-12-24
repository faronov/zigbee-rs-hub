//! Many devices loaded in one call and told of in batches
//! ([`Hub::begin_load`], [`Hub::loaded_events`]): what a client is told is
//! consistent whatever happens before the cursor is through.

use std::collections::BTreeMap;

use super::import::{PLUG, SENSOR, imported, plug, sensor};
use super::*;
use crate::api::{ApiServer, Frame};
use crate::device::{Device, DeviceKind, InterviewStep};
use crate::fingerprint::EndpointFp;
use crate::hub::import::*;
use crate::hub::{device_of_uid, zigbee_id};
use crate::json;
use crate::testutil::sim::Sim;
use crate::zcl::{TypedValue, ZclType};

type Engine = Hub<MockTransport>;

/// A client that takes nothing it cannot place: no event about what it
/// does not know, nothing added twice.
#[derive(Debug, Default, PartialEq)]
struct Client {
    devices: BTreeMap<String, J>,
    entities: BTreeMap<String, J>,
    states: BTreeMap<String, J>,
    groups: BTreeMap<String, J>,
}

fn text(v: &J, k: &str) -> String {
    v[k].as_str()
        .unwrap_or_else(|| panic!("{k}: {v}"))
        .to_string()
}

impl Client {
    fn take(&mut self, frame: &str) {
        let f: J = serde_json::from_str(frame).unwrap();
        let e = &f["event"];
        let what = text(e, "topic");
        match what.as_str() {
            "snapshot" => {
                for (list, key, to) in [
                    ("devices", "id", &mut self.devices),
                    ("entities", "uid", &mut self.entities),
                    ("states", "uid", &mut self.states),
                    ("groups", "id", &mut self.groups),
                ] {
                    for v in e[list].as_array().unwrap() {
                        let id = v[key].as_str().map_or(v[key].to_string(), String::from);
                        assert!(to.insert(id, v.clone()).is_none(), "twice: {v}");
                    }
                }
            }
            "device_added" | "device_updated" => {
                let id = text(&e["device"], "id");
                let known = self.devices.insert(id, e["device"].clone()).is_some();
                assert_eq!(known, what == "device_updated", "{e}");
            }
            "device_removed" => {
                let id = text(e, "id");
                assert!(self.devices.remove(&id).is_some(), "{e}");
                assert!(self.entities.values().all(|x| x["device"] != *id), "{e}");
            }
            "entity_added" | "entity_updated" => {
                let x = &e["entity"];
                assert!(self.devices.contains_key(&text(x, "device")), "{e}");
                let known = self.entities.insert(text(x, "uid"), x.clone()).is_some();
                assert_eq!(known, what == "entity_updated", "{e}");
            }
            "entity_removed" => {
                let uid = text(e, "uid");
                assert!(self.entities.remove(&uid).is_some(), "{e}");
                self.states.remove(&uid);
            }
            "entity_state" => {
                let uid = text(e, "uid");
                assert!(self.entities.contains_key(&uid), "{e}");
                let mut s = e.clone();
                s.as_object_mut().unwrap().remove("topic");
                self.states.insert(uid, s);
            }
            "group_updated" => {
                let g = &e["group"];
                self.groups.insert(g["id"].to_string(), g.clone());
            }
            "group_removed" => {
                assert!(self.groups.remove(&e["group"].to_string()).is_some(), "{e}")
            }
            "resolution_changed" => {
                assert!(self.devices.contains_key(&text(e, "device")), "{e}")
            }
            // Until the next record (the web UI): whatever the step.
            "interview_progress" => {
                let d = self.devices.get_mut(&text(e, "device"));
                d.unwrap_or_else(|| panic!("{e}"))["interview"] = "in_progress".into();
            }
            "device_network" | "before" | "after" | "group_membership" => {}
            _ => panic!("{e}"),
        }
    }
}

/// A subscribed session and its snapshot.
fn subscribe(api: &mut ApiServer, hub: &mut Engine, sid: u64) -> crate::api::SnapshotStream {
    api.connect_as(sid);
    let auth = json!({"type": "auth", "token": "secret"}).to_string();
    api.handle_text(hub, sid, &auth, T0);
    let topics = ["devices", "entities", "groups", "network"];
    let sub = json!({"id": 1, "type": "subscribe", "topics": topics}).to_string();
    match api.handle_text_frames(hub, sid, &sub, T0, None).pop() {
        Some(Frame::Snapshot(s)) => s,
        _ => panic!("no snapshot"),
    }
}

/// A hub with a client that has its snapshot.
struct Net {
    hub: Engine,
    api: ApiServer,
    client: Client,
    frames: Vec<String>,
}

impl Net {
    fn new(hub: Engine) -> Self {
        let mut n = Net {
            hub,
            api: ApiServer::new("hub", "secret"),
            client: Client::default(),
            frames: Vec::new(),
        };
        n.hub.drain_events();
        let snap = subscribe(&mut n.api, &mut n.hub, 1).render(&mut n.hub, T0);
        n.client.take(&snap);
        n
    }

    fn tell(&mut self, events: Vec<HubEvent>) {
        for (sid, f) in self.api.pump_events(&mut self.hub, events) {
            if sid == 1 {
                self.client.take(&f);
                self.frames.push(f);
            }
        }
    }

    /// One batch; `false` once the load is told.
    fn batch(&mut self) -> bool {
        let events = self.hub.loaded_events(16);
        let more = !events.is_empty();
        self.tell(events);
        more
    }

    /// All there is; the client then has what a new one's snapshot has.
    fn finish(&mut self) {
        while self.batch() {}
        let events = self.hub.drain_events();
        self.tell(events);
        let mut new = Client::default();
        let snap = subscribe(&mut self.api, &mut self.hub, 2).render(&mut self.hub, T0);
        new.take(&snap);
        let (a, b) = (&self.client, &new);
        assert_eq!(a.devices, b.devices);
        assert_eq!(a.entities, b.entities);
        assert_eq!(a.states, b.states);
        assert_eq!(a.groups, b.groups);
    }
}

fn id(i: u64) -> String {
    zigbee_id(PLUG + i)
}

fn sources(n: u64) -> Vec<ImportedDevice> {
    (0..n)
        .map(|i| imported(&plug(PLUG + i, 0x5A01 + i as u16)))
        .collect()
}

fn group(g: u64, name: &str, members: &[u64]) -> serde_json::Value {
    let m: Vec<_> = members
        .iter()
        .map(|i| json!({"device": id(*i), "endpoint": 1, "state": "ok"}))
        .collect();
    json!({"id": g, "name": name, "hub_member": false, "members": m, "scenes": []})
}

const ON: &str = r#"{"seen": 5, "lqi": 90, "e": {"1:switch": {"v": true, "c": 1, "r": 1}}}"#;

/// New devices and groups are told exactly as when each was made by
/// itself, in the same order; no more than a batch and a device's events
/// exist at once.
#[test]
fn new_devices_are_told_as_if_each_was_made_alone() {
    let devices = sources(33);
    let groups: Vec<_> = (1..=16).map(|g| group(g, "Desk", &[g, g + 1])).collect();
    let run = |load: bool| {
        let mut n = Net::new(hub_with(&[]));
        n.hub.network_event(json!({"topic": "before"}));
        if load {
            n.hub.begin_load();
        }
        for d in &devices {
            n.hub.import_device(d, IMPORT_VERIFY, T0).unwrap();
        }
        n.hub.zg_merge_groups(&groups, T0);
        if load {
            n.hub.end_load();
        }
        n.hub.network_event(json!({"topic": "after"}));
        // The app's tick may come before anything is told.
        if load {
            n.hub.tick(T0 + 1000);
        }
        n.finish();
        (n.frames, n.hub.events_peak())
    };
    let (alone, all) = run(false);
    let (loaded, peak) = run(true);
    assert!(all > 33 * 5 + 16 * 4, "{all} events");
    assert!(peak < 32, "{peak} events at once");
    assert_eq!(loaded, alone);
}

/// Devices replaced, removed, made and removed again, groups changed: by
/// the load, and by what happens before the cursor reaches them.
#[test]
fn whatever_happens_before_the_cursor_is_one_consistent_story() {
    let devices = sources(20);
    let mut hub = hub_with(&[]);
    hub.import_device(&imported(&sensor()), IMPORT_VERIFY, T0)
        .unwrap();
    // Known with other entities than the load brings.
    for i in [3, 17, 18] {
        let mut d = devices[i].clone();
        d.fp.endpoints[0].in_clusters = vec![0, 3, 0x0402];
        hub.import_device(&d, IMPORT_VERIFY, T0).unwrap();
    }
    hub.zg_merge_groups(&[group(1, "Old", &[3]), group(2, "Gone", &[17])], T0);
    let mut n = Net::new(hub);
    n.hub.begin_load();
    for d in &devices {
        n.hub.import_device(d, IMPORT_VERIFY, T0).unwrap();
    }
    n.hub.forget_device(&zigbee_id(SENSOR));
    // Made and gone within the load.
    n.hub.forget_device(&id(5));
    let groups = [
        group(1, "", &[4]),
        group(3, "New", &[16, 19]),
        group(4, "Brief", &[6]),
    ];
    n.hub.zg_merge_groups(&groups, T0);
    n.hub.end_load();
    n.hub.tick(T0 + 1000);
    assert!(n.batch());
    assert!(!n.client.devices.contains_key(&id(15)), "not reached yet");
    // Not reached: a new device and one the client knows go, one is made
    // again, others change.
    for i in [15, 17, 18] {
        n.hub.forget_device(&id(i));
    }
    n.hub
        .import_device(&devices[18], IMPORT_VERIFY, T0 + 1000)
        .unwrap();
    n.hub.device_mut(&id(16)).unwrap().user_name = Some("Lamp".into());
    n.hub.updated(&id(16));
    n.hub.set_warning(&id(19), "low_battery", true);
    n.hub
        .restore_last_values(&id(19), &serde_json::from_str(ON).unwrap(), T0 + 1000);
    for g in [2, 4] {
        n.hub.group_delete(g, true, T0 + 1000).unwrap();
    }
    // Reached: it goes too.
    n.hub.forget_device(&id(0));
    n.hub.tick(T0 + 2000);
    n.finish();
    let told = |i: u64| n.frames.iter().filter(|f| f.contains(&id(i))).count();
    assert_eq!((told(5), told(15)), (0, 0), "nobody knew them");
    assert_eq!(n.client.devices[&id(16)]["name"], "Lamp");
    assert_eq!(
        n.client.states[&format!("{}:1:switch", id(19))]["state"],
        true
    );
}

/// Events of an earlier input still queued when the load touches their
/// device are part of the same story: added, changed or removed, told once.
#[test]
fn events_queued_before_the_load_are_part_of_the_story() {
    let devices = sources(8);
    let mut hub = hub_with(&[]);
    for d in &devices[..4] {
        hub.import_device(d, IMPORT_VERIFY, T0).unwrap();
    }
    hub.zg_merge_groups(&[group(1, "Desk", &[0])], T0);
    let mut n = Net::new(hub);
    // Not told yet: 0 and 1 go, 2 changes, 4 to 7 are new.
    for i in [0, 1] {
        n.hub.forget_device(&id(i));
    }
    n.hub.updated(&id(2));
    for d in &devices[4..] {
        n.hub.import_device(d, IMPORT_VERIFY, T0).unwrap();
    }
    n.hub.network_event(json!({"topic": "before"}));
    n.hub.begin_load();
    // 1 is back, 2, 4 and 5 go, 6 is another device now.
    n.hub.import_device(&devices[1], IMPORT_VERIFY, T0).unwrap();
    for i in [2, 4, 5] {
        n.hub.forget_device(&id(i));
    }
    let mut other = devices[6].clone();
    other.fp.endpoints[0].in_clusters = vec![0, 3, 0x0402];
    n.hub.import_device(&other, IMPORT_VERIFY, T0).unwrap();
    n.hub.end_load();
    n.finish();
    let told = |i: u64| n.frames.iter().filter(|f| f.contains(&id(i))).count();
    assert_eq!((told(4), told(5)), (0, 0), "nobody knew them");
    assert!(!n.client.devices.contains_key(&id(0)));
}

/// A device of a hundred endpoints: its events are made a batch at a time
/// too, and are those of a device that joined by itself.
#[test]
fn a_device_of_many_endpoints_is_not_told_at_once() {
    let mut d = sources(1).remove(0);
    let ep = d.fp.endpoints[0].clone();
    d.fp.endpoints = (1..=100)
        .map(|i| EndpointFp {
            ep: i,
            ..ep.clone()
        })
        .collect();
    let run = |load: bool| {
        let mut n = Net::new(hub_with(&[]));
        if load {
            n.hub.begin_load();
        }
        n.hub.import_device(&d, IMPORT_VERIFY, T0).unwrap();
        if load {
            n.hub.end_load();
            let events = n.hub.loaded_events(16);
            assert_eq!(events.len(), 16);
            n.tell(events);
        }
        n.finish();
        (n.frames, n.hub.events_peak())
    };
    let (alone, all) = run(false);
    let (loaded, peak) = run(true);
    assert!(all > 200, "{all} events");
    assert!(peak <= 16, "{peak} events at once");
    assert_eq!(loaded, alone);
    // It goes again.
    let mut n = Net::new({
        let mut hub = hub_with(&[]);
        hub.import_device(&d, IMPORT_VERIFY, T0).unwrap();
        hub
    });
    n.hub.begin_load();
    n.hub.forget_device(&id(0));
    n.hub.end_load();
    assert_eq!(n.hub.loaded_events(16).len(), 16);
}

/// What happens to a device while it is being told of, between two batches
/// of its own: removed, removed and made again, given fewer entities by
/// another load, or renamed. Clients take it as one story.
#[test]
fn a_device_changed_while_it_is_told_of_is_one_story() {
    let mut d = sources(1).remove(0);
    let ep = d.fp.endpoints[0].clone();
    let eps = |n: u8| {
        (1..=n)
            .map(|i| EndpointFp {
                ep: i,
                ..ep.clone()
            })
            .collect::<Vec<_>>()
    };
    d.fp.endpoints = eps(40);
    let mut fewer = d.clone();
    fewer.fp.endpoints = eps(20);
    // Batches of four told before, in every part of the story.
    for known in [false, true] {
        for before in [1, 4, 12, 25, 40] {
            for what in 0..4 {
                let mut hub = hub_with(&[]);
                if known {
                    hub.import_device(&fewer, IMPORT_VERIFY, T0).unwrap();
                }
                let mut n = Net::new(hub);
                n.hub.begin_load();
                n.hub.import_device(&d, IMPORT_VERIFY, T0).unwrap();
                n.hub.end_load();
                for _ in 0..before {
                    let events = n.hub.loaded_events(4);
                    n.tell(events);
                }
                match what {
                    0 => n.hub.forget_device(&id(0)),
                    1 => {
                        n.hub.forget_device(&id(0));
                        n.hub.import_device(&fewer, IMPORT_VERIFY, T0).unwrap();
                    }
                    2 => {
                        n.hub.begin_load();
                        n.hub.import_device(&fewer, IMPORT_VERIFY, T0).unwrap();
                        n.hub.end_load();
                    }
                    _ => {
                        n.hub.device_mut(&id(0)).unwrap().user_name = Some("Strip".into());
                        n.hub.updated(&id(0));
                    }
                }
                n.finish();
                assert_eq!(n.client.devices.contains_key(&id(0)), what != 0);
            }
        }
    }
}

/// A load ends an interview clients saw running (or replaces one whose
/// progress is still queued): they are told so by the record that follows
/// the last step.
#[test]
fn an_interview_a_load_ends_does_not_stay_in_progress() {
    let devices = sources(3);
    let mut hub = hub_with(&[]);
    for d in &devices {
        hub.import_device(d, IMPORT_VERIFY, T0).unwrap();
    }
    let mut n = Net::new(hub);
    for i in 0..2 {
        n.hub.device_mut(&id(i)).unwrap().interview = InterviewStep::ActiveEp;
        n.hub.emit(HubEvent::InterviewProgress {
            device: id(i),
            step: "active_ep".into(),
        });
        if i == 0 {
            let events = n.hub.drain_events();
            n.tell(events);
            assert_eq!(n.client.devices[&id(0)]["interview"], "in_progress");
        }
    }
    // Ended by itself, not told of yet; the load only has its last values.
    n.hub.emit(HubEvent::InterviewProgress {
        device: id(2),
        step: "done".into(),
    });
    n.hub.updated(&id(2));
    n.hub.begin_load();
    for d in &devices[..2] {
        n.hub.import_device(d, IMPORT_VERIFY, T0).unwrap();
    }
    let kept = serde_json::from_str(ON).unwrap();
    assert_eq!(n.hub.restore_last_values(&id(2), &kept, T0), 1);
    n.hub.end_load();
    n.finish();
    for i in 0..3 {
        assert_eq!(n.client.devices[&id(i)]["interview"], "imported");
    }
}

/// A stored group read after the start replaces one made meanwhile with
/// its ID, also where the entities are the same.
#[test]
fn a_stored_group_that_replaces_another_is_told() {
    let record = |g: J| g.to_string().into_bytes();
    let mut hub = hub_with(&[]);
    for d in &sources(3) {
        hub.import_device(d, IMPORT_VERIFY, T0).unwrap();
    }
    hub.zg_merge_groups(&[group(1, "Desk", &[0, 1]), group(2, "Hall", &[0])], T0);
    let mut n = Net::new(hub);
    n.hub.begin_load();
    n.hub
        .zg_import("grp/0001", &record(group(1, "Desk", &[0, 2])))
        .unwrap();
    n.hub
        .zg_import("grp/0002", &record(group(2, "Hall", &[0])))
        .unwrap();
    n.hub.end_load();
    n.finish();
    let updated = |g: &str| {
        let f = n.frames.iter().filter(|f| f.contains("group_updated"));
        f.filter(|f| f.contains(g)).count()
    };
    assert_eq!((updated("Desk"), updated("Hall")), (1, 0));
}

/// The groups are complete before anything is told: they have their
/// entities, their members' kept state, and take commands.
#[test]
fn groups_are_complete_before_anything_is_told() {
    let mut n = Net::new(hub_with(&[]));
    n.hub.begin_load();
    for d in &sources(2) {
        n.hub.import_device(d, IMPORT_VERIFY, T0).unwrap();
    }
    n.hub.zg_merge_groups(&[group(1, "Desk", &[0, 1])], T0);
    n.hub
        .restore_last_values(&id(1), &serde_json::from_str(ON).unwrap(), T0);
    n.hub.end_load();
    let uid = "grp:0001:0:switch";
    assert_eq!(n.hub.state_of(uid).unwrap()["state"], true);
    n.hub
        .group_command(uid, "turn_off", &json!({}), T0)
        .unwrap();
    n.finish();
    assert_eq!(n.client.states[uid], n.hub.state_of(uid).unwrap());
}

/// Events that what was told causes wait until the load is told.
#[test]
fn what_the_first_batches_cause_follows_the_load() {
    let mut n = Net::new(hub_with(&[]));
    n.hub.begin_load();
    for d in &sources(12) {
        n.hub.import_device(d, IMPORT_VERIFY, T0).unwrap();
    }
    n.hub.end_load();
    let mut batches = 0;
    while n.batch() {
        batches += 1;
        n.hub.network_event(json!({"topic": "after"}));
    }
    assert!(batches > 2);
    let loaded = n.frames.len();
    n.finish();
    assert!(n.frames[..loaded].iter().all(|f| !f.contains("\"after\"")));
    assert_eq!(n.frames.len(), loaded + batches);
}

/// The hub goes on while a load is told: what a device clients know of
/// does is told with the next batch, as the result of a request; what one
/// they do not know yet does waits for it.
#[test]
fn devices_told_of_already_go_on_meanwhile() {
    let mut n = Net::new(hub_with(&[]));
    n.hub.begin_load();
    for d in &sources(12) {
        n.hub.import_device(d, IMPORT_VERIFY, T0).unwrap();
    }
    n.hub.end_load();
    while !n.client.devices.contains_key(&id(1)) {
        assert!(n.batch());
    }
    let mut sim = Sim::default();
    sim.devices.push(plug(PLUG, 0x5A01));
    // One batch: the devices that were pressed.
    let batch = |n: &mut Net| {
        let events = n.hub.loaded_events(16);
        let known: Vec<_> = n.client.devices.keys().cloned().collect();
        let pressed: Vec<String> = events
            .iter()
            .filter_map(|e| match e {
                HubEvent::EntityEvent { uid, .. } => Some(device_of_uid(uid).to_string()),
                _ => None,
            })
            .collect();
        assert!(pressed.iter().all(|d| known.contains(d)), "{pressed:?}");
        let more = !events.is_empty();
        n.tell(events);
        (more, pressed)
    };
    let press = |i| HubEvent::EntityEvent {
        uid: format!("{}:1:switch", id(i)),
        event_type: "press".into(),
        attributes: Default::default(),
        time: 1.0,
        seen: false,
    };
    for (i, on) in [false, true, false].into_iter().enumerate() {
        let v = TypedValue::new(ZclType::BOOL, crate::zcl::ZclValue::Bool(Some(on)));
        let f = sim.dev(PLUG).report(1, 6, None, &[(0, v)]);
        n.hub.on_aps_indication(f, T0 + 10_000 * (i as u64 + 1));
        n.hub.emit(press(11));
        n.hub.emit(press(0));
        assert_eq!(batch(&mut n), (true, vec![id(0)]));
        let state = &n.client.states[&format!("{}:1:switch", id(0))];
        assert_eq!(state["state"], on);
    }
    assert!(!n.client.devices.contains_key(&id(11)));
    let mut late = 0;
    loop {
        let (more, pressed) = batch(&mut n);
        late += pressed.len();
        if !more {
            break;
        }
    }
    let after = n.hub.drain_events();
    late += after
        .iter()
        .filter(|e| matches!(e, HubEvent::EntityEvent { .. }))
        .count();
    n.tell(after);
    assert_eq!((late, n.client.devices.len()), (3, 12));
}

/// Automations see every report of a device that clients do not know yet:
/// at once, once, in order, as sent by the device; the clients are told how
/// it ended.
#[test]
fn reports_during_a_load_are_shown_at_once() {
    let mut n = Net::new(hub_with(&[]));
    // Queued before the load, of a device it changes.
    n.hub
        .import_device(&sources(1)[0], IMPORT_VERIFY, T0)
        .unwrap();
    let events = n.hub.drain_events();
    n.tell(events);
    let mut sim = Sim::default();
    sim.devices.push(plug(PLUG, 0x5A01));
    sim.devices.push(plug(PLUG + 7, 0x5A08));
    let mut report = |hub: &mut Engine, i: u64, on: bool, t: u64| {
        let v = TypedValue::new(ZclType::BOOL, crate::zcl::ZclValue::Bool(Some(on)));
        let f = sim.dev(PLUG + i).report(1, 6, None, &[(0, v)]);
        hub.on_aps_indication(f, T0 + t * 10_000);
    };
    let shown = |hub: &mut Engine, i: u64| {
        let uid = format!("{}:1:switch", id(i));
        states(&hub.live_events(), &uid)
            .iter()
            .filter(|s| s["pushed"] == true)
            .map(|s| s["state"] == true)
            .collect::<Vec<_>>()
    };
    let press = |i| HubEvent::EntityEvent {
        uid: format!("{}:1:switch", id(i)),
        event_type: "press".into(),
        attributes: Default::default(),
        time: 1.0,
        seen: false,
    };
    report(&mut n.hub, 0, true, 1);
    n.hub.emit(press(0));
    assert!(n.hub.live_events().is_empty(), "no load: they are drained");
    n.hub.begin_load();
    n.hub.touch(&id(0));
    for d in &sources(8)[1..] {
        n.hub.import_device(d, IMPORT_VERIFY, T0).unwrap();
    }
    n.hub.end_load();
    let live = n.hub.live_events();
    let presses = |e: &[HubEvent]| {
        e.iter()
            .filter(|e| matches!(e, HubEvent::EntityEvent { .. }))
            .count()
    };
    assert_eq!(states(&live, &format!("{}:1:switch", id(0))).len(), 1);
    assert_eq!(presses(&live), 1);
    for (t, on) in [true, true, false, true, false].into_iter().enumerate() {
        report(&mut n.hub, 7, on, t as u64 + 2);
        assert_eq!(shown(&mut n.hub, 7), [on]);
        assert!(shown(&mut n.hub, 7).is_empty());
    }
    n.hub.emit(press(7));
    assert_eq!(n.hub.live_events().len(), 1);
    // Told: nothing that was shown comes as new.
    let unseen = |e: &HubEvent| match e {
        HubEvent::EntityState(s) => s["pushed"] == true && s["seen"] != true,
        HubEvent::EntityEvent { seen, .. } => !seen,
        _ => false,
    };
    let mut pressed = 0;
    loop {
        let mut events = n.hub.loaded_events(4);
        let last = events.is_empty();
        if last {
            events = n.hub.drain_events();
        }
        assert!(!events.iter().any(unseen), "{events:?}");
        pressed += presses(&events);
        n.tell(events);
        if last {
            break;
        }
    }
    assert_eq!(pressed, 2, "clients get them, too");
    let state = &n.client.states[&format!("{}:1:switch", id(7))];
    assert_eq!((&state["state"], &state["seen"]), (&json!(false), &J::Null));
    assert!(n.hub.live_events().is_empty());
}

/// However much devices report while clients take nothing, a load queues
/// no more than each entity once; its state is told as it is then, also
/// when the device is loaded again before.
#[test]
fn reports_during_a_load_do_not_pile_up() {
    let mut n = Net::new(hub_with(&[]));
    n.hub.begin_load();
    for d in &sources(12) {
        n.hub.import_device(d, IMPORT_VERIFY, T0).unwrap();
    }
    n.hub.zg_merge_groups(&[group(1, "Desk", &[0, 1])], T0);
    n.hub.end_load();
    while !n.client.devices.contains_key(&id(2)) {
        assert!(n.batch());
    }
    let mut sim = Sim::default();
    for i in 0..2 {
        sim.devices.push(plug(PLUG + i, 0x5A01 + i as u16));
    }
    let mut t = 0;
    let mut reports = |hub: &mut Engine, devs: &[u64]| {
        for _ in 0..50 {
            for &i in devs {
                t += 1;
                let on = t % 4 < 2;
                let v = TypedValue::new(ZclType::BOOL, crate::zcl::ZclValue::Bool(Some(on)));
                let f = sim.dev(PLUG + i).report(1, 6, None, &[(0, v)]);
                hub.on_aps_indication(f, T0 + t * 10_000);
            }
            assert!(!hub.live_events().is_empty());
        }
    };
    reports(&mut n.hub, &[0, 1]);
    assert!(n.hub.events_queued() < 16, "{}", n.hub.events_queued());
    assert!(n.batch() && !n.client.devices.contains_key(&id(11)));
    for i in 0..2 {
        let uid = format!("{}:1:switch", id(i));
        let now = n.hub.entity(&uid).unwrap();
        let now = now.1.state_msg(&id(i), true);
        assert_eq!(n.client.states[&uid]["state"], now["state"]);
    }
    // Changed again, and loaded again before that is told.
    reports(&mut n.hub, &[0, 1]);
    n.hub.begin_load();
    n.hub.touch(&id(0));
    n.hub.end_load();
    loop {
        let events = n.hub.loaded_events(2);
        if events.is_empty() {
            break;
        }
        n.tell(events);
    }
    // More states than a batch takes are left when the rest is told.
    n.hub.begin_load();
    n.hub.touch(&id(0));
    n.hub.end_load();
    reports(&mut n.hub, &[1]);
    loop {
        let events = n.hub.loaded_events(2);
        if events.is_empty() {
            break;
        }
        n.tell(events);
    }
    let events = n.hub.drain_events();
    assert!(events.len() < 4, "{events:?}");
    n.tell(events);
    let mut new = Client::default();
    let snap = subscribe(&mut n.api, &mut n.hub, 2).render(&mut n.hub, T0);
    new.take(&snap);
    assert_eq!(n.client.states, new.states);
}

/// The devices to store are known at once, whatever was told.
#[test]
fn touched_devices_are_known_before_they_are_told() {
    let mut n = Net::new(hub_with(&[]));
    n.hub.begin_load();
    for d in &sources(3) {
        n.hub.import_device(d, IMPORT_VERIFY, T0).unwrap();
    }
    n.hub.zg_merge_groups(&[group(1, "Desk", &[0])], T0);
    n.hub.end_load();
    let touched: Vec<String> = n.hub.take_touched().into_iter().collect();
    assert_eq!(touched, ["grp:0001".to_string(), id(0), id(1), id(2)]);
    n.hub.forget_device(&id(2));
    let touched: Vec<String> = n.hub.take_touched().into_iter().collect();
    assert_eq!(touched, [id(2)], "made and gone, nobody is told");
    n.finish();
}

/// A device that leaves by itself while a load is told, its turn yet to
/// come: gone with the reason, as without the load.
#[test]
fn a_device_that_leaves_during_a_load_says_why() {
    let mut hub = hub_with(&[]);
    for d in &sources(2) {
        hub.import_device(d, IMPORT_VERIFY, T0).unwrap();
    }
    hub.zg_merge_groups(&[group(1, "Desk", &[0, 1])], T0);
    let mut n = Net::new(hub);
    n.hub.begin_load();
    for d in &sources(2) {
        n.hub.import_device(d, IMPORT_RECONFIGURE, T0).unwrap();
    }
    n.hub.end_load();
    assert!(n.hub.leaves_for_good(PLUG + 1, 0x5A02, Some(false)));
    n.hub.leave_for_good(PLUG + 1, 0x5A02, T0);
    n.finish();
    let removed: Vec<J> = n
        .frames
        .iter()
        .map(|f| serde_json::from_str::<J>(f).unwrap()["event"].clone())
        .filter(|e| e["topic"] == "device_removed")
        .collect();
    let gone = json!({"topic": "device_removed", "id": id(1), "reason": "left"});
    assert_eq!(removed, [gone]);
    let members = n.client.groups["1"]["members"].as_array().unwrap().len();
    assert_eq!(members, 1);
}

/// It is back before the load told of it (for clients it only changed): it
/// has what was kept of it.
#[test]
fn a_device_back_during_a_load_has_its_settings() {
    let mut hub = hub_with(&[]);
    hub.kept = Some(Box::new(|id| {
        let kind = DeviceKind::Zigbee { ieee: 0, nwk: 0 };
        let mut d = Device::new(id.into(), kind, 0);
        d.user_name = Some("Desk lamp".into());
        Some(crate::persist::DeviceSnapshot::of(&d))
    }));
    hub.on_device_joined(PLUG, 0x5A01, T0);
    hub.drain_events();
    hub.begin_load();
    hub.device_mut(&id(0)).unwrap().user_name = None;
    hub.emit(HubEvent::DeviceUpdated(id(0)));
    hub.leave_for_good(PLUG, 0x5A01, T0);
    hub.on_device_joined(PLUG, 0x5A09, T0);
    hub.end_load();
    let name = hub.device(&id(0)).unwrap().user_name.as_deref();
    assert_eq!(name, Some("Desk lamp"));
}

/// Kept values put back on a device clients know are told, once.
#[test]
fn restored_values_of_a_known_device_are_told() {
    for load in [false, true] {
        let mut hub = hub_with(&[]);
        hub.import_device(&sources(1)[0], IMPORT_VERIFY, T0)
            .unwrap();
        let mut n = Net::new(hub);
        if load {
            n.hub.begin_load();
        }
        let kept = serde_json::from_str(ON).unwrap();
        assert_eq!(n.hub.restore_last_values(&id(0), &kept, T0), 1);
        if load {
            n.hub.end_load();
        }
        n.finish();
        let states = n.frames.iter().filter(|f| f.contains("\"entity_state\""));
        assert_eq!(states.count(), 1, "{:?}", n.frames);
        assert_eq!(n.client.devices[&id(0)]["lqi"], 90);
        // Again: nothing to put back, nothing to tell.
        n.frames.clear();
        assert_eq!(n.hub.restore_last_values(&id(0), &kept, T0), 0);
        n.finish();
        assert_eq!(n.frames, Vec::<String>::new());
    }
}

/// A snapshot sent piece by piece while devices and groups are loaded:
/// what it left out follows, nothing comes twice.
#[test]
fn a_snapshot_in_progress_and_the_load_make_one_whole() {
    for cut in 0..12 {
        let mut hub = hub_with(&[]);
        for d in &sources(6)[..3] {
            hub.import_device(d, IMPORT_VERIFY, T0).unwrap();
        }
        hub.zg_merge_groups(&[group(1, "Desk", &[0])], T0);
        hub.drain_events();
        let mut n = Net {
            hub,
            api: ApiServer::new("hub", "secret"),
            client: Client::default(),
            frames: Vec::new(),
        };
        let mut snap = subscribe(&mut n.api, &mut n.hub, 1);
        let (mut text, mut pieces) = (String::new(), 0);
        while let Some((piece, _)) = snap.next_piece(&mut n.hub, T0, 1024) {
            text.push_str(&piece);
            if pieces == cut {
                n.hub.begin_load();
                for d in &sources(6)[3..] {
                    n.hub.import_device(d, IMPORT_VERIFY, T0).unwrap();
                }
                n.hub.zg_merge_groups(&[group(2, "New", &[4])], T0);
                n.hub.end_load();
            }
            pieces += 1;
        }
        n.client.take(&text);
        assert!(pieces > 6);
        n.finish();
    }
}

/// A device that shows a new attribute is resolved again only when the
/// caller says so, once for all it showed by then, with the values it had.
#[test]
fn a_device_waits_to_be_resolved_again() {
    let mut hub = hub_with(&[]);
    hub.cfg.resolve_later = true;
    let d = plug(PLUG, 0x5A01);
    hub.import_device(&imported(&d), IMPORT_VERIFY, T0).unwrap();
    let mut sim = Sim::default();
    sim.devices.push(d);
    let of = |hub: &Engine| {
        hub.device(&id(0))
            .unwrap()
            .entity(1, "power_on_behavior")
            .map(|e| e.state.clone())
    };
    for v in [1, 0xFF] {
        let f = sim
            .dev(PLUG)
            .report(1, 6, None, &[(0x4003, TypedValue::uint(ZclType::ENUM8, v))]);
        hub.on_aps_indication(f, T0 + v);
        assert!(hub.resolve_due() && of(&hub).is_none());
    }
    hub.drain_events();
    hub.resolve_next(T0 + 300);
    assert!(!hub.resolve_due());
    assert_eq!(
        states(
            &hub.drain_events(),
            &format!("{}:1:power_on_behavior", id(0))
        )
        .last()
        .unwrap()["state"],
        "previous"
    );
}

/// Each frame is offered as it is made: a client that refuses one gets no
/// further ones, whatever its subscriptions; the others get theirs, and
/// the load is told to its end if all refuse.
#[test]
fn a_refused_frame_is_the_last_one_made_for_its_client() {
    for refusing in [1, 2] {
        let mut hub = hub_with(&[]);
        let mut api = ApiServer::new("hub", "secret");
        for sid in [1, 2] {
            subscribe(&mut api, &mut hub, sid);
            for sub in 2..=8 {
                let m = json!({"id": sub, "type": "subscribe", "topics": ["devices", "entities"]});
                api.handle_text(&mut hub, sid, &m.to_string(), T0);
            }
        }
        hub.begin_load();
        for d in &sources(8) {
            hub.import_device(d, IMPORT_VERIFY, T0).unwrap();
        }
        hub.end_load();
        let (mut offered, mut events) = ([0, 0], 0);
        loop {
            let batch = hub.loaded_events(16);
            if batch.is_empty() {
                break;
            }
            events += batch.len();
            let refused = api.pump_to(&mut hub, batch, &mut |sid, _| {
                offered[sid as usize - 1] += 1;
                sid > refusing
            });
            for sid in refused {
                api.disconnect(sid);
            }
        }
        assert!(events >= 8 * 5);
        let all = if refusing == 1 { events * 8 } else { 1 };
        assert_eq!(offered, [1, all]);
    }
}
