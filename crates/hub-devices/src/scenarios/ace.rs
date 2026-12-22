//! The alarm panel keypads talk to (IAS ACE server, #344): off it refuses
//! what has a response, on it answers every request with its own response
//! (the request's TSN, server to client, no Default Response besides) and
//! tells the keypads when its state changes.

use serde_json::json;

use super::*;
use crate::testutil::sim::{Sim, SimDevice};
use crate::transport::{ApsIndication, ApsRequest};
use crate::zcl::{Direction, FrameType, TypedValue, ZclFrame, ZclHeader, ZclType};
use crate::zdo::LogicalType;

const KEYPAD: u64 = 0x000d_6f00_0000_0a0e;
const ID: &str = "zb:000d6f0000000a0e";

/// A keypad as the Centralite 3400 is: an IAS zone (keypad 0x021D) with
/// the IAS ACE client.
fn keypad() -> SimDevice {
    SimDevice::new(KEYPAD, 0x7A0E, LogicalType::EndDevice, true, 0x104E)
        .endpoint(
            1,
            0x0104,
            0x0401,
            &[0x0000, 0x0001, 0x0003, 0x0500],
            &[0x0019, 0x0501],
        )
        .basic("CentraLite", "3400", 0x03)
        .attr(1, 0x0500, 0x0000, TypedValue::uint(ZclType::ENUM8, 0))
        .attr(1, 0x0500, 0x0001, TypedValue::uint(ZclType::ENUM16, 0x021D))
        .attr(1, 0x0500, 0x0002, TypedValue::uint(ZclType::MAP16, 0))
}

/// A keypad command (client to server).
fn ace(s: &SimDevice, tsn: u8, cmd: u8, ddr: bool, payload: Vec<u8>) -> ApsIndication {
    let f = ZclFrame {
        header: ZclHeader {
            frame_type: FrameType::Cluster,
            mfr: None,
            direction: Direction::ClientToServer,
            disable_default_response: ddr,
            tsn,
            cmd,
        },
        payload,
    };
    s.ind(1, 0x0104, 0x0501, f.encode())
}

/// Arm: mode, code, zone 0.
fn arm(mode: u8, code: &str) -> Vec<u8> {
    let mut p = vec![mode, code.len() as u8];
    p.extend(code.as_bytes());
    p.push(0);
    p
}

/// The hub's IAS ACE frames since the last call: (frame type, direction,
/// TSN, command, payload; DDR must be set).
fn sent(hub: &mut Hub<MockTransport>) -> Vec<(FrameType, Direction, u8, u8, Vec<u8>)> {
    let out = hub
        .transport
        .aps()
        .into_iter()
        .filter(|a: &&ApsRequest| a.cluster == 0x0501)
        .map(|a| {
            let f = ZclFrame::parse(&a.payload).unwrap();
            assert!(f.header.disable_default_response, "{:?}", f.header);
            assert_eq!(a.dst_ep, 1);
            (
                f.header.frame_type,
                f.header.direction,
                f.header.tsn,
                f.header.cmd,
                f.payload,
            )
        })
        .collect();
    hub.transport.take();
    out
}

fn rsp(tsn: u8, cmd: u8, payload: &[u8]) -> (FrameType, Direction, u8, u8, Vec<u8>) {
    (
        FrameType::Cluster,
        Direction::ServerToClient,
        tsn,
        cmd,
        payload.to_vec(),
    )
}

/// The panel's Panel Status Changed (its own TSN).
fn changed(v: &[(FrameType, Direction, u8, u8, Vec<u8>)]) -> Vec<Vec<u8>> {
    v.iter()
        .filter(|x| x.3 == 0x04 && x.0 == FrameType::Cluster)
        .map(|x| x.4.clone())
        .collect()
}

fn joined() -> (Hub<MockTransport>, SimDevice) {
    let mut hub = hub_with(&[]);
    let mut sim = Sim::default();
    sim.devices.push(keypad());
    sim.join(&mut hub, KEYPAD, T0);
    assert_eq!(hub.device(ID).unwrap().zones().count(), 1);
    let s = sim.dev(KEYPAD).clone();
    hub.transport.take();
    (hub, s)
}

