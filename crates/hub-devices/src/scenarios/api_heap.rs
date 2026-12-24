//! The heap the API's replies take on a hub without PSRAM: a network of
//! 25 devices of ~10 entities each, every route's peak (what it
//! allocates beyond what was live before, its reply included) and its
//! largest single request (the block a fragmented heap must have in one
//! piece). Measured on the host (64-bit: pointers and `usize` twice the
//! classic ESP32's); the bounds are the per-profile budgets' regression
//! tests.

use serde_json::{Value as J, json};

use super::heap::peak_and_largest;
use super::*;
use crate::api::{ApiServer, Frame, ServerMessage};
use crate::hub::zgroups::ZgList;
use crate::testutil::sim::{Sim, SimDevice};
use crate::zcl::{TypedValue, ZclType, ZclValue};
use crate::zdo::LogicalType;

/// Devices of the network.
const DEVICES: u64 = 25;

/// The lite edition's snapshot pieces (`hub_core::resources`).
const PIECE: usize = 3 * 1024;

/// A plug with metering (router), a colour light (router), a
/// temperature/humidity sensor (end device) or a CO2 monitor (catalog).
fn device(i: u64) -> SimDevice {
    let ieee = 0x5A52_5300_0003_0000 | i;
    let nwk = 0x1000 + i as u16;
    match i % 4 {
        0 => SimDevice::new(ieee, nwk, LogicalType::Router, true, 0x1234)
            .endpoint(
                1,
                0x0104,
                0x0051,
                &[0x0000, 0x0003, 0x0004, 0x0005, 0x0006, 0x0702, 0x0B04],
                &[],
            )
            .basic("zigbee-rs", "SIM-PLUG-M", 1)
            .attr(
                1,
                0x0006,
                0x0000,
                TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(false))),
            )
            .attr(1, 0x0702, 0x0000, TypedValue::uint(ZclType::U48, 1234))
            .attr(
                1,
                0x0B04,
                0x050B,
                TypedValue::new(ZclType::I16, ZclValue::Int(42)),
            ),
        1 => SimDevice::new(ieee, nwk, LogicalType::Router, true, 0x1234)
            .endpoint(
                11,
                0x0104,
                0x010D,
                &[0x0000, 0x0003, 0x0004, 0x0005, 0x0006, 0x0008, 0x0300],
                &[],
            )
            .basic("zigbee-rs", "SIM-LIGHT", 1)
            .attr(
                11,
                0x0006,
                0x0000,
                TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(true))),
            )
            .attr(11, 0x0008, 0x0000, TypedValue::uint(ZclType::U8, 128))
            .attr(11, 0x0300, 0x0007, TypedValue::uint(ZclType::U16, 300)),
        2 => SimDevice::new(ieee, nwk, LogicalType::EndDevice, true, 0x1234)
            .endpoint(
                1,
                0x0104,
                0x0302,
                &[0x0000, 0x0001, 0x0003, 0x0402, 0x0405],
                &[],
            )
            .basic("zigbee-rs", "SIM-TH", 3)
            .attr(1, 0x0001, 0x0021, TypedValue::uint(ZclType::U8, 180))
            .attr(
                1,
                0x0402,
                0x0000,
                TypedValue::new(ZclType::I16, ZclValue::Int(2150)),
            )
            .attr(1, 0x0405, 0x0000, TypedValue::uint(ZclType::U16, 4500)),
        _ => SimDevice::new(ieee, nwk, LogicalType::Router, true, 0x1234)
            .endpoint(
                1,
                0x0104,
                0x000C,
                &[0x0000, 0x0003, 0x0402, 0x0405, 0x040D],
                &[],
            )
            .basic("EfektaLab", "EFEKTA_CO2_Smart_Monitor", 0x01)
            .attr(
                1,
                0x040D,
                0x0000,
                TypedValue::new(ZclType::SINGLE, ZclValue::Float(f64::from(0.000_412f32))),
            )
            .attr(1, 0x0402, 0x0000, TypedValue::int(ZclType::I16, 2350))
            .attr(1, 0x0405, 0x0000, TypedValue::uint(ZclType::U16, 4120)),
    }
}

