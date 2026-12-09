//! The bridge against the real device engine and API server (no threads,
//! no Matter stack): simulated devices join, their records and states
//! reach the bridge as API frames; Matter commands become engine commands.

use hub_devices::api::ApiServer;
use hub_devices::hub::{Hub, HubConfig};
use hub_devices::resolve::MemoryCatalog;
use hub_devices::sim_device::{Sim, SimDevice};
use hub_devices::transport::{MockTransport, Sent};
use hub_devices::zcl::{TypedValue, ZclType, ZclValue};
use hub_devices::zdo::LogicalType;
use serde_json::json;

use super::*;

const SENSOR: u64 = 0x00158d0001000001;
const LIGHT: u64 = 0x00158d0001000002;
const PLUG2: u64 = 0x00158d0001000004;
const CONTACT: u64 = 0x00158d0001000005;

fn sensor() -> SimDevice {
    SimDevice::new(SENSOR, 0x1001, LogicalType::EndDevice, true, 0x115F)
        .endpoint(
            1,
            0x0104,
            0x0302,
            &[0x0000, 0x0001, 0x0003, 0x0402, 0x0405],
            &[0x0003],
        )
        .basic("LUMI", "lumi.weather", 3)
        .attr(1, 0x0001, 0x0020, TypedValue::uint(ZclType::U8, 30))
        .attr(1, 0x0001, 0x0021, TypedValue::uint(ZclType::U8, 150))
        .attr(1, 0x0402, 0x0000, TypedValue::int(ZclType::I16, 2137))
        .attr(1, 0x0405, 0x0000, TypedValue::uint(ZclType::U16, 5520))
}

fn light() -> SimDevice {
    let u16v = |v: u64| TypedValue::uint(ZclType::U16, v);
    SimDevice::new(LIGHT, 0x1002, LogicalType::Router, true, 0x117C)
        .endpoint(
            1,
            0x0104,
            0x010C,
            &[0x0000, 0x0003, 0x0004, 0x0005, 0x0006, 0x0008, 0x0300],
            &[0x0019],
        )
        .basic("IKEA of Sweden", "TRADFRI bulb E27 WS opal 980lm", 1)
        .attr(
            1,
            0x0006,
            0x0000,
            TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(true))),
        )
        .attr(1, 0x0008, 0x0000, TypedValue::uint(ZclType::U8, 254))
        .attr(1, 0x0300, 0x0007, u16v(370))
        .attr(1, 0x0300, 0x0008, TypedValue::uint(ZclType::ENUM8, 2))
        .attr(1, 0x0300, 0x400A, TypedValue::uint(ZclType::MAP16, 0x0010))
        .attr(1, 0x0300, 0x400B, u16v(250))
        .attr(1, 0x0300, 0x400C, u16v(454))
}

/// A two-gang relay without a definition: two generic `switch` entities.
fn plug2() -> SimDevice {
    let off = || TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(false)));
    SimDevice::new(PLUG2, 0x1004, LogicalType::Router, true, 0x1234)
        .endpoint(1, 0x0104, 0x0002, &[0x0000, 0x0006], &[])
        .endpoint(2, 0x0104, 0x0002, &[0x0006], &[])
        .basic("ACME", "relay2", 1)
        .attr(1, 0x0006, 0x0000, off())
        .attr(2, 0x0006, 0x0000, off())
}

/// An IAS contact (zone type 0x0015), open.
fn contact() -> SimDevice {
    SimDevice::new(CONTACT, 0x1005, LogicalType::EndDevice, false, 0x1234)
        .endpoint(1, 0x0104, 0x0402, &[0x0000, 0x0001, 0x0500], &[])
        .basic("ACME", "door1", 1)
        .attr(1, 0x0500, 0x0001, TypedValue::uint(ZclType::ENUM16, 0x0015))
        .attr(1, 0x0500, 0x0002, TypedValue::uint(ZclType::MAP16, 0x0001))
}

struct Rig {
    hub: Hub<MockTransport>,
    sim: Sim,
    api: ApiServer,
    sid: u64,
    b: Bridge,
    now: u64,
}

