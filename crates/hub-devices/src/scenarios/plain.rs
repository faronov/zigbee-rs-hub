//! Plain ZCL devices: a battery temperature/humidity sensor and a colour
//! light, generic tier only.

use serde_json::json;

use super::*;
use crate::device::InterviewStep;
use crate::testutil::sim::{Sim, SimDevice};
use crate::transport::Sent;
use crate::zcl::{TypedValue, ZclType, ZclValue};
use crate::zdo::LogicalType;

const SENSOR: u64 = 0x00158d0001a2b3c4;
const LIGHT: u64 = 0x0017880100aabbcc;

fn sensor() -> SimDevice {
    sensor_at(SENSOR, 0x1234)
}

fn sensor_at(ieee: u64, nwk: u16) -> SimDevice {
    SimDevice::new(ieee, nwk, LogicalType::EndDevice, false, 0x1037)
        .endpoint(
            1,
            0x0104,
            0x0302,
            &[0x0000, 0x0001, 0x0003, 0x0402, 0x0405],
            &[0x0019],
        )
        .basic("ACME", "TH-1", 0x03)
        .attr(1, 0x0402, 0x0000, TypedValue::int(ZclType::I16, 2137))
        .attr(1, 0x0405, 0x0000, TypedValue::uint(ZclType::U16, 4510))
        .attr(1, 0x0001, 0x0021, TypedValue::uint(ZclType::U8, 180))
        .attr(1, 0x0001, 0x0020, TypedValue::uint(ZclType::U8, 30))
}

#[test]
fn device_reads_get_a_specific_answer_even_for_unknown_attributes() {
    let mut sim = Sim::default();
    sim.devices.push(sensor());
    let mut hub = hub_with(&[]);
    sim.join(&mut hub, SENSOR, T0);
    let s = sim.dev(SENSOR);
    // Basic ZCLVersion, an unsupported attribute, and PowerSource.
    let read = s.ind(2, 0x0104, 0, vec![0, 0x45, 0, 0, 0, 0x34, 0x12, 7, 0]);
    hub.on_aps_indication(read.clone(), T0 + 1);
    let sent = hub.transport.aps();
    assert_eq!(sent.len(), 1);
    let a = sent[0];
    assert_eq!((a.src_ep, a.dst_ep, a.cluster), (1, 2, 0));
    assert_eq!(
        a.payload,
        [
            0x18, 0x45, 1, 0, 0, 0, 0x20, 8, 0x34, 0x12, 0x86, 7, 0, 0, 0x30, 0
        ]
    );
    hub.transport.take();

    // A server reading the hub's client attributes; preserve the manufacturer code.
    let vendor = s.ind(2, 0x0104, 0xFCC0, vec![0x1C, 0x5F, 0x11, 0x46, 0, 0, 0]);
    hub.on_aps_indication(vendor, T0 + 2);
    let sent = hub.transport.aps();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].cluster, 0xFCC0);
    assert_eq!(sent[0].payload, [0x14, 0x5F, 0x11, 0x46, 1, 0, 0, 0x86]);
    hub.transport.take();

    let mut group = read.clone();
    group.group = Some(1);
    let mut broadcast = read.clone();
    broadcast.broadcast = true;
    let mut other = read.clone();
    other.dst_ep = 2;
    let mut truncated = read;
    truncated.payload.pop();
    for invalid in [group, broadcast, other, truncated] {
        hub.on_aps_indication(invalid, T0 + 3);
    }
    assert!(hub.transport.aps().is_empty());

    hub.cfg.clock.synced = false;
    hub.cfg.clock.tz_s = -3600;
    let time = s.ind(2, 0x0104, 0x000A, vec![0, 0x47, 0, 6, 0, 7, 0]);
    hub.on_aps_indication(time, T0 + 4);
    let sent = hub.transport.aps();
    let times = crate::zcl::frame::parse_read_attributes_rsp(&sent[0].payload[3..]).unwrap();
    assert_eq!(times.len(), 2);
    for record in times {
        assert_eq!(
            record.value,
            Some(TypedValue::uint(ZclType::U32, 0xFFFF_FFFF))
        );
    }
}

/// The hub's records adopted after the engine made the device again (an
/// NCP import): the stored device replaces it in place, without a removal.
#[test]
fn restoring_a_device_the_engine_has_replaces_it_in_place() {
    let id = "zb:00158d0001a2b3c4";
    let mut sim = Sim::default();
    sim.devices.push(sensor());
    let mut hub = hub_with(&[]);
    sim.join(&mut hub, SENSOR, T0);
    hub.device_mut(id).unwrap().user_name = Some("Kitchen".into());
    let snap = hub.snapshot_device(id).unwrap();

    let mut other = hub_with(&[]);
    other.on_device_joined(SENSOR, 0x4321, T0);
    let entities = other.device(id).unwrap().entities.len();
    let _ = other.drain_events();
    other.restore_device(snap, None, T0 + 1000).unwrap();
    let events = other.drain_events();
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, HubEvent::DeviceRemoved(..) | HubEvent::DeviceAdded(_))),
        "{events:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, HubEvent::DeviceUpdated(i) if i == id))
    );
    let d = other.device(id).unwrap();
    assert_eq!(d.user_name.as_deref(), Some("Kitchen"));
    assert_eq!(d.nwk(), Some(0x4321), "the current address");
    assert!(
        d.entities.len() > entities,
        "the interviewed device's entities"
    );
}

/// A hub that met `dev` again and restores its snapshot (interviewed
/// elsewhere) in the middle of the new interview (`answered`: the
/// interview's first request is still to be delivered); the stored
/// fingerprint.
fn replaced_mid_interview(
    dev: SimDevice,
    answered: bool,
) -> (Hub<MockTransport>, crate::fingerprint::Fingerprint) {
    let (ieee, nwk, id) = (dev.ieee, dev.nwk, format!("zb:{:016x}", dev.ieee));
    let mut sim = Sim::default();
    sim.devices.push(dev);
    let mut hub = hub_with(&[]);
    sim.join(&mut hub, ieee, T0);
    let snap = hub.snapshot_device(&id).unwrap();
    let mut other = hub_with(&[]);
    other.on_device_joined(ieee, nwk, T0);
    if !answered {
        other.transport.take();
    }
    other.restore_device(snap, None, T0 + 100).unwrap();
    (other, hub.device(&id).unwrap().k().fp.clone())
}

fn untouched(h: &Hub<MockTransport>, id: &str, fp: &crate::fingerprint::Fingerprint) {
    let d = h.device(id).unwrap();
    assert_eq!(d.interview, InterviewStep::Done);
    assert!(!d.interview_partial);
    assert_eq!(&d.k().fp, fp);
}

/// The interview a replaced device was in is over: a late answer does not
/// touch the restored device.
#[test]
fn a_late_interview_answer_does_not_touch_a_replaced_device() {
    let (mut other, fp) = replaced_mid_interview(sensor(), true);
    let mut late = Sim::default();
    late.devices.push(sensor());
    late.run(&mut other, T0 + 200);
    assert_eq!(
        late.aps().len(),
        1,
        "only the request sent before: {:?}",
        late.aps()
    );
    untouched(&other, "zb:00158d0001a2b3c4", &fp);
}

/// ... nor does its timeout (a mains device: retried, then the step
/// fails): no retry, no failed step.
#[test]
fn a_lost_interview_request_does_not_touch_a_replaced_device() {
    let (mut other, fp) = replaced_mid_interview(light(), false);
    for s in 1..=60 {
        other.tick(T0 + s * 1000);
    }
    assert!(other.transport.take().is_empty());
    untouched(&other, "zb:0017880100aabbcc", &fp);
}

#[test]
fn restored_mains_device_reads_unknown_states() {
    let ieee = 0x6055f90000c6c6c6;
    let mut sim = Sim::default();
    sim.devices.push(
        SimDevice::new(ieee, 0x4C21, LogicalType::Router, true, 0x1037)
            .endpoint(1, 0x0104, 0x0302, &[0x0000, 0x0003, 0x0402, 0x0405], &[])
            .basic("Zigbee-RS", "ESP32-C6-Sensor", 0x01)
            .attr(1, 0x0402, 0x0000, TypedValue::int(ZclType::I16, 2904))
            .attr(1, 0x0405, 0x0000, TypedValue::uint(ZclType::U16, 5600)),
    );
    sim.devices.push(sensor());
    let mut hub = hub_with(&[]);
    sim.join(&mut hub, ieee, T0);
    sim.join(&mut hub, SENSOR, T0);
    let mut restored = hub_with(&[]);
    for id in ["zb:6055f90000c6c6c6", "zb:00158d0001a2b3c4"] {
        let snap = hub.snapshot_device(id).unwrap();
        restored.restore_device(snap, None, T0 + 60_000).unwrap();
    }
    let uid = "zb:6055f90000c6c6c6:1:temperature";
    assert_eq!(state(&restored, uid), J::Null);
    // Measured entities of both devices are read (battery, voltage,
    // temperature and humidity of the sleepy one); the sleepy device's
    // reads wait until it is next heard from.
    assert_eq!(restored.refresh_unknown(T0 + 60_000), 6);
    sim.log.clear();
    sim.run(&mut restored, T0 + 60_000);
    let reads: Vec<(u16, u16)> = sim
        .aps()
        .iter()
        .filter(|a| a.payload[2] == 0x00)
        .map(|a| {
            (
                a.cluster,
                match a.dst {
                    crate::transport::ApsDst::Nwk(n) => n,
                    _ => 0,
                },
            )
        })
        .collect();
    assert_eq!(reads, [(0x0402, 0x4C21), (0x0405, 0x4C21)]);
    assert_eq!(state(&restored, uid), json!(29.04));
    assert_eq!(
        state(&restored, "zb:6055f90000c6c6c6:1:humidity"),
        json!(56.0)
    );
    // The sleepy sensor reports humidity: the queued reads go out.
    sim.log.clear();
    let s = sim.dev(SENSOR).clone();
    restored.on_aps_indication(
        s.report(
            1,
            0x0405,
            None,
            &[(0, TypedValue::uint(ZclType::U16, 4600))],
        ),
        T0 + 120_000,
    );
    sim.run(&mut restored, T0 + 120_000);
    assert_eq!(
        state(&restored, "zb:00158d0001a2b3c4:1:temperature"),
        json!(21.37)
    );
    // Known now: nothing left to read.
    assert_eq!(restored.refresh_unknown(T0 + 121_000), 0);
}

