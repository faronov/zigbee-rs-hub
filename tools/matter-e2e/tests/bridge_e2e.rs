//! The bridge's data model behind rs-matter's own Interaction Model
//! engine: rs-matter 0.4.1's end-to-end test harness (two Matter
//! instances on a fake network with a CASE session made for them; fetched
//! by `run.sh`, not kept here) reads and invokes as a controller does; the
//! real device engine with simulated devices feeds the bridge.
#![allow(dead_code, unused_imports, unused_macros)]
#![recursion_limit = "256"]

#[path = "../rs-matter/rs-matter/tests/common/mod.rs"]
mod common;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use hub_devices::api::ApiServer;
use hub_devices::hub::{Hub, HubConfig};
use hub_devices::resolve::MemoryCatalog;
use hub_devices::sim_device::{Sim, SimDevice};
use hub_devices::transport::MockTransport;
use hub_devices::zcl::{TypedValue, ZclType, ZclValue};
use hub_devices::zdo::LogicalType;
use hub_matter::bridge::Change;
use hub_matter::dm::{Dm, HubSide, Link};
use rs_matter::im::{AttrPath, GenericPath, IMStatusCode};
use serde_json::json;

use common::e2e::im::attributes::TestAttrResp;
use common::e2e::new_default_runner;

struct Engine {
    hub: Hub<MockTransport>,
    sim: Sim,
    api: ApiServer,
    sid: u64,
    now: u64,
    sent: Vec<String>,
}

struct Fake {
    e: Rc<RefCell<Engine>>,
    link: Arc<Link>,
    epoch: u32,
}