impl Rig {
    fn new(map: EpMap) -> Self {
        let mut hub = Hub::new(
            MockTransport::default(),
            HubConfig::default(),
            Box::new(MemoryCatalog::default()),
        );
        hub.transport.network =
            Some(json!({"state": "up", "pan_id": 6754, "channel": 15, "permit_join_s": 0}));
        let mut api = ApiServer::new("zigbee-rs-hub 0.7.0", "t");
        let (sid, hello) = api.connect();
        let mut b = Bridge::new(map);
        b.on_api(&hello);
        let mut r = Self {
            hub,
            sim: Sim::default(),
            api,
            sid,
            b,
            now: 1_000_000,
        };
        for f in r
            .api
            .handle_text(&mut r.hub, sid, r#"{"type":"auth","token":"t"}"#, r.now)
        {
            r.b.on_api(&f);
        }
        r.pump();
        r
    }

    /// API requests, device traffic and events until quiet; then the
    /// layouts settle.
    fn pump(&mut self) {
        for _ in 0..50 {
            let reqs = self.b.take_api();
            let mut frames = Vec::new();
            for q in &reqs {
                frames.extend(self.api.handle_text(&mut self.hub, self.sid, q, self.now));
            }
            frames.extend(self.api.pump(&mut self.hub).into_iter().map(|(_, f)| f));
            self.sim.run(&mut self.hub, self.now);
            frames.extend(self.api.pump(&mut self.hub).into_iter().map(|(_, f)| f));
            for f in &frames {
                self.b.on_api(f);
            }
            if reqs.is_empty() && frames.is_empty() {
                break;
            }
        }
        self.now += 2500;
        self.b.tick(self.now);
    }

    fn join(&mut self, d: SimDevice) {
        let (ieee, nwk) = (d.ieee, d.nwk);
        self.sim.devices.push(d);
        self.hub.on_device_joined(ieee, nwk, self.now);
        self.pump();
        // An interview's entities settle after SETTLE_MS.
        self.pump();
    }

    fn ep_of(&self, device: &str) -> &Ep {
        self.b
            .endpoints()
            .values()
            .find(|e| e.device == device && e.parent.is_none())
            .unwrap_or_else(|| {
                panic!(
                    "{device} not bridged: {:?}",
                    self.b
                        .endpoints()
                        .values()
                        .map(|e| &e.device)
                        .collect::<Vec<_>>()
                )
            })
    }

    /// `(cluster, ZCL command, payload)` the engine sent since the last call.
    fn sent_cmds(&mut self) -> Vec<(u16, u8, Vec<u8>)> {
        self.sim
            .log
            .drain(..)
            .filter_map(|s| match s {
                Sent::Aps(a) if a.payload.len() >= 3 => {
                    Some((a.cluster, a.payload[2], a.payload[3..].to_vec()))
                }
                _ => None,
            })
            .collect()
    }
}

#[test]
fn a_weather_sensor_becomes_one_bridged_endpoint() {
    let mut r = Rig::new(EpMap::default());
    r.join(sensor());
    let e = r.ep_of("zb:00158d0001000001").clone();
    assert_eq!(e.id, 2);
    assert_eq!(
        e.device_types(),
        vec![
            map::device_type::BRIDGED_NODE,
            map::device_type::HUMIDITY_SENSOR,
            map::device_type::TEMPERATURE_SENSOR
        ]
    );
    assert_eq!(
        e.clusters(),
        vec![
            cluster::DESCRIPTOR,
            cluster::POWER_SOURCE,
            cluster::BRIDGED_DEVICE_BASIC_INFORMATION,
            cluster::TEMPERATURE,
            cluster::HUMIDITY
        ]
    );
    assert_eq!(e.vals.temperature, Some(2137));
    assert_eq!(e.vals.humidity, Some(5520));
    // 150 half percents in ZCL = 75 % in the hub = 150 in Matter.
    assert_eq!(e.vals.battery, Some(150));
    let info = e.info.unwrap();
    assert_eq!(
        (
            info.unique_id.as_str(),
            info.vendor.as_str(),
            info.serial.as_str(),
            info.reachable
        ),
        ("zb:00158d0001000001", "LUMI", "00158d0001000001", true)
    );
    assert!(r.b.take_changes().contains(&Change::Structure));
    // A report: the value and a change for subscriptions.
    let rep = r.sim.dev(SENSOR).ind(
        1,
        0x0104,
        0x0402,
        vec![0x18, 0x10, 0x0A, 0x00, 0x00, 0x29, 0x34, 0x08],
    );
    r.hub.on_aps_indication(rep, r.now);
    r.pump();
    assert_eq!(r.ep_of("zb:00158d0001000001").vals.temperature, Some(2100));
    assert_eq!(
        r.b.take_changes(),
        vec![Change::Attr {
            ep: 2,
            cluster: cluster::TEMPERATURE,
            attr: attr::MEASURED_VALUE
        }]
    );
}

#[test]
fn light_commands_reach_the_device() {
    let mut r = Rig::new(EpMap::default());
    r.join(light());
    let e = r.ep_of("zb:00158d0001000002").clone();
    assert_eq!(e.light().unwrap().ct, Some((250, 454)));
    assert_eq!(
        (e.vals.on, e.vals.level, e.vals.mireds),
        (Some(true), Some(254), Some(370))
    );
    assert_eq!(e.vals.color_mode, color_mode::TEMPERATURE);
    r.sent_cmds();
    r.b.command(e.id, Cmd::OnOff(false)).unwrap();
    assert_eq!(r.b.ep(e.id).unwrap().vals.on, Some(false));
    r.pump();
    assert_eq!(r.sent_cmds(), vec![(0x0006, 0x00, vec![])]);
    // MoveToLevel without OnOff on a light that is off: ignored, as Matter says.
    r.b.command(
        e.id,
        Cmd::Level {
            level: 100,
            transition_ds: None,
            with_on_off: false,
        },
    )
    .unwrap();
    r.pump();
    assert!(r.sent_cmds().is_empty());
    r.b.command(
        e.id,
        Cmd::Level {
            level: 127,
            transition_ds: Some(10),
            with_on_off: true,
        },
    )
    .unwrap();
    r.pump();
    // Level 127, transition 1 s.
    assert_eq!(r.sent_cmds(), vec![(0x0008, 0x04, vec![127, 10, 0])]);
    r.b.command(
        e.id,
        Cmd::ColorTemp {
            mireds: 300,
            transition_ds: None,
        },
    )
    .unwrap();
    r.pump();
    assert_eq!(
        r.sent_cmds().iter().map(|c| (c.0, c.1)).collect::<Vec<_>>(),
        vec![(0x0300, 0x0A)]
    );
    // Outside the physical range: clamped.
    r.b.command(
        e.id,
        Cmd::ColorTemp {
            mireds: 100,
            transition_ds: None,
        },
    )
    .unwrap();
    assert_eq!(r.b.ep(e.id).unwrap().vals.mireds, Some(250));
    assert_eq!(
        r.b.command(
            e.id,
            Cmd::Xy {
                x: 1,
                y: 2,
                transition_ds: None
            }
        ),
        Err(CmdError::NotFound)
    );
    assert_eq!(r.b.command(999, Cmd::Toggle), Err(CmdError::NotFound));
    r.pump();
    assert_eq!(r.b.stats.command_errors, 0);
}

#[test]
fn a_two_gang_relay_is_a_composed_device() {
    let mut r = Rig::new(EpMap::default());
    r.join(plug2());
    let first = r.ep_of("zb:00158d0001000004").clone();
    assert_eq!(first.children.len(), 1);
    let child = r.b.ep(first.children[0]).unwrap().clone();
    assert_eq!(child.parent, Some(first.id));
    assert_eq!(
        child.device_types(),
        vec![map::device_type::ON_OFF_PLUG_IN_UNIT]
    );
    assert_eq!(child.clusters(), vec![cluster::ON_OFF, cluster::DESCRIPTOR]);
    r.sim.log.clear();
    r.b.command(child.id, Cmd::Toggle).unwrap();
    r.pump();
    let sent: Vec<(u8, u16, u8)> = r
        .sim
        .log
        .iter()
        .filter_map(|s| {
            if let Sent::Aps(a) = s {
                Some((a.dst_ep, a.cluster, a.payload[2]))
            } else {
                None
            }
        })
        .collect();
    assert_eq!(sent, vec![(2, 0x0006, 0x01)]);
}

#[test]
fn endpoints_survive_a_restart_and_removal_frees_them() {
    let mut r = Rig::new(EpMap::default());
    r.join(sensor());
    r.join(light());
    r.join(contact());
    let ids: Vec<(String, u16)> =
        r.b.endpoints()
            .values()
            .map(|e| (e.device.clone(), e.id))
            .collect();
    assert_eq!(ids.len(), 3);
    let c = r.ep_of("zb:00158d0001000005").clone();
    assert_eq!(c.device_types()[1], map::device_type::CONTACT_SENSOR);
    // Zone status bit 0 = open: not in contact.
    assert_eq!(c.vals.state, Some(false));
    let text = r.b.map_mut().to_text();
    // The hub restarts the bridge: a new session, the stored map.
    let mut b = Bridge::new(EpMap::parse(&text));
    let (sid, hello) = r.api.connect();
    b.on_api(&hello);
    for f in r
        .api
        .handle_text(&mut r.hub, sid, r#"{"type":"auth","token":"t"}"#, r.now)
    {
        b.on_api(&f);
    }
    for q in b.take_api() {
        for f in r.api.handle_text(&mut r.hub, sid, &q, r.now) {
            b.on_api(&f);
        }
    }
    let again: Vec<(String, u16)> = b
        .endpoints()
        .values()
        .map(|e| (e.device.clone(), e.id))
        .collect();
    assert_eq!(again, ids);
    assert!(!b.map_mut().dirty());
    // A removed device's endpoint is gone, never reused.
    r.b.take_changes();
    r.b.on_api(&json!({"type": "event", "event": {"topic": "device_removed", "id": "zb:00158d0001000001"}}).to_string());
    assert_eq!(r.b.take_changes(), vec![Change::Structure]);
    assert!(
        r.b.endpoints()
            .values()
            .all(|e| e.device != "zb:00158d0001000001")
    );
    let mut m = EpMap::parse(&r.b.map_mut().to_text());
    assert_eq!(m.assign("zb:new", 0, "P"), 5);
}

#[test]
fn reachability_and_names_are_reported() {
    let mut r = Rig::new(EpMap::default());
    r.join(sensor());
    let id = r.ep_of("zb:00158d0001000001").id;
    r.b.take_changes();
    let mut d = r.hub.device("zb:00158d0001000001").unwrap().record();
    d["available"] = false.into();
    d["name"] = "Kitchen".into();
    r.b.on_api(
        &json!({"type": "event", "event": {"topic": "device_updated", "device": d}}).to_string(),
    );
    let ch = r.b.take_changes();
    let bdbi = cluster::BRIDGED_DEVICE_BASIC_INFORMATION;
    assert!(
        ch.contains(&Change::Attr {
            ep: id,
            cluster: bdbi,
            attr: attr::NODE_LABEL
        }),
        "{ch:?}"
    );
    assert!(ch.contains(&Change::Attr {
        ep: id,
        cluster: bdbi,
        attr: attr::REACHABLE
    }));
    assert!(ch.contains(&Change::Reachable {
        ep: id,
        reachable: false
    }));
    assert_eq!(r.b.ep(id).unwrap().info.as_ref().unwrap().name, "Kitchen");
    assert_eq!(
        r.b.command(id, Cmd::OnOff(true)),
        Err(CmdError::Unreachable)
    );
}

const THERMO: u64 = 0x00158d0001000010;
const COVER: u64 = 0x00158d0001000011;
const LOCK: u64 = 0x00158d0001000012;
const FAN: u64 = 0x00158d0001000013;
const METER: u64 = 0x00158d0001000014;
const SMOKE: u64 = 0x00158d0001000015;
const AIR: u64 = 0x00158d0001000016;
const REMOTE: u64 = 0x00158d0001000017;

fn dev_id(ieee: u64) -> String {
    format!("zb:{ieee:016x}")
}

fn thermostat() -> SimDevice {
    let i16v = |v: i64| TypedValue::int(ZclType::I16, v);
    SimDevice::new(THERMO, 0x1010, LogicalType::Router, true, 0x1234)
        .endpoint(1, 0x0104, 0x0301, &[0x0000, 0x0201], &[])
        .basic("ACME", "trv1", 1)
        .attr(1, 0x0201, 0x0000, i16v(2150))
        .attr(1, 0x0201, 0x0012, i16v(2000))
        .attr(1, 0x0201, 0x0015, i16v(500))
        .attr(1, 0x0201, 0x0016, i16v(3000))
        .attr(1, 0x0201, 0x001B, TypedValue::uint(ZclType::ENUM8, 2))
        .attr(1, 0x0201, 0x001C, TypedValue::uint(ZclType::ENUM8, 4))
        .attr(1, 0x0201, 0x0029, TypedValue::uint(ZclType::MAP16, 1))
}

fn cover() -> SimDevice {
    SimDevice::new(COVER, 0x1011, LogicalType::Router, true, 0x1234)
        .endpoint(1, 0x0104, 0x0202, &[0x0000, 0x0102], &[])
        .basic("ACME", "blind1", 1)
        .attr(1, 0x0102, 0x0008, TypedValue::uint(ZclType::U8, 30))
        .attr(1, 0x0102, 0x0009, TypedValue::uint(ZclType::U8, 0))
}

fn lock() -> SimDevice {
    SimDevice::new(LOCK, 0x1012, LogicalType::EndDevice, true, 0x1234)
        .endpoint(1, 0x0104, 0x000A, &[0x0000, 0x0101], &[])
        .basic("ACME", "lock1", 1)
        .attr(1, 0x0101, 0x0000, TypedValue::uint(ZclType::ENUM8, 1))
}

fn fan() -> SimDevice {
    SimDevice::new(FAN, 0x1013, LogicalType::Router, true, 0x1234)
        .endpoint(1, 0x0104, 0x0300, &[0x0000, 0x0202], &[])
        .basic("ACME", "fan1", 1)
        .attr(1, 0x0202, 0x0000, TypedValue::uint(ZclType::ENUM8, 2))
        .attr(1, 0x0202, 0x0001, TypedValue::uint(ZclType::ENUM8, 0))
}

/// A metering plug: On/Off, Electrical Measurement, Metering.
fn meter() -> SimDevice {
    let u16v = |v: u64| TypedValue::uint(ZclType::U16, v);
    SimDevice::new(METER, 0x1014, LogicalType::Router, true, 0x1234)
        .endpoint(1, 0x0104, 0x0051, &[0x0000, 0x0006, 0x0702, 0x0B04], &[])
        .basic("ACME", "plug1", 1)
        .attr(
            1,
            0x0006,
            0x0000,
            TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(true))),
        )
        .attr(1, 0x0B04, 0x050B, TypedValue::int(ZclType::I16, 123))
        .attr(1, 0x0B04, 0x0505, u16v(230))
        .attr(1, 0x0B04, 0x0508, u16v(2))
        .attr(1, 0x0B04, 0x0600, u16v(1))
        .attr(1, 0x0B04, 0x0601, u16v(1))
        .attr(1, 0x0B04, 0x0602, u16v(1))
        .attr(1, 0x0B04, 0x0603, u16v(1))
        .attr(1, 0x0B04, 0x0604, u16v(1))
        .attr(1, 0x0B04, 0x0605, u16v(1))
        .attr(1, 0x0702, 0x0000, TypedValue::uint(ZclType::U48, 12345))
        .attr(1, 0x0702, 0x0300, TypedValue::uint(ZclType::ENUM8, 0))
        .attr(1, 0x0702, 0x0301, TypedValue::uint(ZclType::U24, 1))
        .attr(1, 0x0702, 0x0302, TypedValue::uint(ZclType::U24, 1000))
}

