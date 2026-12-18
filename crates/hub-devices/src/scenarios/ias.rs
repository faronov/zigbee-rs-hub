//! IAS Zone enrollment: a zone that waits for an unsolicited Zone Enroll
//! Response (auto-enroll) and leaves the network while it is not enrolled,
//! as the OSRAM SMART+ Motion Sensor (a CentraLite design) does.

use super::*;
use crate::model::LayerSource;
use crate::testutil::sim::{Sim, SimDevice};
use crate::testutil::yaml::load_definition;
use crate::transport::{ApsRequest, Sent};
use crate::zcl::{TypedValue, ZclType};
use crate::zdo::LogicalType;

const MOTION: u64 = 0x000d_6f00_0000_0001;
const ID: &str = "zb:000d6f0000000001";

/// The catalog's `osram/ac01353010g` (generated from
/// zigbee-herdsman-converters' `devices/osram.ts`).
const DEF: &str = r#"
zdef: 1
id: osram/ac01353010g
revision: 1
vendor: OSRAM
model: AC01353010G
match: [{model: Motion Sensor-A}]
device:
  battery: {voltage_to_percent: [2100, 3000]}
configure:
  - report: {cluster: 0x0001, attr: 0x003E, type: map32, report: [3600, 65000, 0]}
entities:
  - key: occupancy
    platform: binary_sensor
    device_class: occupancy
    zcl: {cluster: 0x0500, attr: 0x0002, type: map16}
    from: "bit(x, 1)"
"#;

/// The sensor's endpoints and Basic as it reports them.
fn motion() -> SimDevice {
    SimDevice::new(MOTION, 0x71BE, LogicalType::EndDevice, false, 0x104E)
        .endpoint(
            1,
            0x0104,
            0x0402,
            &[0x0000, 0x0001, 0x0003, 0x0020, 0x0402, 0x0500, 0x0B05],
            &[0x0019],
        )
        .endpoint(
            2,
            0x0104,
            0x0107,
            &[0x0000, 0x0001, 0x0003, 0x0406, 0x0B05],
            &[0x0003],
        )
        .basic("CentraLite", "Motion Sensor-A", 0x03)
        .attr(1, 0x0500, 0x0000, TypedValue::uint(ZclType::ENUM8, 0))
        .attr(1, 0x0500, 0x0001, TypedValue::uint(ZclType::ENUM16, 0x000D))
        .attr(1, 0x0500, 0x0002, TypedValue::uint(ZclType::MAP16, 0))
        .attr(1, 0x0402, 0x0000, TypedValue::int(ZclType::I16, 2137))
        .attr(1, 0x0001, 0x0020, TypedValue::uint(ZclType::U8, 29))
        .attr(2, 0x0406, 0x0000, TypedValue::uint(ZclType::MAP8, 0))
}

fn hub() -> Hub<MockTransport> {
    let mut cat = crate::resolve::MemoryCatalog::default();
    cat.insert(load_definition(DEF, LayerSource::Catalog).unwrap());
    Hub::new(
        MockTransport::default(),
        HubConfig::default(),
        Box::new(cat),
    )
}

fn enrolled(sim: &mut Sim) -> bool {
    sim.dev(MOTION).attrs.get(&(1, 0x0500, 0x0000, None))
        == Some(&TypedValue::uint(ZclType::ENUM8, 1))
}

/// The position of the first request `f` matches in what the hub sent.
fn first(sim: &Sim, f: impl Fn(&ApsRequest) -> bool) -> Option<usize> {
    sim.log
        .iter()
        .position(|s| matches!(s, Sent::Aps(a) if f(a)))
}

fn cie_write(a: &ApsRequest) -> bool {
    a.cluster == 0x0500 && a.payload.get(2) == Some(&0x02)
}

fn enroll_rsp(a: &ApsRequest) -> bool {
    a.cluster == 0x0500 && a.payload.get(2) == Some(&0x00) && a.payload[0] & 0x03 == 0x01
}