/// The network, joined and interviewed, and an authenticated session.
pub(super) fn network() -> (Hub<MockTransport>, ApiServer, u64) {
    let mut hub = hub_with(&["efekta-co2-smart-monitor"]);
    let mut sim = Sim::default();
    for i in 0..DEVICES {
        let d = device(i);
        let ieee = d.ieee;
        sim.devices.push(d);
        sim.join(&mut hub, ieee, T0 + i * 10);
    }
    for k in 0..5 {
        let now = T0 + 1000 + k * 1000;
        hub.tick(now);
        sim.run(&mut hub, now);
    }
    // A group of the lights with a scene (a group device and its
    // entities in the lists), names that are not ASCII.
    let t = T0 + 10_000;
    hub.group_create("Кухня", None, true, t).unwrap();
    let lights: Vec<String> = hub
        .devices()
        .filter(|d| d.entities.iter().any(|e| e.r.ep == 11))
        .map(|d| d.id.clone())
        .collect();
    for id in &lights {
        hub.group_add_member(1, id, 11, t).unwrap();
    }
    for k in 0..3 {
        sim.run(&mut hub, t + k * 10);
        hub.tick(t + k * 10 + 5);
    }
    hub.scene_store(1, None, Some("Вечер 🌙"), t + 100).unwrap();
    sim.run(&mut hub, t + 100);
    for id in lights.iter().take(3) {
        hub.device_mut(id).unwrap().user_name = Some(format!("Лампа «{id}» 💡"));
    }
    hub.drain_events();
    let mut api = ApiServer::new("heap", "t");
    let (s, _) = api.connect();
    api.handle_text(&mut hub, s, r#"{"type":"auth","token":"t"}"#, T0);
    (hub, api, s)
}

/// A route's heap: its peak, its largest request, the bytes of its reply.
#[derive(Debug, Clone, Copy)]
pub(super) struct Cost {
    pub peak: isize,
    pub largest: usize,
    pub bytes: usize,
}

/// Request `req` answered the way the hub's WebSocket takes it: the frames
/// handed over at once, a snapshot in [`PIECE`]-byte pieces, each sent
/// (dropped) before the next is made. The reply's text (asked again,
/// outside the count), for the checks.
pub(super) fn route(
    api: &mut ApiServer,
    hub: &mut Hub<MockTransport>,
    s: u64,
    req: &J,
) -> (Cost, Vec<String>) {
    let text = req.to_string();
    let now = T0 + 60_000;
    let (bytes, peak, largest) = peak_and_largest(|| {
        let mut bytes = 0;
        let mut texts = Vec::new();
        for f in api.handle_text_frames(hub, s, &text, now, None) {
            match f {
                Frame::Text(t) => {
                    bytes += t.len();
                    texts.push(t);
                }
                Frame::Snapshot(mut snap) => {
                    while let Some((piece, _)) = snap.next_piece(hub, now, PIECE) {
                        bytes += piece.len();
                    }
                }
            }
        }
        bytes
    });
    let texts = api.handle_text(hub, s, &text, now);
    (
        Cost {
            peak,
            largest,
            bytes,
        },
        texts,
    )
}

/// Every route's cost, printed (`cargo test api_heap -- --nocapture`).
pub(super) fn costs() -> Vec<(&'static str, Cost)> {
    let (mut hub, mut api, s) = network();
    let entities: usize = hub.devices().map(|d| d.entities.len()).sum();
    assert_eq!(hub.devices().count() as u64, DEVICES);
    let dev = hub.devices().next().unwrap().id.clone();
    let reqs: Vec<(&str, J)> = vec![
        ("hub/info", json!({"id": 1, "type": "hub/info"})),
        ("devices/list", json!({"id": 2, "type": "devices/list"})),
        (
            "devices/get",
            json!({"id": 3, "type": "devices/get", "device": dev}),
        ),
        ("entities/list", json!({"id": 4, "type": "entities/list"})),
        (
            "entities/states",
            json!({"id": 5, "type": "entities/states"}),
        ),
        (
            "subscribe",
            json!({"id": 6, "type": "subscribe", "topics": ["devices", "entities", "groups", "gp", "network"]}),
        ),
    ];
    let mut out = Vec::new();
    for (name, req) in reqs {
        let (c, texts) = route(&mut api, &mut hub, s, &req);
        for t in &texts {
            let v: J = serde_json::from_str(t).unwrap_or_else(|e| panic!("{name}: {e}: {t}"));
            assert!(v["success"] != false, "{name}: {v}");
        }
        eprintln!(
            "{DEVICES} devices, {entities} entities: {name}: peak {} B, largest block {} B, reply {} B",
            c.peak, c.largest, c.bytes
        );
        out.push((name, c));
    }
    out
}

/// A reply's text takes one block of its exact size: no request of a
/// route is larger than its reply (a growing buffer asked for the next
/// power of two while it held the last). The lists and the snapshot go
/// piece by piece: no block beyond a piece, and only a piece and one
/// item's records at a time (before: every record of the list as a
/// `Value` tree next to its whole text, 711 KB for `entities/list`).
#[test]
fn a_reply_takes_no_block_beyond_its_size() {
    for (name, c) in costs() {
        match name {
            "devices/list" | "entities/list" | "entities/states" | "subscribe" => {
                assert!(c.largest <= PIECE, "{name}: {c:?}");
                assert!(c.peak < 16 * 1024, "{name}: {c:?}");
                assert!(c.bytes > 4 * PIECE, "{name}: {c:?}");
            }
            "devices/get" => assert!(c.largest <= PIECE && c.peak < 18 * 1024, "{name}: {c:?}"),
            // A B-tree node of the request or result (~0.6 KB) for a small one.
            _ => assert!(c.largest <= c.bytes.max(1024), "{name}: {c:?}"),
        }
    }
}

/// The list requests the streams answer, with their filters.
fn list_requests(hub: &Hub<MockTransport>) -> Vec<J> {
    let dev = hub.devices().nth(1).unwrap();
    let uid = dev.entities[0].uid(&dev.id);
    vec![
        json!({"id": 10, "type": "devices/list"}),
        json!({"id": 11, "type": "entities/list"}),
        json!({"id": 12, "type": "entities/list", "device": dev.id}),
        json!({"id": 13, "type": "entities/list", "device": "grp:0001"}),
        json!({"id": 14, "type": "entities/list", "device": "zb:00"}),
        json!({"id": 15, "type": "entities/states"}),
        json!({"id": 16, "type": "entities/states", "uids": [uid, "grp:0001:0:light", "zb:00:1:x"]}),
        json!({"id": 17, "type": "entities/states", "uids": []}),
    ]
}

/// The whole list as the engine built it before it went piece by piece:
/// every record in one `Value` (the group items as `Hub::zg_items` makes
/// them, one group at a time).
fn whole_list(hub: &Hub<MockTransport>, req: &J) -> J {
    let groups = |kind| {
        hub.zg_group_ids()
            .into_iter()
            .filter_map(move |g| hub.zg_items(kind, g))
            .flatten()
    };
    let device = req["device"].as_str();
    let uids: Option<Vec<&str>> = req["uids"]
        .as_array()
        .map(|a| a.iter().filter_map(J::as_str).collect());
    match req["type"].as_str().unwrap() {
        "devices/list" => hub
            .devices()
            .map(|d| hub.device_record(d))
            .chain(groups(ZgList::Devices))
            .collect(),
        "entities/list" => hub
            .devices()
            .filter(|d| device.is_none_or(|x| x == d.id))
            .flat_map(|d| d.entities.iter().map(move |e| e.record(&d.id)))
            .chain(groups(ZgList::Entities).filter(|e| device.is_none_or(|x| e["device"] == x)))
            .collect(),
        "groups/list" => hub.groups_list().into(),
        "groups/endpoints" => hub.devices().flat_map(|d| hub.zg_endpoints(d)).collect(),
        "bindings/list" => hub.bindings_list(device).into(),
        "gp/bindings/list" => hub
            .gp
            .bindings
            .iter()
            .filter(|b| {
                let to = &req["target"];
                req["gpd"].as_str().is_none_or(|g| b.gpd.device_id() == g)
                    && (to.is_null() || b.to_json()["target"]["device"] == *to)
            })
            .map(|b| b.to_json())
            .collect(),
        _ => hub
            .devices()
            .flat_map(|d| d.entities.iter().map(move |e| (d, e)))
            .filter(|(d, e)| {
                uids.as_ref()
                    .is_none_or(|u| u.iter().any(|u| e.is(&d.id, u)))
            })
            .map(|(d, e)| e.state_msg(&d.id, d.available))
            .chain(hub.zg_states().into_iter().filter(|s| {
                uids.as_ref()
                    .is_none_or(|u| u.iter().any(|x| s["uid"] == *x))
            }))
            .collect(),
    }
}

/// A list streamed is the same text, byte for byte, as the `result` frame
/// of the whole list (API 1.x clients see no difference), the group
/// device and its entities and the filters included.
#[test]
fn a_list_streamed_is_the_text_of_the_whole_list() {
    let (mut hub, mut api, s) = network();
    for req in list_requests(&hub) {
        let want = ServerMessage::ok(req["id"].as_u64().unwrap(), whole_list(&hub, &req)).to_text();
        let got = api.handle_text(&mut hub, s, &req.to_string(), T0 + 60_000);
        assert_eq!(got, vec![want], "{req}");
    }
    // The snapshot's lists are the same records.
    let sub = json!({"id": 20, "type": "subscribe", "topics": ["devices", "entities"]});
    let out = api.handle_text(&mut hub, s, &sub.to_string(), T0 + 60_000);
    let snap: J = serde_json::from_str(&out[1]).unwrap();
    for (key, ty) in [
        ("devices", "devices/list"),
        ("entities", "entities/list"),
        ("states", "entities/states"),
    ] {
        assert_eq!(
            snap["event"][key],
            whole_list(&hub, &json!({"type": ty})),
            "{key}"
        );
    }
    // Not empty: the group and its light, the filters' devices.
    let mut n = |req: J| -> usize {
        let t = api.handle_text(&mut hub, s, &req.to_string(), T0 + 60_000);
        serde_json::from_str::<J>(&t[0]).unwrap()["result"]
            .as_array()
            .unwrap()
            .len()
    };
    assert_eq!(
        n(json!({"id": 1, "type": "entities/list", "device": "grp:0001"})),
        2
    );
    assert_eq!(
        n(json!({"id": 2, "type": "entities/states", "uids": ["grp:0001:0:light"]})),
        1
    );
    assert_eq!(
        n(json!({"id": 3, "type": "devices/list"})),
        DEVICES as usize + 1
    );
}

/// Lists that change between the pieces of a snapshot (an earlier group
/// or entity removed, an earlier group inserted, the device being sent
/// removed, at every point of the message) are walked by key: no item there before and after the change
/// is left out, none is sent twice. (Walked by position, a removal skipped
/// the next item and an insertion repeated one; Home Assistant drops the
/// entities a snapshot leaves out.)
#[test]
fn a_list_changed_between_pieces_skips_and_repeats_nothing() {
    use std::collections::BTreeSet;
    const SIZE: usize = 4096;
    let now = T0 + 60_000;
    let sub = json!({"id": 1, "type": "subscribe", "topics": ["devices", "entities", "groups"]});
    let keys = |hub: &Hub<MockTransport>| -> BTreeSet<String> {
        let uid = |v: &J, k: &str| format!("{k} {}", v[k].as_str().unwrap());
        let entities = whole_list(hub, &json!({"type": "entities/list"}));
        let states = whole_list(hub, &json!({"type": "entities/states"}));
        let groups = hub
            .zg_group_ids()
            .into_iter()
            .map(|g| format!("device {}", crate::hub::zgroups::group_device_id(g)));
        entities
            .as_array()
            .unwrap()
            .iter()
            .map(|v| uid(v, "uid"))
            .chain(
                states
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|v| format!("state {}", v["uid"].as_str().unwrap())),
            )
            .chain(groups)
            .collect()
    };
    let mut pieces = None;
    let mut cut = 0;
    while pieces.is_none_or(|n| cut < n) {
        for change in ["remove", "insert", "device"] {
            let (mut hub, mut api, s) = network();
            for g in [5, 6, 7] {
                hub.group_create(&format!("g{g}"), Some(g), false, now)
                    .unwrap();
            }
            let before = keys(&hub);
            let mut frames = api.handle_text_frames(&mut hub, s, &sub.to_string(), now, None);
            let Some(Frame::Snapshot(mut snap)) = frames.pop() else {
                panic!("not streamed")
            };
            pieces.get_or_insert_with(|| snap.clone().render(&mut hub, now).len().div_ceil(SIZE));
            let mut text = String::new();
            let mut k = 0;
            while let Some((piece, _)) = snap.next_piece(&mut hub, now, SIZE) {
                text.push_str(&piece);
                k += 1;
                if k != cut {
                    continue;
                }
                if change == "insert" {
                    hub.group_create("g3", Some(3), false, now).unwrap();
                } else if change == "device" {
                    // The device whose entities or states the last piece
                    // ended in (the next one's walk starts afresh).
                    let at = text.rfind("\"uid\":\"").map(|i| &text[i + 7..]);
                    let dev = at.and_then(|u| {
                        hub.devices()
                            .map(|d| d.id.clone())
                            .find(|id| u.starts_with(&format!("{id}:")))
                    });
                    if let Some(id) = dev {
                        hub.remove_request(&id, true, None, false, now).unwrap();
                    }
                } else {
                    hub.group_delete(5, true, now).unwrap();
                    let ids: Vec<String> = hub.devices().map(|d| d.id.clone()).collect();
                    for id in ids {
                        let d = hub.device_mut(&id).unwrap();
                        if d.entities.len() > 1 {
                            d.entities.remove(0);
                        }
                    }
                }
            }
            let after = keys(&hub);
            let ev: J = serde_json::from_str(&text).unwrap();
            let mut got = Vec::new();
            for (list, key, tag) in [
                ("entities", "uid", "uid"),
                ("states", "uid", "state"),
                ("groups", "device", "device"),
            ] {
                for v in ev["event"][list].as_array().unwrap() {
                    got.push(format!("{tag} {}", v[key].as_str().unwrap()));
                }
            }
            let seen: BTreeSet<&String> = got.iter().collect();
            assert_eq!(
                seen.len(),
                got.len(),
                "cut {cut}, {change}: an item sent twice"
            );
            let missing: Vec<&String> = before
                .intersection(&after)
                .filter(|k| !seen.contains(k))
                .collect();
            assert!(
                missing.is_empty(),
                "cut {cut}, {change}: {missing:?} left out"
            );
        }
        cut += 1;
    }
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(48))]

    /// Pieces of any sizes are never longer than asked (at least a
    /// character), cut between characters, and make the whole message.
    #[test]
    fn pieces_of_any_size_make_the_whole_message(
        sizes in proptest::collection::vec(1usize..600, 1..40),
        which in 0usize..9,
    ) {
        thread_local! {
            static NET: std::cell::RefCell<Option<(Hub<MockTransport>, ApiServer, u64)>> =
                const { std::cell::RefCell::new(None) };
        }
        NET.with(|net| {
            let mut net = net.borrow_mut();
            let (hub, api, s) = net.get_or_insert_with(network);
            let mut reqs = list_requests(hub);
            reqs.push(json!({"id": 18, "type": "subscribe", "topics": crate::api::TOPICS.iter().filter(|t| **t != "frames").collect::<Vec<_>>()}));
            let text = reqs[which].to_string();
            let mut frames = api.handle_text_frames(hub, *s, &text, T0 + 60_000, None);
            let Some(Frame::Snapshot(snap)) = frames.pop() else { panic!("{text}: not streamed") };
            let whole = snap.clone().render(hub, T0 + 60_000);
            let mut snap = snap;
            let mut text = String::new();
            let mut k = 0;
            while let Some((piece, last)) = snap.next_piece(hub, T0 + 60_000, sizes[k % sizes.len()]) {
                let size = sizes[k % sizes.len()].max(4);
                assert!(!piece.is_empty() && piece.len() <= size, "{} > {size}", piece.len());
                text.push_str(&piece);
                assert_eq!(last, text.len() == whole.len());
                k += 1;
            }
            assert_eq!(text, whole);
            serde_json::from_str::<J>(&whole).unwrap();
        });
    }
}