#[test]
fn a_panel_that_is_off_refuses_what_has_a_response() {
    let (mut hub, s) = joined();
    hub.drain_events();
    // Arm, asking for a Default Response: refused, the event fires.
    hub.on_aps_indication(ace(&s, 0x10, 0x00, false, arm(3, "1234")), T0 + 1000);
    let dr = (
        FrameType::Global,
        Direction::ServerToClient,
        0x10,
        0x0B,
        vec![0x00, 0x81],
    );
    assert_eq!(sent(&mut hub), [dr]);
    let ev = fired(&hub.drain_events(), &format!("{ID}:1:action"));
    assert_eq!(ev.first().map(|e| e.0.as_str()), Some("arm_all"));
    // Not asking: an error is sent anyway.
    hub.on_aps_indication(ace(&s, 0x11, 0x07, true, vec![]), T0 + 2000);
    let dr = (
        FrameType::Global,
        Direction::ServerToClient,
        0x11,
        0x0B,
        vec![0x07, 0x81],
    );
    assert_eq!(sent(&mut hub), [dr]);
    // Panic: no response of its own, the Default Response it asks for.
    hub.on_aps_indication(ace(&s, 0x12, 0x04, false, vec![]), T0 + 3000);
    let dr = (
        FrameType::Global,
        Direction::ServerToClient,
        0x12,
        0x0B,
        vec![0x04, 0x00],
    );
    assert_eq!(sent(&mut hub), [dr]);
    assert_eq!(hub.alarm_panel().record(T0)["state"], "disarmed");
    // No code: it cannot be enabled.
    let e = hub.alarm_config(&json!({"enabled": true}), T0).unwrap_err();
    assert_eq!(e.code, "invalid_state");
}

#[test]
fn a_keypad_arms_and_disarms_the_panel() {
    let (mut hub, s) = joined();
    let r = hub
        .alarm_config(&json!({"code": "1234", "enabled": true}), T0)
        .unwrap();
    assert_eq!(r["code_set"], true);
    assert!(r.get("code").is_none(), "the code is never sent");
    hub.transport.take();
    // The keypad is heard first by its query.
    hub.on_aps_indication(ace(&s, 0x20, 0x07, false, vec![]), T0 + 1000);
    assert_eq!(sent(&mut hub), [rsp(0x20, 0x05, &[0x00, 0, 0x01, 0x00])]);
    // Arm away without a code (arming needs none by default).
    hub.on_aps_indication(ace(&s, 0x21, 0x00, false, arm(3, "")), T0 + 2000);
    let v = sent(&mut hub);
    assert_eq!(
        v[0],
        rsp(0x21, 0x00, &[0x03]),
        "Arm Response first, no Default Response"
    );
    assert_eq!(changed(&v), [vec![0x03, 0, 0x01, 0x00]]);
    assert_eq!(v.len(), 2);
    assert_eq!(hub.alarm_panel().record(T0)["state"], "armed_away");
    // A wrong code changes nothing.
    hub.on_aps_indication(ace(&s, 0x22, 0x00, false, arm(0, "0000")), T0 + 3000);
    assert_eq!(sent(&mut hub), [rsp(0x22, 0x00, &[0x04])]);
    assert_eq!(hub.alarm_panel().record(T0)["state"], "armed_away");
    // The code disarms; again: already disarmed.
    hub.on_aps_indication(ace(&s, 0x23, 0x00, false, arm(0, "1234")), T0 + 4000);
    let v = sent(&mut hub);
    assert_eq!(v[0], rsp(0x23, 0x00, &[0x00]));
    assert_eq!(changed(&v), [vec![0x00, 0, 0x01, 0x00]]);
    hub.on_aps_indication(ace(&s, 0x24, 0x00, false, arm(0, "1234")), T0 + 5000);
    assert_eq!(sent(&mut hub), [rsp(0x24, 0x00, &[0x06])]);
    // Arming that needs the code.
    hub.alarm_config(&json!({"arm_requires_code": true}), T0 + 5000)
        .unwrap();
    hub.transport.take();
    hub.on_aps_indication(ace(&s, 0x25, 0x00, false, arm(1, "12")), T0 + 6000);
    assert_eq!(sent(&mut hub), [rsp(0x25, 0x00, &[0x04])]);
    assert_eq!(hub.alarm_panel().record(T0)["state"], "disarmed");
}