impl HubSide for Fake {
    fn open(&mut self, epoch: u32) {
        self.epoch = epoch;
        let mut e = self.e.borrow_mut();
        let e = &mut *e;
        let (sid, hello) = e.api.connect();
        e.sid = sid;
        self.link.push(epoch, hello);
        for f in e
            .api
            .handle_text(&mut e.hub, sid, r#"{"type":"auth","token":"t"}"#, e.now)
        {
            self.link.push(epoch, f);
        }
    }
    fn send(&mut self, text: String) -> bool {
        let mut e = self.e.borrow_mut();
        let e = &mut *e;
        e.sent.push(text.clone());
        for f in e.api.handle_text(&mut e.hub, e.sid, &text, e.now) {
            self.link.push(self.epoch, f);
        }
        true
    }
    fn load_map(&mut self) -> Option<String> {
        None
    }
    fn save_map(&mut self, _text: &str) {}
    fn now_ms(&self) -> Option<u64> {
        Some(self.e.borrow().now)
    }
}

fn pump(dm: &Dm<Fake>, e: &Rc<RefCell<Engine>>, link: &Arc<Link>, epoch: u32) {
    for _ in 0..3 {
        for _ in 0..50 {
            let changes = dm.ingest();
            let frames = {
                let mut g = e.borrow_mut();
                let g = &mut *g;
                let mut f: Vec<String> =
                    g.api.pump(&mut g.hub).into_iter().map(|(_, f)| f).collect();
                g.sim.run(&mut g.hub, g.now);
                f.extend(g.api.pump(&mut g.hub).into_iter().map(|(_, f)| f));
                f
            };
            let quiet = frames.is_empty() && changes.is_empty();
            for f in frames {
                link.push(epoch, f);
            }
            if changes.iter().any(|c| *c == Change::Structure) {
                dm.rebuild();
            }
            if quiet {
                break;
            }
        }
        e.borrow_mut().now += 2500;
    }
}

fn rig() -> (Dm<Fake>, Rc<RefCell<Engine>>, Arc<Link>) {
    rig_with(vec![sensor(), light()])
}

/// Rare device types (env `ZOO` for `every_attribute`): endpoints 2
/// thermostat, 3 cover, 4 lock, 5 fan, 6 metering plug, 7 smoke alarm, 8
/// air quality sensor, 9.. a remote's buttons.
fn zoo() -> (Dm<Fake>, Rc<RefCell<Engine>>, Arc<Link>) {
    rig_with(vec![
        thermostat(),
        cover(),
        lock(),
        fan(),
        meter(),
        smoke(),
        air(),
        remote(),
    ])
}

fn rig_with(devices: Vec<SimDevice>) -> (Dm<Fake>, Rc<RefCell<Engine>>, Arc<Link>) {
    let mut hub = Hub::new(
        MockTransport::default(),
        HubConfig::default(),
        Box::new(MemoryCatalog::default()),
    );
    hub.transport.network =
        Some(json!({"state": "up", "pan_id": 6754, "channel": 15, "permit_join_s": 0}));
    let e = Rc::new(RefCell::new(Engine {
        hub,
        sim: Sim::default(),
        api: ApiServer::new("zigbee-rs-hub 0.7.0", "t"),
        sid: 0,
        now: 1_000_000,
        sent: vec![],
    }));
    let link = Arc::new(Link::default());
    let dm = Dm::new(
        link.clone(),
        Fake {
            e: e.clone(),
            link: link.clone(),
            epoch: 0,
        },
        7,
    );
    pump(&dm, &e, &link, 1);
    for d in devices {
        {
            let mut g = e.borrow_mut();
            let (ieee, nwk) = (d.ieee, d.nwk);
            g.sim.devices.push(d);
            let now = g.now;
            g.hub.on_device_joined(ieee, nwk, now);
        }
        pump(&dm, &e, &link, 1);
    }
    (dm, e, link)
}

fn sensor() -> SimDevice {
    SimDevice::new(
        0x00158d0001000001,
        0x1001,
        LogicalType::EndDevice,
        true,
        0x115F,
    )
    .endpoint(
        1,
        0x0104,
        0x0302,
        &[0x0000, 0x0001, 0x0003, 0x0402, 0x0405],
        &[0x0003],
    )
    .basic("LUMI", "lumi.weather", 3)
    .attr(1, 0x0001, 0x0021, TypedValue::uint(ZclType::U8, 150))
    .attr(1, 0x0402, 0x0000, TypedValue::int(ZclType::I16, 2137))
    .attr(1, 0x0405, 0x0000, TypedValue::uint(ZclType::U16, 5520))
}

fn light() -> SimDevice {
    let u16v = |v: u64| TypedValue::uint(ZclType::U16, v);
    SimDevice::new(
        0x00158d0001000002,
        0x1002,
        LogicalType::Router,
        true,
        0x117C,
    )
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
    .attr(1, 0x0300, 0x400A, TypedValue::uint(ZclType::MAP16, 0x0010))
    .attr(1, 0x0300, 0x400B, u16v(250))
    .attr(1, 0x0300, 0x400C, u16v(454))
}

fn rand() -> impl rand_core::Rng {
    rs_matter::crypto::WeakTestOnlyRand::new_default()
}

#[test]
fn reads_through_the_interaction_model() {
    common::init_env_logger();
    let (dm, _e, _link) = rig();
    let p = |ep, cl, at| GenericPath::new(Some(ep), Some(cl), Some(at));
    let temp = p(2, 0x0402, 0);
    let hum = p(2, 0x0405, 0);
    let on = p(3, 0x0006, 0);
    let lvl = p(3, 0x0008, 0);
    let ct = p(3, 0x0300, 7);
    let label = p(3, 0x0039, 5);
    let reach = p(3, 0x0039, 17);
    let missing = p(9, 0x0006, 0);
    let input =
        [&temp, &hum, &on, &lvl, &ct, &label, &reach, &missing].map(|g| AttrPath::from_gp(g));
    let expected = [
        attr_data_path!(temp, Some(&2137i16)),
        attr_data_path!(hum, Some(&5520u16)),
        attr_data_path!(on, Some(&true)),
        attr_data_path!(lvl, Some(&254u8)),
        attr_data_path!(ct, Some(&370u16)),
        attr_data_path!(label, Some(&"TRADFRI bulb E27 WS opal 980lm")),
        attr_data_path!(reach, Some(&true)),
        attr_read_status_resp!(&missing, IMStatusCode::UnsupportedEndpoint),
    ];
    let runner = new_default_runner();
    runner.add_default_acl();
    runner.handle_read_reqs(dm.data_model(&runner.matter, rand()), &input, &expected);
}

#[test]
fn parts_lists() {
    common::init_env_logger();
    let (dm, _e, _link) = rig();
    let p = |ep| GenericPath::new(Some(ep), Some(0x001D), Some(3));
    let input = [p(0), p(1), p(2)].map(|g| AttrPath::from_gp(&g));
    let ep0: &[u16] = &[1, 2, 3];
    let ep1: &[u16] = &[2, 3];
    let ep2: &[u16] = &[];
    let expected = [
        attr_data_path!(p(0), Some(&ep0)),
        attr_data_path!(p(1), Some(&ep1)),
        attr_data_path!(p(2), Some(&ep2)),
    ];
    let runner = new_default_runner();
    runner.add_default_acl();
    runner.handle_read_reqs(dm.data_model(&runner.matter, rand()), &input, &expected);
}

/// An empty command struct (On, Off, Toggle).
#[derive(Debug)]
struct Empty;

impl rs_matter::tlv::ToTLV for Empty {
    fn to_tlv<W: rs_matter::tlv::TLVWrite>(
        &self,
        tag: &rs_matter::tlv::TLVTag,
        mut tw: W,
    ) -> Result<(), rs_matter::tlv::TlvError> {
        tw.start_struct(tag)?;
        tw.end_container()
    }

