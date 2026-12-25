//! WebSocket API flows over the engine (no socket: text frames in, text
//! frames out).

use serde_json::{Value as J, json};

use super::*;
use crate::gp::types::GpRequest;
use crate::scenarios::{T0, golden_cbor, hub_with};
use crate::testutil::sim::{Sim, SimDevice};
use crate::transport::MockTransport;
use crate::zcl::{TypedValue, ZclType, ZclValue};
use crate::zdo::LogicalType;

fn parse(frames: &[String]) -> Vec<J> {
    frames
        .iter()
        .map(|f| serde_json::from_str(f).unwrap())
        .collect()
}

fn call(api: &mut ApiServer, hub: &mut Hub<MockTransport>, s: SessionId, id: u64, body: J) -> J {
    let mut req = body;
    req["id"] = id.into();
    let out = parse(&api.handle_text(hub, s, &req.to_string(), T0 + 10_000));
    assert_eq!(out.len(), 1, "{out:?}");
    assert_eq!(out[0]["id"], id);
    out[0].clone()
}

fn light() -> SimDevice {
    SimDevice::new(
        0x0017880100aabbcc,
        0x2001,
        LogicalType::Router,
        true,
        0x100B,
    )
    .endpoint(11, 0x0104, 0x0101, &[0x0000, 0x0003, 0x0006, 0x0008], &[])
    .basic("ACME", "Dimmer", 0x01)
    .attr(
        11,
        0x0006,
        0x0000,
        TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(false))),
    )
    .attr(11, 0x0008, 0x0000, TypedValue::uint(ZclType::U8, 10))
}