/// The zone never sends a Zone Enroll Request: right after the interview
/// the hub writes its CIE address and enrolls it (before binds and
/// reporting), as zigbee-herdsman does; the catalog definition resolves
/// and its occupancy follows the zone's Alarm2 bit.
#[test]
fn a_zone_that_waits_for_its_enrollment_is_enrolled_first() {
    let mut hub = hub();
    let mut sim = Sim::default();
    sim.devices.push(motion());
    sim.join(&mut hub, MOTION, T0);
    let cie = first(&sim, cie_write).expect("IAS_CIE_Address write");
    let enroll = first(&sim, enroll_rsp).expect("unsolicited Zone Enroll Response");
    let bind = first(&sim, |a| a.profile == 0 && a.cluster == 0x0021).expect("binds");
    assert!(cie < enroll && enroll < bind, "{cie} < {enroll} < {bind}");
    assert!(enrolled(&mut sim));
    let d = hub.device(ID).unwrap();
    assert_eq!(d.interview, crate::device::InterviewStep::Done);
    assert_eq!(d.diag.configure.get("enroll:1").map(|s| &**s), Some("SENT"));
    assert!(
        d.resolution
            .layers
            .iter()
            .any(|l| l.id == "osram/ac01353010g"),
        "{:?}",
        d.resolution.layers
    );
    // zhc's configure: battery alarm state reported (the definition's),
    // temperature and battery voltage (the generic tier's).
    let s = sim.dev(MOTION);
    for (c, a) in [(0x0001, 0x003E), (0x0001, 0x0020), (0x0402, 0x0000)] {
        assert!(
            s.reporting
                .iter()
                .any(|(ep, cl, r)| (*ep, *cl, r.attr) == (1, c, a)),
            "reporting {c:04x}/{a:04x}"
        );
        assert!(s.binds.contains(&(1, c)), "bind {c:04x}");
    }
    let uid = format!("{ID}:1:occupancy");
    assert!(keys(&hub, ID).contains(&"1:occupancy".to_string()));
    // Zone Status Change Notification: Alarm2.
    let n = sim.dev(MOTION).zcl(
        1,
        0x0500,
        crate::zcl::FrameType::Cluster,
        None,
        0x40,
        0x00,
        vec![0x02, 0x00, 0x00, 0x01, 0x00, 0x00],
    );
    hub.on_aps_indication(n, T0 + 60_000);
    assert_eq!(state(&hub, &uid), true);
}

/// A zone that left the network forgot its CIE address and enrollment:
/// when it joins again both go out again.
#[test]
fn a_zone_that_left_is_enrolled_again_when_it_joins() {
    let mut hub = hub();
    let mut sim = Sim::default();
    sim.devices.push(motion());
    sim.join(&mut hub, MOTION, T0);
    assert!(enrolled(&mut sim));
    hub.on_device_left(MOTION, T0 + 1000);
    let s = sim.dev(MOTION);
    s.attrs.remove(&(1, 0x0500, 0x0010, None));
    s.attrs.insert(
        (1, 0x0500, 0x0000, None),
        TypedValue::uint(ZclType::ENUM8, 0),
    );
    sim.log.clear();
    let t = T0 + 150_000;
    hub.on_device_joined(MOTION, 0x71BF, t);
    sim.dev(MOTION).nwk = 0x71BF;
    sim.run(&mut hub, t);
    assert!(first(&sim, cie_write).is_some(), "the CIE address again");
    assert!(enrolled(&mut sim));
    assert!(hub.device(ID).unwrap().available);
    // Binds and reporting stay as they were.
    assert_eq!(first(&sim, |a| a.profile == 0 && a.cluster == 0x0021), None);
    // A rejoin without a leave sends neither.
    sim.log.clear();
    hub.on_device_joined(MOTION, 0x71BF, t + 60_000);
    sim.run(&mut hub, t + 60_000);
    assert_eq!(first(&sim, cie_write), None);
    assert_eq!(first(&sim, enroll_rsp), None);
}