    fn tlv_iter(
        &self,
        _tag: rs_matter::tlv::TLVTag,
    ) -> impl Iterator<Item = Result<rs_matter::tlv::TLV<'_>, rs_matter::tlv::TlvError>> {
        core::iter::empty()
    }
}

/// MoveToLevelWithOnOff {level, transitionTime, optionsMask, optionsOverride}.
#[derive(Debug)]
struct ToLevel(u8, u16);

impl rs_matter::tlv::ToTLV for ToLevel {
    fn to_tlv<W: rs_matter::tlv::TLVWrite>(
        &self,
        tag: &rs_matter::tlv::TLVTag,
        mut tw: W,
    ) -> Result<(), rs_matter::tlv::TlvError> {
        use rs_matter::tlv::TLVTag::Context;
        tw.start_struct(tag)?;
        tw.u8(&Context(0), self.0)?;
        tw.u16(&Context(1), self.1)?;
        tw.u8(&Context(2), 0)?;
        tw.u8(&Context(3), 0)?;
        tw.end_container()
    }

    fn tlv_iter(
        &self,
        _tag: rs_matter::tlv::TLVTag,
    ) -> impl Iterator<Item = Result<rs_matter::tlv::TLV<'_>, rs_matter::tlv::TlvError>> {
        core::iter::empty()
    }
}

#[test]
fn commands_reach_the_hub() {
    use common::e2e::im::commands::{TestCmdData, TestCmdResp};
    use rs_matter::im::{CmdPath, CmdStatus};
    common::init_env_logger();
    let (dm, e, _link) = rig();
    e.borrow_mut().sent.clear();
    let off = CmdPath::new(Some(3), Some(0x0006), Some(0x00));
    let lvl = CmdPath::new(Some(3), Some(0x0008), Some(0x04));
    let sensor_off = CmdPath::new(Some(2), Some(0x0006), Some(0x00));
    let input = [
        TestCmdData::new(off.clone(), &Empty).with_command_ref(0),
        TestCmdData::new(lvl.clone(), &ToLevel(100, 10)).with_command_ref(1),
        TestCmdData::new(sensor_off.clone(), &Empty).with_command_ref(2),
    ];
    let expected = [
        TestCmdResp::Status(CmdStatus::new(off, IMStatusCode::Success, None, Some(0))),
        TestCmdResp::Status(CmdStatus::new(lvl, IMStatusCode::Success, None, Some(1))),
        TestCmdResp::Status(CmdStatus::new(
            sensor_off,
            IMStatusCode::UnsupportedCluster,
            None,
            Some(2),
        )),
    ];
    let runner = new_default_runner();
    runner.add_default_acl();
    runner.handle_commands(dm.data_model(&runner.matter, rand()), &input, &expected);
    let sent: Vec<serde_json::Value> = e
        .borrow()
        .sent
        .iter()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    let cmds: Vec<(String, serde_json::Value)> = sent
        .iter()
        .filter(|v| v["type"] == "entities/command")
        .map(|v| {
            (
                v["command"].as_str().unwrap().to_string(),
                v["params"].clone(),
            )
        })
        .collect();
    assert_eq!(
        cmds,
        vec![
            ("turn_off".to_string(), json!({})),
            (
                "turn_on".to_string(),
                json!({"brightness": 100, "transition": 1.0})
            ),
        ]
    );
}