#[test]
fn exit_and_entry_delays_and_alarms_are_told_truthfully() {
    let (mut hub, s) = joined();
    hub.alarm_config(
        &json!({"code": "1234", "enabled": true, "exit_delay_s": 30, "entry_delay_s": 20}),
        T0,
    )
    .unwrap();
    hub.on_aps_indication(ace(&s, 0x30, 0x00, true, arm(1, "")), T0 + 1000);
    let v = sent(&mut hub);
    assert_eq!(v[0], rsp(0x30, 0x00, &[0x01]));
    assert_eq!(changed(&v), [vec![0x04, 30, 0x01, 0x00]], "exit delay");
    assert_eq!(hub.alarm_panel().record(T0 + 1000)["state"], "arming");
    hub.on_aps_indication(ace(&s, 0x31, 0x07, true, vec![]), T0 + 11_000);
    assert_eq!(sent(&mut hub), [rsp(0x31, 0x05, &[0x04, 20, 0x01, 0x00])]);
    hub.tick(T0 + 31_000);
    assert_eq!(changed(&sent(&mut hub)), [vec![0x01, 0, 0x01, 0x00]]);
    assert_eq!(hub.alarm_panel().record(T0)["state"], "armed_home");
    // An automation starts the entry delay; it ends in the alarm.
    hub.alarm_set("pending", None, T0 + 40_000).unwrap();
    assert_eq!(changed(&sent(&mut hub)), [vec![0x05, 20, 0x01, 0x00]]);
    hub.tick(T0 + 60_000);
    assert_eq!(
        changed(&sent(&mut hub)),
        [vec![0x07, 0, 0x01, 0x01]],
        "burglar"
    );
    let r = hub.alarm_panel().record(T0 + 60_000);
    assert_eq!(
        (&r["state"], &r["alarm"]),
        (&json!("triggered"), &json!("burglar"))
    );
    // In alarm: arming is refused, the code disarms.
    hub.on_aps_indication(ace(&s, 0x32, 0x00, true, arm(3, "")), T0 + 61_000);
    assert_eq!(sent(&mut hub), [rsp(0x32, 0x00, &[0x05])]);
    assert!(hub.alarm_set("armed_away", Some("9999"), T0).is_err());
    hub.alarm_set("disarmed", Some("1234"), T0 + 62_000)
        .unwrap();
    hub.transport.take();
    // Panic from the keypad: in alarm (police panic) at once.
    hub.drain_events();
    hub.on_aps_indication(ace(&s, 0x33, 0x04, true, vec![]), T0 + 63_000);
    assert_eq!(changed(&sent(&mut hub)), [vec![0x07, 0, 0x01, 0x04]]);
    let ev = hub.drain_events();
    assert_eq!(fired(&ev, &format!("{ID}:1:action"))[0].0, "panic");
    assert!(ev.iter().any(|e| matches!(e, HubEvent::Network(v)
        if v["topic"] == "alarm_panel" && v["alarm"] == "police_panic")));
    // Stored: the state and settings survive a restart.
    let bytes = hub.alarm_panel().to_bytes();
    let mut again = hub_with(&[]);
    again.alarm_load(&bytes).unwrap();
    let r = again.alarm_panel().record(T0);
    assert_eq!(
        (&r["enabled"], &r["state"], &r["alarm"], &r["exit_delay_s"]),
        (
            &json!(true),
            &json!("triggered"),
            &json!("police_panic"),
            &json!(30)
        )
    );
}