/// Many restored devices when the network comes up: their reads go out one
/// device a tick, and wait while enough requests are unanswered. All at
/// once they took 70 KB of a hub without PSRAM (33 devices).
#[test]
fn the_reads_after_a_restart_go_out_a_device_at_a_time() {
    let mut sim = Sim::default();
    let mut hub = hub_with(&[]);
    let ids: Vec<u64> = (0..12).map(|i| 0x6055_F900_00C6_0000 + i).collect();
    for (i, ieee) in ids.iter().enumerate() {
        sim.devices.push(
            SimDevice::new(*ieee, 0x4C00 + i as u16, LogicalType::Router, true, 0x1037)
                .endpoint(1, 0x0104, 0x0302, &[0x0000, 0x0402, 0x0405], &[])
                .basic("Zigbee-RS", "ESP32-C6-Sensor", 0x01)
                .attr(1, 0x0402, 0x0000, TypedValue::int(ZclType::I16, 2904))
                .attr(1, 0x0405, 0x0000, TypedValue::uint(ZclType::U16, 5600)),
        );
        sim.join(&mut hub, *ieee, T0);
    }
    let mut restored = hub_with(&[]);
    for ieee in &ids {
        let snap = hub.snapshot_device(&format!("zb:{ieee:016x}")).unwrap();
        restored.restore_device(snap, None, T0 + 60_000).unwrap();
    }
    let sent = |hub: &mut Hub<MockTransport>| hub.transport.take().len();
    sent(&mut restored);
    assert_eq!(restored.refresh_unknown(T0 + 60_000), 24);
    let mut all = sent(&mut restored);
    assert_eq!(all, 2, "the first device's");
    for t in 0..8 {
        restored.tick(T0 + 60_000 + t * 1000);
        let n = sent(&mut restored);
        assert!(n <= if t == 0 { 0 } else { 2 }, "{n} at {t} s");
        all += n;
    }
    // Nobody answers: no more of them until the first ones time out (the
    // rest of the budget is for sleepy devices that wake).
    assert_eq!(all, 12);
    let known = |h: &Hub<MockTransport>| {
        let uid = |i: &u64| format!("zb:{i:016x}:1:temperature");
        ids.iter()
            .filter(|i| state(h, &uid(i)) == json!(29.04))
            .count()
    };
    for t in 1..=60 {
        restored.tick(T0 + 62_000 + t * 1000);
        sim.run(&mut restored, T0 + 62_000 + t * 1000);
    }
    assert_eq!(known(&restored), ids.len());
}

/// The radio takes no request for a while: the reads stay due, and are
/// made in the next session.
#[test]
fn the_reads_a_radio_reset_lost_are_made_again() {
    let mut sim = Sim::default();
    sim.devices.push(sensor());
    let mut mains = sensor_at(SENSOR + 1, 0x1235);
    mains.node = SimDevice::new(1, 1, LogicalType::Router, true, 0x1037).node;
    sim.devices.push(mains);
    let mut hub = hub_with(&[]);
    let mut restored = hub_with(&[]);
    let ids = [SENSOR, SENSOR + 1].map(|i| format!("zb:{i:016x}"));
    for (ieee, id) in [SENSOR, SENSOR + 1].into_iter().zip(&ids) {
        sim.join(&mut hub, ieee, T0);
        let snap = hub.snapshot_device(id).unwrap();
        restored.restore_device(snap, None, T0 + 60_000).unwrap();
    }
    let known = |h: &Hub<MockTransport>, i: usize| {
        state(h, &format!("{}:1:temperature", ids[i])) == json!(21.37)
    };
    restored.transport.fail = Some(crate::transport::CoordError::LinkDown);
    let all = restored.refresh_unknown(T0 + 60_000);
    restored.tick(T0 + 60_000);
    let wake = |hub: &mut Hub<MockTransport>, sim: &mut Sim, t: u64| {
        let s = sim.dev(SENSOR).clone();
        let battery = [(0x0021, TypedValue::uint(ZclType::U8, 170))];
        hub.on_aps_indication(s.report(1, 0x0001, None, &battery), t);
        sim.run(hub, t);
    };
    wake(&mut restored, &mut sim, T0 + 61_000);
    assert!(!known(&restored, 0) && !known(&restored, 1));

    restored.transport.fail = None;
    assert_eq!(restored.refresh_unknown(T0 + 80_000), all, "none was sent");
    restored.tick(T0 + 80_000);
    sim.run(&mut restored, T0 + 80_000);
    assert!(known(&restored, 1) && !known(&restored, 0), "it sleeps");
    wake(&mut restored, &mut sim, T0 + 90_000);
    assert!(known(&restored, 0));
    assert_eq!(restored.refresh_unknown(T0 + 91_000), 0);
}

/// A hub started again with `devices` interviewed before.
fn started_again(devices: Vec<SimDevice>) -> (Sim, Hub<MockTransport>) {
    let mut sim = Sim::default();
    let (mut before, mut hub) = (hub_with(&[]), hub_with(&[]));
    for d in devices {
        let ieee = d.ieee;
        sim.devices.push(d);
        sim.join(&mut before, ieee, T0);
        let snap = before.snapshot_device(&format!("zb:{ieee:016x}")).unwrap();
        hub.restore_device(snap, None, T0 + 60_000).unwrap();
    }
    (sim, hub)
}

/// Requests the engine keeps: sent and not answered, or waiting for a
/// sleepy device.
fn kept_requests(hub: &Hub<MockTransport>) -> usize {
    let parked = hub.devices().map(|d| d.wait.queue.len());
    hub.pending.len() + parked.sum::<usize>()
}

/// Reads of attribute 0 of `cluster` sent to `nwk` since the last look.
fn reads_of(hub: &mut Hub<MockTransport>, nwk: u16, cluster: u16) -> usize {
    let read = |s: &Sent| {
        matches!(s, Sent::Aps(a) if a.dst == crate::transport::ApsDst::Nwk(nwk)
            && a.cluster == cluster && a.payload[2] == 0x00
            && a.payload[3..].chunks(2).any(|a| a == [0, 0]))
    };
    hub.transport.take().iter().filter(|s| read(s)).count()
}

/// A light waiting for its turn reports its brightness only: its on/off
/// state is still read.
#[test]
fn a_partial_report_before_its_turn_does_not_cancel_a_devices_reads() {
    let first = SimDevice::new(1, 0x2000, LogicalType::Router, true, 0x1037)
        .endpoint(1, 0x0104, 0x0302, &[0x0000, 0x0402], &[])
        .basic("ACME", "T-1", 0x01)
        .attr(1, 0x0402, 0x0000, TypedValue::int(ZclType::I16, 2904));
    let (_, mut hub) = started_again(vec![first, light()]);
    assert!(hub.refresh_unknown(T0 + 60_100) >= 2);
    let level = [(0x0000, TypedValue::uint(ZclType::U8, 77))];
    hub.on_aps_indication(light().report(11, 0x0008, None, &level), T0 + 60_100);
    let mut on_off = reads_of(&mut hub, 0x2001, 0x0006);
    assert_eq!(on_off, 0, "not its turn yet");
    for t in 1..=3 {
        hub.tick(T0 + 60_000 + t * 1000);
        on_off += reads_of(&mut hub, 0x2001, 0x0006);
    }
    assert_eq!(on_off, 1);
}

/// Sleepy devices waking together share the budget of the startup reads
/// with everything else; none is forgotten.
#[test]
fn reads_of_devices_that_wake_together_stay_within_the_budget() {
    let many = |n: u64| {
        (0..n)
            .map(|i| sensor_at(SENSOR + i, 0x1234 + i as u16))
            .collect::<Vec<_>>()
    };
    let battery = [(0x0021, TypedValue::uint(ZclType::U8, 170))];
    let wake = |hub: &mut Hub<MockTransport>, sim: &Sim, t: u64| {
        for d in &sim.devices {
            hub.on_aps_indication(d.report(1, 0x0001, None, &battery), t);
            assert!(
                kept_requests(hub) <= 16,
                "{} at {}",
                kept_requests(hub),
                t - T0
            );
        }
    };
    // Nobody answers: the requests kept never exceed it, over the timeouts
    // and the next wakes either.
    let (sim, mut hub) = started_again(many(33));
    hub.refresh_unknown(T0 + 60_000);
    for t in 60..180 {
        if t % 15 == 0 {
            wake(&mut hub, &sim, T0 + t * 1000);
        }
        hub.tick(T0 + t * 1000);
        assert!(
            kept_requests(&hub) <= 16,
            "{} at {t} s",
            kept_requests(&hub)
        );
    }
    // They answer: all are read, in the wakes it takes.
    let (mut sim, mut hub) = started_again(many(33));
    hub.refresh_unknown(T0 + 60_000);
    for t in 60..120 {
        if t % 15 == 0 {
            wake(&mut hub, &sim, T0 + t * 1000);
        }
        hub.tick(T0 + t * 1000);
        assert!(
            kept_requests(&hub) <= 16,
            "{} at {t} s",
            kept_requests(&hub)
        );
        sim.run(&mut hub, T0 + t * 1000);
    }
    for i in 0..33 {
        let uid = format!("zb:{:016x}:1:temperature", SENSOR + i);
        assert_eq!(state(&hub, &uid), json!(21.37), "{uid}");
    }
}

/// A sleepy device that wakes and never answers is asked three times in a
/// session, nothing kept for it in between.
#[test]
fn an_unanswered_read_of_a_sleepy_device_is_given_up() {
    let (_, mut hub) = started_again(vec![sensor()]);
    hub.refresh_unknown(T0 + 60_000);
    let battery = [(0x0021, TypedValue::uint(ZclType::U8, 170))];
    let mut reads = 0;
    for t in 60..360 {
        if t % 40 == 0 {
            hub.on_aps_indication(sensor().report(1, 0x0001, None, &battery), T0 + t * 1000);
        }
        hub.tick(T0 + t * 1000);
        reads += reads_of(&mut hub, 0x1234, 0x0402);
    }
    assert_eq!((reads, kept_requests(&hub)), (3, 0));
    assert!(!hub.devices().any(|d| d.reads_due()));
    // The next session asks again.
    hub.refresh_unknown(T0 + 400_000);
    hub.on_aps_indication(sensor().report(1, 0x0001, None, &battery), T0 + 400_000);
    assert_eq!(reads_of(&mut hub, 0x1234, 0x0402), 1);
}