/// An IAS fire zone, alarming.
fn smoke() -> SimDevice {
    SimDevice::new(SMOKE, 0x1015, LogicalType::EndDevice, false, 0x1234)
        .endpoint(1, 0x0104, 0x0402, &[0x0000, 0x0500], &[])
        .basic("ACME", "smoke1", 1)
        .attr(1, 0x0500, 0x0001, TypedValue::uint(ZclType::ENUM16, 0x0028))
        .attr(1, 0x0500, 0x0002, TypedValue::uint(ZclType::MAP16, 0x0001))
}

fn air() -> SimDevice {
    let f = |v: f64| TypedValue::new(ZclType::SINGLE, ZclValue::Float(v));
    SimDevice::new(AIR, 0x1016, LogicalType::Router, true, 0x1234)
        .endpoint(1, 0x0104, 0x0302, &[0x0000, 0x040D, 0x042A], &[])
        .basic("ACME", "air1", 1)
        .attr(1, 0x040D, 0x0000, f(0.0006))
        .attr(1, 0x042A, 0x0000, f(18.0))
}

/// A remote: On/Off and Level as client clusters.
fn remote() -> SimDevice {
    SimDevice::new(REMOTE, 0x1017, LogicalType::EndDevice, false, 0x1234)
        .endpoint(1, 0x0104, 0x0820, &[0x0000], &[0x0006])
        .basic("ACME", "remote1", 1)
}