/// Every attribute of cluster `CL` (hex) on endpoint `EP`, as a controller
/// reads it (`run.sh`: no expectations, the diff lists what came back).
#[test]
#[ignore]
fn every_attribute() {
    common::init_env_logger();
    let (dm, _e, _link) = if std::env::var("ZOO").is_ok() {
        zoo()
    } else {
        rig()
    };
    let ep: u16 = std::env::var("EP").unwrap().parse().unwrap();
    let cl: u32 = u32::from_str_radix(&std::env::var("CL").unwrap(), 16).unwrap();
    let input = [AttrPath::from_gp(&GenericPath::new(
        Some(ep),
        Some(cl),
        None,
    ))];
    let expected: [TestAttrResp; 0] = [];
    let runner = new_default_runner();
    runner.add_default_acl();
    runner.handle_read_reqs(dm.data_model(&runner.matter, rand()), &input, &expected);
}

fn thermostat() -> SimDevice {
    let i16v = |v: i64| TypedValue::int(ZclType::I16, v);
    SimDevice::new(
        0x00158d0001000010,
        0x1010,
        LogicalType::Router,
        true,
        0x1234,
    )
    .endpoint(1, 0x0104, 0x0301, &[0x0000, 0x0201], &[])
    .basic("ACME", "trv1", 1)
    .attr(1, 0x0201, 0x0000, i16v(2150))
    .attr(1, 0x0201, 0x0012, i16v(2000))
    .attr(1, 0x0201, 0x001B, TypedValue::uint(ZclType::ENUM8, 2))
    .attr(1, 0x0201, 0x001C, TypedValue::uint(ZclType::ENUM8, 4))
}

fn cover() -> SimDevice {
    SimDevice::new(
        0x00158d0001000011,
        0x1011,
        LogicalType::Router,
        true,
        0x1234,
    )
    .endpoint(1, 0x0104, 0x0202, &[0x0000, 0x0102], &[])
    .basic("ACME", "blind1", 1)
    .attr(1, 0x0102, 0x0008, TypedValue::uint(ZclType::U8, 30))
}

fn lock() -> SimDevice {
    SimDevice::new(
        0x00158d0001000012,
        0x1012,
        LogicalType::EndDevice,
        true,
        0x1234,
    )
    .endpoint(1, 0x0104, 0x000A, &[0x0000, 0x0101], &[])
    .basic("ACME", "lock1", 1)
    .attr(1, 0x0101, 0x0000, TypedValue::uint(ZclType::ENUM8, 1))
}

fn fan() -> SimDevice {
    SimDevice::new(
        0x00158d0001000013,
        0x1013,
        LogicalType::Router,
        true,
        0x1234,
    )
    .endpoint(1, 0x0104, 0x0300, &[0x0000, 0x0202], &[])
    .basic("ACME", "fan1", 1)
    .attr(1, 0x0202, 0x0000, TypedValue::uint(ZclType::ENUM8, 2))
}

fn meter() -> SimDevice {
    let u16v = |v: u64| TypedValue::uint(ZclType::U16, v);
    SimDevice::new(
        0x00158d0001000014,
        0x1014,
        LogicalType::Router,
        true,
        0x1234,
    )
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
    .attr(1, 0x0702, 0x0000, TypedValue::uint(ZclType::U48, 12345))
    .attr(1, 0x0702, 0x0300, TypedValue::uint(ZclType::ENUM8, 0))
    .attr(1, 0x0702, 0x0301, TypedValue::uint(ZclType::U24, 1))
    .attr(1, 0x0702, 0x0302, TypedValue::uint(ZclType::U24, 1000))
}

fn smoke() -> SimDevice {
    SimDevice::new(
        0x00158d0001000015,
        0x1015,
        LogicalType::EndDevice,
        false,
        0x1234,
    )
    .endpoint(1, 0x0104, 0x0402, &[0x0000, 0x0500], &[])
    .basic("ACME", "smoke1", 1)
    .attr(1, 0x0500, 0x0001, TypedValue::uint(ZclType::ENUM16, 0x0028))
    .attr(1, 0x0500, 0x0002, TypedValue::uint(ZclType::MAP16, 0x0001))
}

fn air() -> SimDevice {
    let f = |v: f64| TypedValue::new(ZclType::SINGLE, ZclValue::Float(v));
    SimDevice::new(
        0x00158d0001000016,
        0x1016,
        LogicalType::Router,
        true,
        0x1234,
    )
    .endpoint(1, 0x0104, 0x0302, &[0x0000, 0x040D, 0x042A], &[])
    .basic("ACME", "air1", 1)
    .attr(1, 0x040D, 0x0000, f(0.0006))
    .attr(1, 0x042A, 0x0000, f(18.0))
}