/// A new session takes over the reads of the last one: none twice.
#[test]
fn a_new_session_does_not_double_the_reads_under_way() {
    let (_, mut hub) = started_again(vec![light()]);
    hub.refresh_unknown(T0 + 60_000);
    hub.tick(T0 + 60_000);
    let n = hub.pending.len();
    assert!(n > 0);
    // Their outcome is unknown, their answers did not come.
    hub.refresh_unknown(T0 + 61_000);
    hub.tick(T0 + 61_000);
    assert_eq!(hub.pending.len(), n);
    // Still held by the transport for the new session: not sent again.
    let (_, mut hub) = started_again(vec![light()]);
    hub.transport.manual = true;
    hub.refresh_unknown(T0 + 60_000);
    hub.tick(T0 + 60_000);
    let open = hub.transport.open.len();
    hub.refresh_unknown(T0 + 61_000);
    hub.tick(T0 + 61_000);
    assert_eq!((hub.transport.open.len(), hub.pending.len()), (open, open));
}

/// The radio still holds a sleepy device's reads when the next session
/// starts, then cannot deliver them: the device is asked at its next wake.
#[test]
fn reads_in_flight_over_a_new_session_are_made_again_when_they_fail() {
    use crate::transport::{CoordError, Outcome, Terminal};
    let (_, mut hub) = started_again(vec![sensor()]);
    hub.transport.manual = true;
    let battery = [(0x0021, TypedValue::uint(ZclType::U8, 170))];
    let wake = |hub: &mut Hub<MockTransport>, t: u64| {
        hub.on_aps_indication(sensor().report(1, 0x0001, None, &battery), T0 + t);
        reads_of(hub, 0x1234, 0x0402)
    };
    hub.refresh_unknown(T0 + 60_000);
    assert_eq!(wake(&mut hub, 61_000), 1);
    hub.refresh_unknown(T0 + 62_000);
    assert_eq!(wake(&mut hub, 63_000), 0, "held, not sent twice");
    for (rid, _) in std::mem::take(&mut hub.transport.open) {
        let lost = Terminal::NotDelivered(CoordError::Timeout);
        hub.on_outcome(rid, Outcome::Done(lost), T0 + 70_000);
    }
    assert_eq!(wake(&mut hub, 90_000), 1);
}

/// The radio refuses in the middle of a device's reads: those it took are
/// not sent again.
#[test]
fn reads_accepted_before_a_refusal_are_not_sent_twice() {
    let (_, mut hub) = started_again(vec![sensor()]);
    let battery = [(0x0021, TypedValue::uint(ZclType::U8, 170))];
    let wake = |hub: &mut Hub<MockTransport>, t: u64| {
        hub.on_aps_indication(sensor().report(1, 0x0001, None, &battery), T0 + t);
        let sent = hub.transport.take();
        let read = |c| {
            let of = |s: &&Sent| matches!(s, Sent::Aps(a) if a.cluster == c && a.payload[2] == 0);
            sent.iter().filter(of).count()
        };
        [read(0x0402), read(0x0405)]
    };
    hub.refresh_unknown(T0 + 60_000);
    hub.transport.fail_after = Some(2);
    let first = wake(&mut hub, 61_000);
    assert!(first.contains(&1) && first.contains(&0), "{first:?}");
    hub.transport.fail_after = None;
    let second = wake(&mut hub, 62_000);
    assert_eq!([first[0] + second[0], first[1] + second[1]], [1, 1]);
}

/// Requests of others waiting for answers do not hold the reads back.
#[test]
fn other_requests_do_not_hold_the_startup_reads_back() {
    let (_, mut hub) = started_again(vec![light(), sensor()]);
    let uid = "zb:0017880100aabbcc:11:light";
    for _ in 0..12 {
        hub.refresh(uid, T0 + 60_000).unwrap();
    }
    assert!(hub.pending.len() > 16);
    hub.transport.take();
    hub.refresh_unknown(T0 + 60_000);
    hub.tick(T0 + 60_000);
    assert_eq!(reads_of(&mut hub, 0x2001, 0x0006), 1);
}

#[test]
fn last_values_come_back_marked_restored_until_a_report() {
    let mut sim = Sim::default();
    sim.devices.push(sensor());
    let mut hub = hub_with(&[]);
    sim.join(&mut hub, SENSOR, T0);
    let id = "zb:00158d0001a2b3c4";
    let uid = "zb:00158d0001a2b3c4:1:temperature";
    assert_eq!(state(&hub, uid), json!(21.37));
    // (The hub does not know the time here: no times are kept.)
    let kept = hub.last_values(id).unwrap();
    let mut restored = hub_with(&[]);
    restored
        .restore_device(hub.snapshot_device(id).unwrap(), None, T0 + 60_000)
        .unwrap();
    assert!(restored.restore_last_values(id, &kept, T0 + 60_000) >= 2);
    let (d, e) = restored.entity(uid).unwrap();
    let msg = e.state_msg(&d.id, d.available);
    assert_eq!(
        (msg["state"].clone(), msg["attributes"]["restored"].clone()),
        (json!(21.37), json!(true))
    );
    assert_eq!(msg["last_reported"], J::Null);
    assert_eq!(d.lqi, hub.device(id).unwrap().lqi);
    // The kept LQI and RSSI, marked as not measured since the restart.
    let dev = d.record();
    assert_eq!(
        (&dev["lqi"], &dev["link_stale"]),
        (&json!(d.lqi), &json!(true)),
        "{dev}"
    );
    // Restored values are read again like unknown ones; a report ends the mark.
    assert!(restored.refresh_unknown(T0 + 60_000) >= 2);
    let s = sim.dev(SENSOR).clone();
    restored.on_aps_indication(
        s.report(1, 0x0402, None, &[(0, TypedValue::int(ZclType::I16, 2200))]),
        T0 + 120_000,
    );
    let (d, e) = restored.entity(uid).unwrap();
    let msg = e.state_msg(&d.id, d.available);
    assert_eq!(
        (msg["state"].clone(), msg["attributes"].get("restored")),
        (json!(22.0), None)
    );
    assert_eq!(d.record().get("link_stale"), None, "measured again");
}

/// Devices that time out together (the radio is gone) are marked one a
/// tick (more only beyond 64 of them), all within about a minute: their
/// states never fill the outbox, or the clients' queues, at once.
#[test]
fn devices_silent_together_become_unavailable_over_several_ticks() {
    for (n, a_tick) in [(20, 1), (64, 1), (130, 3)] {
        let mut hub = hub_with(&[]);
        let mut sim = Sim::default();
        for i in 0..n {
            sim.devices.push(sensor_at(SENSOR + i, 0x1234 + i as u16));
            sim.join(&mut hub, SENSOR + i, T0);
        }
        hub.drain_events();
        let gone = |hub: &Hub<_>| hub.devices().filter(|d| !d.available).count();
        let (later, mut ticks, mut before) = (T0 + 26 * 3_600_000, 0, 0);
        while before < n as usize {
            hub.tick(later + ticks * 1000);
            hub.drain_events();
            let now = gone(&hub);
            assert!(now - before <= a_tick, "{} of {n} at once", now - before);
            before = now;
            ticks += 1;
            assert!(ticks <= 64, "{now} of {n} after {ticks} ticks");
        }
    }
}

/// The restore at the start queues nothing ([`Hub::set_quiet`]).
#[test]
fn a_quiet_restore_queues_no_events() {
    let mut hub = hub_with(&[]);
    let mut sim = Sim::default();
    sim.devices.push(sensor());
    sim.join(&mut hub, SENSOR, T0);
    let snap = hub.snapshot_device("zb:00158d0001a2b3c4").unwrap();
    let mut restored = hub_with(&[]);
    restored.set_quiet(true);
    restored.restore_device(snap, None, T0).unwrap();
    assert!(restored.drain_events().is_empty());
    restored.set_quiet(false);
    restored.tick(T0 + 26 * 3_600_000);
    assert!(!restored.drain_events().is_empty());
}

/// A battery device silent beyond its availability timeout: unavailable,
/// `timeout` since then; the network log keeps the last [`NET_LOG`]
/// entries (API 1.4).
///
/// [`NET_LOG`]: crate::hub::netlog::NET_LOG
#[test]
fn a_silent_device_times_out_and_the_network_log_is_bounded() {
    let mut hub = hub_with(&[]);
    let mut sim = Sim::default();
    sim.devices.push(sensor());
    sim.join(&mut hub, SENSOR, T0);
    let id = "zb:00158d0001a2b3c4";
    let later = T0 + 26 * 3_600_000;
    hub.tick(later);
    let rec = hub.device_record(hub.device(id).unwrap());
    assert_eq!(
        (
            &rec["available"],
            &rec["unavailable_reason"],
            &rec["unavailable_since"]
        ),
        (
            &json!(false),
            &json!("timeout"),
            &json!(crate::device::ts(later))
        )
    );
    assert_eq!(rec["logical_type"], "end_device");
    for i in 0..40u16 {
        hub.on_join_denied(
            0x10 + u64::from(i),
            i,
            hub_coord::JoinKind::Association,
            true,
            later,
        );
    }
    let log = hub.network_events();
    let nwks: Vec<u64> = log
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["nwk"].as_u64().unwrap())
        .collect();
    assert_eq!(nwks, (8..40).collect::<Vec<u64>>());
}

/// A leave the coordinator reports: the device stays, unavailable with the
/// reason `left`, until its next frame or rejoin.
#[test]
fn a_device_that_left_is_unavailable_until_it_is_heard_again() {
    let mut hub = hub_with(&[]);
    let mut sim = Sim::default();
    sim.devices.push(sensor());
    sim.join(&mut hub, SENSOR, T0);
    let id = "zb:00158d0001a2b3c4";
    let uid = format!("{id}:1:temperature");
    let s = sim.dev(SENSOR).clone();
    assert_eq!(
        hub.device(id).unwrap().record().get("unavailable_reason"),
        None
    );
    hub.drain_events();

    hub.on_device_left(SENSOR, T0);
    let d = hub.device(id).unwrap();
    assert!(!d.available);
    assert_eq!(d.record()["unavailable_reason"], "left");
    let ev = hub.drain_events();
    assert!(ev.contains(&HubEvent::DeviceUpdated(id.into())), "{ev:?}");
    assert_eq!(states(&ev, &uid).last().unwrap()["available"], false);
    hub.on_device_left(SENSOR, T0);
    assert!(hub.drain_events().is_empty(), "reported once");
    // No probes while it is gone, whatever the time.
    hub.tick(T0 + 30 * 3_600_000);
    assert!(!hub.device(id).unwrap().available);

    // Its next frame: back.
    hub.on_aps_indication(
        s.report(1, 0x0402, None, &[(0, TypedValue::int(ZclType::I16, 2205))]),
        T0 + 31 * 3_600_000,
    );
    let d = hub.device(id).unwrap();
    assert!(d.available);
    assert_eq!(d.record().get("unavailable_reason"), None);
    assert!(
        hub.drain_events()
            .contains(&HubEvent::DeviceUpdated(id.into()))
    );

    // Left again, then a rejoin: back as well.
    hub.on_device_left(SENSOR, T0);
    hub.drain_events();
    hub.on_device_joined(SENSOR, 0x1235, T0 + 32 * 3_600_000);
    let d = hub.device(id).unwrap();
    assert!(d.available && !d.left);
    assert_eq!(d.nwk(), Some(0x1235));
    assert!(
        hub.drain_events()
            .contains(&HubEvent::DeviceUpdated(id.into()))
    );

    // A device the hub does not know.
    hub.on_device_left(0x0011_2233_4455_6677, T0);
    assert!(hub.drain_events().is_empty());
}