#[test]
fn a_thermostat_reads_and_takes_modes_and_setpoints() {
    let mut r = Rig::new(EpMap::default());
    r.join(thermostat());
    let e = r.ep_of(&dev_id(THERMO)).clone();
    assert_eq!(e.device_types()[1], map::device_type::THERMOSTAT);
    assert_eq!(e.group.variant(cluster::THERMOSTAT), 1);
    let v = &e.vals;
    assert_eq!(
        (v.local_temp, v.heat_sp, v.system_mode, v.running),
        (Some(2150), Some(2000), Some(4), 1)
    );
    assert_eq!((v.sp_min, v.sp_max), (Some(500), Some(3000)));
    r.sent_cmds();
    r.b.command(e.id, Cmd::SystemMode(0)).unwrap();
    r.pump();
    // Write Attributes SystemMode = off.
    assert_eq!(
        r.sent_cmds(),
        vec![(0x0201, 0x02, vec![0x1C, 0x00, 0x30, 0])]
    );
    r.b.command(
        e.id,
        Cmd::Setpoint {
            cool: false,
            value: 2250,
        },
    )
    .unwrap();
    r.pump();
    assert_eq!(
        r.sent_cmds(),
        vec![(0x0201, 0x02, vec![0x12, 0x00, 0x29, 0xCA, 0x08])]
    );
    // Past the limits it advertises (5–30 °C): refused, nothing sent.
    for value in [3001, 499] {
        assert_eq!(
            r.b.command(e.id, Cmd::Setpoint { cool: false, value }),
            Err(CmdError::Invalid)
        );
    }
    r.pump();
    assert!(r.sent_cmds().is_empty());
    // Cool on a heating-only thermostat: not a mode it has.
    assert_eq!(
        r.b.command(e.id, Cmd::SystemMode(3)),
        Err(CmdError::Invalid)
    );
}