#[test]
fn the_api_cannot_arm_out_of_an_alarm_or_its_entry_delay() {
    let (mut hub, _) = joined();
    hub.alarm_config(
        &json!({"code": "1234", "enabled": true, "entry_delay_s": 20}),
        T0,
    )
    .unwrap();
    hub.alarm_set("pending", None, T0 + 1000).unwrap();
    hub.transport.take();
    hub.drain_events();
    // As a keypad's Arm (0x05 not ready): refused, with the code too, and
    // nothing changes or is told.
    for (state, code) in [("armed_away", None), ("armed_home", Some("1234"))] {
        let e = hub.alarm_set(state, code, T0 + 2000).unwrap_err();
        assert_eq!(e.code, "invalid_state", "{state}");
        assert!(e.message.contains("not ready to arm"), "{}", e.message);
    }
    assert_eq!(hub.alarm_panel().record(T0 + 2000)["state"], "pending");
    assert_eq!(hub.alarm_panel().record(T0 + 2000)["seconds_remaining"], 19);
    assert!(sent(&mut hub).is_empty());
    assert!(hub.drain_events().is_empty());
    hub.tick(T0 + 21_000);
    hub.transport.take();
    assert_eq!(hub.alarm_panel().record(T0)["state"], "triggered");
    let e = hub
        .alarm_set("armed_night", Some("1234"), T0 + 22_000)
        .unwrap_err();
    assert_eq!(e.code, "invalid_state");
    // A wrong code is still that first.
    let e = hub
        .alarm_set("armed_night", Some("9"), T0 + 22_000)
        .unwrap_err();
    assert_eq!(e.code, "invalid_code");
    assert_eq!(hub.alarm_panel().record(T0)["state"], "triggered");
    // Disarming is the way out; then arming works again.
    hub.alarm_set("disarmed", Some("1234"), T0 + 23_000)
        .unwrap();
    hub.alarm_set("armed_away", None, T0 + 24_000).unwrap();
    assert_eq!(hub.alarm_panel().record(T0)["state"], "armed_away");
}

#[test]
fn keypads_get_their_zones_and_bypass_is_refused() {
    let (mut hub, s) = joined();
    hub.alarm_config(&json!({"code": "1234", "enabled": true}), T0)
        .unwrap();
    hub.transport.take();
    let zone = hub.device(ID).unwrap().zones().next().unwrap().1;
    // Get Zone ID Map: the keypad's own zone.
    hub.on_aps_indication(ace(&s, 0x40, 0x05, false, vec![]), T0 + 1000);
    let mut map = [0u8; 32];
    map[usize::from(zone / 8)] |= 1 << (zone % 8);
    assert_eq!(sent(&mut hub), [rsp(0x40, 0x01, &map)]);
    // Get Zone Information: its type, address and name.
    hub.on_aps_indication(ace(&s, 0x41, 0x06, false, vec![zone]), T0 + 2000);
    let mut info = vec![zone, 0x1D, 0x02];
    info.extend(KEYPAD.to_le_bytes());
    info.push(4);
    info.extend(b"3400");
    assert_eq!(sent(&mut hub), [rsp(0x41, 0x02, &info)]);
    // An unknown zone.
    hub.on_aps_indication(ace(&s, 0x42, 0x06, false, vec![0x77]), T0 + 3000);
    let mut info = vec![0x77, 0xFF, 0xFF];
    info.extend([0xFF; 8]);
    info.push(0);
    assert_eq!(sent(&mut hub), [rsp(0x42, 0x02, &info)]);
    // Get Zone Status: all of them, then those with Alarm1 (none).
    hub.on_aps_indication(ace(&s, 0x43, 0x09, false, vec![0, 8, 0, 0, 0]), T0 + 4000);
    assert_eq!(sent(&mut hub), [rsp(0x43, 0x08, &[1, 1, zone, 0, 0])]);
    hub.on_aps_indication(ace(&s, 0x44, 0x09, false, vec![0, 8, 1, 1, 0]), T0 + 5000);
    assert_eq!(sent(&mut hub), [rsp(0x44, 0x08, &[1, 0])]);
    // Bypass: not allowed; the bypassed list is empty.
    hub.on_aps_indication(
        ace(
            &s,
            0x45,
            0x01,
            false,
            vec![1, zone, 4, b'1', b'2', b'3', b'4'],
        ),
        T0 + 6000,
    );
    assert_eq!(sent(&mut hub), [rsp(0x45, 0x07, &[1, 0x02])]);
    hub.on_aps_indication(ace(&s, 0x46, 0x08, false, vec![]), T0 + 7000);
    assert_eq!(sent(&mut hub), [rsp(0x46, 0x06, &[0])]);
}