#[test]
fn last_seen_is_published_while_frames_come_more_than_once_a_minute() {
    let mut hub = hub_with(&[]);
    let mut sim = Sim::default();
    sim.devices.push(sensor());
    sim.join(&mut hub, SENSOR, T0);
    let uid = "zb:00158d0001a2b3c4:0:last_seen";
    let s = sim.dev(SENSOR).clone();
    let mut published = Vec::new();
    for i in 1..=10 {
        let now = T0 + i * 20_000;
        hub.on_aps_indication(
            s.report(
                1,
                0x0405,
                None,
                &[(0, TypedValue::uint(ZclType::U16, 4600))],
            ),
            now,
        );
        if state(&hub, uid) == json!(crate::device::ts(now)) {
            published.push(i);
        }
    }
    // Every 20 s for 200 s: published at least once a minute.
    assert!(published.len() >= 3, "{published:?}");
}

#[test]
fn temperature_sensor_interview_configure_and_reports() {
    let mut hub = hub_with(&[]);
    let mut sim = Sim::default();
    sim.devices.push(sensor());
    sim.join(&mut hub, SENSOR, T0);
    let id = "zb:00158d0001a2b3c4";
    let d = hub.device(id).unwrap();
    assert_eq!(d.k().fp.manufacturer_name.as_deref(), Some("ACME"));
    assert_eq!(d.k().fp.model_id.as_deref(), Some("TH-1"));
    assert!(d.sleepy());
    assert_eq!(d.interview, crate::device::InterviewStep::Done);
    assert_eq!(
        keys(&hub, id),
        [
            "1:battery",
            "1:battery_voltage",
            "1:temperature",
            "1:humidity",
            "1:identify",
            "0:linkquality",
            "0:rssi",
            "0:last_seen"
        ]
    );
    // Configure: binds to the hub, reporting with the 5.2 defaults (battery
    // max capped at 6 h), initial reads.
    let s = sim.dev(SENSOR);
    for c in [0x0402, 0x0405, 0x0001] {
        assert!(s.binds.contains(&(1, c)), "bind {c:04x}");
    }
    let rep = |c: u16, a: u16| {
        s.reporting
            .iter()
            .find(|(_, cc, r)| *cc == c && r.attr == a)
            .map(|(_, _, r)| (r.min, r.max, r.change))
    };
    assert_eq!(rep(0x0402, 0), Some((30, 900, Some(50.0))));
    assert_eq!(rep(0x0405, 0), Some((30, 900, Some(100.0))));
    assert_eq!(rep(0x0001, 0x0021), Some((3600, 21600, Some(2.0))));
    assert_eq!(state(&hub, &format!("{id}:1:temperature")), json!(21.37));
    assert_eq!(state(&hub, &format!("{id}:1:humidity")), json!(45.1));
    assert_eq!(state(&hub, &format!("{id}:1:battery")), json!(90.0));
    assert_eq!(state(&hub, &format!("{id}:1:battery_voltage")), json!(3.0));
    // Entity record maps 1:1 to HA.
    let (_, e) = hub.entity(&format!("{id}:1:temperature")).unwrap();
    let r = e.record(id);
    assert_eq!(r["platform"], "sensor");
    assert_eq!(r["device_class"], "temperature");
    assert_eq!(r["unit"], "°C");
    assert_eq!(r["state_class"], "measurement");
    assert_eq!(r["source"], "generic");
    assert_eq!(r["capabilities"]["suggested_display_precision"], 2);
    let (_, e) = hub.entity(&format!("{id}:1:battery_voltage")).unwrap();
    assert_eq!(e.record(id)["enabled_default"], false);
    assert_eq!(e.record(id)["category"], "diagnostic");
    hub.drain_events();

    // Report: 22.05 °C, then an invalid value, then the same value twice.
    let s = sim.dev(SENSOR).clone();
    let uid = format!("{id}:1:temperature");
    hub.on_aps_indication(
        s.report(1, 0x0402, None, &[(0, TypedValue::int(ZclType::I16, 2205))]),
        T0 + 60_000,
    );
    assert_eq!(state(&hub, &uid), json!(22.05));
    hub.on_aps_indication(
        s.report(
            1,
            0x0402,
            None,
            &[(0, TypedValue::int(ZclType::I16, -32768))],
        ),
        T0 + 120_000,
    );
    assert_eq!(state(&hub, &uid), J::Null);
    hub.on_aps_indication(
        s.report(1, 0x0402, None, &[(0, TypedValue::int(ZclType::I16, 1999))]),
        T0 + 180_000,
    );
    hub.on_aps_indication(
        s.report(1, 0x0402, None, &[(0, TypedValue::int(ZclType::I16, 1999))]),
        T0 + 240_000,
    );
    let ev = hub.drain_events();
    let st = states(&ev, &uid);
    assert_eq!(st.len(), 4, "every report publishes a state (4.5)");
    let last = st.last().unwrap();
    assert_eq!(last["state"], json!(19.99));
    assert_eq!(last["last_reported"], json!((T0 + 240_000) as f64 / 1000.0));
    assert_eq!(last["last_changed"], json!((T0 + 180_000) as f64 / 1000.0));
    // Reports from a sleepy device trigger a Default Response only if asked.
    assert!(hub.transport.take().is_empty());

    // Battery availability: 25 h without any frame.
    hub.tick(T0 + 240_000 + 24 * 3_600_000);
    assert!(hub.device(id).unwrap().available);
    hub.tick(T0 + 240_000 + 25 * 3_600_000 + 1);
    assert!(!hub.device(id).unwrap().available);
    let ev = hub.drain_events();
    assert_eq!(states(&ev, &uid).last().unwrap()["available"], false);
    hub.on_aps_indication(
        s.report(
            1,
            0x0405,
            None,
            &[(0, TypedValue::uint(ZclType::U16, 5000))],
        ),
        T0 + 26 * 3_600_000,
    );
    assert!(hub.device(id).unwrap().available);
}

/// The sensor's clusters are all generic: `support` says so; what generic
/// does not expose (a manufacturer-specific attribute it reports, Xiaomi's
/// 0xFF01 kept without its code, or refused reporting) makes it partial,
/// with the device record updated.
#[test]
fn a_standard_sensor_is_generic_complete_until_it_shows_more() {
    let mut hub = hub_with(&[]);
    let mut sim = Sim::default();
    sim.devices.push(sensor());
    sim.join(&mut hub, SENSOR, T0);
    let id = "zb:00158d0001a2b3c4";
    let rec = hub.device(id).unwrap().record();
    assert_eq!(rec["support"], "generic_complete", "{rec}");
    assert!(rec.get("support_gaps").is_none(), "{rec}");
    hub.drain_events();

    let s = sim.dev(SENSOR).clone();
    hub.on_aps_indication(
        s.report(
            1,
            0x0000,
            Some(0x115F),
            &[(0xFF01, TypedValue::uint(ZclType::U8, 1))],
        ),
        T0 + 60_000,
    );
    assert!(
        hub.drain_events()
            .iter()
            .any(|e| matches!(e, HubEvent::DeviceUpdated(i) if i == id))
    );
    let rec = hub.device(id).unwrap().record();
    assert_eq!(rec["support"], "generic_partial");
    assert_eq!(
        rec["support_gaps"],
        json!([{"kind": "mfr_attribute", "endpoint": 1, "cluster": 0, "attribute": 0xFF01}])
    );

    let mut sim = Sim::default();
    let mut dev = sensor();
    dev.unreportable.insert((0x0402, 0x0000));
    sim.devices.push(dev);
    let mut hub = hub_with(&[]);
    sim.join(&mut hub, SENSOR, T0);
    let rec = hub.device(id).unwrap().record();
    assert_eq!(rec["support"], "generic_partial");
    assert_eq!(
        rec["support_gaps"],
        json!([{"kind": "reporting_refused", "cluster": 0x0402}])
    );
}

fn light() -> SimDevice {
    SimDevice::new(LIGHT, 0x2001, LogicalType::Router, true, 0x100B)
        .endpoint(
            11,
            0x0104,
            0x010D,
            &[0x0000, 0x0003, 0x0004, 0x0005, 0x0006, 0x0008, 0x0300],
            &[0x0019],
        )
        .basic("ACME", "Bulb E27", 0x01)
        .attr(
            11,
            0x0006,
            0x0000,
            TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(false))),
        )
        .attr(11, 0x0006, 0x4003, TypedValue::uint(ZclType::ENUM8, 255))
        .attr(11, 0x0008, 0x0000, TypedValue::uint(ZclType::U8, 128))
        .attr(11, 0x0300, 0x0007, TypedValue::uint(ZclType::U16, 370))
        .attr(11, 0x0300, 0x0003, TypedValue::uint(ZclType::U16, 0x5000))
        .attr(11, 0x0300, 0x0004, TypedValue::uint(ZclType::U16, 0x5500))
        .attr(11, 0x0300, 0x0008, TypedValue::uint(ZclType::ENUM8, 2))
        .attr(11, 0x0300, 0x400A, TypedValue::uint(ZclType::MAP16, 0x19))
        .attr(11, 0x0300, 0x400B, TypedValue::uint(ZclType::U16, 153))
        .attr(11, 0x0300, 0x400C, TypedValue::uint(ZclType::U16, 454))
}

