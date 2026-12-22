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
    hub_with(DEF)
}

fn hub_with(def: &str) -> Hub<MockTransport> {
    let mut cat = crate::resolve::MemoryCatalog::default();
    cat.insert(load_definition(def, LayerSource::Catalog).unwrap());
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
    let k = keys(&hub, ID);
    assert!(k.contains(&"1:occupancy".to_string()), "{k:?}");
    // The definition's occupancy is the zone's alarm: no generic `motion`
    // beside it; tamper and battery low stay.
    assert!(!k.contains(&"1:motion".to_string()), "{k:?}");
    assert!(k.contains(&"1:tamper".to_string()) && k.contains(&"1:battery_low".to_string()));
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

/// A contact sensor: one IAS zone that asks to be enrolled.
fn door(ieee: u64, nwk: u16) -> SimDevice {
    SimDevice::new(ieee, nwk, LogicalType::EndDevice, false, 0x1234)
        .endpoint(1, 0x0104, 0x0402, &[0x0000, 0x0001, 0x0500], &[])
        .basic("ACME", "Door-1", 0x03)
        .attr(1, 0x0500, 0x0000, TypedValue::uint(ZclType::ENUM8, 0))
        .attr(1, 0x0500, 0x0001, TypedValue::uint(ZclType::ENUM16, 0x0015))
        .attr(1, 0x0500, 0x0002, TypedValue::uint(ZclType::MAP16, 0))
}

/// What the hub answers a Zone Enroll Request of `ieee`'s endpoint `ep`:
/// `(status, zone ID)`.
fn enroll_request(
    hub: &mut Hub<MockTransport>,
    sim: &mut Sim,
    ieee: u64,
    ep: u8,
    t: u64,
) -> (u8, u8) {
    hub.transport.take();
    let req = sim.dev(ieee).zcl(
        ep,
        0x0500,
        crate::zcl::FrameType::Cluster,
        None,
        0x30,
        0x01,
        vec![0x15, 0x00, 0x34, 0x12],
    );
    hub.on_aps_indication(req, t);
    let a = hub
        .transport
        .aps()
        .into_iter()
        .find(|a| a.cluster == 0x0500 && a.dst_ep == ep && enroll_rsp(a))
        .cloned()
        .expect("Zone Enroll Response");
    (a.payload[3], a.payload[4])
}

fn zone_of(sim: &mut Sim, ieee: u64, ep: u8) -> u8 {
    match sim.dev(ieee).attrs.get(&(ep, 0x0500, 0x0011, None)) {
        Some(TypedValue {
            value: crate::zcl::ZclValue::Uint(z),
            ..
        }) => *z as u8,
        v => panic!("zone ID {v:?}"),
    }
}

/// Issue #345: every zone endpoint has its own zone ID, unique among the
/// hub's zones and stable: the auto-enroll and a Zone Enroll Request give
/// the same one, other devices joining or being removed do not move it,
/// a removed zone's ID is free again, and every ID taken answers Too Many
/// Zones with the invalid ID.
#[test]
fn zone_ids_are_unique_and_stable() {
    const A: u64 = 0x0015_8d00_0000_0a01;
    const B: u64 = 0x0015_8d00_0000_0b01;
    const C: u64 = 0x0015_8d00_0000_0c01;
    let mut hub = hub();
    let mut sim = Sim::default();
    // Two zone endpoints on one device, and two other zones.
    let two = motion().endpoint(3, 0x0104, 0x0402, &[0x0000, 0x0500], &[]);
    sim.devices.extend([two, door(A, 0x0A01), door(B, 0x0B01)]);
    for (i, ieee) in [MOTION, A, B].into_iter().enumerate() {
        sim.join(&mut hub, ieee, T0 + i as u64 * 1000);
    }
    let ids = [
        zone_of(&mut sim, MOTION, 1),
        zone_of(&mut sim, MOTION, 3),
        zone_of(&mut sim, A, 1),
        zone_of(&mut sim, B, 1),
    ];
    let mut u = ids.to_vec();
    u.sort_unstable();
    u.dedup();
    assert_eq!(u.len(), 4, "{ids:?}");
    let b = ids[3];
    // A zone's ID is in the device itself: no cold part kept for it (a
    // device with a second zone keeps that one there).
    hub.tick(T0 + 5_000);
    let a = hub.device("zb:00158d0000000a01").unwrap();
    assert_eq!(a.zones().collect::<Vec<_>>(), vec![(1, ids[2])]);
    assert!(!a.cold.is_set(), "{:?}", a.cold);
    assert_eq!(hub.device(ID).unwrap().cold.zones, vec![(3, ids[1])]);
    assert_eq!(
        enroll_request(&mut hub, &mut sim, B, 1, T0 + 10_000),
        (0x00, b)
    );
    // A removed zone frees its ID; nothing else moves.
    hub.forget_device("zb:00158d0000000a01");
    let mut sim2 = Sim::default();
    sim2.devices.push(door(C, 0x0C01));
    sim2.join(&mut hub, C, T0 + 20_000);
    assert_eq!(zone_of(&mut sim2, C, 1), ids[2], "A's ID again");
    assert_eq!(
        enroll_request(&mut hub, &mut sim, B, 1, T0 + 30_000),
        (0x00, b)
    );
    assert_eq!(
        enroll_request(&mut hub, &mut sim, MOTION, 3, T0 + 30_000),
        (0x00, ids[1])
    );
    // Every ID taken (C holds all those the two-zone device does not).
    hub.device_mut(&format!("zb:{B:016x}"))
        .unwrap()
        .set_zones(&[]);
    let rest: Vec<(u8, u8)> = (0..=0xFEu8)
        .filter(|z| ![ids[0], ids[1]].contains(z))
        .enumerate()
        .map(|(i, z)| (i as u8 + 1, z))
        .collect();
    hub.device_mut("zb:00158d0000000c01")
        .unwrap()
        .set_zones(&rest);
    assert_eq!(
        enroll_request(&mut hub, &mut sim, B, 1, T0 + 40_000),
        (0x03, 0xFF)
    );
}

/// The zone IDs are kept with the device: in its compact record (as
/// configure results a build before keeps), restored with it; a record
/// without them (a build before) gets one when the records are loaded,
/// and one whose ID another zone holds gets another and is enrolled
/// again.
#[test]
fn zone_ids_survive_a_restart_and_records_without_them_get_one() {
    let mut hub = hub();
    let mut sim = Sim::default();
    sim.devices.push(motion());
    sim.join(&mut hub, MOTION, T0);
    let z = zone_of(&mut sim, MOTION, 1);
    let snap = hub.snapshot_device(ID).unwrap();
    assert!(
        snap.configure_done
            .iter()
            .any(|(k, v)| k == &format!("zone:1={z}") && *v)
    );
    let rec = crate::record::encode(&snap);
    let restored = crate::record::decode(&rec).unwrap();
    assert_eq!(restored, snap, "lossless");

    // Restarted: the same ID, also when asked.
    let mut again = super::hub_with(&[]);
    again
        .restore_device(restored.clone(), None, T0 + 1000)
        .unwrap();
    again.assign_zones();
    assert_eq!(
        again.device(ID).unwrap().zones().collect::<Vec<_>>(),
        vec![(1, z)]
    );
    assert_eq!(
        enroll_request(&mut again, &mut sim, MOTION, 1, T0 + 2000),
        (0x00, z)
    );

    // A build before kept none: one on load, kept in the next record.
    let mut old = restored.clone();
    old.configure_done.retain(|k, _| !k.starts_with("zone:"));
    let mut fresh = super::hub_with(&[]);
    fresh.restore_device(old, None, T0 + 1000).unwrap();
    assert!(fresh.device(ID).unwrap().zones().next().is_none());
    fresh.assign_zones();
    assert_eq!(
        fresh.device(ID).unwrap().zones().collect::<Vec<_>>(),
        vec![(1, 0)]
    );
    assert!(
        fresh
            .snapshot_device(ID)
            .unwrap()
            .configure_done
            .iter()
            .any(|(k, _)| k == "zone:1=0")
    );

    // Two records hold the same ID (another hub's): after the load one
    // keeps it, the other gets another one and is enrolled again.
    let mut clash = super::hub_with(&[]);
    let mut other = sim_door_snapshot();
    let door = other.id.clone();
    other.configure_done.insert(format!("zone:1={z}"), true);
    other.configure_done.insert("enroll:1".into(), true);
    clash.restore_device(other, None, T0).unwrap();
    clash.restore_device(restored, None, T0 + 1000).unwrap();
    clash.assign_zones();
    let zones = |i: &str| clash.device(i).unwrap().zones().collect::<Vec<_>>();
    let (a, b) = (zones(ID), zones(&door));
    assert!(
        a.len() == 1 && b.len() == 1 && a[0].1 != b[0].1,
        "{a:?} {b:?}"
    );
    let enrolled_again: Vec<bool> = [ID, door.as_str()]
        .iter()
        .map(|i| {
            clash
                .device(i)
                .unwrap()
                .k()
                .configure_done
                .get("enroll:1")
                .is_none()
        })
        .collect();
    assert_eq!(
        enrolled_again,
        [a[0].1 != z, b[0].1 != z],
        "the one that lost the ID is enrolled again"
    );
}

/// An interviewed contact sensor's snapshot.
fn sim_door_snapshot() -> crate::persist::DeviceSnapshot {
    const DOOR: u64 = 0x0015_8d00_0000_0d01;
    let mut hub = super::hub_with(&[]);
    let mut sim = Sim::default();
    sim.devices.push(door(DOOR, 0x0D01));
    sim.join(&mut hub, DOOR, T0);
    let mut s = hub.snapshot_device(&format!("zb:{DOOR:016x}")).unwrap();
    s.configure_done.retain(|k, _| !k.starts_with("zone:"));
    s
}

#[cfg(not(feature = "no-config-recheck"))]
/// What the hub sent since the log was cleared: (CIE writes, Zone Enroll
/// Responses, binds, Configure Reporting).
fn rewrites(sim: &Sim) -> (usize, usize, usize, usize) {
    let n = |f: &dyn Fn(&ApsRequest) -> bool| {
        sim.log
            .iter()
            .filter(|s| matches!(s, Sent::Aps(a) if f(a)))
            .count()
    };
    (
        n(&cie_write),
        n(&enroll_rsp),
        n(&|a| a.profile == 0 && a.cluster == 0x0021),
        n(&reporting),
    )
}

#[cfg(not(feature = "no-config-recheck"))]
/// The zone forgets everything (a factory reset): not enrolled, no CIE
/// address, no binds nor reporting.
fn reset(sim: &mut Sim) {
    let s = sim.dev(MOTION);
    s.attrs.remove(&(1, 0x0500, 0x0010, None));
    s.attrs.insert(
        (1, 0x0500, 0x0000, None),
        TypedValue::uint(ZclType::ENUM8, 0),
    );
    s.binds.clear();
    s.reporting.clear();
}

#[cfg(not(feature = "no-config-recheck"))]
fn announce(sim: &mut Sim, nwk: u16) -> crate::transport::ApsIndication {
    sim.dev(MOTION).nwk = nwk;
    sim.dev(MOTION)
        .ind(0, 0, 0x0013, crate::zdo::device_annce(1, nwk, MOTION, 0x80))
}

#[cfg(not(feature = "no-config-recheck"))]
/// #343: a configured zone that joins again or announces itself without a
/// leave the hub saw is checked, not rewritten: its ZoneState and CIE
/// address, and the first reporting the hub configured. One that kept
/// them gets nothing more (same address or a new one); one that lost them
/// (reset meanwhile) is enrolled again first, then gets its binds and
/// reporting again.
#[test]
fn a_zone_that_lost_its_configuration_unseen_is_configured_again() {
    for (how, lost) in [
        ("join", false),
        ("join", true),
        ("announce", false),
        ("announce", true),
    ] {
        let mut hub = hub();
        let mut sim = Sim::default();
        sim.devices.push(motion());
        sim.join(&mut hub, MOTION, T0);
        assert!(enrolled(&mut sim));
        if lost {
            reset(&mut sim);
        }
        sim.log.clear();
        let t = T0 + 600_000;
        if how == "join" {
            hub.on_device_joined(MOTION, 0x71BE, t);
        } else {
            let a = announce(&mut sim, 0x71C0);
            hub.on_aps_indication(a, t);
        }
        sim.run(&mut hub, t);
        let checks = sim
            .log
            .iter()
            .filter(|s| {
                matches!(s, Sent::Aps(a) if a.cluster == 0x0500 && a.payload.get(2) == Some(&0x00)
                    && a.payload[0] & 0x03 == 0x00)
            })
            .count();
        assert_eq!(checks, 1, "{how} {lost}: one ZoneState/CIE read");
        let (cie, enroll, binds, reports) = rewrites(&sim);
        if lost {
            assert!(
                cie == 1 && enroll == 1,
                "{how}: enrolled again ({cie}, {enroll})"
            );
            assert!(
                binds > 0 && reports > 0,
                "{how}: binds {binds}, reporting {reports}"
            );
            assert!(enrolled(&mut sim));
            let first_bind = first(&sim, |a| a.profile == 0 && a.cluster == 0x0021).unwrap();
            assert!(
                first(&sim, enroll_rsp).unwrap() < first_bind,
                "{how}: enrollment first"
            );
            assert_eq!(
                hub.device(ID)
                    .unwrap()
                    .diag
                    .counters
                    .get("configuration_lost")
                    .copied(),
                Some(2)
            );
        } else {
            assert_eq!(
                (cie, enroll, binds, reports),
                (0, 0, 0, 0),
                "{how}: nothing rewritten"
            );
        }
        // Nothing is left to do.
        let d = hub.device(ID).unwrap();
        assert_eq!(
            d.interview,
            crate::device::InterviewStep::Done,
            "{how} {lost}"
        );
    }
}

#[cfg(not(feature = "no-config-recheck"))]
/// #343: the reporting check reads a configuration the device accepted.
/// One it refused (here with INVALID_VALUE, so the device reads it as not
/// configured) shows nothing lost: an announcement of a zone that kept
/// its state rewrites nothing, however often it comes.
#[test]
fn a_refused_reporting_is_not_taken_for_a_lost_one() {
    let mut hub = hub();
    let mut sim = Sim::default();
    let mut dev = motion();
    dev.invalid_reporting.insert((0x0001, 0x0020));
    sim.devices.push(dev);
    sim.join(&mut hub, MOTION, T0);
    assert!(enrolled(&mut sim));
    for (i, nwk) in [0x71C0, 0x71C1].into_iter().enumerate() {
        sim.log.clear();
        let t = T0 + 600_000 * (i as u64 + 1);
        let a = announce(&mut sim, nwk);
        hub.on_aps_indication(a, t);
        sim.run(&mut hub, t);
        // Read Reporting Configuration: [fc, tsn, 0x08, direction, attr].
        let read = sim.log.iter().find_map(|s| match s {
            Sent::Aps(a) if a.payload.get(2) == Some(&0x08) => {
                Some((a.cluster, u16::from_le_bytes([a.payload[4], a.payload[5]])))
            }
            _ => None,
        });
        assert!(
            read.is_some_and(|r| r != (0x0001, 0x0020)),
            "announcement {i}: an accepted reporting read, not {read:x?}"
        );
        assert_eq!(
            rewrites(&sim),
            (0, 0, 0, 0),
            "announcement {i}: nothing rewritten"
        );
    }
    assert_eq!(
        hub.device(ID)
            .unwrap()
            .diag
            .counters
            .get("configuration_lost"),
        None
    );
}

#[cfg(not(feature = "no-config-recheck"))]
/// The attribute of `(cluster, attr)` the announcement's Read Reporting
/// Configuration asks for: [fc, tsn, 0x08, direction, attr].
fn reporting_read(sim: &Sim) -> Option<(u16, u16)> {
    sim.log.iter().find_map(|s| match s {
        Sent::Aps(a) if a.payload.get(2) == Some(&0x08) => {
            Some((a.cluster, u16::from_le_bytes([a.payload[4], a.payload[5]])))
        }
        _ => None,
    })
}

#[cfg(not(feature = "no-config-recheck"))]
fn lost_count(hub: &Hub<MockTransport>) -> Option<u32> {
    hub.device(ID)
        .unwrap()
        .diag
        .counters
        .get("configuration_lost")
        .copied()
}

#[cfg(not(feature = "no-config-recheck"))]
/// #343: the user's `off` (maximum 0xFFFF) and the return to the device's
/// default after a cleared override (minimum 0xFFFF, maximum 0) configure
/// nothing the device reads back as sent (it answers NOT_FOUND): the
/// reporting check reads another attribute, and announcements of a zone
/// that kept its state rewrite nothing.
#[test]
fn a_reporting_turned_off_or_reverted_is_not_checked() {
    // Battery voltage from the definition, without a record of its own:
    // a cleared override reverts it to the device's default.
    let def = format!(
        "{DEF}  - key: battery_voltage\n    platform: sensor\n    zcl: {{cluster: 0x0001, attr: 0x0020, type: u8}}\n"
    );
    let uid = format!("{ID}:1:battery_voltage");
    for revert in [false, true] {
        let mut hub = hub_with(&def);
        let mut sim = Sim::default();
        sim.devices.push(motion());
        sim.join(&mut hub, MOTION, T0);
        assert!(enrolled(&mut sim));
        hub.set_entity_report(&uid, None, &serde_json::json!("off"), T0 + 1000)
            .unwrap();
        sim.run(&mut hub, T0 + 1000);
        if revert {
            hub.set_entity_report(&uid, None, &serde_json::Value::Null, T0 + 2000)
                .unwrap();
            sim.run(&mut hub, T0 + 2000);
        }
        let sent = sim
            .dev(MOTION)
            .reporting
            .last()
            .map(|r| (r.2.attr, r.2.min, r.2.max));
        let expect = if revert {
            (0x0020, 0xFFFF, 0)
        } else {
            (0x0020, 0, 0xFFFF)
        };
        assert_eq!(sent, Some(expect), "revert {revert}");
        for (i, nwk) in [0x71C0, 0x71C1].into_iter().enumerate() {
            sim.log.clear();
            let t = T0 + 600_000 * (i as u64 + 1);
            let a = announce(&mut sim, nwk);
            hub.on_aps_indication(a, t);
            sim.run(&mut hub, t);
            let read = reporting_read(&sim);
            assert!(
                read.is_some_and(|r| r != (0x0001, 0x0020)),
                "revert {revert}, announcement {i}: read {read:x?}"
            );
            assert_eq!(
                rewrites(&sim),
                (0, 0, 0, 0),
                "revert {revert}, announcement {i}: nothing rewritten"
            );
        }
        assert_eq!(lost_count(&hub), None, "revert {revert}");
    }
}

#[cfg(not(feature = "no-config-recheck"))]
/// #343: a device that keeps a smaller maximum interval than the one sent
/// (clamped to its limit) is reconfigured at the first check, then the
/// same answer is its own: announcements rewrite nothing more. Reset, it
/// is still configured again.
#[test]
fn a_device_that_clamps_the_maximum_interval_is_reconfigured_once() {
    let mut hub = hub();
    let mut sim = Sim::default();
    let mut dev = motion();
    dev.max_interval = Some(3600);
    sim.devices.push(dev);
    sim.join(&mut hub, MOTION, T0);
    assert!(enrolled(&mut sim));
    for (i, nwk) in [0x71C0, 0x71C1, 0x71C2].into_iter().enumerate() {
        sim.log.clear();
        let t = T0 + 600_000 * (i as u64 + 1);
        let a = announce(&mut sim, nwk);
        hub.on_aps_indication(a, t);
        sim.run(&mut hub, t);
        assert!(reporting_read(&sim).is_some(), "announcement {i}: checked");
        let (_, _, binds, reports) = rewrites(&sim);
        if i == 0 {
            assert!(binds > 0 && reports > 0, "the first: reconfigured");
        } else {
            assert_eq!(
                (binds, reports),
                (0, 0),
                "announcement {i}: nothing rewritten"
            );
        }
        assert_eq!(lost_count(&hub), Some(1), "announcement {i}");
    }
    reset(&mut sim);
    sim.log.clear();
    let t = T0 + 600_000 * 4;
    let a = announce(&mut sim, 0x71C3);
    hub.on_aps_indication(a, t);
    sim.run(&mut hub, t);
    let (cie, enroll, binds, reports) = rewrites(&sim);
    assert!(cie == 1 && enroll == 1 && binds > 0 && reports > 0);
    assert_eq!(lost_count(&hub), Some(3));
}

#[cfg(not(feature = "no-config-recheck"))]
/// #343 after a restart: the zone's first frame (no join, no
/// announcement) has its enrollment checked; nothing else is read. An NCP
/// restored with the same IEEE address: nothing rewritten. With another
/// one: the CIE address names the old coordinator and so do the binds to
/// the hub: both go out again, without asking the zone.
#[test]
fn a_zones_first_frame_after_a_restart_checks_its_enrollment() {
    let mut first_hub = hub();
    let mut sim = Sim::default();
    sim.devices.push(motion());
    sim.join(&mut first_hub, MOTION, T0);
    let snap = first_hub.snapshot_device(ID).unwrap();
    let report = |sim: &mut Sim| {
        sim.dev(MOTION).report(
            1,
            0x0402,
            None,
            &[(0x0000, TypedValue::int(ZclType::I16, 2140))],
        )
    };
    for (coordinator, moved) in [
        (HubConfig::default().coordinator_ieee, false),
        (0x00124b00000000aa, true),
    ] {
        let mut again = hub();
        again.cfg.coordinator_ieee = coordinator;
        again.restore_device(snap.clone(), None, T0 + 1000).unwrap();
        again.assign_zones();
        sim.log.clear();
        let r = report(&mut sim);
        again.on_aps_indication(r, T0 + 2000);
        sim.run(&mut again, T0 + 2000);
        let (cie, enroll, binds, reports) = rewrites(&sim);
        let rrc = sim
            .log
            .iter()
            .filter(|s| matches!(s, Sent::Aps(a) if a.payload.get(2) == Some(&0x08)))
            .count();
        assert_eq!(rrc, 0, "no reporting read on a first frame");
        if moved {
            assert_eq!((cie, enroll), (1, 1), "the new CIE address, enrolled");
            assert!(binds > 0, "binds to the new coordinator");
            assert_eq!(reports, 0, "reporting stays");
            assert_eq!(
                sim.dev(MOTION).attrs.get(&(1, 0x0500, 0x0010, None)),
                Some(&TypedValue::uint(ZclType::IEEE, coordinator))
            );
        } else {
            assert_eq!((cie, enroll, binds, reports), (0, 0, 0, 0));
            let checks = sim
                .log
                .iter()
                .filter(|s| matches!(s, Sent::Aps(a) if a.cluster == 0x0500 && a.payload.get(2) == Some(&0x00)))
                .count();
            assert_eq!(checks, 1, "the zone's enrollment read");
        }
    }
}

#[cfg(not(feature = "no-config-recheck"))]
/// #343 after a restart onto an NCP with another IEEE address: the zone's
/// recorded CIE address shows it, and the binds to the hub of every
/// configured device name the old coordinator too: a plug (no IAS) is
/// bound again at its next frame. With the same address: nothing.
#[test]
fn a_coordinator_change_seen_after_a_restart_rebinds_every_device() {
    const PLUG: u64 = 0x5A52_5300_0000_0001;
    let plug = SimDevice::new(PLUG, 0x1A2B, LogicalType::Router, true, 0x1234)
        .endpoint(1, 0x0104, 0x0051, &[0x0000, 0x0003, 0x0006], &[])
        .basic("zigbee-rs", "SIM-PLUG", 1)
        .attr(
            1,
            0x0006,
            0x0000,
            TypedValue::new(ZclType::BOOL, crate::zcl::ZclValue::Bool(Some(true))),
        );
    let mut first_hub = hub();
    let mut sim = Sim::default();
    sim.devices.push(motion());
    sim.devices.push(plug);
    sim.join(&mut first_hub, MOTION, T0);
    sim.join(&mut first_hub, PLUG, T0 + 1000);
    let plug_id = format!("zb:{PLUG:016x}");
    let snaps = [
        first_hub.snapshot_device(ID).unwrap(),
        first_hub.snapshot_device(&plug_id).unwrap(),
    ];
    for (coordinator, moved) in [
        (HubConfig::default().coordinator_ieee, false),
        (0x00124b00000000aa, true),
    ] {
        let mut again = hub();
        again.cfg.coordinator_ieee = coordinator;
        for s in &snaps {
            again.restore_device(s.clone(), None, T0 + 2000).unwrap();
        }
        again.assign_zones();
        let r = sim.dev(MOTION).report(
            1,
            0x0402,
            None,
            &[(0x0000, TypedValue::int(ZclType::I16, 2140))],
        );
        again.on_aps_indication(r, T0 + 3000);
        sim.run(&mut again, T0 + 3000);
        sim.log.clear();
        let r = sim.dev(PLUG).report(
            1,
            0x0006,
            None,
            &[(
                0x0000,
                TypedValue::new(ZclType::BOOL, crate::zcl::ZclValue::Bool(Some(false))),
            )],
        );
        again.on_aps_indication(r, T0 + 4000);
        sim.run(&mut again, T0 + 4000);
        let plug_binds = sim
            .log
            .iter()
            // Bind_req: [TSN, source IEEE, ...].
            .filter(|s| {
                matches!(s, Sent::Aps(a) if a.profile == 0 && a.cluster == 0x0021
                    && a.payload.get(1..9) == Some(&PLUG.to_le_bytes()[..]))
            })
            .count();
        if moved {
            assert!(plug_binds > 0, "the plug is bound to the new coordinator");
        } else {
            assert_eq!(plug_binds, 0, "same coordinator: nothing rewritten");
        }
    }
}

#[cfg(not(feature = "no-config-recheck"))]
/// An NCP whose coordinator changes while the hub runs (a restore onto a
/// stick that could not take the backup's IEEE address): every configured
/// device's binds to the hub and enrollment go out again at its next
/// frame; group binds and reporting stay.
#[test]
fn a_coordinator_change_rebinds_to_the_hub_at_the_next_frame() {
    let mut hub = hub();
    let mut sim = Sim::default();
    sim.devices.push(motion());
    sim.join(&mut hub, MOTION, T0);
    hub.cfg.coordinator_ieee = 0x00124b00000000bb;
    hub.coordinator_changed();
    sim.log.clear();
    let r = sim.dev(MOTION).report(
        1,
        0x0402,
        None,
        &[(0x0000, TypedValue::int(ZclType::I16, 2140))],
    );
    hub.on_aps_indication(r, T0 + 60_000);
    sim.run(&mut hub, T0 + 60_000);
    let (cie, enroll, binds, reports) = rewrites(&sim);
    assert_eq!((cie, enroll, reports), (1, 1, 0));
    assert!(binds > 0);
}

/// A transport that refuses every request while the zone's enrollment is
/// configured: the enrollment is retried once at once (refused too), the
/// configure goes on to its end instead of retrying it endlessly, and the
/// enrollment goes again when its retry is due.
#[test]
fn a_refused_enrollment_is_retried_once_then_after_its_backoff() {
    let mut hub = hub();
    let mut sim = Sim::default();
    sim.devices.push(motion());
    sim.join(&mut hub, MOTION, T0);
    assert!(enrolled(&mut sim));
    hub.transport.fail = Some(crate::transport::CoordError::Busy);
    hub.reconfigure(ID, T0 + 1_000).unwrap();
    let cie = crate::configure::ias_cie_key(1, HubConfig::default().coordinator_ieee);
    let d = hub.device(ID).unwrap();
    assert_eq!(d.k().configure_done.get(cie.as_str()), Some(&false));
    assert!(d.configure.queue.is_empty() && !d.configure.in_flight);
    let due = d.configure.retry_at.get().expect("a retry scheduled");
    assert!(due > T0 + 1_000);
    // Refused at once, the immediate retry too, then each other op once.
    let ops = crate::configure::build_ops(
        d,
        HubConfig::default().coordinator_ieee,
        HubConfig::default().hub_endpoint,
        &crate::hub::DevEnv {
            dev: d,
            now: T0,
            tz: 0,
        },
    )
    .len();
    assert!(
        hub.transport.refused_at.len() <= ops + 2,
        "{} refusals for {ops} ops",
        hub.transport.refused_at.len()
    );
    hub.transport.fail = None;
    sim.log.clear();
    hub.tick(due);
    wake(&mut hub, &mut sim, due + 1);
    assert!(first(&sim, cie_write).is_some(), "the CIE write went again");
}

/// The configure keys parked for the zone's wake.
fn parked(hub: &Hub<MockTransport>) -> Vec<String> {
    hub.device(ID)
        .unwrap()
        .wait
        .queue
        .iter()
        .filter_map(|q| match &q.purpose {
            crate::hub::Purpose::Configure(k) => Some(k.clone()),
            _ => None,
        })
        .collect()
}

/// Whether the CIE write failed twice (the second time retried at once,
/// and not outstanding any more): further retries wait for the backoff.
fn cie_failed_twice(hub: &Hub<MockTransport>) -> bool {
    let cie = crate::configure::ias_cie_key(1, HubConfig::default().coordinator_ieee);
    let d = hub.device(ID).unwrap();
    let outstanding = parked(hub).contains(&cie)
        || hub
            .pending
            .values()
            .any(|p| matches!(&p.purpose, crate::hub::Purpose::Configure(k) if *k == cie));
    d.configure.ias_retried
        && d.k().configure_done.get(cie.as_str()) == Some(&false)
        && !outstanding
}

/// During the interview the CIE write and the binds fail; the enrollment's
/// retry after its backoff (during the interview) succeeds and the
/// interview ends: the failed binds still go again after their backoff.
#[test]
fn binds_that_failed_beside_the_enrollment_are_retried() {
    let mut hub = hub();
    let mut sim = Sim::default();
    let mut d = motion();
    d.silent_writes.insert((0x0500, 0x0010));
    d.zdo_silent.insert(crate::zdo::cluster::BIND_REQ);
    sim.devices.push(d);
    sim.join(&mut hub, MOTION, T0);
    let binds_failed = |hub: &Hub<MockTransport>| {
        let d = hub.device(ID).unwrap();
        d.k()
            .configure_done
            .iter()
            .any(|(k, ok)| !*ok && k.starts_with("bind:"))
    };
    let mut t = T0;
    while !(cie_failed_twice(&hub) && binds_failed(&hub)) {
        t += 25_000;
        assert!(t < T0 + 3_600_000, "never failed");
        hub.tick(t);
        sim.run(&mut hub, t);
        wake(&mut hub, &mut sim, t + 1);
    }
    assert_eq!(
        hub.device(ID).unwrap().interview,
        crate::device::InterviewStep::Configure
    );
    sim.dev(MOTION).silent_writes.clear();
    sim.dev(MOTION).zdo_silent.clear();
    // The enrollment's retry comes due while the interview's configure
    // goes on (asleep meanwhile); then everything succeeds.
    let due = hub.device(ID).unwrap().configure.retry_at.get().unwrap();
    t = due.max(t + 1);
    hub.tick(t);
    assert_eq!(
        hub.device(ID).unwrap().interview,
        crate::device::InterviewStep::Configure
    );
    let start = t;
    while binds_failed(&hub) {
        t += 60_000;
        assert!(
            t < start + 6 * 3_600_000,
            "the failed binds were never retried"
        );
        hub.tick(t);
        sim.run(&mut hub, t);
        wake(&mut hub, &mut sim, t + 1);
    }
    assert!(enrolled(&mut sim));
}

/// A plug that joined beside the zone (no answer to its binds).
const PLUG: u64 = 0x5A52_5300_0000_0002;

/// The zone's CIE write failed twice and a bind waits for its wake, sent
/// twice already; a plug joined too. The CIE write is answered from now
/// on; the bind still is not. Returns the time, the bind's key, cluster and
/// TSN, and when the enrollment's retry is due.
fn bind_parked_twice() -> (Hub<MockTransport>, Sim, u64, String, u16, u8, u64) {
    let mut hub = hub();
    let mut sim = Sim::default();
    let mut d = motion();
    d.silent_writes.insert((0x0500, 0x0010));
    d.zdo_silent.insert(crate::zdo::cluster::BIND_REQ);
    sim.devices.push(d);
    let mut plug = SimDevice::new(PLUG, 0x1A2C, LogicalType::Router, true, 0x1234)
        .endpoint(1, 0x0104, 0x0051, &[0x0000, 0x0006], &[])
        .basic("zigbee-rs", "SIM-PLUG", 1);
    plug.zdo_silent.insert(crate::zdo::cluster::BIND_REQ);
    sim.devices.push(plug);
    sim.join(&mut hub, PLUG, T0);
    sim.join(&mut hub, MOTION, T0);
    let mut t = T0;
    while !cie_failed_twice(&hub) {
        t += 25_000;
        assert!(t < T0 + 3_600_000, "never failed");
        hub.tick(t);
        sim.run(&mut hub, t);
        wake(&mut hub, &mut sim, t + 1);
    }
    // Asleep: a bind waits for the wake, sent twice already.
    let bind = |hub: &Hub<MockTransport>| {
        hub.device(ID)
            .unwrap()
            .wait
            .queue
            .iter()
            .find_map(|q| match &q.purpose {
                crate::hub::Purpose::Configure(k) if k.starts_with("bind:") => {
                    Some((k.clone(), q.tries, q.tsn))
                }
                _ => None,
            })
    };
    let mut woke = false;
    while bind(&hub).is_none_or(|(_, n, _)| n < 2) {
        t += 25_000;
        assert!(
            t < T0 + 7_200_000,
            "no bind parked twice: {:?}",
            parked(&hub)
        );
        hub.tick(t);
        sim.run(&mut hub, t);
        if bind(&hub).is_some() && !woke {
            woke = true;
            wake(&mut hub, &mut sim, t + 1);
        }
    }
    let (key, _, tsn) = bind(&hub).unwrap();
    let cluster = u16::from_str_radix(key.rsplit(':').next().unwrap(), 16).unwrap();
    let due = hub.device(ID).unwrap().configure.retry_at.get().unwrap();
    assert!(
        due > t,
        "the enrollment's retry came before the bind's second try"
    );
    sim.dev(MOTION).silent_writes.clear();
    (hub, sim, t, key, cluster, tsn, due)
}

/// The zone's Bind_req for `cluster`.
fn zone_bind(cluster: u16) -> impl Fn(&ApsRequest) -> bool {
    move |a| {
        a.profile == 0
            && a.cluster == 0x0021
            && a.payload.get(1..9) == Some(&MOTION.to_le_bytes()[..])
            && a.payload.get(10..12) == Some(&cluster.to_le_bytes()[..])
    }
}

/// A sleepy zone whose CIE write failed twice has a bind parked for its
/// wake (sent twice already) when the enrollment's retry comes due: at the
/// wake the CIE write goes first, then the enrollment, then that bind (its
/// last try, not three more), then the reporting and the reads, in their
/// order.
#[test]
fn an_enrollment_retry_goes_before_parked_binds() {
    let (mut hub, mut sim, _, key, cluster, _, due) = bind_parked_twice();
    let mut t = due;
    hub.tick(t);
    sim.log.clear();
    let failed = |hub: &Hub<MockTransport>| {
        hub.device(ID).unwrap().k().configure_done.get(key.as_str()) == Some(&false)
    };
    let zone = |a: &ApsRequest| matches!(a.dst, crate::transport::ApsDst::Nwk(0x71BE));
    let read = |a: &ApsRequest| {
        zone(a)
            && a.profile != 0
            && a.payload.first().is_some_and(|f| f & 0x03 == 0)
            && a.payload.get(2) == Some(&0x00)
    };
    let report = |a: &ApsRequest| {
        zone(a)
            && a.profile != 0
            && a.payload.first().is_some_and(|f| f & 0x03 == 0)
            && a.payload.get(2) == Some(&0x06)
    };
    while first(&sim, read).is_none() {
        t += 25_000;
        assert!(t < due + 7_200_000, "no read after the enrollment");
        wake(&mut hub, &mut sim, t);
        hub.tick(t + 1);
        sim.run(&mut hub, t + 1);
    }
    assert!(failed(&hub), "{key} did not fail after its last try");
    let this_bind = zone_bind(cluster);
    let sent = sim
        .log
        .iter()
        .filter(|s| matches!(s, Sent::Aps(a) if this_bind(a)))
        .count();
    assert_eq!(sent, 1, "{key} sent {sent} more times");
    let at = |f: &dyn Fn(&ApsRequest) -> bool| first(&sim, f).unwrap();
    let order = [
        at(&cie_write),
        at(&enroll_rsp),
        at(&this_bind),
        at(&report),
        at(&read),
    ];
    assert!(
        order.is_sorted(),
        "CIE, enroll, bind, reporting, reads: {order:?}"
    );
}

/// A bind taken back behind the enrollment is encoded anew when it goes
/// again: a fresh TSN. Another device's request that got the bind's old
/// TSN after the counter wrapped keeps its place.
#[test]
fn a_bind_taken_back_gets_a_fresh_tsn() {
    let (mut hub, mut sim, _, _, cluster, tsn, due) = bind_parked_twice();
    hub.tick(due);
    let plug = format!("zb:{PLUG:016x}");
    let probe = crate::hub::Purpose::Configure("probe".into());
    hub.send_zdo(
        &plug,
        crate::zdo::cluster::BIND_REQ,
        crate::zdo::bind_req(
            tsn,
            PLUG,
            1,
            0x0006,
            crate::zdo::BindDst::Ieee(HubConfig::default().coordinator_ieee, 1),
        ),
        probe.clone(),
        due,
    );
    sim.log.clear();
    wake(&mut hub, &mut sim, due + 1);
    let a = sim
        .aps()
        .into_iter()
        .find(|a| zone_bind(cluster)(a))
        .expect("the bind went again")
        .clone();
    assert_ne!(a.payload[0], tsn, "the old TSN");
    let p = hub.pending.get(&(true, tsn)).expect("the plug's request");
    assert_eq!((p.device.as_str(), &p.purpose), (plug.as_str(), &probe));
}

/// A bind taken back behind the enrollment names the coordinator the hub
/// has when it goes again, not the one it had when it was first sent.
#[test]
fn a_bind_taken_back_names_the_current_coordinator() {
    let (mut hub, mut sim, _, _, cluster, _, due) = bind_parked_twice();
    hub.tick(due);
    let new = 0x0012_4b00_0000_0099;
    hub.cfg.coordinator_ieee = new;
    sim.log.clear();
    wake(&mut hub, &mut sim, due + 1);
    let a = sim
        .aps()
        .into_iter()
        .find(|a| zone_bind(cluster)(a))
        .expect("the bind went again")
        .clone();
    assert_eq!(a.payload.get(13..21), Some(&new.to_le_bytes()[..]));
}

#[cfg(not(feature = "no-config-recheck"))]
/// A sleepy zone's failed bind and reporting are retried when due: the
/// bind fails again (its next retry an hour away) and the reporting waits
/// for the zone's wake, sent twice already. The coordinator changes
/// meanwhile: at the zone's next frame its enrollment goes again first,
/// then that reporting (its last try, not three more an hour later), then
/// the binds to the new coordinator.
#[test]
fn a_reporting_parked_when_the_enrollment_is_redone_keeps_its_tries() {
    let mut hub = hub();
    let mut sim = Sim::default();
    sim.devices.push(motion());
    sim.join(&mut hub, MOTION, T0);
    assert!(enrolled(&mut sim));
    let ops = |hub: &Hub<MockTransport>, p: &str| -> Vec<String> {
        let d = hub.device(ID).unwrap();
        let mut keys: Vec<String> = d
            .k()
            .configure_done
            .keys()
            .filter(|k| k.starts_with(p))
            .map(|k| k.to_string())
            .collect();
        keys.sort();
        keys
    };
    let (report, bind) = (
        ops(&hub, "report:")[0].clone(),
        ops(&hub, "bind:")[0].clone(),
    );
    sim.dev(MOTION).silent_configure = true;
    sim.dev(MOTION)
        .zdo_silent
        .insert(crate::zdo::cluster::BIND_REQ);
    // Both failed before, the bind more than once: their retry is due.
    let mut t = T0 + 60_000;
    {
        let d = hub.devices.get_mut(ID).unwrap();
        d.k_mut()
            .configure_done
            .insert(report.as_str().into(), false);
        d.k_mut().configure_done.insert(bind.as_str().into(), false);
        d.configure.backoff_s = 1_800;
        d.configure.retry_at = crate::device::Stamp::at(t);
    }
    let tries = |hub: &Hub<MockTransport>| {
        hub.device(ID).unwrap().wait.queue.iter().find_map(|q| {
            matches!(&q.purpose, crate::hub::Purpose::Configure(k) if *k == report)
                .then_some(q.tries)
        })
    };
    let bind_failed_again = |hub: &Hub<MockTransport>, t: u64| {
        let d = hub.device(ID).unwrap();
        d.k().configure_done.get(bind.as_str()) == Some(&false)
            && d.configure
                .retry_at
                .get()
                .is_some_and(|r| r > t + 1_800_000)
    };
    wake(&mut hub, &mut sim, t);
    while !(tries(&hub) == Some(2) && bind_failed_again(&hub, t)) {
        t += 25_000;
        assert!(t < T0 + 3_600_000, "no reporting parked twice");
        hub.tick(t);
        sim.run(&mut hub, t);
        if tries(&hub) != Some(2) && !parked(&hub).is_empty() {
            wake(&mut hub, &mut sim, t + 1);
        }
    }
    hub.cfg.coordinator_ieee = 0x0012_4b00_0000_00bb;
    hub.coordinator_changed();
    sim.log.clear();
    // Until the zone's configure has gone out (its retry not due yet).
    let start = t;
    loop {
        wake(&mut hub, &mut sim, t + 1);
        t += 25_000;
        hub.tick(t);
        sim.run(&mut hub, t);
        let d = hub.device(ID).unwrap();
        if d.configure.queue.is_empty() && !d.configure.in_flight && parked(&hub).is_empty() {
            break;
        }
        assert!(t < start + 1_800_000, "the configure never ended");
    }
    let this_report =
        |a: &ApsRequest| reporting(a) && matches!(a.dst, crate::transport::ApsDst::Nwk(0x71BE));
    let sent = sim.aps().iter().filter(|a| this_report(a)).count();
    assert_eq!(sent, 1, "{report} sent {sent} more times");
    let d = hub.device(ID).unwrap();
    assert_eq!(d.k().configure_done.get(report.as_str()), Some(&false));
    let any_bind = |a: &ApsRequest| a.profile == 0 && a.cluster == 0x0021;
    let at = |f: &dyn Fn(&ApsRequest) -> bool| first(&sim, f).unwrap();
    let order = [
        at(&cie_write),
        at(&enroll_rsp),
        at(&this_report),
        at(&any_bind),
    ];
    assert!(
        order.is_sorted(),
        "CIE, enroll, reporting, binds: {order:?}"
    );
}