fn remote() -> SimDevice {
    SimDevice::new(
        0x00158d0001000017,
        0x1017,
        LogicalType::EndDevice,
        false,
        0x1234,
    )
    .endpoint(1, 0x0104, 0x0820, &[0x0000], &[0x0006])
    .basic("ACME", "remote1", 1)
}

#[test]
fn zoo_reads() {
    common::init_env_logger();
    let (dm, _e, _link) = zoo();
    let p = |ep, cl, at| GenericPath::new(Some(ep), Some(cl), Some(at));
    let paths = [
        p(2, 0x0201, 0x0000),
        p(2, 0x0201, 0x001C),
        p(2, 0x0201, 0x0012),
        p(3, 0x0102, 0x000E),
        p(4, 0x0101, 0x0000),
        p(5, 0x0202, 0x0000),
        p(5, 0x0202, 0x0002),
        p(6, 0x0090, 0x0008),
        p(6, 0x0090, 0x0004),
        p(7, 0x005C, 0x0000),
        p(7, 0x005C, 0x0001),
        p(8, 0x042A, 0x0000),
        p(8, 0x005B, 0x0000),
        p(9, 0x003B, 0x0000),
    ];
    let input = paths.clone().map(|g| AttrPath::from_gp(&g));
    let expected = [
        attr_data_path!(paths[0], Some(&2150i16)),
        attr_data_path!(paths[1], Some(&4u8)),
        attr_data_path!(paths[2], Some(&2000i16)),
        attr_data_path!(paths[3], Some(&3000u16)),
        attr_data_path!(paths[4], Some(&1u8)),
        attr_data_path!(paths[5], Some(&2u8)),
        attr_data_path!(paths[6], Some(&66u8)),
        attr_data_path!(paths[7], Some(&123_000i64)),
        attr_data_path!(paths[8], Some(&230_000i64)),
        attr_data_path!(paths[9], Some(&1u8)),
        attr_data_path!(paths[10], Some(&2u8)),
        attr_data_path!(paths[11], Some(&18.0f32)),
        attr_data_path!(paths[12], Some(&2u8)),
        attr_data_path!(paths[13], Some(&2u8)),
    ];
    let runner = new_default_runner();
    runner.add_default_acl();
    runner.handle_read_reqs(dm.data_model(&runner.matter, rand()), &input, &expected);
}

/// GoToLiftPercentage {liftPercent100thsValue}.
#[derive(Debug)]
struct Lift(u16);

impl rs_matter::tlv::ToTLV for Lift {
    fn to_tlv<W: rs_matter::tlv::TLVWrite>(
        &self,
        tag: &rs_matter::tlv::TLVTag,
        mut tw: W,
    ) -> Result<(), rs_matter::tlv::TlvError> {
        tw.start_struct(tag)?;
        tw.u16(&rs_matter::tlv::TLVTag::Context(0), self.0)?;
        tw.end_container()
    }

    fn tlv_iter(
        &self,
        _tag: rs_matter::tlv::TLVTag,
    ) -> impl Iterator<Item = Result<rs_matter::tlv::TLV<'_>, rs_matter::tlv::TlvError>> {
        core::iter::empty()
    }
}

/// SetpointRaiseLower {mode, amount}.
#[derive(Debug)]
struct RaiseLower(u8, i8);

impl rs_matter::tlv::ToTLV for RaiseLower {
    fn to_tlv<W: rs_matter::tlv::TLVWrite>(
        &self,
        tag: &rs_matter::tlv::TLVTag,
        mut tw: W,
    ) -> Result<(), rs_matter::tlv::TlvError> {
        use rs_matter::tlv::TLVTag::Context;
        tw.start_struct(tag)?;
        tw.u8(&Context(0), self.0)?;
        tw.i8(&Context(1), self.1)?;
        tw.end_container()
    }

    fn tlv_iter(
        &self,
        _tag: rs_matter::tlv::TLVTag,
    ) -> impl Iterator<Item = Result<rs_matter::tlv::TLV<'_>, rs_matter::tlv::TlvError>> {
        core::iter::empty()
    }
}