#[test]
fn on_off_light_entities_commands_and_mains_availability() {
    let mut hub = hub_with(&[]);
    let mut sim = Sim::default();
    sim.devices.push(light());
    sim.join(&mut hub, LIGHT, T0);
    let id = "zb:0017880100aabbcc";
    assert_eq!(
        keys(&hub, id),
        [
            "11:light",
            "11:power_on_behavior",
            "11:identify",
            "0:linkquality",
            "0:rssi",
            "0:last_seen"
        ]
    );
    let uid = format!("{id}:11:light");
    let (_, e) = hub.entity(&uid).unwrap();
    let rec = e.record(id);
    assert_eq!(
        rec["capabilities"]["supported_color_modes"],
        json!(["color_temp", "xy", "hs"])
    );
    assert_eq!(rec["capabilities"]["min_color_temp_kelvin"], 2203);
    assert_eq!(rec["capabilities"]["max_color_temp_kelvin"], 6536);
    let st = hub.state_of(&uid).unwrap();
    assert_eq!(st["state"], "off");
    assert_eq!(st["attributes"]["brightness"], 128);
    assert_eq!(st["attributes"]["color_temp_kelvin"], 2703);
    assert_eq!(st["attributes"]["color_mode"], "color_temp");
    assert_eq!(st["attributes"]["xy_color"], json!([0.3125, 0.332]));
    assert_eq!(
        state(&hub, &format!("{id}:11:power_on_behavior")),
        "previous"
    );
    let s = sim.dev(LIGHT);
    let rep: Vec<_> = s
        .reporting
        .iter()
        .map(|(_, c, r)| (*c, r.attr, r.min, r.max))
        .collect();
    assert!(rep.contains(&(0x0006, 0, 0, 900)));
    assert!(rep.contains(&(0x0008, 0, 1, 900)));
    assert!(rep.contains(&(0x0300, 0x0007, 1, 900)));
    hub.drain_events();
    sim.log.clear();

    // turn_on with brightness and transition → Move to Level with On/Off.
    let ack = hub
        .entity_command(
            &uid,
            "turn_on",
            &json!({"brightness": 200, "transition": 1.0}),
            T0 + 1000,
        )
        .unwrap();
    assert_eq!(ack.status, "pending");
    sim.run(&mut hub, T0 + 1000);
    let aps = sim.aps();
    assert_eq!(aps.len(), 1);
    assert_eq!(aps[0].cluster, 0x0008);
    assert_eq!(
        &aps[0].payload[..],
        &[0x01, aps[0].payload[1], 0x04, 200, 10, 0]
    );
    let ev = hub.drain_events();
    assert_eq!(result_of(&ev, ack.ticket), Some(Ok("ok".into())));
    let st = hub.state_of(&uid).unwrap();
    assert_eq!(st["state"], "on");
    assert_eq!(st["attributes"]["brightness"], 200);

    // Colour temperature in kelvin → Move to Color Temperature in mireds.
    sim.log.clear();
    let ack = hub
        .entity_command(
            &uid,
            "turn_on",
            &json!({"color_temp_kelvin": 2700}),
            T0 + 2000,
        )
        .unwrap();
    sim.run(&mut hub, T0 + 2000);
    let aps = sim.aps();
    let ct = aps.iter().find(|a| a.cluster == 0x0300).unwrap();
    assert_eq!(&ct.payload[2..], &[0x0A, 0x72, 0x01, 0, 0]);
    assert_eq!(
        result_of(&hub.drain_events(), ack.ticket),
        Some(Ok("ok".into()))
    );
    // A failing device answer surfaces the ZCL status.
    sim.dev(LIGHT).cmd_status = crate::zcl::Status::UNSUP_COMMAND;
    let ack = hub
        .entity_command(&uid, "turn_off", &json!({}), T0 + 3000)
        .unwrap();
    sim.run(&mut hub, T0 + 3000);
    let r = result_of(&hub.drain_events(), ack.ticket)
        .unwrap()
        .unwrap_err();
    assert_eq!(r.code, "zcl_status");
    assert_eq!(r.zcl_status.as_deref(), Some("UNSUP_COMMAND"));
    assert!(
        hub.entity_command(&uid, "open_cover", &json!({}), T0)
            .is_err()
    );

    // Mains availability: 10 min silence, then 3 failed checks over 30 s.
    sim.dev(LIGHT).responsive = false;
    let t = T0 + 3000 + 10 * 60_000 + 1;
    hub.tick(t);
    let probes = |h: &mut Hub<MockTransport>| {
        h.transport
            .take()
            .iter()
            .filter(|s| matches!(s, Sent::Aps(a) if a.cluster == 0 && a.payload[2] == 0x00))
            .count()
    };
    assert_eq!(probes(&mut hub), 1);
    hub.tick(t + 10_001);
    hub.tick(t + 20_002);
    assert_eq!(probes(&mut hub), 2);
    assert!(hub.device(id).unwrap().available);
    hub.tick(t + 30_003);
    assert!(!hub.device(id).unwrap().available);
    // Why and since when (API 1.4).
    let rec = hub.device_record(hub.device(id).unwrap());
    assert_eq!(
        (&rec["unavailable_reason"], &rec["unavailable_since"]),
        (&json!("no_response"), &json!(crate::device::ts(t + 30_003)))
    );
    // Any frame makes it available again.
    let s = sim.dev(LIGHT).clone();
    hub.on_aps_indication(
        s.report(
            11,
            0x0006,
            None,
            &[(
                0,
                TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(true))),
            )],
        ),
        t + 40_000,
    );
    assert!(hub.device(id).unwrap().available);
    assert_eq!(state(&hub, &uid), "on");
}

#[test]
fn reinterview_keeps_uids_and_orphans_vanished_entities() {
    let mut hub = hub_with(&[]);
    let mut sim = Sim::default();
    sim.devices.push(sensor());
    sim.join(&mut hub, SENSOR, T0);
    let id = "zb:00158d0001a2b3c4";
    let before = keys(&hub, id);
    // A firmware update drops the humidity cluster.
    sim.dev(SENSOR).endpoints[0]
        .in_clusters
        .retain(|c| *c != 0x0405);
    hub.reinterview(id, T0 + 1000).unwrap();
    sim.run(&mut hub, T0 + 1000);
    let after = keys(&hub, id);
    assert!(!after.contains(&"1:humidity".to_string()));
    assert_eq!(
        before.iter().filter(|k| !k.ends_with("humidity")).count(),
        after.len()
    );
    let d = hub.device(id).unwrap();
    let orphan = d
        .entities
        .iter()
        .find(|e| e.r.def.key == "humidity")
        .unwrap();
    assert!(orphan.orphaned);
    assert_eq!(
        hub.state_of(&orphan.uid(&d.id)).unwrap()["available"],
        false
    );
    let ev = hub.drain_events();
    assert!(
        ev.iter().any(
            |e| matches!(e, HubEvent::ResolutionChanged { orphaned, .. } if orphaned.len() == 1)
        )
    );
    // The temperature entity kept its uid and state.
    assert_eq!(state(&hub, &format!("{id}:1:temperature")), json!(21.37));
    hub.delete_entity(&format!("{id}:1:humidity")).unwrap();
    assert!(hub.delete_entity(&format!("{id}:1:temperature")).is_err());
}

/// The device announces itself (Device_annce through the NCP): awake now.
fn announce(hub: &mut Hub<MockTransport>, sim: &mut Sim, ieee: u64, now: u64) {
    let s = sim.dev(ieee).clone();
    let cap = s.node.mac_capabilities;
    hub.on_aps_indication(
        s.ind(0, 0, 0x0013, crate::zdo::device_annce(1, s.nwk, ieee, cap)),
        now,
    );
    sim.run(hub, now);
}

/// ZDO requests of `cluster` the hub sent, and the log cleared.
fn zdo_sent(sim: &mut Sim, cluster: u16) -> usize {
    let n = sim
        .aps()
        .iter()
        .filter(|a| a.profile == 0 && a.cluster == cluster)
        .count();
    sim.log.clear();
    n
}

/// A sleepy sensor whose Simple descriptor failed at the join: its next
/// Device_annce (the moment it is awake) resumes the interview where it
/// failed, what was learnt stays, and the device gets its entities.
#[test]
fn a_partial_interview_resumes_when_the_device_announces_itself() {
    use crate::zdo::cluster::{ACTIVE_EP_REQ, NODE_DESC_REQ, SIMPLE_DESC_REQ};
    let id = "zb:00158d0001a2b3c4";
    let mut hub = hub_with(&[]);
    let mut sim = Sim::default();
    let mut s = sensor();
    s.zdo_failing.insert(SIMPLE_DESC_REQ);
    sim.devices.push(s);
    sim.join(&mut hub, SENSOR, T0);
    let d = hub.device(id).unwrap();
    assert_eq!(d.record()["interview"], "partial");
    assert!(d.entity(1, "temperature").is_none());

    // Asleep an hour, then it rejoins (its descriptor answers now).
    hub.device_mut(id).unwrap().user_name = Some("Bedroom".into());
    sim.dev(SENSOR).zdo_failing.clear();
    sim.log.clear();
    let t = T0 + 3_600_000;
    announce(&mut hub, &mut sim, SENSOR, t);
    let sent: Vec<u16> = sim.aps().iter().map(|a| a.cluster).collect();
    assert!(sent.contains(&SIMPLE_DESC_REQ), "{sent:04x?}");
    assert!(
        !sent.contains(&NODE_DESC_REQ) && !sent.contains(&ACTIVE_EP_REQ),
        "resumed at the Simple descriptor: {sent:04x?}"
    );
    let d = hub.device(id).unwrap();
    assert_eq!(d.record()["interview"], "complete");
    assert!(d.entity(1, "temperature").is_some());
    assert_eq!(hub.diagnostics(id).unwrap()["interview_resumes"], 1);
    assert_eq!(
        hub.device(id).unwrap().user_name.as_deref(),
        Some("Bedroom")
    );
}

/// The likeliest partial interview: the Node descriptor was lost right
/// after the join, the endpoints and their entities are fine. Resumed after
/// a rejoin where a Simple descriptor request would fail, it asks only the
/// Node descriptor: the endpoints and entities stay.
#[test]
fn a_resumed_interview_asks_only_what_the_device_lacks() {
    use crate::zdo::cluster::{ACTIVE_EP_REQ, NODE_DESC_REQ, SIMPLE_DESC_REQ};
    let id = "zb:0017880100aabbcc";
    let mut hub = hub_with(&[]);
    let mut sim = Sim::default();
    let mut l = light();
    l.zdo_failing.insert(NODE_DESC_REQ);
    sim.devices.push(l);
    sim.join(&mut hub, LIGHT, T0);
    let d = hub.device(id).unwrap();
    assert!(d.interview_partial && d.entity(11, "light").is_some());
    let eps = d.k().fp.endpoints.clone();

    sim.dev(LIGHT).zdo_failing = [SIMPLE_DESC_REQ].into();
    sim.log.clear();
    announce(&mut hub, &mut sim, LIGHT, T0 + 60_000);
    let d = hub.device(id).unwrap();
    assert_eq!(d.k().fp.endpoints, eps);
    assert!(d.entity(11, "light").is_some());
    assert!(d.k().node_desc.is_some());
    assert_eq!(d.record()["interview"], "complete");
    let zdo: Vec<u16> = sim
        .aps()
        .iter()
        .filter(|a| a.profile == 0)
        .map(|a| a.cluster)
        .collect();
    assert!(zdo.contains(&NODE_DESC_REQ), "{zdo:04x?}");
    assert!(
        !zdo.contains(&ACTIVE_EP_REQ) && !zdo.contains(&SIMPLE_DESC_REQ),
        "{zdo:04x?}"
    );
}

