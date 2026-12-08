//! The data model's node against the real device engine: what the hub's
//! devices become as endpoints, device types and clusters.

use std::cell::RefCell;
use std::rc::Rc;

use hub_devices::api::ApiServer;
use hub_devices::hub::{Hub, HubConfig};
use hub_devices::resolve::MemoryCatalog;
use hub_devices::sim_device::{Sim, SimDevice};
use hub_devices::transport::MockTransport;
use hub_devices::zcl::{TypedValue, ZclType, ZclValue};
use hub_devices::zdo::LogicalType;
use serde_json::json;

use super::*;

struct Engine {
    hub: Hub<MockTransport>,
    sim: Sim,
    api: ApiServer,
    sid: u64,
    now: u64,
}

/// [`HubSide`] on the engine, synchronously.
struct Fake {
    e: Rc<RefCell<Engine>>,
    link: Arc<Link>,
    epoch: u32,
    map: Rc<RefCell<Option<String>>>,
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
        for f in e.api.handle_text(&mut e.hub, e.sid, &text, e.now) {
            self.link.push(self.epoch, f);
        }
        true
    }

    fn load_map(&mut self) -> Option<String> {
        self.map.borrow().clone()
    }

    fn save_map(&mut self, text: &str) {
        *self.map.borrow_mut() = Some(text.to_string());
    }

    fn now_ms(&self) -> Option<u64> {
        Some(self.e.borrow().now)
    }
}

type Shared<T> = Rc<RefCell<T>>;

fn rig() -> (Dm<Fake>, Shared<Engine>, Shared<Option<String>>) {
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
    }));
    let map = Rc::new(RefCell::new(None));
    let link = Arc::new(Link::default());
    let fake = Fake {
        e: e.clone(),
        link: link.clone(),
        epoch: 0,
        map: map.clone(),
    };
    (Dm::new(link, fake, 7), e, map)
}

/// Everything until quiet, the layouts settled, the node rebuilt.
fn pump(dm: &Dm<Fake>, e: &Rc<RefCell<Engine>>) {
    for _ in 0..3 {
        for _ in 0..50 {
            let mut changes = dm.ingest();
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
                dm.link.push(dm.epoch.get(), f);
            }
            if changes.drain(..).any(|c| c == Change::Structure) {
                dm.rebuild();
            }
            if quiet {
                break;
            }
        }
        e.borrow_mut().now += 2500;
    }
}