/// The hub commands sent since the last call.
fn hub_cmds(e: &Rc<RefCell<Engine>>) -> Vec<(String, serde_json::Value)> {
    let sent: Vec<serde_json::Value> = e
        .borrow_mut()
        .sent
        .drain(..)
        .map(|s| serde_json::from_str(&s).unwrap())
        .collect();
    sent.iter()
        .filter(|v| v["type"] == "entities/command")
        .map(|v| {
            (
                v["command"].as_str().unwrap().to_string(),
                v["params"].clone(),
            )
        })
        .collect()
}

#[test]
fn zoo_commands_and_writes() {
    use common::e2e::im::attributes::TestAttrData;
    use common::e2e::im::commands::{TestCmdData, TestCmdResp};
    use rs_matter::im::{AttrStatus, CmdPath, CmdStatus};
    common::init_env_logger();
    let (dm, e, _link) = zoo();
    e.borrow_mut().sent.clear();
    let lift = CmdPath::new(Some(3), Some(0x0102), Some(0x05));
    let unlock = CmdPath::new(Some(4), Some(0x0101), Some(0x01));
    let raise = CmdPath::new(Some(2), Some(0x0201), Some(0x00));
    let input = [
        TestCmdData::new(lift.clone(), &Lift(5000)).with_command_ref(0),
        TestCmdData::new(unlock.clone(), &Empty).with_command_ref(1),
        TestCmdData::new(raise.clone(), &RaiseLower(0, 5)).with_command_ref(2),
    ];
    let expected = [
        TestCmdResp::Status(CmdStatus::new(lift, IMStatusCode::Success, None, Some(0))),
        // Door Lock's commands are timed (Matter Core 8.7): an untimed
        // UnlockDoor is refused by rs-matter's IM before the bridge sees it.
        TestCmdResp::Status(CmdStatus::new(
            unlock,
            IMStatusCode::NeedsTimedInteraction,
            None,
            Some(1),
        )),
        TestCmdResp::Status(CmdStatus::new(raise, IMStatusCode::Success, None, Some(2))),
    ];
    let runner = new_default_runner();
    runner.add_default_acl();
    runner.handle_commands(dm.data_model(&runner.matter, rand()), &input, &expected);
    assert_eq!(
        hub_cmds(&e),
        vec![
            ("set_cover_position".to_string(), json!({"position": 50})),
            ("set_temperature".to_string(), json!({"temperature": 20.5})),
        ]
    );
    let gp = |ep, cl, at| GenericPath::new(Some(ep), Some(cl), Some(at));
    let (mode, fan_mode, pct, heat) = (
        gp(2, 0x0201, 0x001C),
        gp(5, 0x0202, 0x0000),
        gp(5, 0x0202, 0x0002),
        gp(2, 0x0201, 0x0012),
    );
    let (off, high, half, too_hot) = (0u8, 3u8, 50u8, 4000i16);
    let writes = [
        TestAttrData::new(None, AttrPath::from_gp(&mode), &off as _),
        TestAttrData::new(None, AttrPath::from_gp(&fan_mode), &high as _),
        TestAttrData::new(None, AttrPath::from_gp(&pct), &half as _),
        TestAttrData::new(None, AttrPath::from_gp(&heat), &too_hot as _),
    ];
    // 40 °C: past the thermostat's MaxHeatSetpointLimit.
    let statuses = [
        AttrStatus::from_gp(&mode, IMStatusCode::Success, None),
        AttrStatus::from_gp(&fan_mode, IMStatusCode::Success, None),
        AttrStatus::from_gp(&pct, IMStatusCode::Success, None),
        AttrStatus::from_gp(&heat, IMStatusCode::ConstraintError, None),
    ];
    runner.handle_write_reqs(dm.data_model(&runner.matter, rand()), &writes, &statuses);
    assert_eq!(
        hub_cmds(&e),
        vec![
            ("set_hvac_mode".to_string(), json!({"hvac_mode": "off"})),
            ("set_percentage".to_string(), json!({"percentage": 100})),
            ("set_percentage".to_string(), json!({"percentage": 50})),
        ]
    );
}