/// A freshly joined end device asks the coordinator's Node descriptor
/// itself, with the TSN of the hub's Node_Desc_req to it (a CC2530 Z-Stack
/// end device after a hub restart: both TSN 1). Its request is not the
/// answer: the hub's request waits for its Node_Desc_rsp and the
/// interview completes.
#[test]
fn a_devices_own_zdo_request_with_the_hubs_tsn_does_not_answer_it() {
    use crate::zdo::cluster::NODE_DESC_REQ;
    let id = "zb:00158d0001a2b3c4";
    let mut hub = hub_with(&[]);
    let mut sim = Sim::default();
    sim.devices.push(sensor());
    hub.on_device_joined(SENSOR, 0x1234, T0);
    let req = hub
        .transport
        .take()
        .into_iter()
        .find_map(|s| match s {
            Sent::Aps(a) if a.profile == 0 && a.cluster == NODE_DESC_REQ => Some(a),
            _ => None,
        })
        .expect("the hub's Node_Desc_req");
    let tsn = req.payload[0];

    // Its own Node_Desc_req to the coordinator (0x0000), the same TSN.
    let own = sim
        .dev(SENSOR)
        .ind(0, 0, NODE_DESC_REQ, vec![tsn, 0x00, 0x00]);
    hub.on_aps_indication(own, T0 + 130);
    assert_eq!(hub.device(id).unwrap().interview, InterviewStep::NodeDesc);

    // Then its Node_Desc_rsp, and the rest of the interview.
    for i in sim.dev(SENSOR).answer(&req) {
        hub.on_aps_indication(i, T0 + 400);
    }
    sim.run(&mut hub, T0 + 400);
    let d = hub.device(id).unwrap();
    assert_eq!(d.k().node_desc, Some(sim.dev(SENSOR).node));
    assert_eq!(d.record()["interview"], "complete");
    assert_eq!(hub.diagnostics(id).unwrap()["interview_failed"], json!([]));
}

/// A resumption asks only the Simple descriptor the device lacks and
/// stores it where a full interview would (the endpoints' order).
#[test]
fn a_resumed_interview_stores_a_descriptor_in_the_interview_order() {
    use crate::zdo::cluster::SIMPLE_DESC_REQ;
    let id = "zb:0017880100aabbcc";
    let mut hub = hub_with(&[]);
    let mut sim = Sim::default();
    sim.devices
        .push(light().endpoint(12, 0x0104, 0x0100, &[0x0000, 0x0006], &[]));
    sim.join(&mut hub, LIGHT, T0);
    let eps = hub.device(id).unwrap().k().fp.endpoints.clone();
    assert_eq!(eps.iter().map(|e| e.ep).collect::<Vec<_>>(), [11, 12]);
    // Endpoint 11's descriptor failed.
    let d = hub.device_mut(id).unwrap();
    d.k_mut().fp.endpoints.remove(0);
    d.interview_partial = true;

    sim.log.clear();
    announce(&mut hub, &mut sim, LIGHT, T0 + 60_000);
    let asked: Vec<u8> = sim
        .aps()
        .iter()
        .filter(|a| a.profile == 0 && a.cluster == SIMPLE_DESC_REQ)
        .map(|a| a.payload[3])
        .collect();
    assert_eq!(asked, [11]);
    let d = hub.device(id).unwrap();
    assert_eq!(d.k().fp.endpoints, eps);
    assert_eq!(d.record()["interview"], "complete");
}

/// An Active_EP_rsp with an error status fails the step (it is not an
/// empty endpoint list): partial, and resumed there.
#[test]
fn a_failed_active_endpoints_answer_makes_the_interview_partial() {
    use crate::zdo::cluster::{ACTIVE_EP_REQ, NODE_DESC_REQ};
    let id = "zb:0017880100aabbcc";
    let mut hub = hub_with(&[]);
    let mut sim = Sim::default();
    let mut l = light();
    l.zdo_failing.insert(ACTIVE_EP_REQ);
    sim.devices.push(l);
    sim.join(&mut hub, LIGHT, T0);
    assert_eq!(hub.device(id).unwrap().record()["interview"], "partial");
    sim.dev(LIGHT).zdo_failing.clear();
    sim.log.clear();
    announce(&mut hub, &mut sim, LIGHT, T0 + 60_000);
    assert_eq!(zdo_sent(&mut sim, NODE_DESC_REQ), 0);
    let d = hub.device(id).unwrap();
    assert_eq!(d.record()["interview"], "complete");
    assert!(d.entity(11, "light").is_some());
}

/// A rejoin of a device whose interview completed interviews nothing.
#[test]
fn a_complete_interview_is_not_resumed_on_a_rejoin() {
    use crate::zdo::cluster::{ACTIVE_EP_REQ, NODE_DESC_REQ, SIMPLE_DESC_REQ};
    let mut hub = hub_with(&[]);
    let mut sim = Sim::default();
    sim.devices.push(light());
    sim.join(&mut hub, LIGHT, T0);
    sim.log.clear();
    let t = T0 + 3_600_000;
    hub.on_device_joined(LIGHT, 0x2001, t);
    announce(&mut hub, &mut sim, LIGHT, t);
    let zdo: Vec<u16> = sim
        .aps()
        .iter()
        .filter(|a| a.profile == 0)
        .map(|a| a.cluster)
        .collect();
    assert!(
        !zdo.iter()
            .any(|c| [NODE_DESC_REQ, ACTIVE_EP_REQ, SIMPLE_DESC_REQ].contains(c)),
        "{zdo:04x?}"
    );
    let d = hub.device("zb:0017880100aabbcc").unwrap();
    assert_eq!(d.record()["interview"], "complete");
    assert_eq!(d.cold.interview_resumes, 0);
}

/// A router that keeps failing a step and keeps announcing itself: one
/// resumption for the join and the Device_annce of one rejoin, then at
/// most one per 10, 20, 40, 80 min, five per run; a requested
/// re-interview starts over.
#[test]
fn resumptions_back_off_however_often_the_device_announces() {
    use crate::zdo::cluster::NODE_DESC_REQ;
    let id = "zb:0017880100aabbcc";
    let min = 60_000;
    let mut hub = hub_with(&[]);
    let mut sim = Sim::default();
    let mut l = light();
    l.zdo_failing.insert(NODE_DESC_REQ);
    sim.devices.push(l);
    sim.join(&mut hub, LIGHT, T0);
    assert!(hub.device(id).unwrap().interview_partial);
    sim.log.clear();

    // A rejoin: the trust center's join, then its Device_annce.
    let mut t = T0 + min;
    hub.on_device_joined(LIGHT, 0x2001, t);
    announce(&mut hub, &mut sim, LIGHT, t);
    assert_eq!(zdo_sent(&mut sim, NODE_DESC_REQ), 1, "one interview");
    let d = hub.device(id).unwrap();
    assert!(d.interview_partial && d.interview == InterviewStep::Done);
    for (wait, gap) in [(10, 5), (20, 15), (40, 30), (80, 60)] {
        // Within the interval: nothing, however often.
        for _ in 0..3 {
            announce(&mut hub, &mut sim, LIGHT, t + gap * min);
        }
        assert_eq!(zdo_sent(&mut sim, NODE_DESC_REQ), 0, "before {wait} min");
        t += wait * min;
        announce(&mut hub, &mut sim, LIGHT, t);
        assert_eq!(zdo_sent(&mut sim, NODE_DESC_REQ), 1, "after {wait} min");
    }
    assert_eq!(hub.device(id).unwrap().cold.interview_resumes, 5);
    announce(&mut hub, &mut sim, LIGHT, t + 24 * 60 * min);
    assert_eq!(zdo_sent(&mut sim, NODE_DESC_REQ), 0, "five per run");

    t += 25 * 60 * min;
    hub.reinterview(id, t).unwrap();
    sim.run(&mut hub, t);
    sim.log.clear();
    announce(&mut hub, &mut sim, LIGHT, t + min);
    assert_eq!(zdo_sent(&mut sim, NODE_DESC_REQ), 1, "started over");
}

#[test]
fn ias_contact_sensor_enrollment_and_notifications() {
    let ieee = 0x00158d00aaaa0001;
    let mut hub = hub_with(&[]);
    let mut sim = Sim::default();
    sim.devices.push(
        SimDevice::new(ieee, 0x1301, LogicalType::EndDevice, false, 0x1234)
            .endpoint(1, 0x0104, 0x0402, &[0x0000, 0x0001, 0x0500], &[])
            .basic("ACME", "Door-1", 0x03)
            .attr(1, 0x0500, 0x0000, TypedValue::uint(ZclType::ENUM8, 0))
            .attr(1, 0x0500, 0x0001, TypedValue::uint(ZclType::ENUM16, 0x0015))
            .attr(1, 0x0500, 0x0002, TypedValue::uint(ZclType::MAP16, 0)),
    );
    sim.join(&mut hub, ieee, T0);
    let id = "zb:00158d00aaaa0001";
    let s = sim.dev(ieee).clone();
    // CIE address = coordinator IEEE.
    let cie = s
        .writes
        .iter()
        .find(|w| (w.1, w.2) == (0x0500, 0x0010))
        .expect("IAS_CIE_Address write");
    assert_eq!(
        cie.4,
        TypedValue::uint(
            ZclType::IEEE,
            crate::hub::HubConfig::default().coordinator_ieee
        )
    );
    let k = keys(&hub, id);
    assert!(
        k.contains(&"1:contact".to_string())
            && k.contains(&"1:tamper".to_string())
            && k.contains(&"1:battery_low".to_string())
    );
    let (_, e) = hub.entity(&format!("{id}:1:contact")).unwrap();
    assert_eq!(e.r.def.device_class.as_deref(), Some("door"));
    assert_eq!(state(&hub, &format!("{id}:1:contact")), false);
    // Zone Enroll Request → Zone Enroll Response (success).
    hub.transport.take();
    hub.on_aps_indication(
        s.zcl(
            1,
            0x0500,
            crate::zcl::FrameType::Cluster,
            None,
            0x30,
            0x01,
            vec![0x15, 0x00, 0x34, 0x12],
        ),
        T0 + 1000,
    );
    let a = hub
        .transport
        .aps()
        .into_iter()
        .find(|a| a.cluster == 0x0500)
        .cloned()
        .unwrap();
    assert_eq!(&a.payload[2..4], &[0x00, 0x00]);
    // Zone Status Change Notification: alarm1 + tamper.
    hub.on_aps_indication(
        s.zcl(
            1,
            0x0500,
            crate::zcl::FrameType::Cluster,
            None,
            0x31,
            0x00,
            vec![0x05, 0x00, 0x00, 0x01, 0x00, 0x00],
        ),
        T0 + 2000,
    );
    assert_eq!(state(&hub, &format!("{id}:1:contact")), true);
    assert_eq!(state(&hub, &format!("{id}:1:tamper")), true);
    assert_eq!(state(&hub, &format!("{id}:1:battery_low")), false);
}

