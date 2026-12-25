//! Remotes and buttons: their client clusters bound to the hub endpoint
//! and listed with their bindings; IKEA remotes on group-only firmware
//! bound to the bind group the hub endpoint joins (`hub::ikea`).

use serde_json::json;

use super::*;
use crate::hub::import::{IMPORT_VERIFY, ImportedDevice};
use crate::testutil::sim::{Sim, SimDevice};
use crate::transport::{ApsIndication, CoordError, Request, Sent, Terminal};
use crate::zcl::frame::{Direction, ZclHeader};
use crate::zcl::{FrameType, TypedValue, ZclFrame, ZclType, ZclValue};
use crate::zdo::cluster::BIND_REQ;
use crate::zdo::{BindDst, LogicalType};

const BUTTON: u64 = 0x00124b0022aa0001;
const BUTTON_ID: &str = "zb:00124b0022aa0001";
const REMOTE: u64 = 0x000b57fffe1524aa;
const REMOTE_ID: &str = "zb:000b57fffe1524aa";
/// `HubConfig::default()`'s coordinator and hub endpoint.
const HUB: BindDst = BindDst::Ieee(0x00124b0000000001, 1);

/// A SONOFF SNZB-01 (eWeLink WB01): sleepy, On/Off and Identify clients.
fn snzb01() -> SimDevice {
    SimDevice::new(BUTTON, 0x7001, LogicalType::EndDevice, false, 0x0000)
        .endpoint(
            1,
            0x0104,
            0x0000,
            &[0x0000, 0x0003, 0x0001],
            &[0x0006, 0x0003],
        )
        .basic("eWeLink", "WB01", 0x03)
}

/// An IKEA E1524/E1810 with firmware `sw`.
fn e1524(sw: &str) -> SimDevice {
    SimDevice::new(REMOTE, 0x7002, LogicalType::EndDevice, false, 0x117C)
        .endpoint(
            1,
            0x0104,
            0x0820,
            &[0x0000, 0x0001, 0x0003, 0x0009, 0x0B05, 0x1000],
            &[0x0003, 0x0004, 0x0005, 0x0006, 0x0008, 0x0019, 0x1000],
        )
        .basic("IKEA of Sweden", "TRADFRI remote control", 0x03)
        .attr(
            1,
            0x0000,
            0x4000,
            TypedValue::new(ZclType::CHAR_STR, ZclValue::String(sw.into())),
        )
}

/// A cluster command the device sends (client to server), to the hub
/// endpoint or to `group`.
fn press(s: &SimDevice, cluster: u16, cmd: u8, group: Option<u16>) -> ApsIndication {
    let f = ZclFrame {
        header: ZclHeader {
            frame_type: FrameType::Cluster,
            mfr: None,
            direction: Direction::ClientToServer,
            disable_default_response: false,
            tsn: 0x42,
            cmd,
        },
        payload: Vec::new(),
    };
    let mut ind = s.ind(1, 0x0104, cluster, f.encode());
    if group.is_some() {
        ind.group = group;
        ind.src_ieee = None;
    }
    ind
}

fn joined(dev: SimDevice) -> (Hub<MockTransport>, Sim) {
    let mut hub = hub_with(&[]);
    let mut sim = Sim::default();
    let ieee = dev.ieee;
    sim.devices.push(dev);
    sim.join(&mut hub, ieee, T0);
    (hub, sim)
}

fn table(hub: &Hub<MockTransport>, id: &str) -> Vec<J> {
    hub.bindings_list(Some(id))
        .first()
        .map(|b| b["table"].as_array().unwrap().clone())
        .unwrap_or_default()
}

/// A button's On/Off client cluster is bound to the hub endpoint at
/// configure and listed with its bindings (the web UI shows it); its
/// presses fire its `action` events.
#[test]
fn a_button_s_client_cluster_is_bound_to_the_hub_and_listed() {
    let (mut hub, mut sim) = joined(snzb01());
    assert!(sim.dev(BUTTON).bind_table.contains(&(1, 6, HUB)));
    assert_eq!(
        table(&hub, BUTTON_ID),
        [json!({"endpoint": 1, "cluster": 6, "target": {"hub": true, "endpoint": 1}})]
    );
    hub.drain_events();
    let s = sim.dev(BUTTON).clone();
    hub.on_aps_indication(press(&s, 6, 0x02, None), T0 + 60_000);
    let uid = format!("{BUTTON_ID}:1:action");
    assert_eq!(fired(&hub.drain_events(), &uid)[0].0, "toggle");
}