#[test]
fn a_cover_goes_to_positions() {
    let mut r = Rig::new(EpMap::default());
    r.join(cover());
    let e = r.ep_of(&dev_id(COVER)).clone();
    assert_eq!(e.device_types()[1], map::device_type::WINDOW_COVERING);
    // ZCL 30 % closed = HA 70 % open = Matter 30.00 % closed.
    assert_eq!(e.vals.lift, Some(3000));
    assert_eq!(e.group.variant(cluster::WINDOW_COVERING), 3);
    // Tilt once reported: ZCL 40 % = HA 60 % open = Matter 40.00 %.
    let rep = r.sim.dev(COVER).ind(
        1,
        0x0104,
        0x0102,
        vec![0x18, 0x11, 0x0A, 0x09, 0x00, 0x20, 40],
    );
    r.hub.on_aps_indication(rep, r.now);
    r.pump();
    assert_eq!(r.b.ep(e.id).unwrap().vals.tilt, Some(4000));
    r.sent_cmds();
    r.b.command(e.id, Cmd::CoverLift(5000)).unwrap();
    r.b.command(e.id, Cmd::CoverOpen).unwrap();
    r.b.command(e.id, Cmd::CoverTilt(2500)).unwrap();
    r.pump();
    assert_eq!(
        r.sent_cmds(),
        vec![
            (0x0102, 0x05, vec![50]),
            (0x0102, 0x00, vec![]),
            (0x0102, 0x08, vec![25])
        ]
    );
    assert_eq!(r.b.ep(e.id).unwrap().vals.tilt_target, Some(2500));
}