/// `pushed` (local automations' `reported`): what the device sent on its
/// own, never a read response or a value the hub set; an IAS Zone bit only
/// when set and either just set or alone in changing nothing.
#[test]
fn pushed_states_are_what_the_device_sent_on_its_own() {
    let mut hub = hub_with(&[]);
    let mut sim = Sim::default();
    sim.devices.push(light());
    sim.join(&mut hub, LIGHT, T0);
    let uid = "zb:0017880100aabbcc:11:light";
    let pushed = |ev: &[HubEvent]| -> Vec<bool> {
        states(ev, uid)
            .iter()
            .map(|s| s["pushed"] == true)
            .collect()
    };
    hub.drain_events();
    hub.entity_command(uid, "turn_on", &json!({}), T0 + 1000)
        .unwrap();
    sim.run(&mut hub, T0 + 1000);
    let p = pushed(&hub.drain_events());
    assert!(
        !p.is_empty() && !p.contains(&true),
        "a command's completion: {p:?}"
    );
    let s = sim.dev(LIGHT).clone();
    let on = [(
        0,
        TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(true))),
    )];
    hub.on_aps_indication(s.report(11, 0x0006, None, &on), T0 + 2000);
    assert_eq!(pushed(&hub.drain_events()), [true], "a report");
    let read_rsp = vec![0x00, 0x00, 0x00, 0x10, 0x01];
    hub.on_aps_indication(
        s.zcl(
            11,
            0x0006,
            crate::zcl::FrameType::Global,
            None,
            0x40,
            0x01,
            read_rsp,
        ),
        T0 + 3000,
    );
    assert_eq!(pushed(&hub.drain_events()), [false], "a read response");

    // An SOS button: IAS Zone type 0x002C (alarm, tamper, battery low).
    let ieee = 0x00158d00aaaa0002;
    sim.devices.push(
        SimDevice::new(ieee, 0x1302, LogicalType::EndDevice, false, 0x1234)
            .endpoint(1, 0x0104, 0x0402, &[0x0000, 0x0001, 0x0500], &[])
            .basic("ACME", "SOS-1", 0x03)
            .attr(1, 0x0500, 0x0000, TypedValue::uint(ZclType::ENUM8, 0))
            .attr(1, 0x0500, 0x0001, TypedValue::uint(ZclType::ENUM16, 0x002C))
            .attr(1, 0x0500, 0x0002, TypedValue::uint(ZclType::MAP16, 0)),
    );
    sim.join(&mut hub, ieee, T0 + 10_000);
    hub.drain_events();
    let s = sim.dev(ieee).clone();
    let mut notify = |tsn: u8, zs: u16, t: u64| -> Vec<&str> {
        let p = vec![zs as u8, (zs >> 8) as u8, 0, 0, 0, 0];
        let f = s.zcl(
            1,
            0x0500,
            crate::zcl::FrameType::Cluster,
            None,
            tsn,
            0x00,
            p,
        );
        hub.on_aps_indication(f, T0 + t);
        let ev = hub.drain_events();
        ["alarm", "tamper", "battery_low"]
            .into_iter()
            .filter(|k| {
                states(&ev, &format!("zb:00158d00aaaa0002:1:{k}"))
                    .iter()
                    .any(|s| s["pushed"] == true)
            })
            .collect()
    };
    assert_eq!(notify(1, 0x0001, 20_000), ["alarm"], "a press");
    assert!(notify(1, 0x0001, 21_000).is_empty(), "sent again");
    assert_eq!(notify(2, 0x0001, 30_000), ["alarm"], "another press");
    assert_eq!(notify(3, 0x0009, 40_000), ["battery_low"]);
    assert!(notify(4, 0x0008, 50_000).is_empty(), "the alarm clears");
    assert_eq!(notify(5, 0x0009, 60_000), ["alarm"]);
    assert_eq!(notify(6, 0x000D, 70_000), ["tamper"]);
}