#[test]
#[cfg(not(feature = "advanced"))]
fn basic_image_refuses_manual_console_without_sending_to_devices() {
    let mut hub = hub_with(&[]);
    let mut api = ApiServer::new("basic", "secret");
    let (s, _) = api.connect();
    api.handle_text(&mut hub, s, r#"{"type":"auth","token":"secret"}"#, T0);
    for (n, kind) in [
        "zcl/read",
        "zcl/write",
        "zcl/configure_reporting",
        "zcl/read_reporting",
        "zcl/discover",
        "zcl/command",
        "tuya/send",
    ]
    .into_iter()
    .enumerate()
    {
        let response = call(&mut api, &mut hub, s, n as u64, json!({"type": kind}));
        assert_eq!(
            response["error"]["code"], "unsupported",
            "{kind}: {response}"
        );
    }
    let response = call(
        &mut api,
        &mut hub,
        s,
        20,
        json!({"type":"subscribe","topics":["frames"]}),
    );
    assert_eq!(response["error"]["code"], "unsupported");
    let info = call(&mut api, &mut hub, s, 21, json!({"type":"hub/info"}));
    assert_eq!(info["result"]["advanced"], false);
    assert!(hub.transport.sent.is_empty());
}

fn dimmer(ieee: u64, nwk: u16) -> SimDevice {
    SimDevice::new(ieee, nwk, LogicalType::Router, true, 0x100B)
        .endpoint(11, 0x0104, 0x0101, &[0x0000, 0x0003, 0x0006, 0x0008], &[])
        .basic("ACME", "Dimmer", 0x01)
}

/// A hub with two joined dimmers, an authenticated session and the frames
/// of a subscription to every snapshot topic.
fn subscribed() -> (Hub<MockTransport>, ApiServer, Vec<Frame>) {
    let mut hub = hub_with(&[]);
    let mut sim = Sim::default();
    for (ieee, nwk) in [(0x0017880100aabbcc, 0x2001), (0x0017880100aabbcd, 0x2002)] {
        sim.devices.push(dimmer(ieee, nwk));
        sim.join(&mut hub, ieee, T0);
    }
    let mut api = ApiServer::new("hub", "secret");
    let (s, _) = api.connect();
    api.handle_text(&mut hub, s, r#"{"type":"auth","token":"secret"}"#, T0);
    let sub =
        r#"{"id":5,"type":"subscribe","topics":["devices","entities","groups","gp","network"]}"#;
    let frames = api.handle_text_frames(&mut hub, s, sub, T0, None);
    (hub, api, frames)
}

/// A bulk upload's payload stays in the frame; only a request whose
/// top-level `type` is the bulk one, with the payload at its top level and
/// without escapes, is taken that way.
#[test]
fn a_bulk_upload_is_taken_from_its_top_level() {
    let ty = "catalog/upload_chunk";
    let t = r#"{"id":3,"type":"catalog/upload_chunk","target":"data","offset":0, "data" : "QUJD","size":3}"#;
    let (head, data) = Head::bulk(t, ty, "data").unwrap();
    assert_eq!((head.id, head.ty.as_str(), data), (3, ty, "QUJD"));
    assert_eq!(head.v["offset"], 0);
    for other in [
        r#"{"id":3,"type":"hub/info","note":"catalog/upload_chunk","data":"QUJD"}"#,
        r#"{"id":3,"type":"catalog/upload_chunk","meta":{"data":"QUJD"},"data":"QUJE"}"#,
        r#"{"id":3,"type":"catalog/upload_chunk","data":"QU\u004aD"}"#,
        r#"{"id":3,"type":"catalog/upload_chunk","data":3}"#,
        r#"{"type":"catalog/upload_chunk","data":"QUJD"}"#,
        // A nested `data` next to an empty top-level one: the parsed path
        // (which sees "") takes it, not the nested payload.
        r#"{"id":1,"type":"catalog/upload_chunk","m":{"data":"QUJD"},"data":""}"#,
        r#"{"id":1,"type":"catalog/upload_chunk","m":{"data":"QUJD"},"d\u0061ta":""}"#,
        r#"{"id":1,"type":"catalog/upload_chunk","m":{"data":"QUJD"}}"#,
        r#"{"id":1,"type":"catalog/upload_chunk","data":"QUJD","data":""}"#,
        r#"{"id":1,"type":"catalog\/upload_chunk","data":"QUJD"}"#,
    ] {
        assert_eq!(Head::bulk(other, ty, "data"), None, "{other}");
    }
    // An empty top-level payload alone is what it says.
    let (head, data) = Head::bulk(
        r#"{"id":5,"type":"catalog/upload_chunk","data":""}"#,
        ty,
        "data",
    )
    .unwrap();
    assert_eq!((head.id, data), (5, ""));
}

/// A frame's head: `id` and `type` from its top level, whatever the
/// encoding; a frame that is not a request answers `invalid_format` with
/// its `id` when it has one.
#[test]
fn a_request_head_is_read_from_the_top_level() {
    for t in [
        r#"{"id":2,"type":"groups/list"}"#,
        r#"{ "type" : "groups\/list", "id" : 2, "x" : {"type": "hub/info"} }"#,
        r#"{"note":"hub/info","id":2,"type":"\u0067roups/list"}"#,
    ] {
        let h = Head::parse(t).unwrap();
        assert_eq!((h.id, h.ty.as_str()), (2, "groups/list"), "{t}");
    }
    let err = |t: &str| {
        let ServerMessage::Result { id, error, .. } = Head::parse(t).unwrap_err() else {
            panic!("{t}")
        };
        (id, error.unwrap().code)
    };
    assert_eq!(err(r#"{"id":4}"#), (4, "invalid_format".into()));
    assert_eq!(err(r#"{"id":4,"type":7}"#), (4, "invalid_format".into()));
    assert_eq!(err(r#"{"type":"hub/info"}"#), (0, "invalid_format".into()));
    assert_eq!(err("[1]"), (0, "invalid_format".into()));
    assert_eq!(err("{"), (0, "invalid_format".into()));
}

/// A request nesting deeper than `MAX_JSON_DEPTH` is refused before the
/// parser recurses into it (a level of the app thread's stack each: 70
/// of them, in a frame of 150 bytes, ran past the end of the lite
/// edition's); brackets in strings, escaped quotes included, count for
/// nothing.
#[test]
fn a_request_nesting_too_deep_is_refused_unparsed() {
    let nested = |n: usize| {
        format!(
            r#"{{"id":1,"type":"x","a":{}1{}}}"#,
            "[".repeat(n),
            "]".repeat(n)
        )
    };
    assert!(Head::parse(&nested(MAX_JSON_DEPTH - 1)).is_ok());
    for n in [MAX_JSON_DEPTH, 70, 10_000] {
        let ServerMessage::Result { id, error, .. } = Head::parse(&nested(n)).unwrap_err() else {
            panic!("{n}")
        };
        let e = error.unwrap();
        assert_eq!((id, e.code.as_str()), (0, "invalid_format"), "{n}");
        assert!(e.message.contains("nest more than"), "{}", e.message);
    }
    let strings = format!(
        r#"{{"id":1,"type":"x","s":"{}\"{}","t":"]]]"}}"#,
        "[".repeat(40),
        "{".repeat(40)
    );
    assert!(Head::parse(&strings).is_ok());
    assert!(json_nests_within(br#"{"a":"\"}"#, 1));
    assert!(!json_nests_within(br#"{"a":"\\",[[]]}"#, 2));
}

/// A session holds at most `MAX_SUBSCRIPTIONS`: another one is refused
/// without a snapshot; subscribing again under a held ID replaces that
/// one, and an unsubscription makes room.
#[test]
fn a_session_holds_a_bounded_number_of_subscriptions() {
    let (mut hub, mut api, _) = subscribed();
    let s = 1;
    let sub = |api: &mut ApiServer, hub: &mut Hub<MockTransport>, id: u64| {
        let req = json!({"id": id, "type": "subscribe", "topics": ["devices"]}).to_string();
        parse(&api.handle_text(hub, s, &req, T0))
    };
    for id in 6..5 + MAX_SUBSCRIPTIONS as u64 {
        let out = sub(&mut api, &mut hub, id);
        assert_eq!(
            (out.len(), &out[0]["success"]),
            (2, &json!(true)),
            "{out:?}"
        );
    }
    let out = sub(&mut api, &mut hub, 100);
    assert_eq!(out.len(), 1, "no snapshot: {out:?}");
    assert_eq!(out[0]["error"]["code"], "no_space", "{out:?}");
    let out = sub(&mut api, &mut hub, 5);
    assert_eq!(
        (out.len(), &out[0]["success"]),
        (2, &json!(true)),
        "a held ID: {out:?}"
    );
    let r = call(
        &mut api,
        &mut hub,
        s,
        7,
        json!({"type": "unsubscribe", "subscription": 6}),
    );
    assert_eq!(r["success"], true, "{r}");
    let out = sub(&mut api, &mut hub, 100);
    assert_eq!(
        (out.len(), &out[0]["success"]),
        (2, &json!(true)),
        "{out:?}"
    );
}

#[test]
fn snapshot_pieces_concatenate_to_the_whole_message() {
    let (mut hub, _api, mut frames) = subscribed();
    assert_eq!(frames.len(), 2);
    let Frame::Snapshot(snap) = frames.pop().unwrap() else {
        panic!("no snapshot frame")
    };
    let whole = snap.clone().render(&mut hub, T0);
    let v: J = serde_json::from_str(&whole).unwrap();
    assert_eq!(v["event"]["topic"], "snapshot");
    assert_eq!(v["event"]["devices"].as_array().unwrap().len(), 2);
    assert!(!v["event"]["entities"].as_array().unwrap().is_empty());
    for size in [1, 64, 700, 1 << 20] {
        let mut snap = snap.clone();
        let mut pieces = Vec::new();
        while let Some(p) = snap.next_piece(&mut hub, T0, size) {
            pieces.push(p);
        }
        assert!(
            pieces.iter().rev().skip(1).all(|(_, last)| !last),
            "size {size}"
        );
        assert!(pieces.last().unwrap().1, "size {size}");
        let text: String = pieces.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(text, whole, "size {size}");
        if size <= 700 {
            assert!(pieces.len() > 2, "size {size}: {} pieces", pieces.len());
        }
    }
}

#[test]
fn a_device_removed_while_its_snapshot_is_sent_leaves_valid_json() {
    let (mut hub, _api, mut frames) = subscribed();
    let Frame::Snapshot(mut snap) = frames.pop().unwrap() else {
        panic!("no snapshot frame")
    };
    let (mut text, last) = snap.next_piece(&mut hub, T0, 1).unwrap();
    assert!(!last);
    let ids: Vec<String> = hub.devices().map(|d| d.id.clone()).collect();
    hub.remove_device(&ids[1], true, T0).unwrap();
    while let Some((piece, _)) = snap.next_piece(&mut hub, T0, 64) {
        text.push_str(&piece);
    }
    let v: J = serde_json::from_str(&text).unwrap();
    let devices = v["event"]["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0]["id"], ids[0].as_str());
}

/// So are groups and bindings: each once, as it is when its turn comes.
#[test]
fn a_held_session_is_told_a_group_once() {
    let (mut hub, mut api, _) = subscribed();
    let s = *api.sessions.keys().next().unwrap();
    let m = r#"{"id":70,"type":"subscribe","topics":["groups"]}"#;
    api.handle_text(&mut hub, s, m, T0);
    for g in [1, 2] {
        hub.group_create("Room", Some(g), false, T0).unwrap();
    }
    hub.drain_events();
    api.hold(s);
    let d = hub.devices().next().unwrap().id.clone();
    for name in ["Hall", "Attic"] {
        hub.group_update(1, Some(name), None, T0).unwrap();
        hub.emit(HubEvent::BindingsUpdated(d.clone()));
        hub.emit(HubEvent::GroupUpdated(2));
    }
    hub.group_delete(2, true, T0).unwrap();
    let events = hub.drain_events();
    let group_events = |f: Vec<String>| -> Vec<J> {
        let all = f.iter().map(|f| f.parse::<J>().unwrap());
        all.filter(|f| f["id"] == 70)
            .map(|f| f["event"].clone())
            .collect()
    };
    let told = api.pump_events(&mut hub, events);
    let told = group_events(told.into_iter().map(|(_, f)| f).collect());
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0]["topic"], "group_removed");
    let mut owed = Vec::new();
    while let Some(frames) = api.owed(&mut hub, s) {
        owed.extend(frames);
    }
    let owed = group_events(owed);
    let topics: Vec<_> = owed.iter().map(|e| e["topic"].as_str().unwrap()).collect();
    assert_eq!(topics, ["group_updated", "bindings_updated"]);
    assert_eq!(owed[0]["group"]["name"], "Attic");
}

/// A session that is held is told each changed state and record once, as
/// they are when its turn comes, and nothing of what is gone; everything else
/// goes to it as it comes, and all events to the others.
#[test]
fn a_held_session_is_told_the_outcome() {
    let (mut hub, mut api, _) = subscribed();
    let first = *api.sessions.keys().next().unwrap();
    let (s, _) = api.connect();
    api.handle_text(&mut hub, s, r#"{"type":"auth","token":"secret"}"#, T0);
    for id in [1, 2] {
        let m = json!({"id": id, "type": "subscribe", "topics": ["devices", "entities", "events"]});
        api.handle_text(&mut hub, s, &m.to_string(), T0);
    }
    hub.drain_events();
    let ids: Vec<String> = hub.devices().map(|d| d.id.clone()).collect();
    let uids: Vec<String> = hub.devices().map(|d| d.uid(0)).collect();
    let uid = |d: &str| uids.iter().find(|u| u.starts_with(d)).unwrap().clone();
    let topics = |f: &[(SessionId, String)], of: SessionId| -> Vec<String> {
        let own = f.iter().filter(|(x, _)| *x == of);
        own.map(|(_, f)| {
            f.parse::<J>().unwrap()["event"]["topic"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect()
    };
    let changes = |hub: &mut Hub<MockTransport>, names: &[&str]| {
        for name in names {
            for d in &ids {
                let Some(dev) = hub.devices.get_mut(d) else {
                    continue;
                };
                dev.user_name = Some((*name).into());
                hub.emit(HubEvent::DeviceUpdated(d.clone()));
                hub.publish_state(&uid(d));
            }
        }
        hub.emit(HubEvent::EntityEvent {
            uid: uid(&ids[0]),
            event_type: "press".into(),
            attributes: Default::default(),
            time: 1.0,
            seen: false,
        });
        hub.drain_events()
    };
    api.hold(s);
    assert!(api.is_held(s) && !api.is_held(first));
    let events = changes(&mut hub, &["one", "two", "three"]);
    let told = api.pump_events(&mut hub, events);
    // Both of its subscriptions.
    assert_eq!(topics(&told, s), ["entity_event", "entity_event"]);
    let others = topics(&told, first);
    assert_eq!(others.iter().filter(|t| *t == "device_updated").count(), 6);
    assert_eq!(others.iter().filter(|t| *t == "entity_state").count(), 6);
    hub.remove_device(&ids[1], true, T0).unwrap();
    let events = hub.drain_events();
    let gone = topics(&api.pump_events(&mut hub, events), s);
    assert_eq!(gone.last().unwrap(), "device_removed");
    let mut owed = Vec::new();
    while let Some(frames) = api.owed(&mut hub, s) {
        // None for what is gone.
        assert!(
            api.is_held(s) && matches!(frames.len(), 0 | 2),
            "{frames:?}"
        );
        owed.extend(frames);
    }
    assert!(!api.is_held(s));
    let owed = parse(&owed);
    let what: Vec<_> = owed
        .iter()
        .map(|f| (f["id"].as_u64(), f["event"]["topic"].as_str().unwrap()))
        .collect();
    let (d, e) = ("device_updated", "entity_state");
    assert_eq!(
        what,
        [(Some(1), d), (Some(2), d), (Some(1), e), (Some(2), e)]
    );
    assert_eq!(owed[0]["event"]["device"]["name"], "three");
    assert_eq!(owed[2]["event"]["uid"], uid(&ids[0]).as_str());
    assert!(owed[2]["event"].get("seen").is_none());
    // As before.
    let events = changes(&mut hub, &["four"]);
    let told = api.pump_events(&mut hub, events);
    assert!(
        topics(&told, s)
            .iter()
            .filter(|t| *t == "entity_state")
            .count()
            >= 2
    );
}

/// The keys of a snapshot's `event` object in order, duplicates kept
/// (`serde_json::Value` keeps only the last of a duplicated key).
fn event_keys(text: &str) -> Vec<String> {
    use serde::de::{Deserializer, IgnoredAny, MapAccess, Visitor};
    struct Keys(Vec<String>);
    impl<'de> serde::Deserialize<'de> for Keys {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct V;
            impl<'de> Visitor<'de> for V {
                type Value = Keys;
                fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                    f.write_str("an object")
                }
                fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<Keys, A::Error> {
                    let mut keys = Vec::new();
                    while let Some(k) = m.next_key::<String>()? {
                        m.next_value::<IgnoredAny>()?;
                        keys.push(k);
                    }
                    Ok(Keys(keys))
                }
            }
            d.deserialize_map(V)
        }
    }
    #[derive(serde::Deserialize)]
    struct Msg {
        event: Keys,
    }
    serde_json::from_str::<Msg>(text).unwrap().event.0
}

#[test]
fn snapshot_of_groups_and_gp_has_each_topics_bindings_once() {
    let mut hub = hub_with(&["gp-zigbee-rs-switch"]);
    let mut api = ApiServer::new("hub", "t");
    let (s, _) = api.connect();
    api.handle_text(&mut hub, s, r#"{"type": "auth", "token": "t"}"#, T0);
    let mut sim = Sim::default();
    sim.devices.push(light());
    sim.join(&mut hub, 0x0017880100aabbcc, T0);
    let gpd = crate::gp::types::GpdId::SrcId(0x00F4_0003);
    let record = crate::gp::types::GpSinkRecord {
        gpd_id: gpd,
        device_id: 2,
        communication_mode: 2,
        group: 0x0B84,
        assigned_alias: 0xFFFF,
        flags: 0,
        security_level: 0,
        key_type: 0,
        key: None,
        frame_counter: 1,
        groupcast_radius: 0,
    };
    let ev = crate::gp::types::GpEvent::Commissioned {
        gpd_id: gpd,
        device_id: 0x02,
        flags: 0,
        record,
    };
    hub.on_gp_event(ev, T0);
    let r = call(
        &mut api,
        &mut hub,
        s,
        1,
        json!({"type": "gp/bindings/create", "gpd": "gp:00f40003", "trigger": {"command_id": 0x22},
               "target": {"device": "zb:0017880100aabbcc", "endpoint": 11},
               "action": {"cluster": 6, "command": 2, "payload": {"mode": "fixed", "bytes": []}}, "executor": "hub"}),
    );
    assert_eq!(r["result"]["state"], "active", "{r}");
    hub.zg_request(
        "bindings/create",
        &json!({"device": "zb:0017880100aabbcc", "endpoint": 11, "cluster": 6, "target": {"group": 1}}),
        T0,
    )
    .unwrap();

    let sub = r#"{"id":2,"type":"subscribe","topics":["gp","groups"]}"#;
    let out = api.handle_text(&mut hub, s, sub, T0);
    let keys = event_keys(&out[1]);
    let mut unique = keys.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), keys.len(), "duplicate keys: {keys:?}");
    let snap: J = serde_json::from_str(&out[1]).unwrap();
    // `bindings`: the groups topic's binding records (14.9), as before.
    let zdo = snap["event"]["bindings"].as_array().unwrap();
    assert_eq!(zdo.len(), 1, "{zdo:?}");
    assert_eq!(zdo[0]["device"], "zb:0017880100aabbcc");
    assert_eq!(zdo[0]["pending"][0]["target"]["group"], 1);
    // `gp_bindings`: the GP binding records (`gp/bindings/list`).
    let gp = snap["event"]["gp_bindings"].as_array().unwrap();
    assert_eq!(gp.len(), 1, "{gp:?}");
    assert_eq!(gp[0]["gpd"], "gp:00f40003");
    assert_eq!(gp[0]["executor"], "hub");
    assert_eq!(snap["event"]["gp_commissioning"]["open"], false);
}

#[test]
fn auth_subscribe_snapshot_deltas_and_commands() {
    let mut hub = hub_with(&["innr-sp120"]);
    let mut api = ApiServer::new("zrs-hub-7cdfa1", "secret");
    let (s, hello) = api.connect();
    assert_eq!(
        serde_json::from_str::<J>(&hello).unwrap()["type"],
        "auth_required"
    );
    let bad = parse(&api.handle_text(&mut hub, s, r#"{"type": "auth", "token": "nope"}"#, T0));
    assert_eq!(bad[0]["type"], "auth_invalid");
    let ok = parse(&api.handle_text(&mut hub, s, r#"{"type": "auth", "token": "secret"}"#, T0));
    assert_eq!(ok[0]["type"], "auth_ok");
    assert_eq!(ok[0]["api_version"], "1.18");
    assert_eq!(ok[0]["zdef_versions"], json!([1]));
    assert!(ok[0]["features"].as_array().unwrap().contains(&json!("gp")));

    // Subscribe: result + snapshot with the current seq.
    let out = parse(&api.handle_text(
        &mut hub,
        s,
        r#"{"id": 18, "type": "subscribe", "topics": ["devices", "entities", "events", "gp"]}"#,
        T0,
    ));
    assert_eq!(out[0]["success"], true);
    assert_eq!(out[1]["type"], "event");
    assert_eq!(out[1]["event"]["topic"], "snapshot");
    assert_eq!(out[1]["event"]["devices"], json!([]));

    // A device joins: deltas with increasing seq.
    let mut sim = Sim::default();
    sim.devices.push(light());
    sim.join(&mut hub, 0x0017880100aabbcc, T0);
    let ev = api.pump(&mut hub);
    let ev: Vec<J> = ev
        .iter()
        .map(|(sid, t)| {
            assert_eq!(*sid, s);
            serde_json::from_str(t).unwrap()
        })
        .collect();
    let seqs: Vec<u64> = ev.iter().map(|e| e["seq"].as_u64().unwrap()).collect();
    assert!(seqs.windows(2).all(|w| w[1] == w[0] + 1));
    let topics: Vec<&str> = ev
        .iter()
        .map(|e| e["event"]["topic"].as_str().unwrap())
        .collect();
    assert_eq!(topics[0], "device_added");
    assert!(
        topics.contains(&"entity_added")
            && topics.contains(&"entity_state")
            && topics.contains(&"interview_progress")
    );
    let added = ev
        .iter()
        .find(|e| {
            e["event"]["topic"] == "entity_added" && e["event"]["entity"]["platform"] == "light"
        })
        .unwrap();
    assert_eq!(
        added["event"]["entity"]["uid"],
        "zb:0017880100aabbcc:11:light"
    );

    // devices/list, entities/list, entities/states.
    let r = call(&mut api, &mut hub, s, 1, json!({"type": "devices/list"}));
    assert_eq!(r["result"][0]["id"], "zb:0017880100aabbcc");
    assert_eq!(r["result"][0]["nwk"], 0x2001);
    assert_eq!(r["result"][0]["interview"], "complete");
    let r = call(
        &mut api,
        &mut hub,
        s,
        2,
        json!({"type": "entities/list", "device": "zb:0017880100aabbcc"}),
    );
    assert!(r["result"].as_array().unwrap().len() >= 4);
    let r = call(
        &mut api,
        &mut hub,
        s,
        3,
        json!({"type": "entities/states", "uids": ["zb:0017880100aabbcc:11:light"]}),
    );
    assert_eq!(r["result"][0]["state"], "off");
    let r = call(
        &mut api,
        &mut hub,
        s,
        4,
        json!({"type": "devices/get", "device": "zb:nope"}),
    );
    assert_eq!(r["error"]["code"], "not_found");

    // entities/command: the result follows the device's confirmation.
    let out = api.handle_text(&mut hub, s, r#"{"id": 20, "type": "entities/command", "uid": "zb:0017880100aabbcc:11:light", "command": "turn_on", "params": {"brightness": 77}}"#, T0 + 1000);
    assert!(out.is_empty());
    sim.run(&mut hub, T0 + 1000);
    let ev: Vec<J> = api
        .pump(&mut hub)
        .iter()
        .map(|(_, t)| serde_json::from_str(t).unwrap())
        .collect();
    let res = ev.iter().find(|e| e["type"] == "result").unwrap();
    assert_eq!(
        (res["id"].as_u64(), &res["result"]["status"]),
        (Some(20), &json!("ok"))
    );
    let st = ev
        .iter()
        .rfind(|e| {
            e["event"]["topic"] == "entity_state"
                && e["event"]["uid"] == "zb:0017880100aabbcc:11:light"
        })
        .unwrap();
    assert_eq!(st["event"]["attributes"]["brightness"], 77);
    // Validation errors come back immediately.
    let out = parse(&api.handle_text(&mut hub, s, r#"{"id": 21, "type": "entities/command", "uid": "zb:0017880100aabbcc:11:light", "command": "set_temperature", "params": {}}"#, T0));
    assert_eq!(out[0]["error"]["code"], "unsupported");
    let out = parse(&api.handle_text(&mut hub, s, r#"{"id": 22, "type": "bogus"}"#, T0));
    assert_eq!(out[0]["error"]["code"], "invalid_format");
    assert_eq!(out[0]["id"], 22);
    // entities/update renames (HA user-editable name) and devices/update.
    let r = call(
        &mut api,
        &mut hub,
        s,
        5,
        json!({"type": "entities/update", "uid": "zb:0017880100aabbcc:11:light", "name": "Desk"}),
    );
    assert_eq!(r["result"]["name"], "Desk");
    let r = call(
        &mut api,
        &mut hub,
        s,
        6,
        json!({"type": "devices/update", "device": "zb:0017880100aabbcc", "name": "Desk lamp"}),
    );
    assert_eq!(r["result"]["name"], "Desk lamp");
    // permit_join with the GP window.
    let r = call(
        &mut api,
        &mut hub,
        s,
        7,
        json!({"type": "network/permit_join", "duration_s": 120, "include_gp": true}),
    );
    assert_eq!(r["success"], true);
    let sent = hub.transport.take();
    assert!(
        sent.iter()
            .any(|x| matches!(x, crate::transport::Sent::PermitJoin(120, None)))
    );
    assert!(sent.iter().any(|x| matches!(
        x,
        crate::transport::Sent::Gp(
            GpRequest::SinkCommissioning {
                action: 1,
                window_s: 120,
                ..
            },
            _
        )
    )));
}

/// A duration of 0 closes the Green Power window, whichever command says it.
#[test]
fn zero_duration_closes_the_gp_window() {
    let mut hub = hub_with(&[]);
    let mut api = ApiServer::new("hub", "t");
    let (s, _) = api.connect();
    api.handle_text(&mut hub, s, r#"{"type": "auth", "token": "t"}"#, T0);
    let mut id = 0;
    let mut ok = |hub: &mut _, body: J| {
        id += 1;
        assert_eq!(call(&mut api, hub, s, id, body)["success"], true);
    };
    for close in [
        json!({"type": "network/permit_join", "duration_s": 0, "include_gp": true}),
        json!({"type": "gp/commissioning/open", "duration_s": 0}),
    ] {
        ok(
            &mut hub,
            json!({"type": "network/permit_join", "duration_s": 120, "include_gp": true}),
        );
        assert!(hub.gp.window.open);
        hub.transport.take();
        ok(&mut hub, close.clone());
        assert!(!hub.gp.window.open, "{close}");
        let actions: Vec<u8> = hub
            .transport
            .take()
            .iter()
            .filter_map(|x| match x {
                crate::transport::Sent::Gp(GpRequest::SinkCommissioning { action, .. }, _) => {
                    Some(*action)
                }
                _ => None,
            })
            .collect();
        assert_eq!(actions, [0], "{close}");
    }
}

#[test]
fn definitions_validate_upload_preview_scaffold() {
    let mut hub = hub_with(&[]);
    let mut api = ApiServer::new("hub", "t");
    let (s, _) = api.connect();
    api.handle_text(&mut hub, s, r#"{"type": "auth", "token": "t"}"#, T0);
    let mut sim = Sim::default();
    sim.devices.push(
        SimDevice::new(
            0x00124b0012345678,
            0x4001,
            LogicalType::Router,
            true,
            0x1234,
        )
        .endpoint(1, 0x0104, 0x000C, &[0x0000, 0x0402, 0x0405, 0x040D], &[])
        .basic("EfektaLab", "EFEKTA_CO2_Smart_Monitor", 0x01)
        .attr(1, 0x0402, 0x0410, TypedValue::int(ZclType::I16, -15)),
    );
    sim.join(&mut hub, 0x00124b0012345678, T0);
    let dev = "zb:00124b0012345678";
    let cbor =
        base64::engine::general_purpose::STANDARD.encode(golden_cbor("efekta-co2-smart-monitor"));
    let r = call(
        &mut api,
        &mut hub,
        s,
        1,
        json!({"type": "definitions/validate", "cbor": cbor}),
    );
    assert_eq!(r["result"]["ok"], true);
    assert_eq!(r["result"]["matches"], json!([dev]));
    assert!(r["result"]["content_hash"].as_str().unwrap().len() >= 16);
    let bad = base64::engine::general_purpose::STANDARD.encode([0xA1, 0x00, 0x02]);
    let r = call(
        &mut api,
        &mut hub,
        s,
        2,
        json!({"type": "definitions/validate", "cbor": bad}),
    );
    assert_eq!(r["result"]["ok"], false);
    // Preview: what the device would get, nothing applied.
    let r = call(
        &mut api,
        &mut hub,
        s,
        3,
        json!({"type": "definitions/preview", "device": dev, "cbor": cbor}),
    );
    assert_eq!(r["result"]["matches"], true);
    assert!(
        r["result"]["added"]
            .as_array()
            .unwrap()
            .contains(&json!(format!("{dev}:1:temperature_offset")))
    );
    assert!(hub.entity(&format!("{dev}:1:temperature_offset")).is_none());
    // Scaffold: identity, a match clause, attributes seen.
    let r = call(
        &mut api,
        &mut hub,
        s,
        4,
        json!({"type": "definitions/scaffold", "device": dev}),
    );
    assert_eq!(r["result"]["match"][0]["model"], "EFEKTA_CO2_Smart_Monitor");
    // Upload: the user definition re-resolves the device.
    let r = call(
        &mut api,
        &mut hub,
        s,
        5,
        json!({"type": "definitions/upload", "cbor": cbor}),
    );
    assert_eq!(r["result"]["matches"], json!([dev]));
    assert!(
        r["result"]["resolution"][0]["added"]
            .as_array()
            .unwrap()
            .len()
            >= 14
    );
    assert_eq!(
        hub.device(dev).unwrap().resolution.layers[1].source,
        LayerSource::User
    );
    assert_eq!(
        serde_json::to_value(
            hub.entity(&format!("{dev}:1:temperature_offset"))
                .unwrap()
                .1
                .r
                .source
        )
        .unwrap(),
        "user"
    );
    let r = call(
        &mut api,
        &mut hub,
        s,
        6,
        json!({"type": "definitions/list", "source": "user"}),
    );
    assert_eq!(r["result"][0]["id"], "efekta/co2-smart-monitor");
    let r = call(
        &mut api,
        &mut hub,
        s,
        7,
        json!({"type": "definitions/get", "definition": "efekta/co2-smart-monitor"}),
    );
    let back = base64::engine::general_purpose::STANDARD
        .decode(r["result"]["cbor"].as_str().unwrap())
        .unwrap();
    assert_eq!(
        back,
        golden_cbor("efekta-co2-smart-monitor"),
        "canonical CBOR round trip"
    );
    let r = call(
        &mut api,
        &mut hub,
        s,
        8,
        json!({"type": "devices/diagnostics", "device": dev}),
    );
    assert!(r["result"]["layers"].as_array().unwrap().len() == 2);
    let r = call(
        &mut api,
        &mut hub,
        s,
        9,
        json!({"type": "definitions/delete", "definition": "efekta/co2-smart-monitor"}),
    );
    assert_eq!(r["success"], true);
    // Same fingerprint, definition gone: its entities are removed.
    assert!(hub.entity(&format!("{dev}:1:temperature_offset")).is_none());
    let r = call(
        &mut api,
        &mut hub,
        s,
        10,
        json!({"type": "definitions/fetch", "device": dev}),
    );
    assert_eq!(r["error"]["code"], "unsupported");
}

#[test]
fn gp_api_bindings_and_config() {
    let mut hub = hub_with(&["gp-zigbee-rs-switch"]);
    let mut api = ApiServer::new("hub", "t");
    let (s, _) = api.connect();
    api.handle_text(&mut hub, s, r#"{"type": "auth", "token": "t"}"#, T0);
    let mut sim = Sim::default();
    sim.devices.push(light());
    sim.join(&mut hub, 0x0017880100aabbcc, T0);
    let gpd = crate::gp::types::GpdId::SrcId(0x00F4_0003);
    hub.on_gp_event(
        crate::gp::types::GpEvent::Commissioned {
            gpd_id: gpd,
            device_id: 0x02,
            flags: 0,
            record: crate::gp::types::GpSinkRecord {
                gpd_id: gpd,
                device_id: 2,
                communication_mode: 2,
                group: 0x0B84,
                assigned_alias: 0xFFFF,
                flags: 0,
                security_level: 0,
                key_type: 0,
                key: None,
                frame_counter: 1,
                groupcast_radius: 0,
            },
        },
        T0,
    );
    let r = call(&mut api, &mut hub, s, 1, json!({"type": "gp/devices/list"}));
    assert_eq!(r["result"][0]["id"], "gp:00f40003");
    assert_eq!(r["result"][0]["warnings"], json!(["gp_unsecured"]));
    let r = call(
        &mut api,
        &mut hub,
        s,
        2,
        json!({"type": "gp/bindings/create", "gpd": "gp:00f40003", "trigger": {"command_id": 0x22},
               "target": {"device": "zb:0017880100aabbcc", "endpoint": 11},
               "action": {"cluster": 6, "command": 2, "payload": {"mode": "fixed", "bytes": []}}, "executor": "hub"}),
    );
    assert_eq!(r["result"]["state"], "active", "{r}");
    assert_eq!(r["result"]["executor"], "hub");
    let r = call(
        &mut api,
        &mut hub,
        s,
        3,
        json!({"type": "gp/bindings/list", "target": "zb:0017880100aabbcc"}),
    );
    assert_eq!(r["result"].as_array().unwrap().len(), 1);
    // The web UI's update: a derived payload carries no bytes.
    let r = call(
        &mut api,
        &mut hub,
        s,
        31,
        json!({"type": "gp/bindings/update", "binding": 1, "executor": "hub", "trigger": {"command_id": 0x69, "contact_mask": 1},
               "action": {"cluster": 8, "command": 6, "payload": {"mode": "derived"}}}),
    );
    assert_eq!(r["result"]["action"]["payload"], json!({"mode": "derived"}));
    assert_eq!(r["result"]["trigger"]["contact_mask"], 1);
    let r = call(
        &mut api,
        &mut hub,
        s,
        4,
        json!({"type": "gp/targets/probe", "device": "zb:0017880100aabbcc"}),
    );
    assert_eq!(r["result"]["probing"], true);
    for (id, device, code) in [
        (7, "zb:0017880100aabbcc", J::Null),
        (8, "zb:1", "not_found".into()),
    ] {
        let q = json!({"type": "gp/targets/cleanup", "device": device});
        assert_eq!(call(&mut api, &mut hub, s, id, q)["error"]["code"], code);
    }
    let r = call(
        &mut api,
        &mut hub,
        s,
        5,
        json!({"type": "gp/config", "security_level": 0}),
    );
    assert_eq!(r["success"], true);
    let r = call(
        &mut api,
        &mut hub,
        s,
        6,
        json!({"type": "gp/bindings/delete", "binding": 1}),
    );
    assert_eq!(r["success"], true);
    let r = call(
        &mut api,
        &mut hub,
        s,
        7,
        json!({"type": "gp/devices/remove", "device": "gp:00f40003"}),
    );
    assert_eq!(r["success"], true);
    assert!(hub.device("gp:00f40003").is_none());
    let r = call(
        &mut api,
        &mut hub,
        s,
        8,
        json!({"type": "gp/commissioning/open", "duration_s": 700}),
    );
    assert_eq!(r["error"]["code"], "invalid_value");
}

fn gp_frame(gpd: u32, cmd: u8, result: u8) -> crate::gp::types::GpEvent {
    crate::gp::types::GpEvent::Frame(crate::gp::types::GpFrame {
        origin: 1,
        result,
        gpd_id: crate::gp::types::GpdId::SrcId(gpd),
        device_id: 0x02,
        command_id: cmd,
        frame_counter: 1,
        security_level: 0,
        key_type: 0,
        flags: 0,
        proxy_nwk: 0,
        gpp_gpd_link: 0,
        rssi: -50,
        lqi: 200,
        payload: Vec::new(),
    })
}

fn gp_topics(api: &mut ApiServer, hub: &mut Hub<MockTransport>) -> Vec<J> {
    api.pump(hub)
        .iter()
        .map(|(_, t)| serde_json::from_str::<J>(t).unwrap()["event"].clone())
        .collect()
}

#[test]
fn gp_api_commissioning_status_and_config() {
    use crate::gp::types::{GpEvent, GpSinkRecord, GpdId, frame_result};
    let mut hub = hub_with(&["gp-zigbee-rs-switch"]);
    let mut api = ApiServer::new("hub", "t");
    let (s, _) = api.connect();
    api.handle_text(&mut hub, s, r#"{"type": "auth", "token": "t"}"#, T0);
    let out = parse(&api.handle_text(
        &mut hub,
        s,
        r#"{"id": 1, "type": "subscribe", "topics": ["gp"]}"#,
        T0,
    ));
    assert_eq!(out[1]["event"]["gp_commissioning"]["open"], false);
    let r = call(
        &mut api,
        &mut hub,
        s,
        2,
        json!({"type": "gp/commissioning/status"}),
    );
    assert_eq!(
        r["result"],
        json!({"open": false, "state": "closed", "remaining_s": 0, "involve_proxies": true,
               "exit_on_first_pairing": false, "exit_reason": "none", "pending": [], "failed": []})
    );

    // Open (at T0 + 10 s): the hub keeps the window itself and reports it.
    let r = call(
        &mut api,
        &mut hub,
        s,
        3,
        json!({"type": "gp/commissioning/open", "duration_s": 120, "involve_proxies": false, "exit_on_first_pairing": true}),
    );
    assert_eq!(r["success"], true);
    let ev = gp_topics(&mut api, &mut hub);
    assert_eq!(ev[0]["topic"], "gp/commissioning");
    assert_eq!(
        (&ev[0]["state"], &ev[0]["remaining_s"]),
        (&json!("open"), &json!(120))
    );
    let now = T0 + 10_000;

    // A bidirectional GPD, then failures (bounded, newest first).
    hub.on_gp_event(
        gp_frame(0x0000_00A1, 0xE0, frame_result::COMMISSIONING_REPLY_SENT),
        now + 1_000,
    );
    hub.on_gp_event(
        gp_frame(0x0000_00A1, 0xE3, frame_result::COMMISSIONING_STEP),
        now + 2_000,
    );
    for i in 0..10u32 {
        hub.on_gp_event(
            GpEvent::CommissioningFailed {
                gpd_id: GpdId::SrcId(0xB0 + i),
                reason: 8,
            },
            now + 3_000 + u64::from(i),
        );
    }
    let ev = gp_topics(&mut api, &mut hub);
    assert!(
        ev.iter()
            .any(|e| e["topic"] == "gp/pending" && e["gpd"] == "gp:000000a1" && e["time"].is_f64())
    );
    let failed = ev.iter().find(|e| e["topic"] == "gp/failed").unwrap();
    assert_eq!(
        (&failed["reason"], &failed["reason_code"]),
        (&json!("SecurityPolicy"), &json!(8))
    );
    let st = hub.gp_commissioning_status(now + 20_000);
    assert_eq!(st["open"], true);
    assert_eq!(st["remaining_s"], 100);
    assert_eq!(
        (
            st["involve_proxies"].clone(),
            st["exit_on_first_pairing"].clone()
        ),
        (json!(false), json!(true))
    );
    assert_eq!(st["pending"].as_array().unwrap().len(), 1);
    assert_eq!(st["pending"][0]["command_id"], 0xE3);
    assert_eq!(st["pending"][0]["since"], crate::device::ts(now + 1_000));
    let f = st["failed"].as_array().unwrap();
    assert_eq!(f.len(), crate::gp::MAX_FAILED);
    assert_eq!(f[0]["gpd"], "gp:000000b9");
    assert_eq!(f[7]["gpd"], "gp:000000b2");

    // The pending GPD pairs: it leaves `pending`, and the window closes on
    // the first pairing.
    let gpd = GpdId::SrcId(0xA1);
    hub.on_gp_event(
        GpEvent::Commissioned {
            gpd_id: gpd,
            device_id: 2,
            flags: 1,
            record: GpSinkRecord {
                gpd_id: gpd,
                device_id: 2,
                communication_mode: 2,
                group: 0x0B84,
                assigned_alias: 0xFFFF,
                flags: 0,
                security_level: 0,
                key_type: 0,
                key: None,
                frame_counter: 1,
                groupcast_radius: 0,
            },
        },
        now + 30_000,
    );
    let st = hub.gp_commissioning_status(now + 30_000);
    assert_eq!(
        (
            &st["open"],
            &st["exit_reason"],
            st["pending"].as_array().unwrap().len()
        ),
        (&json!(false), &json!("first_pairing"), 0)
    );
    let r = call(&mut api, &mut hub, s, 4, json!({"type": "gp/devices/list"}));
    assert_eq!(r["result"][0]["device_id"], 2);
    assert!(r["result"][0]["commands"].is_array());
    assert_eq!(r["result"][0]["sink"]["group"], 0x0B84);

    // The hub keeps no key; if a record had one, no answer and no `Debug`
    // output would show it.
    let id = gpd.device_id();
    let record = hub
        .devices
        .get_mut(&id)
        .unwrap()
        .gp
        .as_mut()
        .unwrap()
        .sink
        .as_mut()
        .unwrap();
    record.key = Some([0xA7; 16]);
    let shown = format!("{record:?}");
    let list = call(&mut api, &mut hub, s, 5, json!({"type": "gp/devices/list"}));
    let sink = list["result"][0]["sink"].as_object().unwrap();
    assert_eq!(sink.get("key"), None);
    let one = call(
        &mut api,
        &mut hub,
        s,
        6,
        json!({"type": "devices/get", "id": id}),
    );
    let diagnostics = call(
        &mut api,
        &mut hub,
        s,
        7,
        json!({"type": "devices/diagnostics", "id": id}),
    );
    for out in [
        shown,
        list.to_string(),
        one.to_string(),
        diagnostics.to_string(),
    ] {
        for key in ["167,167", "167, 167", "a7a7", "A7A7"] {
            assert!(!out.contains(key), "{out}");
        }
    }

    // The window expires on the hub's deadline; stale pending GPDs go.
    hub.gp_commissioning_open(60, true, false, now + 40_000)
        .unwrap();
    hub.on_gp_event(
        gp_frame(0x0000_00C1, 0xE0, frame_result::COMMISSIONING_REPLY_SENT),
        now + 41_000,
    );
    gp_topics(&mut api, &mut hub);
    hub.tick(now + 100_000);
    let ev = gp_topics(&mut api, &mut hub);
    let closed = ev
        .iter()
        .find(|e| e["topic"] == "gp/commissioning")
        .unwrap();
    assert_eq!(
        (&closed["state"], &closed["exit_reason"]),
        (&json!("closed"), &json!("timeout"))
    );
    hub.tick(now + 102_000);
    assert_eq!(
        hub.gp_commissioning_status(now + 102_000)["pending"],
        json!([])
    );

    // An NCP-reported window without a deadline.
    hub.on_gp_event(
        GpEvent::Commissioning {
            state: 1,
            window_s: 0xFFFF,
            exit_reason: 0,
        },
        now + 110_000,
    );
    assert_eq!(
        hub.gp_commissioning_status(now + 110_000)["remaining_s"],
        J::Null
    );

    // gp/config: readable, absent fields keep their values, validated.
    let r = call(&mut api, &mut hub, s, 5, json!({"type": "gp/config/get"}));
    assert_eq!(
        r["result"],
        json!({"security_level": 0, "communication_mode": 1, "group": 0x0B84, "source": "default", "applied": true, "warning": null})
    );
    hub.transport.take();
    let r = call(
        &mut api,
        &mut hub,
        s,
        6,
        json!({"type": "gp/config", "security_level": 1}),
    );
    assert_eq!(
        (&r["result"]["communication_mode"], &r["result"]["source"]),
        (&json!(1), &json!("api"))
    );
    assert!(r["result"]["warning"].is_string());
    // The application stores them first, and an open window keeps its own.
    hub.cfg.gp_direct = Some(true);
    hub.gp_commissioning_close(now + 119_000).unwrap();
    hub.gp_apply_config(now + 120_000);
    assert!(hub.transport.take().iter().any(|x| matches!(
        x,
        crate::transport::Sent::Gp(
            GpRequest::SinkConfig {
                security_level: 1,
                communication_mode: 1,
                ..
            },
            _
        )
    )));
    let r = call(
        &mut api,
        &mut hub,
        s,
        7,
        json!({"type": "gp/config", "communication_mode": 2}),
    );
    assert_eq!(r["result"]["security_level"], 1);
    let r = call(&mut api, &mut hub, s, 8, json!({"type": "gp/config/get"}));
    assert_eq!(
        (
            &r["result"]["security_level"],
            &r["result"]["communication_mode"]
        ),
        (&json!(1), &json!(2))
    );
    assert!(
        gp_topics(&mut api, &mut hub)
            .iter()
            .any(|e| e["topic"] == "gp/config" && e["communication_mode"] == 2)
    );
    let r = call(
        &mut api,
        &mut hub,
        s,
        9,
        json!({"type": "gp/config", "security_level": 4}),
    );
    assert_eq!(r["error"]["code"], "invalid_value");
}

#[test]
fn request_model_round_trips() {
    for text in [
        r#"{"id":1,"type":"devices/list"}"#,
        r#"{"id":2,"type":"entities/command","uid":"zb:00158d0001a2b3c4:1:thermostat","command":"set_temperature","params":{"temperature":21.5}}"#,
        r#"{"id":3,"type":"gp/commissioning/open","duration_s":180,"involve_proxies":true,"exit_on_first_pairing":false}"#,
        r#"{"id":4,"type":"subscribe","topics":["devices","entities","events","gp"]}"#,
        r#"{"id":5,"type":"devices/remove","device":"zb:00158d0001a2b3c4","force":true}"#,
        r#"{"id":7,"type":"gp/commissioning/status"}"#,
        r#"{"id":8,"type":"gp/config/get"}"#,
        r#"{"id":9,"type":"gp/config","security_level":1}"#,
        r#"{"id":6,"type":"devices/remove"}"#,
    ] {
        let parsed: Result<Envelope, _> = serde_json::from_str(text);
        if text.ends_with(r#""devices/remove"}"#) {
            assert!(parsed.is_err());
            continue;
        }
        let e = parsed.unwrap();
        let back: Envelope = serde_json::from_str(&serde_json::to_string(&e).unwrap()).unwrap();
        assert_eq!(back, e);
    }
    let req = |text: &str| serde_json::from_str::<Envelope>(text).map(|e| e.request);
    let update = |extra: &str| {
        req(&format!(
            r#"{{"id":1,"type":"entities/update","uid":"u"{extra}}}"#
        ))
    };
    let name = |r: Result<Request, serde_json::Error>| match r.unwrap() {
        Request::EntitiesUpdate { name, .. } => name,
        other => panic!("{other:?}"),
    };
    assert_eq!(name(update("")), None);
    assert_eq!(name(update(r#","name":null"#)), Some(None));
    assert_eq!(name(update(r#","name":"Lamp""#)), Some(Some("Lamp".into())));
    assert_eq!(
        req(r#"{"id":2,"type":"gp/commissioning/open","duration_s":30,"extra":1}"#).unwrap(),
        Request::GpCommissioningOpen {
            duration_s: 30,
            involve_proxies: true,
            exit_on_first_pairing: false
        }
    );
    assert_eq!(
        req(r#"{"id":3,"type":"zcl/read","device":"d","cluster":6}"#).unwrap(),
        Request::ZclRead(json!({"device": "d", "cluster": 6}))
    );
    let bad = req(r#"{"id":4,"type":"nope/x"}"#).unwrap_err().to_string();
    assert!(bad.contains("unknown variant `nope/x`"), "{bad}");
    assert!(req(r#"{"id":5,"type":"network/permit_join","duration_s":300}"#).is_err());
    assert!(req(r#"{"type":"hub/info"}"#).is_err());
    let m = ServerMessage::err(17, ApiError::zcl(crate::zcl::Status::UNSUPPORTED_ATTRIBUTE));
    assert_eq!(
        serde_json::to_value(m).unwrap(),
        json!({"type": "result", "id": 17, "success": false, "error": {"code": "zcl_status", "message": "device answered UNSUPPORTED_ATTRIBUTE", "zcl_status": "UNSUPPORTED_ATTRIBUTE"}})
    );
}

#[test]
fn hub_info_carries_the_application_fields() {
    let mut hub = hub_with(&["innr-sp120"]);
    let mut api = ApiServer::new("zigbee-rs-hub 0.1.0", "t");
    let (s, _) = api.connect();
    api.handle_text(&mut hub, s, r#"{"type": "auth", "token": "t"}"#, T0);
    let r = call(&mut api, &mut hub, s, 1, json!({"type": "hub/info"}));
    assert_eq!(r["result"]["name"], "zigbee-rs-hub 0.1.0");
    assert_eq!(r["result"]["api_version"], API_VERSION);
    assert!(r["result"].get("coordinator_ieee").is_none());
    api.set_info("coordinator_ieee", json!("00124b0000000001"));
    let r = call(&mut api, &mut hub, s, 2, json!({"type": "hub/info"}));
    assert_eq!(r["result"]["coordinator_ieee"], "00124b0000000001");
    api.set_info("coordinator_ieee", J::Null);
    let r = call(&mut api, &mut hub, s, 3, json!({"type": "hub/info"}));
    assert!(r["result"].get("coordinator_ieee").is_none());
}

#[test]
fn network_info_and_network_events() {
    let mut hub = hub_with(&[]);
    let mut api = ApiServer::new("zrs-hub-7cdfa1", "secret");
    let (s, _) = api.connect();
    api.handle_text(&mut hub, s, r#"{"type": "auth", "token": "secret"}"#, T0);

    // Without host-core facts the method is refused, not invented.
    let r = call(&mut api, &mut hub, s, 1, json!({"type": "network/info"}));
    assert_eq!(r["success"], false);
    assert_eq!(r["error"]["code"], "unsupported");

    hub.transport.network = Some(json!({"pan_id": 0x5E6F, "channel": 17, "permit_join_s": 0}));
    let r = call(&mut api, &mut hub, s, 2, json!({"type": "network/info"}));
    assert_eq!(r["result"]["channel"], 17);
    assert_eq!(r["result"]["time"], crate::device::ts(T0 + 10_000));

    // The network topic: snapshot carries the same facts, then events.
    let out = parse(&api.handle_text(
        &mut hub,
        s,
        r#"{"id": 3, "type": "subscribe", "topics": ["network"]}"#,
        T0,
    ));
    assert_eq!(out[0]["success"], true);
    assert_eq!(out[1]["event"]["network"]["pan_id"], 0x5E6F);
    hub.network_event(json!({"topic": "permit_join", "remaining_s": 120}));
    let ev = parse(
        &api.pump(&mut hub)
            .into_iter()
            .map(|(_, t)| t)
            .collect::<Vec<_>>(),
    );
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0]["id"], 3);
    assert_eq!(ev[0]["event"]["topic"], "permit_join");
    assert_eq!(ev[0]["event"]["remaining_s"], 120);
}

#[test]
fn token_rotation_keeps_authenticated_sessions() {
    let mut hub = hub_with(&[]);
    let mut api = ApiServer::new("hub", "old");
    let (a, _) = api.connect();
    assert!(!api.is_authed(a));
    api.handle_text(&mut hub, a, r#"{"type": "auth", "token": "old"}"#, T0);
    assert!(api.is_authed(a));
    api.set_token("new");
    assert_eq!(api.token(), "new");
    assert!(api.is_authed(a), "an open session stays");
    let (b, _) = api.connect();
    let bad = parse(&api.handle_text(&mut hub, b, r#"{"type": "auth", "token": "old"}"#, T0));
    assert_eq!(bad[0]["type"], "auth_invalid");
    let ok = parse(&api.handle_text(&mut hub, b, r#"{"type": "auth", "token": "new"}"#, T0));
    assert_eq!(ok[0]["type"], "auth_ok");
    assert!(!api.is_authed(99));
}

#[test]
fn control_request_results_follow_their_outcome() {
    use crate::transport::{CoordError, Reply, Request, Terminal};
    let mut hub = hub_with(&[]);
    let mut api = ApiServer::new("hub", "t");
    let (s, _) = api.connect();
    api.handle_text(&mut hub, s, r#"{"type":"auth","token":"t"}"#, T0);
    hub.transport.manual = true;
    let ask = |api: &mut ApiServer, hub: &mut Hub<MockTransport>, text: &str, t| {
        assert!(api.handle_text(hub, s, text, T0).is_empty(), "{text}");
        let (id, req) = hub.transport.open.pop().unwrap();
        hub.on_outcome(id, t, T0);
        let out: Vec<J> = api
            .pump(hub)
            .into_iter()
            .map(|(_, f)| serde_json::from_str(&f).unwrap())
            .collect();
        (req, out)
    };
    let done = || Terminal::Done(Reply::None).into();
    // The result once the NCP has answered, as it was answered at once.
    let (req, out) = ask(
        &mut api,
        &mut hub,
        r#"{"id":1,"type":"network/permit_join","duration_s":60}"#,
        done(),
    );
    assert_eq!(
        req,
        Request::PermitJoin {
            duration_s: 60,
            target: None,
            install_codes_only: false,
        }
    );
    // API 1.10: joining open to install codes only.
    let (req, _) = ask(
        &mut api,
        &mut hub,
        r#"{"id":9,"type":"network/permit_join","duration_s":30,"install_code_only":true}"#,
        done(),
    );
    assert_eq!(
        req,
        Request::PermitJoin {
            duration_s: 30,
            target: None,
            install_codes_only: true,
        }
    );
    assert_eq!(
        out,
        [json!({"id": 1, "type": "result", "success": true, "result": null})]
    );
    let refused = || Terminal::Refused(CoordError::Busy).into();
    let (_, out) = ask(
        &mut api,
        &mut hub,
        r#"{"id":2,"type":"network/permit_join","duration_s":60}"#,
        refused(),
    );
    assert_eq!(
        out,
        [
            json!({"id": 2, "type": "result", "success": false, "error": {"code": "busy", "message": "busy"}})
        ]
    );
    // A group's record carries the hub endpoint's membership error.
    let (req, out) = ask(
        &mut api,
        &mut hub,
        r#"{"id":3,"type":"groups/create","name":"Kitchen"}"#,
        refused(),
    );
    assert!(matches!(req, Request::Group { add: true, .. }), "{req:?}");
    assert_eq!(out[0]["id"], 3);
    assert_eq!(out[0]["result"]["name"], "Kitchen");
    assert_eq!(out[0]["result"]["hub_error"], "busy");
    // A GPD's record goes once its Sink Table entry is gone.
    let gpd = crate::gp::types::GpdId::SrcId(0x00F4_0003);
    let record = crate::gp::types::GpSinkRecord {
        gpd_id: gpd,
        device_id: 2,
        communication_mode: 2,
        group: 0x0B84,
        assigned_alias: 0xFFFF,
        flags: 0,
        security_level: 0,
        key_type: 0,
        key: None,
        frame_counter: 1,
        groupcast_radius: 0,
    };
    let ev = crate::gp::types::GpEvent::Commissioned {
        gpd_id: gpd,
        device_id: 0x02,
        flags: 0,
        record,
    };
    hub.on_gp_event(ev, T0);
    let (_, out) = ask(
        &mut api,
        &mut hub,
        r#"{"id":6,"type":"devices/remove","device":"gp:00f40003"}"#,
        refused(),
    );
    assert_eq!(out[0]["error"]["code"], "busy");
    assert!(hub.device("gp:00f40003").is_some());
    let (_, out) = ask(
        &mut api,
        &mut hub,
        r#"{"id":7,"type":"gp/devices/remove","device":"gp:00f40003"}"#,
        done(),
    );
    assert_eq!(out[0]["success"], true);
    assert!(hub.device("gp:00f40003").is_none());
    assert!(hub.transport.open.is_empty());
}

#[test]
fn deferred_result_precedes_the_events_of_its_request() {
    use crate::transport::{Reply, Terminal};
    let mut hub = hub_with(&["gp-zigbee-rs-switch"]);
    let mut api = ApiServer::new("hub", "t");
    let (s, _) = api.connect();
    api.handle_text(&mut hub, s, r#"{"type":"auth","token":"t"}"#, T0);
    let mut sim = Sim::default();
    sim.devices.push(light());
    sim.join(&mut hub, 0x0017880100aabbcc, T0);
    let gpd = crate::gp::types::GpdId::SrcId(0x00F4_0003);
    let record = crate::gp::types::GpSinkRecord {
        gpd_id: gpd,
        device_id: 2,
        communication_mode: 2,
        group: 0x0B84,
        assigned_alias: 0xFFFF,
        flags: 0,
        security_level: 0,
        key_type: 0,
        key: None,
        frame_counter: 1,
        groupcast_radius: 0,
    };
    let ev = crate::gp::types::GpEvent::Commissioned {
        gpd_id: gpd,
        device_id: 0x02,
        flags: 0,
        record,
    };
    hub.on_gp_event(ev, T0);
    let r = call(
        &mut api,
        &mut hub,
        s,
        1,
        json!({"type": "gp/bindings/create", "gpd": "gp:00f40003", "trigger": {"command_id": 0x22},
               "target": {"device": "zb:0017880100aabbcc", "endpoint": 11},
               "action": {"cluster": 6, "command": 2, "payload": {"mode": "fixed", "bytes": []}}, "executor": "hub"}),
    );
    assert_eq!(r["result"]["state"], "active", "{r}");
    let sub = r#"{"id":2,"type":"subscribe","topics":["devices","gp"]}"#;
    assert_eq!(api.handle_text(&mut hub, s, sub, T0).len(), 2);
    api.pump(&mut hub);
    // As a backend answers: after the request returned.
    hub.transport.manual = true;
    let text = r#"{"id":3,"type":"devices/remove","device":"gp:00f40003"}"#;
    assert!(api.handle_text(&mut hub, s, text, T0).is_empty());
    let (id, _) = hub.transport.open.pop().unwrap();
    hub.on_outcome(id, Terminal::Done(Reply::None).into(), T0);
    let out: Vec<J> = api
        .pump(&mut hub)
        .into_iter()
        .map(|(_, f)| serde_json::from_str(&f).unwrap())
        .collect();
    let kinds: Vec<String> = out
        .iter()
        .map(|f| match f["type"].as_str() {
            Some("event") => f["event"]["topic"].as_str().unwrap_or("").to_string(),
            t => t.unwrap_or("").to_string(),
        })
        .collect();
    // The result first, as when it was answered at once.
    assert_eq!(kinds, ["result", "gp/binding", "device_removed"], "{out:?}");
    assert_eq!(out[0]["id"], 3);
    assert_eq!(out[1]["event"]["state"], "removed");
}