#[test]
fn a_lock_and_a_fan() {
    let mut r = Rig::new(EpMap::default());
    r.join(lock());
    r.join(fan());
    let l = r.ep_of(&dev_id(LOCK)).clone();
    assert_eq!(l.device_types()[1], map::device_type::DOOR_LOCK);
    assert_eq!(l.vals.lock, Some(1));
    let f = r.ep_of(&dev_id(FAN)).clone();
    assert_eq!(f.device_types()[1], map::device_type::FAN);
    assert_eq!((f.vals.fan_mode, f.vals.fan_pct), (Some(2), Some(66)));
    r.sent_cmds();
    r.b.command(l.id, Cmd::Lock(false)).unwrap();
    r.b.command(f.id, Cmd::FanPercent(100)).unwrap();
    r.pump();
    assert_eq!(
        r.sent_cmds(),
        vec![
            (0x0101, 0x01, vec![0x00]),
            (0x0202, 0x02, vec![0x00, 0x00, 0x30, 3])
        ]
    );
    r.b.command(f.id, Cmd::FanMode(0)).unwrap();
    r.pump();
    assert_eq!(
        r.sent_cmds(),
        vec![(0x0202, 0x02, vec![0x00, 0x00, 0x30, 0])]
    );
}

#[test]
fn a_metering_plug_is_a_plug_and_an_electrical_sensor() {
    let mut r = Rig::new(EpMap::default());
    r.join(meter());
    let e = r.ep_of(&dev_id(METER)).clone();
    assert!(e.children.is_empty(), "{:?}", e.group.sig());
    assert_eq!(
        e.device_types(),
        vec![
            map::device_type::BRIDGED_NODE,
            map::device_type::ON_OFF_PLUG_IN_UNIT,
            map::device_type::ELECTRICAL_SENSOR
        ]
    );
    assert_eq!(
        e.clusters(),
        vec![
            cluster::ON_OFF,
            cluster::DESCRIPTOR,
            cluster::BRIDGED_DEVICE_BASIC_INFORMATION,
            cluster::ELECTRICAL_POWER,
            cluster::ELECTRICAL_ENERGY,
            cluster::POWER_TOPOLOGY
        ]
    );
    let v = &e.vals;
    assert_eq!(v.power, Some(123_000));
    assert_eq!(v.voltage, Some(230_000));
    assert_eq!(v.current, Some(2000));
    assert_eq!(v.energy, Some(12_345_000));
}