/// zhc's `ikeaConfigureRemote`: a TRADFRI remote before 2.3.075 binds to
/// a group only. The hub endpoint joins 0x0000 and the bind group 901,
/// On/Off is bound to 901 (listed), no client cluster to the hub; the
/// remote's groupcasts fire its events. The memberships come back at the
/// next NCP session.
#[test]
fn an_ikea_remote_on_group_only_firmware_binds_to_the_bind_group() {
    let (mut hub, mut sim) = joined(e1524("2.3.014"));
    for g in [0x0000, 901] {
        assert!(sim.log.contains(&Sent::Group(1, g)), "{g}");
    }
    let bt = &sim.dev(REMOTE).bind_table;
    assert!(bt.contains(&(1, 6, BindDst::Group(901))), "{bt:?}");
    assert!(!bt.iter().any(|b| b.2 == HUB), "{bt:?}");
    assert_eq!(
        table(&hub, REMOTE_ID),
        [json!({"endpoint": 1, "cluster": 6, "target": {"group": 901}})]
    );
    hub.drain_events();
    let s = sim.dev(REMOTE).clone();
    hub.on_aps_indication(press(&s, 6, 0x02, Some(901)), T0 + 60_000);
    let uid = format!("{REMOTE_ID}:1:action");
    assert_eq!(fired(&hub.drain_events(), &uid)[0].0, "toggle");

    hub.transport.sent.clear();
    assert_eq!(hub.groups_resync(T0 + 70_000), 2);
    for g in [0x0000, 901] {
        assert!(hub.transport.sent.contains(&Sent::Group(1, g)), "{g}");
    }
}

/// A remote that slept through its configure: the bind to the group waits
/// until it is heard. While unbound it sends to group 0x0000, which the
/// hub endpoint joined, so a button press sends the bind.
#[test]
fn an_unbound_ikea_remote_s_press_sends_the_waiting_bind() {
    let mut dev = e1524("2.3.014");
    dev.zdo_silent.insert(BIND_REQ);
    let (mut hub, mut sim) = joined(dev);
    for k in 1..=2u64 {
        hub.tick(T0 + k * 30_000);
        sim.run(&mut hub, T0 + k * 30_000);
    }
    assert!(sim.dev(REMOTE).bind_table.is_empty());
    assert!(sim.log.contains(&Sent::Group(1, 0x0000)));
    sim.dev(REMOTE).zdo_silent.clear();
    let s = sim.dev(REMOTE).clone();
    let t = T0 + 120_000;
    hub.on_aps_indication(press(&s, 6, 0x02, Some(0x0000)), t);
    sim.run(&mut hub, t);
    assert!(
        sim.dev(REMOTE)
            .bind_table
            .contains(&(1, 6, BindDst::Group(901)))
    );
}

/// Firmware 2.3.075 and later binds to the hub endpoint (zhc binds On/Off
/// to the coordinator): no bind group.
#[test]
fn newer_ikea_firmware_binds_to_the_hub() {
    let (hub, mut sim) = joined(e1524("2.3.080"));
    assert!(sim.dev(REMOTE).bind_table.contains(&(1, 6, HUB)));
    assert!(
        table(&hub, REMOTE_ID).contains(
            &json!({"endpoint": 1, "cluster": 6, "target": {"hub": true, "endpoint": 1}})
        )
    );
    assert!(!sim.log.iter().any(|s| matches!(s, Sent::Group(..))));
}

/// The hub's answer (ZCL payload) to `dev` reading its Basic ZCLVersion
/// and ApplicationVersion.
fn version_answer(dev: SimDevice) -> Vec<u8> {
    let ieee = dev.ieee;
    let (mut hub, mut sim) = joined(dev);
    hub.transport.take();
    let read = vec![0x00, 0x45, 0x00, 0x00, 0x00, 0x01, 0x00];
    let read = sim.dev(ieee).ind(1, 0x0104, 0x0000, read);
    hub.on_aps_indication(read, T0 + 60_000);
    let sent = hub.transport.aps();
    let answer = sent.iter().find(|a| a.payload[1..3] == [0x45, 0x01]);
    answer.expect("an answer").payload.clone()
}

/// The E1524/E1810 reads ApplicationVersion 99 from the hub, as from
/// Zigbee2MQTT. Any other device is told that the hub has none.
#[test]
fn only_the_e1524_reads_an_application_version() {
    let zcl_version = [0x18, 0x45, 0x01, 0x00, 0x00, 0x00, 0x20, 8];
    assert_eq!(
        version_answer(e1524("2.3.080")),
        [&zcl_version[..], &[0x01, 0x00, 0x00, 0x20, 99]].concat()
    );
    let styrbar = e1524("2.4.5").basic("IKEA of Sweden", "Remote Control N2", 0x03);
    for other in [styrbar, snzb01()] {
        assert_eq!(
            version_answer(other),
            [&zcl_version[..], &[0x01, 0x00, 0x86]].concat()
        );
    }
}