fn reporting(a: &ApsRequest) -> bool {
    a.profile == 0x0104 && a.payload.get(2) == Some(&0x06) && a.payload[0] & 0x03 == 0x00
}

/// A frame of the sleepy zone: it is awake for a moment.
fn wake(hub: &mut Hub<MockTransport>, sim: &mut Sim, t: u64) {
    let i = sim
        .dev(MOTION)
        .ind(0, 0, 0x0006, vec![0x01, 0xFD, 0xFF, 0x04, 0x01, 0, 1, 0, 5]);
    hub.on_aps_indication(i, t);
    sim.run(hub, t);
}

/// The CIE address write the sleeping zone never got failed: retried, it
/// goes before the binds and reporting still queued, not after them.
#[test]
fn a_cie_write_the_zone_missed_is_retried_before_binds_and_reporting() {
    let mut hub = hub();
    let mut sim = Sim::default();
    let mut d = motion();
    d.silent_writes.insert((0x0500, 0x0010));
    sim.devices.push(d);
    sim.join(&mut hub, MOTION, T0);
    let cie = crate::configure::ias_cie_key(1, HubConfig::default().coordinator_ieee);
    let failed = |hub: &Hub<MockTransport>| {
        hub.device(ID).unwrap().k().configure_done.get(cie.as_str()) == Some(&false)
    };
    let mut t = T0;
    while !failed(&hub) {
        t += 25_000;
        assert!(t < T0 + 600_000, "the write never failed");
        hub.tick(t);
        sim.run(&mut hub, t);
        wake(&mut hub, &mut sim, t + 1);
    }
    sim.dev(MOTION).silent_writes.clear();
    while !enrolled(&mut sim) {
        t += 25_000;
        assert!(t < T0 + 1_200_000, "never enrolled");
        hub.tick(t);
        sim.run(&mut hub, t);
        wake(&mut hub, &mut sim, t + 1);
    }
    let last_cie = sim
        .log
        .iter()
        .rposition(|s| matches!(s, Sent::Aps(a) if cie_write(a)))
        .unwrap();
    let report = first(&sim, reporting);
    assert!(
        report.is_none_or(|r| r > last_cie),
        "reporting at {report:?} before the CIE write at {last_cie}"
    );
}

/// A zone that leaves while a configure request to it is in flight (it
/// never answers that bind) and joins again under another address: its
/// enrollment goes out at once, first, without waiting for the stale
/// request.
#[test]
fn a_zone_that_left_during_its_configure_is_enrolled_at_once() {
    let mut hub = hub();
    let mut sim = Sim::default();
    let mut d = motion();
    d.zdo_silent.insert(crate::zdo::cluster::BIND_REQ);
    sim.devices.push(d);
    sim.join(&mut hub, MOTION, T0);
    assert!(enrolled(&mut sim));
    assert_eq!(
        hub.device(ID).unwrap().interview,
        crate::device::InterviewStep::Configure,
        "a bind in flight"
    );
    hub.on_device_left(MOTION, T0 + 5_000);
    let s = sim.dev(MOTION);
    s.attrs.remove(&(1, 0x0500, 0x0010, None));
    s.attrs.insert(
        (1, 0x0500, 0x0000, None),
        TypedValue::uint(ZclType::ENUM8, 0),
    );
    s.zdo_silent.clear();
    s.nwk = 0x71BF;
    sim.log.clear();
    let t = T0 + 6_000;
    hub.on_device_joined(MOTION, 0x71BF, t);
    sim.run(&mut hub, t);
    assert!(enrolled(&mut sim), "enrolled at once");
    let cie = first(&sim, cie_write).unwrap();
    assert_eq!(
        first(&sim, |a| a.dst == crate::transport::ApsDst::Nwk(0x71BF)),
        Some(cie),
        "the enrollment first, to the new address"
    );
    assert!(first(&sim, |a| a.dst == crate::transport::ApsDst::Nwk(0x71BE)).is_none());
    assert_eq!(
        hub.device(ID).unwrap().interview,
        crate::device::InterviewStep::Done
    );
}