#[test]
fn smoke_air_quality_and_a_remote() {
    let mut r = Rig::new(EpMap::default());
    r.join(smoke());
    r.join(air());
    r.join(remote());
    let s = r.ep_of(&dev_id(SMOKE)).clone();
    assert_eq!(s.device_types()[1], map::device_type::SMOKE_CO_ALARM);
    assert_eq!(
        (s.vals.smoke, s.group.variant(cluster::SMOKE_CO_ALARM)),
        (Some(true), 1)
    );
    let a = r.ep_of(&dev_id(AIR)).clone();
    assert_eq!(
        a.device_types(),
        vec![
            map::device_type::BRIDGED_NODE,
            map::device_type::AIR_QUALITY_SENSOR
        ]
    );
    assert_eq!(
        a.clusters(),
        vec![
            cluster::DESCRIPTOR,
            cluster::BRIDGED_DEVICE_BASIC_INFORMATION,
            cluster::AIR_QUALITY,
            cluster::CO2,
            cluster::PM25
        ]
    );
    let (co2, u) = a.vals.gas(map::Gas::Co2).unwrap();
    assert!((co2 - 600.0).abs() < 0.01 && u == 0, "{co2} {u}");
    assert_eq!(a.vals.gas(map::Gas::Pm25), Some((18.0, 4)));
    // The remote: one Generic Switch per event type.
    let first = r.ep_of(&dev_id(REMOTE)).clone();
    let buttons: Vec<u16> = std::iter::once(first.id)
        .chain(first.children.iter().copied())
        .collect();
    assert!(buttons.len() >= 3, "{buttons:?}");
    for b in &buttons {
        assert!(
            r.b.ep(*b)
                .unwrap()
                .device_types()
                .contains(&map::device_type::GENERIC_SWITCH)
        );
    }
    let uid = r.b.ep(first.id).unwrap().group.funcs[0].uid.clone();
    let types = r.b.m.entities.get(&uid).unwrap().cap_list("event_types");
    let on = types.iter().position(|t| t == "on").unwrap();
    // Each button is named by its event type (TagList and FixedLabel).
    let labels: Vec<String> = buttons
        .iter()
        .map(|b| r.b.ep(*b).unwrap().label.clone().unwrap())
        .collect();
    assert_eq!(labels, types[..buttons.len()]);
    assert!(
        r.b.ep(buttons[on])
            .unwrap()
            .clusters()
            .contains(&cluster::FIXED_LABEL)
    );
    assert!(!a.clusters().contains(&cluster::FIXED_LABEL) && a.label.is_none());
    r.b.take_changes();
    // The remote sends On (cluster-specific, client to server).
    let ind = r
        .sim
        .dev(REMOTE)
        .ind(1, 0x0104, 0x0006, vec![0x01, 0x07, 0x01]);
    r.hub.on_aps_indication(ind, r.now);
    r.pump();
    let presses: Vec<Change> =
        r.b.take_changes()
            .into_iter()
            .filter(|c| matches!(c, Change::Press { .. }))
            .collect();
    assert_eq!(presses, vec![Change::Press { ep: buttons[on] }]);
}