/// An old remote imported from Zigbee2MQTT (same coordinator IEEE: its
/// configure is taken as done) is bound to group 901 already: the hub
/// endpoint joins 0x0000 and 901 at the import, so its first groupcast is
/// heard; that verifies it, and the joins are its configure's, recorded.
/// Nothing is bound again.
#[test]
fn an_imported_old_ikea_remote_is_heard_through_its_group_at_once() {
    let dev = e1524("2.3.014");
    let (src, _) = joined(dev.clone());
    let d = src.device(REMOTE_ID).unwrap();
    let imp = ImportedDevice {
        ieee: REMOTE,
        nwk: dev.nwk,
        name: None,
        fp: d.k().fp.clone(),
        node_desc: d.k().node_desc,
        attrs: Vec::new(),
        partial: false,
    };
    let mut hub = hub_with(&[]);
    hub.import_device(&imp, IMPORT_VERIFY, T0).unwrap();
    let sent = hub.transport.take();
    for g in [0x0000, 901] {
        assert!(sent.contains(&Sent::Group(1, g)), "{g}: {sent:?}");
    }
    assert!(!sent.iter().any(|s| matches!(s, Sent::Aps(_))), "{sent:?}");

    let mut sim = Sim::default();
    sim.devices.push(dev);
    let s = sim.dev(REMOTE).clone();
    hub.drain_events();
    hub.on_aps_indication(press(&s, 6, 0x02, Some(901)), T0 + 60_000);
    sim.run(&mut hub, T0 + 60_000);
    let uid = format!("{REMOTE_ID}:1:action");
    assert_eq!(fired(&hub.drain_events(), &uid)[0].0, "toggle");
    let d = hub.device(REMOTE_ID).unwrap();
    assert_eq!(d.imported, 0, "verified");
    for k in ["group:1:0000", "group:1:0385"] {
        assert_eq!(
            d.diag.configure.get(k).map(|s| s.as_str()),
            Some("SUCCESS"),
            "{k}"
        );
    }
    assert!(
        !sim.aps()
            .iter()
            .any(|a| a.profile == 0 && a.cluster == BIND_REQ)
    );
}

/// The coordinator's group table is full: a refused join is recorded
/// `TABLE_FULL` and the joins are not sent again at every tick (a sleepy
/// remote's own requests wait for its wake, the hub's group joins back off
/// and wait for room); once the hub endpoint leaves a group they are tried
/// at once.
#[test]
fn a_full_group_table_stops_the_group_joins_until_a_group_is_left() {
    let mut hub = hub_with(&[]);
    hub.transport.manual = true;
    let mut sim = Sim::default();
    sim.devices.push(e1524("2.3.014"));
    sim.join(&mut hub, REMOTE, T0);
    // The NCP refuses every join of the hub endpoint.
    let refuse = |hub: &mut Hub<MockTransport>, t: u64| -> usize {
        let mut n = 0;
        while let Some(i) = hub
            .transport
            .open
            .iter()
            .position(|(_, r)| matches!(r, Request::Group { add: true, .. }))
        {
            let id = hub.transport.open.remove(i).0;
            let full = CoordError::Backend {
                code: hub_coord::Code {
                    backend: hub_coord::BackendKind::Ezsp,
                    value: 0xB4,
                    text: None,
                },
                kind: hub_coord::Kind::TableFull,
            };
            hub.on_outcome(id, Terminal::Refused(full).into(), t);
            n += 1;
        }
        n
    };
    assert_eq!(refuse(&mut hub, T0), 1, "the second join is not sent");
    // The rest of its configure (the bind, the reads) while it is awake.
    sim.run(&mut hub, T0);
    let d = hub.device(REMOTE_ID).unwrap();
    assert!(!d.configure.in_flight && d.configure.queue.is_empty());
    for k in ["group:1:0000", "group:1:0385"] {
        assert_eq!(d.diag.configure[k], "TABLE_FULL", "{k}");
    }
    let mut again = 0;
    for k in 1..=600u64 {
        hub.tick(T0 + k * 1000);
        again += refuse(&mut hub, T0 + k * 1000);
    }
    assert_eq!(again, 0, "no join while the table is full");

    // The hub endpoint leaves a group: the joins go out again.
    let _ = hub.group_create("Kitchen", None, true, T0 + 600_000);
    hub.group_delete(1, true, T0 + 601_000).unwrap();
    hub.tick(T0 + 602_000);
    assert!(hub.transport.open.iter().any(|(_, r)| matches!(
        r,
        Request::Group {
            group: 0,
            add: true,
            ..
        }
    )));
}

