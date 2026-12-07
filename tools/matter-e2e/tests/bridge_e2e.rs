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
    for d in [sensor(), light()] {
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
    runner.handle_read_reqs(dm.data_model(rand()), &input, &expected);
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
    runner.handle_read_reqs(dm.data_model(rand()), &input, &expected);
}

/// An empty command struct (On, Off, Toggle).
#[derive(Debug)]
struct Empty;

impl rs_matter::tlv::ToTLV for Empty {
    fn to_tlv<W: rs_matter::tlv::TLVWrite>(
        &self,
        tag: &rs_matter::tlv::TLVTag,
        mut tw: W,
    ) -> Result<(), rs_matter::error::Error> {
        tw.start_struct(tag)?;
        tw.end_container()
    }

    fn tlv_iter(
        &self,
        _tag: rs_matter::tlv::TLVTag,
    ) -> impl Iterator<Item = Result<rs_matter::tlv::TLV<'_>, rs_matter::error::Error>> {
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
    ) -> Result<(), rs_matter::error::Error> {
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
    ) -> impl Iterator<Item = Result<rs_matter::tlv::TLV<'_>, rs_matter::error::Error>> {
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
    runner.handle_commands(dm.data_model(rand()), &input, &expected);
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
    let (dm, _e, _link) = rig();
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
    runner.handle_read_reqs(dm.data_model(rand()), &input, &expected);
}