#[test]
fn a_valve_from_its_entity() {
    let mut b = Bridge::new(EpMap::default());
    // The snapshot as the hub writes it (its topic first).
    let dev = json!({"id": "zb:1", "name": "Valve", "available": true, "interview": "complete", "disabled": false});
    let ent = json!({"uid": "zb:1:1:valve", "device": "zb:1", "key": "valve", "platform": "valve",
        "capabilities": {"reports_position": true, "supported_features": ["open", "close", "set_position"]}});
    let st =
        json!({"uid": "zb:1:1:valve", "state": "open", "attributes": {"current_position": 40}});
    b.on_api(&format!(
        r#"{{"type":"event","event":{{"topic":"snapshot","devices":[{dev}],"entities":[{ent}],"states":[{st}]}}}}"#
    ));
    let e = b.endpoints().values().next().unwrap().clone();
    assert_eq!(e.device_types()[1], map::device_type::WATER_VALVE);
    assert_eq!((e.vals.valve, e.vals.valve_level), (Some(1), Some(40)));
    assert_eq!(e.group.variant(cluster::VALVE), 1);
    b.command(
        e.id,
        Cmd::Valve {
            open: true,
            level: Some(70),
        },
    )
    .unwrap();
    b.command(
        e.id,
        Cmd::Valve {
            open: false,
            level: None,
        },
    )
    .unwrap();
    let out: Vec<J> = b
        .take_api()
        .iter()
        .map(|t| serde_json::from_str(t).unwrap())
        .collect();
    assert_eq!(out[0]["command"], "set_valve_position");
    assert_eq!(out[0]["params"]["position"], 70);
    assert_eq!(out[1]["command"], "close_valve");
}

#[test]
fn a_record_nesting_past_the_bound_is_not_parsed() {
    let dev = json!({"id": "zb:1", "name": "Valve", "available": true, "interview": "complete", "disabled": false});
    // A snapshot's records are parsed one by one: an entity whose
    // attribute nests to the bound is bridged, one level more is not.
    let snapshot = |n: usize| {
        let deep = format!("{}{}", "[".repeat(n), "]".repeat(n));
        format!(
            r#"{{"type":"event","event":{{"topic":"snapshot","devices":[{dev}],"entities":[{{"uid":"zb:1:1:valve","device":"zb:1","key":"valve","platform":"valve","x":{deep}}}],"states":[]}}}}"#
        )
    };
    let mut b = Bridge::new(EpMap::default());
    b.on_api(&snapshot(MAX_FRAME_DEPTH - 1));
    assert_eq!(b.endpoints().len(), 1);
    let mut b = Bridge::new(EpMap::default());
    b.on_api(&snapshot(MAX_FRAME_DEPTH));
    assert!(b.endpoints().is_empty());
}

#[test]
fn the_small_sort_is_stable() {
    let mut v = vec![(3, 'a'), (1, 'b'), (3, 'c'), (2, 'd'), (1, 'e')];
    map::sort_small(&mut v, |p| p.0);
    assert_eq!(v, [(1, 'b'), (1, 'e'), (2, 'd'), (3, 'a'), (3, 'c')]);
}