const SCENE: u64 = 0xa4c1380000440001;
const SCENE_ID: &str = "zb:a4c1380000440001";

/// A Tuya TS0044 4-button scene switch: sleepy, each button an endpoint
/// (device ID 0x0000 On/Off Switch) with On/Off as an input cluster, which
/// it sends command 0xFD from; its battery reads 0 % until it has
/// measured.
fn ts0044() -> SimDevice {
    let mut d = SimDevice::new(SCENE, 0x7003, LogicalType::EndDevice, false, 0x1141).endpoint(
        1,
        0x0104,
        0x0000,
        &[0x0000, 0x0001, 0x0006],
        &[0x0019, 0x000A],
    );
    for ep in 2..=4 {
        d = d.endpoint(ep, 0x0104, 0x0000, &[0x0001, 0x0006], &[]).attr(
            ep,
            0x0001,
            0x0020,
            TypedValue::uint(ZclType::U8, 30),
        );
    }
    d.basic("_TZ3000_a4xycprs", "TS0044", 0x03)
        .attr(
            1,
            0x0006,
            0x0000,
            TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(false))),
        )
        .attr(1, 0x0001, 0x0020, TypedValue::uint(ZclType::U8, 30))
        .attr(1, 0x0001, 0x0021, TypedValue::uint(ZclType::U8, 0))
}

/// Generic support (no definition): the scene switch's On/Off servers are
/// its buttons, not four switches; a press (Tuya's 0xFD) is the `action`
/// event of its button, and its battery stays unknown until it reports
/// one (the 0 it answers to the interview's read is not shown as 0 %).
#[test]
fn a_battery_scene_switch_s_on_off_servers_are_buttons() {
    let (mut hub, mut sim) = joined(ts0044());
    let keys = keys(&hub, SCENE_ID);
    assert!(!keys.iter().any(|k| k.ends_with(":switch")), "{keys:?}");
    // Its buttons are generic support's: nothing is missing.
    let rec = hub.device(SCENE_ID).unwrap().record();
    assert_eq!(
        rec["support"], "generic_complete",
        "{}",
        rec["support_gaps"]
    );
    assert!(keys.contains(&"1:action".to_string()), "{keys:?}");
    let uid = format!("{SCENE_ID}:1:action");
    let types = hub
        .device(SCENE_ID)
        .unwrap()
        .entities
        .iter()
        .find(|e| e.r.def.key == "action")
        .unwrap()
        .r
        .def
        .event_types
        .clone();
    assert!(types.contains(&"hold".to_string()), "{types:?}");

    hub.drain_events();
    let s = sim.dev(SCENE).clone();
    let f = ZclFrame {
        header: ZclHeader {
            frame_type: FrameType::Cluster,
            mfr: None,
            direction: Direction::ServerToClient,
            disable_default_response: true,
            tsn: 0x21,
            cmd: 0xFD,
        },
        payload: vec![0x01],
    };
    hub.on_aps_indication(s.ind(2, 0x0104, 0x0006, f.encode()), T0 + 60_000);
    let ev = &fired(&hub.drain_events(), &uid)[0];
    assert_eq!((ev.0.as_str(), &ev.1["endpoint"]), ("double", &json!(2)));

    let battery = format!("{SCENE_ID}:1:battery");
    assert_eq!(
        state(&hub, &battery),
        J::Null,
        "the 0 read at the interview"
    );
    hub.on_aps_indication(
        s.report(
            1,
            0x0001,
            None,
            &[(0x0021, TypedValue::uint(ZclType::U8, 0))],
        ),
        T0 + 70_000,
    );
    assert_eq!(state(&hub, &battery), json!(0.0), "a reported 0 is shown");
    hub.on_aps_indication(
        s.report(
            1,
            0x0001,
            None,
            &[(0x0021, TypedValue::uint(ZclType::U8, 180))],
        ),
        T0 + 80_000,
    );
    assert_eq!(state(&hub, &battery), json!(90.0));
}

/// A mains-powered device with an On/Off server is still a switch, whatever
/// its device ID.
#[test]
fn a_mains_on_off_switch_endpoint_is_still_a_switch() {
    let dev = SimDevice::new(SCENE, 0x7004, LogicalType::Router, true, 0x1141)
        .endpoint(1, 0x0104, 0x0000, &[0x0000, 0x0006], &[])
        .basic("_TZ3000_relay0000", "TS0001", 0x01)
        .attr(
            1,
            0x0006,
            0x0000,
            TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(true))),
        );
    let (hub, _) = joined(dev);
    assert!(
        keys(&hub, SCENE_ID).contains(&"1:switch".to_string()),
        "{:?}",
        keys(&hub, SCENE_ID)
    );
}