fn join(dm: &Dm<Fake>, e: &Rc<RefCell<Engine>>, d: SimDevice) {
    {
        let mut g = e.borrow_mut();
        let (ieee, nwk) = (d.ieee, d.nwk);
        g.sim.devices.push(d);
        let now = g.now;
        g.hub.on_device_joined(ieee, nwk, now);
    }
    pump(dm, e);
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

#[test]
fn the_node_follows_the_hubs_devices() {
    let (dm, e, map) = rig();
    pump(&dm, &e);
    // Before any device: the root and the aggregator.
    let node = dm.node_endpoints();
    assert_eq!(node.iter().map(|n| n.0).collect::<Vec<_>>(), vec![0, 1]);
    assert_eq!(node[1].1, vec![0x000E]);
    assert_eq!(node[1].2, vec![0x001D]);
    join(&dm, &e, sensor());
    join(&dm, &e, light());
    let node = dm.node_endpoints();
    assert_eq!(
        &node[2..],
        &[
            (
                2,
                vec![0x0013, 0x0307, 0x0302],
                vec![0x001D, 0x002F, 0x0039, 0x0402, 0x0405]
            ),
            (
                3,
                vec![0x0013, 0x010C],
                vec![0x0006, 0x0008, 0x001D, 0x0039, 0x0300]
            ),
        ]
    );
    // Every cluster has its metadata (no cluster of an endpoint lost).
    assert!(
        map.borrow()
            .as_deref()
            .is_some_and(|m| m.contains("zb:00158d0001000002#0 Ldc250-454 3")),
        "{:?}",
        map.borrow()
    );
    // The parts of the aggregator, the values the handlers serve.
    let h = Handlers(&dm);
    assert_eq!(h.parts(AGGREGATOR_EP), vec![2, 3]);
    assert_eq!(dm.with_ep(2, |e| e.vals.temperature).unwrap(), Some(2137));
    assert_eq!(
        dm.with_ep(3, |e| (e.vals.on, e.vals.level, e.vals.mireds))
            .unwrap(),
        (Some(true), Some(254), Some(370))
    );
    // A Matter command: the hub's request, the device's ZCL frame.
    e.borrow_mut().sim.log.clear();
    dm.command(3, Cmd::OnOff(false)).unwrap();
    pump(&dm, &e);
    let sent: Vec<(u16, u8)> = e
        .borrow_mut()
        .sim
        .log
        .drain(..)
        .filter_map(|s| match s {
            // Cluster-specific frames: the command, not the engine's reads.
            hub_devices::transport::Sent::Aps(a) if a.payload[0] & 0x03 == 1 => {
                Some((a.cluster, a.payload[2]))
            }
            _ => None,
        })
        .collect();
    assert_eq!(sent, vec![(0x0006, 0x00)]);
    assert_eq!(dm.with_ep(3, |e| e.vals.on).unwrap(), Some(false));
}

/// The bridge's attribute and cluster IDs are rs-matter's (the bridge
/// itself has no Matter types).
#[test]
fn the_bridges_ids_are_matters() {
    use crate::bridge::attr as a;
    let pairs: [(u32, u32); 23] = [
        (
            a::CURRENT_LIFT_100THS,
            wc::AttributeId::CurrentPositionLiftPercent100ths as u32,
        ),
        (
            a::CURRENT_TILT_100THS,
            wc::AttributeId::CurrentPositionTiltPercent100ths as u32,
        ),
        (
            a::TARGET_LIFT_100THS,
            wc::AttributeId::TargetPositionLiftPercent100ths as u32,
        ),
        (
            a::TARGET_TILT_100THS,
            wc::AttributeId::TargetPositionTiltPercent100ths as u32,
        ),
        (
            a::OPERATIONAL_STATUS,
            wc::AttributeId::OperationalStatus as u32,
        ),
        (
            a::LOCAL_TEMPERATURE,
            ts::AttributeId::LocalTemperature as u32,
        ),
        (
            a::OCCUPIED_HEATING_SETPOINT,
            ts::AttributeId::OccupiedHeatingSetpoint as u32,
        ),
        (
            a::OCCUPIED_COOLING_SETPOINT,
            ts::AttributeId::OccupiedCoolingSetpoint as u32,
        ),
        (a::SYSTEM_MODE, ts::AttributeId::SystemMode as u32),
        (
            a::RUNNING_STATE,
            ts::AttributeId::ThermostatRunningState as u32,
        ),
        (a::LOCK_STATE, dl::AttributeId::LockState as u32),
        (a::FAN_MODE, fc::AttributeId::FanMode as u32),
        (a::PERCENT_SETTING, fc::AttributeId::PercentSetting as u32),
        (a::PERCENT_CURRENT, fc::AttributeId::PercentCurrent as u32),
        (
            a::VALVE_CURRENT_STATE,
            vcc::AttributeId::CurrentState as u32,
        ),
        (a::VALVE_TARGET_STATE, vcc::AttributeId::TargetState as u32),
        (
            a::VALVE_CURRENT_LEVEL,
            vcc::AttributeId::CurrentLevel as u32,
        ),
        (a::VOLTAGE, epm::AttributeId::Voltage as u32),
        (a::ACTIVE_CURRENT, epm::AttributeId::ActiveCurrent as u32),
        (a::ACTIVE_POWER, epm::AttributeId::ActivePower as u32),
        (
            a::CUMULATIVE_ENERGY_IMPORTED,
            eem::AttributeId::CumulativeEnergyImported as u32,
        ),
        (a::SMOKE_STATE, sca::AttributeId::SmokeState as u32),
        (a::CO_STATE, sca::AttributeId::COState as u32),
    ];
    for (i, (ours, theirs)) in pairs.iter().enumerate() {
        assert_eq!(ours, theirs, "pair {i}");
    }
    for (ours, c) in [
        (cl::WINDOW_COVERING, WC_LIFT_TILT.id),
        (cl::THERMOSTAT, THERMO_HEAT.id),
        (cl::DOOR_LOCK, LOCK_CLUSTER.id),
        (cl::FAN_CONTROL, FAN_CLUSTER.id),
        (cl::VALVE, VALVE_CLUSTER.id),
        (cl::ELECTRICAL_POWER, EPM_CLUSTER.id),
        (cl::ELECTRICAL_ENERGY, EEM_CLUSTER.id),
        (cl::POWER_TOPOLOGY, TOPO_CLUSTER.id),
        (cl::AIR_QUALITY, AQ_CLUSTER.id),
        (cl::SMOKE_CO_ALARM, SMOKE_CO_CLUSTER.id),
        (cl::SWITCH, SWITCH_CLUSTER.id),
    ] {
        assert_eq!(ours, c);
    }
    for g in Gas::ALL {
        assert_eq!(cluster_def(g.cluster(), 0).unwrap().id, g.cluster());
    }
}

#[test]
fn air_quality_from_pm25_or_co2() {
    let mut v = Vals::default();
    assert_eq!(air_quality(&v), aq::AirQualityEnum::Unknown);
    v.gas[Gas::Co2.index()] = Some((1200f32.to_bits(), 0));
    assert_eq!(air_quality(&v), aq::AirQualityEnum::Moderate);
    v.gas[Gas::Pm25.index()] = Some((8f32.to_bits(), 4));
    assert_eq!(air_quality(&v), aq::AirQualityEnum::Good);
}