/// A SemanticTagStruct {mfgCode: null, namespaceID: Switches, tag, label}.
#[derive(Debug)]
struct Tag(u8, &'static str);

impl rs_matter::tlv::ToTLV for Tag {
    fn to_tlv<W: rs_matter::tlv::TLVWrite>(
        &self,
        tag: &rs_matter::tlv::TLVTag,
        mut tw: W,
    ) -> Result<(), rs_matter::tlv::TlvError> {
        use rs_matter::tlv::TLVTag::Context;
        tw.start_struct(tag)?;
        tw.null(&Context(0))?;
        tw.u8(&Context(1), 0x43)?;
        tw.u8(&Context(2), self.0)?;
        tw.utf8(&Context(3), self.1)?;
        tw.end_container()
    }

    fn tlv_iter(
        &self,
        _tag: rs_matter::tlv::TLVTag,
    ) -> impl Iterator<Item = Result<rs_matter::tlv::TLV<'_>, rs_matter::tlv::TlvError>> {
        core::iter::empty()
    }
}

/// A LabelStruct {label: "ha_entitylabel", value}.
#[derive(Debug)]
struct Label(&'static str);

impl rs_matter::tlv::ToTLV for Label {
    fn to_tlv<W: rs_matter::tlv::TLVWrite>(
        &self,
        tag: &rs_matter::tlv::TLVTag,
        mut tw: W,
    ) -> Result<(), rs_matter::tlv::TlvError> {
        use rs_matter::tlv::TLVTag::Context;
        tw.start_struct(tag)?;
        tw.utf8(&Context(0), "ha_entitylabel")?;
        tw.utf8(&Context(1), self.0)?;
        tw.end_container()
    }

    fn tlv_iter(
        &self,
        _tag: rs_matter::tlv::TLVTag,
    ) -> impl Iterator<Item = Result<rs_matter::tlv::TLV<'_>, rs_matter::tlv::TlvError>> {
        core::iter::empty()
    }
}

#[test]
fn zoo_buttons_are_named() {
    common::init_env_logger();
    let (dm, _e, _link) = zoo();
    let tags = |ep| GenericPath::new(Some(ep), Some(0x001D), Some(0x0004));
    let labels = |ep| GenericPath::new(Some(ep), Some(0x0040), Some(0x0000));
    // Home Assistant reads the labels by the bridged device's vendor and
    // product: the bridge's test ones.
    let vid = GenericPath::new(Some(9), Some(0x0039), Some(0x0002));
    let pid = GenericPath::new(Some(9), Some(0x0039), Some(0x0004));
    let input = [
        tags(9),
        labels(9),
        tags(10),
        labels(10),
        vid.clone(),
        pid.clone(),
    ]
    .map(|g| AttrPath::from_gp(&g));
    let (on, off): (&[Tag], &[Tag]) = (&[Tag(0x00, "On")], &[Tag(0x01, "Off")]);
    let (on_l, off_l): (&[Label], &[Label]) = (&[Label("On")], &[Label("Off")]);
    // The hub lists the remote's event types as off, on, toggle.
    let expected = [
        attr_data_path!(tags(9), Some(&off)),
        attr_data_path!(labels(9), Some(&off_l)),
        attr_data_path!(tags(10), Some(&on)),
        attr_data_path!(labels(10), Some(&on_l)),
        attr_data_path!(vid, Some(&0xFFF1u16)),
        attr_data_path!(pid, Some(&0x8001u16)),
    ];
    let runner = new_default_runner();
    runner.add_default_acl();
    runner.handle_read_reqs(dm.data_model(&runner.matter, rand()), &input, &expected);
}

#[test]
fn zoo_layout() {
    let (dm, _e, _link) = zoo();
    let eps: Vec<(u16, Vec<u16>)> = dm
        .node_endpoints()
        .into_iter()
        .map(|(ep, dts, _)| (ep, dts))
        .collect();
    let dt = |ep: u16| eps.iter().find(|(e, _)| *e == ep).map(|(_, d)| d.clone());
    assert_eq!(dt(2), Some(vec![0x13, 0x301]));
    assert_eq!(dt(3), Some(vec![0x13, 0x202]));
    assert_eq!(dt(4), Some(vec![0x13, 0x0A]));
    assert_eq!(dt(5), Some(vec![0x13, 0x2B]));
    assert_eq!(dt(6), Some(vec![0x13, 0x10A, 0x510]));
    assert_eq!(dt(7), Some(vec![0x13, 0x76]));
    assert_eq!(dt(8), Some(vec![0x13, 0x2C]));
    assert_eq!(dt(9), Some(vec![0x13, 0x0F]));
    assert_eq!(dt(10), Some(vec![0x0F]));
}