/// [`network`] with groups, ZDO bindings and Green Power bindings, as many
/// as `size` says, all of them full.
fn with_groups_and_bindings(size: usize) -> (Hub<MockTransport>, ApiServer, u64) {
    use crate::hub::zgroups::{BindEntry, DeviceBindings};
    use crate::zdo::BindDst;
    let (mut hub, mut api, s) = network();
    let ids: Vec<String> = hub.devices().map(|d| d.id.clone()).collect();
    let groups: Vec<J> = (1..=size)
        .map(|g| {
            let members: Vec<J> = ids
                .iter()
                .map(|d| json!({"device": d, "endpoint": 1, "state": "ok"}))
                .collect();
            let scenes: Vec<J> = (1..=4)
                .map(|i| json!({"id": i, "name": format!("Scene {i}")}))
                .collect();
            json!({"id": g, "name": format!("Room {g}"), "members": members, "scenes": scenes})
        })
        .collect();
    hub.zg_replace_groups(&groups, T0);
    hub.zg.bindings = ids
        .iter()
        .take(size)
        .map(|d| {
            let mut b = DeviceBindings::default();
            (b.device, b.total, b.read_at) = (d.clone(), Some(16), Some(1.5e9));
            b.table = (0..16)
                .map(|i| BindEntry {
                    ep: 1,
                    cluster: i,
                    dst: match i % 4 {
                        0 => BindDst::Group(1),
                        _ => BindDst::Ieee(0x5A52_5300_0003_0001, 1),
                    },
                })
                .collect();
            b
        })
        .collect();
    for g in 0..size as u32 {
        let gpd_id = crate::gp::types::GpdId::SrcId(0x00F4_0003 + g % 2);
        hub.on_gp_event(
            crate::gp::types::GpEvent::Commissioned {
                gpd_id,
                device_id: 0x02,
                flags: 0,
                record: crate::gp::types::GpSinkRecord {
                    gpd_id,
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
        let make = json!({"id": 1, "type": "gp/bindings/create", "gpd": gpd_id.device_id(), "trigger": {"command_id": 0x10 + g},
            "target": {"device": ids[1 + g as usize % 2], "endpoint": 11}, "action": {"cluster": 6, "command": 2, "payload": {"mode": "fixed", "bytes": []}}, "executor": "hub"});
        let r = api.handle_text(&mut hub, s, &make.to_string(), T0);
        assert!(r[0].contains("\"success\":true"), "{}", r[0]);
    }
    hub.drain_events();
    (hub, api, s)
}

/// The groups, bindings and endpoints as the `result` frame of the whole
/// list, byte for byte, filters included.
#[test]
fn groups_and_bindings_streamed_are_the_text_of_the_whole_list() {
    let (mut hub, mut api, s) = with_groups_and_bindings(6);
    let dev = "zb:5a52530000030001";
    assert_eq!(hub.zg.bindings[1].device, dev);
    let reqs = [
        (6, json!({"type": "groups/list"})),
        (hub.devices().count(), json!({"type": "groups/endpoints"})),
        (6, json!({"type": "bindings/list"})),
        (1, json!({"type": "bindings/list", "device": dev})),
        (0, json!({"type": "bindings/list", "device": "zb:00"})),
        (6, json!({"type": "gp/bindings/list"})),
        (3, json!({"type": "gp/bindings/list", "gpd": "gp:00f40004"})),
        (3, json!({"type": "gp/bindings/list", "target": dev})),
        (
            0,
            json!({"type": "gp/bindings/list", "gpd": "gp:00f40004", "target": dev}),
        ),
    ];
    for (n, mut req) in reqs {
        req["id"] = 7.into();
        let whole = whole_list(&hub, &req);
        let items = whole.as_array().unwrap().len();
        assert!(items == n || (n > 6 && items >= n - 2), "{req}: {items}");
        let want = ServerMessage::ok(7, whole).to_text();
        let got = api.handle_text(&mut hub, s, &req.to_string(), T0 + 60_000);
        assert_eq!(got, vec![want], "{req}");
    }
}

/// These lists however long take a piece and one item's records at a time,
/// all of a device with many endpoints one member's (32 bits: 24 KB). As
/// one tree, on 32 bits: 16 groups of 24 members 219 KB, 24 devices'
/// bindings 314 KB, 32 Green Power bindings 129 KB, the diagnostics of ten
/// endpoints 51 KB, the network log 23 KB.
#[test]
fn groups_bindings_and_one_device_take_an_item_at_a_time() {
    let (mut hub, mut api, s) = with_groups_and_bindings(24);
    let bounded = |hub: &mut Hub<MockTransport>, api: &mut ApiServer, s, req: J, max: isize| {
        let (c, t) = route(api, hub, s, &req);
        let v: J = serde_json::from_str(&t[0]).unwrap();
        assert_eq!(v["success"], true, "{v}");
        eprintln!(
            "{}: peak {} B, largest {} B, reply {} B",
            req["type"], c.peak, c.largest, c.bytes
        );
        assert!(
            c.largest <= 11 * 1024 && c.peak < max,
            "{}: {c:?}",
            req["type"]
        );
        v["result"].clone()
    };
    for (ty, max) in [
        ("groups/list", 16),
        ("groups/endpoints", 12),
        ("bindings/list", 16),
        ("gp/bindings/list", 16),
    ] {
        bounded(
            &mut hub,
            &mut api,
            s,
            json!({"id": 1, "type": ty}),
            max * 1024,
        );
    }
    for i in 0..40 {
        let (ieee, kind) = (
            0x5A52_5300_0003_0000 | i,
            hub_coord::JoinKind::SecuredRejoin,
        );
        hub.on_join(ieee, 0x1000 + i as u16, kind, T0);
    }
    hub.drain_events();
    let log = bounded(
        &mut hub,
        &mut api,
        s,
        json!({"id": 1, "type": "network/events"}),
        16 * 1024,
    );
    assert_eq!(log.as_array().unwrap().len(), crate::hub::netlog::NET_LOG);
    let get = json!({"id": 1, "type": "reporting/defaults/get"});
    let r = bounded(&mut hub, &mut api, s, get, 12 * 1024);
    assert_eq!(r, hub.reporting_defaults().record());
    assert!(r["classes"].as_array().unwrap().len() > 10);
    // A strip of ten outlets with metering; the frames kept without PSRAM.
    hub.cfg.diag_frames = 8;
    let ieee = 0x5A52_5300_0009_0000;
    let mut d = SimDevice::new(ieee, 0x3000, LogicalType::Router, true, 0x1234);
    for ep in 1..=10 {
        d = d.endpoint(
            ep,
            0x0104,
            0x0051,
            &[0, 3, 4, 5, 6, 8, 0x0702, 0x0B04],
            &[0x0019],
        );
    }
    let mut sim = Sim::default();
    sim.devices.push(d.basic("zigbee-rs", "STRIP", 1));
    sim.join(&mut hub, ieee, T0);
    for k in 1..60 {
        hub.tick(T0 + k * 1000);
        sim.run(&mut hub, T0 + k * 1000);
    }
    hub.drain_events();
    let id = crate::hub::zigbee_id(ieee);
    // With HUB_COLD_STRESS the device's knowledge is read from its record
    // at every use, and unpacked for that.
    let read = isize::from(std::env::var_os("HUB_COLD_STRESS").is_some()) * 12 * 1024;
    let get = json!({"id": 1, "type": "devices/get", "device": id});
    let r = bounded(&mut hub, &mut api, s, get, 30 * 1024 + read);
    assert_eq!(r["id"], *id);
    assert_eq!(r["endpoints"].as_array().unwrap().len(), 10);
    assert_eq!(
        r["resolution"]["entities"],
        r["resolution"]["mappings"].as_array().unwrap().len()
    );
    let diag = json!({"id": 1, "type": "devices/diagnostics", "device": id});
    let r = bounded(&mut hub, &mut api, s, diag, 48 * 1024 + read);
    assert_eq!(r["fingerprint"]["endpoints"].as_array().unwrap().len(), 10);
    assert!(!r["frames"].as_array().unwrap().is_empty());
    assert_eq!(r, hub.diagnostics(&id).unwrap());
}

/// Saving the groups and bindings (at every change of one) takes one
/// record at a time. Their texts are those of a tree: a store written by an
/// earlier release is left as it is.
#[test]
fn groups_and_bindings_are_saved_as_text() {
    let (hub, ..) = with_groups_and_bindings(24);
    let (n, peak, _) = peak_and_largest(|| hub.zg_export().count());
    assert_eq!(n, 48);
    eprintln!("24 groups, 24 devices' bindings saved: peak {peak} B");
    assert!(peak < 12 * 1024, "{peak}");
    let records: Vec<_> = hub.zg_export().collect();
    for (key, text) in &records {
        let tree: J = serde_json::from_slice(text).unwrap();
        assert_eq!(tree.to_string().as_bytes(), text, "{key}");
    }
    let mut again = hub_with(&[]);
    for (key, text) in &records {
        again.zg_import(key, text).unwrap();
    }
    assert!(again.zg_export().eq(records));
}

/// A device that wakes up changes every group it is to join: the events of
/// them are not their records (24 groups of 24 members: 180 KB on 32 bits,
/// with no client connected), and each is told on its own.
#[test]
fn a_change_of_many_groups_takes_one_record_at_a_time() {
    let (mut hub, mut api, s) = with_groups_and_bindings(24);
    let id = hub
        .devices()
        .find(|d| d.ieee().is_some())
        .unwrap()
        .id
        .clone();
    let groups: Vec<J> = hub.groups_list();
    let pending: Vec<J> = groups
        .iter()
        .cloned()
        .map(|mut g| {
            for m in g["members"].as_array_mut().unwrap() {
                m["state"] = "pending".into();
            }
            g
        })
        .collect();
    hub.zg_replace_groups(&pending, T0);
    hub.drain_events();
    let ((), peak, _) = peak_and_largest(|| hub.zg_queue_changed(&id));
    eprintln!("24 groups changed: peak {peak} B");
    assert!(peak < 6 * 1024, "{peak}");
    let sub = json!({"id": 9, "type": "subscribe", "topics": ["groups"]});
    api.handle_text(&mut hub, s, &sub.to_string(), T0);
    let (mut told, mut worst) = (0, 0);
    for ev in hub.drain_events() {
        let mut texts = Vec::new();
        let ((), peak, _) = peak_and_largest(|| {
            api.pump_to(&mut hub, vec![ev], &mut |_, text| {
                texts.push(text);
                true
            });
        });
        worst = worst.max(peak);
        for text in texts {
            let v: J = serde_json::from_str(&text).unwrap();
            if v["event"]["topic"] == "group_updated" {
                told += 1;
                assert_eq!(v["event"]["group"], hub.groups_list()[told - 1]);
            }
        }
    }
    eprintln!("each told: peak {worst} B");
    assert_eq!(told, 24);
    assert!(worst < 16 * 1024, "{worst}");
}