#[test]
fn generic_cover_lock_thermostat_and_polling() {
    let ieee = 0x00158d00bbbb0001;
    let mut hub = hub_with(&[]);
    let mut sim = Sim::default();
    let mut dev = SimDevice::new(ieee, 0x1401, LogicalType::Router, true, 0x1234)
        .endpoint(1, 0x0104, 0x0202, &[0x0000, 0x0102], &[])
        .endpoint(2, 0x0104, 0x000A, &[0x0101], &[])
        .endpoint(3, 0x0104, 0x0301, &[0x0201, 0x0204], &[])
        .endpoint(4, 0x0104, 0x0302, &[0x0402], &[])
        .basic("ACME", "Multi", 0x01)
        .attr(1, 0x0102, 0x0008, TypedValue::uint(ZclType::U8, 25))
        .attr(2, 0x0101, 0x0000, TypedValue::uint(ZclType::ENUM8, 1))
        .attr(3, 0x0201, 0x0000, TypedValue::int(ZclType::I16, 2050))
        .attr(3, 0x0201, 0x0012, TypedValue::int(ZclType::I16, 2100))
        .attr(3, 0x0201, 0x001C, TypedValue::uint(ZclType::ENUM8, 4))
        .attr(3, 0x0201, 0x0029, TypedValue::uint(ZclType::MAP16, 1))
        .attr(3, 0x0201, 0x001B, TypedValue::uint(ZclType::ENUM8, 2))
        .attr(3, 0x0201, 0x0015, TypedValue::int(ZclType::I16, 500))
        .attr(3, 0x0201, 0x0016, TypedValue::int(ZclType::I16, 3000))
        .attr(3, 0x0204, 0x0001, TypedValue::uint(ZclType::ENUM8, 0))
        .attr(4, 0x0402, 0x0000, TypedValue::int(ZclType::I16, 1900));
    dev.unreportable.insert((0x0402, 0x0000));
    sim.devices.push(dev);
    sim.join(&mut hub, ieee, T0);
    let id = "zb:00158d00bbbb0001";
    // Cover: HA position = 100 − lift percentage.
    let cover = format!("{id}:1:cover");
    let st = hub.state_of(&cover).unwrap();
    assert_eq!(
        (
            st["state"].clone(),
            st["attributes"]["current_position"].clone()
        ),
        (json!("open"), json!(75))
    );
    sim.log.clear();
    hub.entity_command(
        &cover,
        "set_cover_position",
        &json!({"position": 30}),
        T0 + 1000,
    )
    .unwrap();
    hub.entity_command(&cover, "stop_cover", &json!({}), T0 + 1000)
        .unwrap();
    sim.run(&mut hub, T0 + 1000);
    let aps = sim.aps();
    assert_eq!(&aps[0].payload[2..], &[0x05, 70]);
    assert_eq!(aps[1].payload[2], 0x02);
    // Lock.
    let lock = format!("{id}:2:lock");
    assert_eq!(state(&hub, &lock), "locked");
    sim.log.clear();
    let ack = hub
        .entity_command(&lock, "unlock", &json!({}), T0 + 2000)
        .unwrap();
    sim.run(&mut hub, T0 + 2000);
    assert_eq!(&sim.aps()[0].payload[2..], &[0x01, 0x00]);
    // Its Unlock Door Response (no Default Response) ends the command.
    assert_eq!(
        result_of(&hub.drain_events(), ack.ticket),
        Some(Ok("ok".into()))
    );
    // Only that response: an Operation Event Notification whose TSN
    // happens to be the command's does not end it; the response, a
    // FAILURE here, does.
    sim.dev(ieee).responsive = false;
    let ack = hub
        .entity_command(&lock, "lock", &json!({}), T0 + 2500)
        .unwrap();
    sim.run(&mut hub, T0 + 2500);
    let tsn = sim.aps().last().unwrap().payload[1];
    let note = sim.dev(ieee).zcl(
        2,
        0x0101,
        crate::zcl::FrameType::Cluster,
        None,
        tsn,
        0x20,
        vec![0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
    );
    hub.on_aps_indication(note, T0 + 2600);
    assert_eq!(result_of(&hub.drain_events(), ack.ticket), None);
    let rsp = sim.dev(ieee).zcl(
        2,
        0x0101,
        crate::zcl::FrameType::Cluster,
        None,
        tsn,
        0x00,
        vec![0x01],
    );
    hub.on_aps_indication(rsp, T0 + 2700);
    assert!(matches!(
        result_of(&hub.drain_events(), ack.ticket),
        Some(Err(_))
    ));
    sim.dev(ieee).responsive = true;
    assert!(keys(&hub, id).contains(&"2:lock_event".to_string()));
    // Thermostat: hvac modes from ControlSequenceOfOperation, limits.
    let th = format!("{id}:3:thermostat");
    let st = hub.state_of(&th).unwrap();
    assert_eq!(st["state"], "heat");
    assert_eq!(st["attributes"]["hvac_action"], "heating");
    assert_eq!(st["attributes"]["current_temperature"], json!(20.5));
    let (_, e) = hub.entity(&th).unwrap();
    let caps = e.record(id)["capabilities"].clone();
    assert_eq!(caps["hvac_modes"], json!(["off", "heat"]));
    assert_eq!(
        (caps["min_temp"].clone(), caps["max_temp"].clone()),
        (json!(5.0), json!(30.0))
    );
    sim.log.clear();
    hub.entity_command(
        &th,
        "set_temperature",
        &json!({"temperature": 22.5}),
        T0 + 3000,
    )
    .unwrap();
    sim.run(&mut hub, T0 + 3000);
    let w = sim.dev(ieee).writes.last().unwrap().clone();
    assert_eq!(
        (w.1, w.2, w.4),
        (0x0201, 0x0012, TypedValue::int(ZclType::I16, 2250))
    );
    assert_eq!(state(&hub, &format!("{id}:3:keypad_lockout")), "unlocked");
    // UNREPORTABLE_ATTRIBUTE on a mains primary measurement → polled every max s.
    sim.log.clear();
    hub.tick(T0 + 3000 + 900_001);
    sim.run(&mut hub, T0 + 3000 + 900_001);
    assert!(
        sim.aps()
            .iter()
            .any(|a| a.cluster == 0x0402 && a.payload[2] == 0x00),
        "polled"
    );
    assert_eq!(state(&hub, &format!("{id}:4:temperature")), json!(19.0));
}

/// New firmware shows in Basic SWBuildID: read again after an OTA upgrade
/// (`force`) and on a rejoin (at most hourly), it re-selects the white
/// label, as zigbee-herdsman-converters does after Zigbee2MQTT's re-read.
#[test]
fn the_identity_is_read_again_after_an_upgrade_and_on_rejoin() {
    let id = "zb:00158d0001a2b3c4";
    let src = "zdef: 1\nid: acme/th-1\nrevision: 1\nvendor: ACME\nmodel: TH-1\nmatch: [{model: TH-1}]\nwhite_label: [{vendor: ACME, model: TH-1 v2, model_id: [TH-1], sw_build: ['2.0']}]\n";
    let cbor = zdefc::compile_str(src, zdefc::Format::Yaml, &zdefc::Options::default())
        .unwrap()
        .cbor;
    let mut cat = MemoryCatalog::default();
    cat.insert(crate::zdef_adapter::load_cbor(&cbor, crate::model::LayerSource::Catalog).unwrap());
    let mut hub = Hub::new(
        MockTransport::default(),
        HubConfig::default(),
        Box::new(cat),
    );
    let sw = |v: &str| TypedValue::new(ZclType::CHAR_STR, ZclValue::String(v.into()));
    let mut sim = Sim::default();
    sim.devices
        .push(sensor().attr(1, 0x0000, 0x4000, sw("1.0")));
    sim.join(&mut hub, SENSOR, T0);
    let model = |h: &Hub<MockTransport>| h.device(id).unwrap().resolution.model.clone();
    assert_eq!(model(&hub).as_deref(), Some("TH-1"));

    // The upgrade: read at once.
    sim.devices[0]
        .attrs
        .insert((1, 0, 0x4000, None), sw("2.0\0"));
    let _ = hub.drain_events();
    hub.refresh_identity(id, true, T0 + 1000);
    sim.run(&mut hub, T0 + 1000);
    assert_eq!(
        hub.device(id).unwrap().k().fp.sw_build_id.as_deref(),
        Some("2.0")
    );
    assert_eq!(model(&hub).as_deref(), Some("TH-1 v2"));
    assert!(
        hub.drain_events()
            .iter()
            .any(|e| matches!(e, HubEvent::DeviceUpdated(i) if i == id)),
        "stored again"
    );

    // A rejoin within the hour reads nothing; one later does.
    let basic_reads = |sim: &Sim| sim.aps().iter().filter(|a| a.cluster == 0x0000).count();
    sim.devices[0].attrs.insert((1, 0, 0x4000, None), sw("1.0"));
    sim.log.clear();
    hub.on_device_joined(SENSOR, 0x1234, T0 + 60_000);
    sim.run(&mut hub, T0 + 60_000);
    assert_eq!(basic_reads(&sim), 0);
    let later = T0 + 1000 + 3_600_000;
    hub.on_device_joined(SENSOR, 0x1234, later);
    sim.run(&mut hub, later);
    assert_eq!(basic_reads(&sim), 1);
    assert_eq!(model(&hub).as_deref(), Some("TH-1"));
}

/// A router with a GP proxy endpoint (242) as the interview stores it:
/// zigbee-herdsman-converters' fingerprints list 242, so a definition that
/// needs it matches; the GP-profile endpoint gets no entities, binds or
/// reporting.
#[test]
fn the_gp_endpoint_is_kept_for_matching_only() {
    const BULB: u64 = 0x0017880100ddeeff;
    let id = "zb:0017880100ddeeff";
    let src = "zdef: 1\nid: acme/bulb\nrevision: 1\nvendor: ACME\nmodel: BULB-1\nmatch:\n  - model: BULB-1\n    manufacturer: ACME\n    endpoints:\n      1: {profile: 0x0104, device_id: 0x0101, in: [0x0000, 0x0006, 0x0008]}\n      242: {profile: 0xA1E0, device_id: 0x0061, out: [0x0021]}\n";
    let cbor = zdefc::compile_str(src, zdefc::Format::Yaml, &zdefc::Options::default())
        .unwrap()
        .cbor;
    let mut cat = MemoryCatalog::default();
    cat.insert(crate::zdef_adapter::load_cbor(&cbor, crate::model::LayerSource::Catalog).unwrap());
    let mut hub = Hub::new(
        MockTransport::default(),
        HubConfig::default(),
        Box::new(cat),
    );
    let mut sim = Sim::default();
    sim.devices.push(
        SimDevice::new(BULB, 0x2345, LogicalType::Router, true, 0x100b)
            .endpoint(1, 0x0104, 0x0101, &[0x0000, 0x0003, 0x0006, 0x0008], &[])
            .endpoint(242, 0xA1E0, 0x0061, &[], &[0x0021])
            .basic("ACME", "BULB-1", 0x01),
    );
    sim.join(&mut hub, BULB, T0);
    let d = hub.device(id).unwrap();
    assert!(!d.interview_partial);
    let eps: Vec<u8> = d.k().fp.endpoints.iter().map(|e| e.ep).collect();
    assert_eq!(eps, [1, 242]);
    let layers: Vec<&str> = d.resolution.layers.iter().map(|l| l.id.as_str()).collect();
    assert!(layers.contains(&"acme/bulb"), "{layers:?}");
    assert!(
        !d.entities.iter().any(|e| e.r.ep == 242),
        "no entity on 242"
    );
    let dev = sim.dev(BULB);
    assert!(!dev.binds.iter().any(|b| b.0 == 242), "{:?}", dev.binds);
    assert!(!dev.reporting.iter().any(|r| r.0 == 242));
}

/// Two sensors of one model: their entities share one copy of each
/// definition; the copies go with the last device that uses them.
#[test]
fn devices_of_one_model_share_their_entity_definitions() {
    let other = 0x00158d0001a2b3c5;
    let mut sim = Sim::default();
    sim.devices.push(sensor());
    let mut second = sensor();
    (second.ieee, second.nwk) = (other, 0x1235);
    sim.devices.push(second);
    let mut hub = hub_with(&[]);
    sim.join(&mut hub, SENSOR, T0);
    let defs = hub.entity_defs();
    assert!(defs > 0);
    sim.join(&mut hub, other, T0 + 1000);
    assert_eq!(hub.entity_defs(), defs, "nothing new for the second sensor");
    let a = hub.device("zb:00158d0001a2b3c4").unwrap();
    let b = hub.device("zb:00158d0001a2b3c5").unwrap();
    assert_eq!(a.entities.len(), b.entities.len());
    for (x, y) in a.entities.iter().zip(&b.entities) {
        assert!(
            std::sync::Arc::ptr_eq(&x.r.def, &y.r.def),
            "{}",
            x.uid(&a.id)
        );
        assert_ne!(x.uid(&a.id), y.uid(&b.id));
    }
    hub.forget_device("zb:00158d0001a2b3c4");
    assert_eq!(hub.entity_defs(), defs);
    hub.forget_device("zb:00158d0001a2b3c5");
    assert_eq!(hub.entity_defs(), 0);
}

/// The refusals, and how much deeper than the second the deepest one
/// went: `None` with fewer than three. The first is the send's own; each
/// later one comes from what followed the one before (the next op).
fn nested_refusals(at: &[usize]) -> Option<(usize, usize)> {
    let deepest = *at.get(2..)?.iter().min()?;
    Some((at.len(), at[1].saturating_sub(deepest)))
}

/// A transport that refuses every request: a device's configure ops end
/// one refusal after the other, not each inside the handling of the one
/// before (a level of frames per refused op: on the ESP32 app thread a
/// device's configure queue went past the end of its stack).
#[test]
fn refused_configure_ops_end_one_after_the_other_not_nested() {
    let id = "zb:0017880100aabbcc";
    let mut hub = hub_with(&[]);
    let mut sim = Sim::default();
    sim.devices.push(light());
    sim.join(&mut hub, LIGHT, T0);
    hub.transport.fail = Some(crate::transport::CoordError::LinkDown);
    hub.reconfigure(id, T0 + 1000).unwrap();
    let (refused, deeper) = nested_refusals(&hub.transport.refused_at).expect("refusals");
    let per_level = hub.transport.refused_at[0] - hub.transport.refused_at[1];
    assert!(
        deeper < per_level / 2,
        "{refused} configure ops refused, the last {deeper} B below the second ({per_level} B per level)"
    );
    let d = hub.device(id).unwrap();
    assert!(
        !d.configure.in_flight && d.configure.queue.is_empty(),
        "every op ended"
    );
}

#[test]
fn ias_zone_entities_survive_a_restart_and_a_new_generic_tier() {
    let ieee = 0x00158d00aaaa0002;
    let mut hub = hub_with(&[]);
    let mut sim = Sim::default();
    sim.devices.push(
        SimDevice::new(ieee, 0x1302, LogicalType::Router, true, 0x1234)
            .endpoint(1, 0x0104, 0x0402, &[0x0000, 0x0500], &[])
            .basic("ACME", "Smoke-1", 0x01)
            .attr(1, 0x0500, 0x0000, TypedValue::uint(ZclType::ENUM8, 0))
            .attr(1, 0x0500, 0x0001, TypedValue::uint(ZclType::ENUM16, 0x0028))
            .attr(1, 0x0500, 0x0002, TypedValue::uint(ZclType::MAP16, 0)),
    );
    sim.join(&mut hub, ieee, T0);
    let id = "zb:00158d00aaaa0002";
    assert!(keys(&hub, id).contains(&"1:smoke".to_string()));
    let snap = hub.snapshot_device(id).unwrap();
    let mut again = hub_with(&[]);
    again.restore_device(snap, None, T0 + 100).unwrap();
    assert!(
        keys(&again, id).contains(&"1:smoke".to_string()),
        "restored"
    );
    // An image whose generic tier changed resolves its devices again.
    again.reresolve(None, T0 + 200);
    assert!(
        keys(&again, id).contains(&"1:smoke".to_string()),
        "{:?}",
        keys(&again, id)
    );
}
