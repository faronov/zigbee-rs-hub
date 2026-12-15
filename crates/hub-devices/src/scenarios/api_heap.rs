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
use crate::api::{ApiServer, Frame};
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
/// power of two while it held the last). The subscription's pieces are
/// bounded on their own.
#[test]
fn a_reply_takes_no_block_beyond_its_size() {
    for (name, c) in costs() {
        if name != "subscribe" {
            // A B-tree node of the request or result (~0.6 KB) for a small one.
            assert!(c.largest <= c.bytes.max(1024), "{name}: {c:?}");
        }
    }
}
