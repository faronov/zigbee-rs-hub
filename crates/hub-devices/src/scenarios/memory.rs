//! The engine's per-device memory: what is kept once, or not at all, and
//! what devices still see of it.

use super::T0;
use crate::hub::{Hub, HubConfig};
use crate::resolve::MemoryCatalog;
use crate::testutil::sim::{Sim, SimDevice};
use crate::transport::MockTransport;
use crate::zcl::{TypedValue, ZclType, ZclValue};
use crate::zdo::LogicalType;

const PLUG: u64 = 0x5A52_5300_0002_0001;
const TH: u64 = 0x5A52_5300_0002_0002;

fn devices() -> Vec<SimDevice> {
    vec![
        SimDevice::new(PLUG, 0x2001, LogicalType::Router, true, 0x1234)
            .endpoint(1, 0x0104, 0x0051, &[0x0000, 0x0006, 0x0702], &[])
            .basic("zigbee-rs", "SIM-PLUG-M", 1)
            .attr(1, 0x0702, 0x0000, TypedValue::uint(ZclType::U48, 1)),
        SimDevice::new(TH, 0x2002, LogicalType::EndDevice, false, 0x1234)
            .endpoint(1, 0x0104, 0x0302, &[0x0000, 0x0001, 0x0402], &[])
            .basic("zigbee-rs", "SIM-TH", 3)
            .attr(
                1,
                0x0402,
                0x0000,
                TypedValue::new(ZclType::I16, ZclValue::Int(2150)),
            ),
    ]
}

fn joined(cfg: HubConfig) -> (Hub<MockTransport>, Sim) {
    let mut hub = Hub::new(
        MockTransport::default(),
        cfg,
        Box::new(MemoryCatalog::default()),
    );
    let mut sim = Sim::default();
    sim.devices = devices();
    for (i, ieee) in [PLUG, TH].into_iter().enumerate() {
        sim.join(&mut hub, ieee, T0 + i as u64 * 100);
    }
    for k in 0..5 {
        let now = T0 + 1000 + k * 1000;
        hub.tick(now);
        sim.run(&mut hub, now);
    }
    hub.drain_events();
    (hub, sim)
}

fn frames(hub: &Hub<MockTransport>, ieee: u64) -> Vec<(u64, u16)> {
    let d = hub.device(&crate::hub::zigbee_id(ieee)).unwrap();
    d.diag.frames.iter().map(|(t, c, ..)| (t, c)).collect()
}

fn frame_bytes(hub: &Hub<MockTransport>) -> usize {
    hub.devices().map(|d| d.diag.frames.bytes()).sum()
}

/// Under the hub's frame budget the chatty device gives up its oldest
/// frames, not the quiet device its last one; without a budget each keeps
/// its own `diag_frames`.
#[test]
fn the_frame_budget_takes_from_the_device_holding_the_most() {
    let budget = 400;
    let (mut hub, sim) = joined(HubConfig {
        diag_frames: 8,
        diag_frames_bytes: Some(budget),
        ..HubConfig::default()
    });
    let th = sim.devices.iter().find(|d| d.ieee == TH).unwrap();
    let plug = sim.devices.iter().find(|d| d.ieee == PLUG).unwrap();
    let mut now = T0 + 20_000;
    hub.on_aps_indication(
        th.report(
            1,
            0x0402,
            None,
            &[(0x0000, TypedValue::new(ZclType::I16, ZclValue::Int(2200)))],
        ),
        now,
    );
    let quiet = (now, 0x0402);
    for k in 0..40u64 {
        now += 1000;
        hub.on_aps_indication(
            plug.report(
                1,
                0x0702,
                None,
                &[(0x0000, TypedValue::uint(ZclType::U48, 10 + k))],
            ),
            now,
        );
        assert!(frame_bytes(&hub) <= budget, "{} B", frame_bytes(&hub));
    }
    let (th_frames, plug_frames) = (frames(&hub, TH), frames(&hub, PLUG));
    assert_eq!(th_frames.last(), Some(&quiet), "{th_frames:?}");
    assert_eq!(plug_frames.last(), Some(&(now, 0x0702)));
    assert!(
        plug_frames.len() >= th_frames.len(),
        "{plug_frames:?} {th_frames:?}"
    );
    assert!(plug_frames.len() <= 8);

    // No budget: each keeps its 8 newest.
    let (mut hub, _) = joined(HubConfig {
        diag_frames: 8,
        ..HubConfig::default()
    });
    for k in 0..40u64 {
        hub.on_aps_indication(
            plug.report(
                1,
                0x0702,
                None,
                &[(0x0000, TypedValue::uint(ZclType::U48, 10 + k))],
            ),
            T0 + 30_000 + k * 1000,
        );
    }
    assert_eq!(frames(&hub, PLUG).len(), 8);
    assert!(frames(&hub, TH).len() > 1);
}

/// The short-address index holds IEEE addresses, not copies of the IDs: a
/// device is found by its current address only; the device map finds and
/// lists the devices in ID order.
#[test]
fn devices_are_found_by_id_and_short_address() {
    for ieee in [0, 1, 0x0012_4B00_0102_0304, u64::MAX, 0xF0E1_D2C3_B4A5_9687] {
        assert_eq!(
            crate::hub::zigbee_id_in(ieee, &mut [0; 19]),
            crate::hub::zigbee_id(ieee)
        );
    }
    let (mut hub, _) = joined(HubConfig::default());
    let by_nwk = |hub: &Hub<MockTransport>, nwk| hub.device_by_nwk(nwk).and_then(|d| d.ieee());
    assert_eq!(
        (by_nwk(&hub, 0x2001), by_nwk(&hub, 0x2002)),
        (Some(PLUG), Some(TH))
    );
    hub.on_device_joined(PLUG, 0x3001, T0 + 60_000);
    assert_eq!(
        (by_nwk(&hub, 0x3001), by_nwk(&hub, 0x2001)),
        (Some(PLUG), None)
    );
    let ids: Vec<&str> = hub.devices().map(|d| d.id.as_str()).collect();
    assert_eq!(
        ids,
        [crate::hub::zigbee_id(PLUG), crate::hub::zigbee_id(TH)]
    );
    hub.forget_device(&crate::hub::zigbee_id(PLUG));
    assert_eq!(by_nwk(&hub, 0x3001), None);
    assert!(hub.device(&crate::hub::zigbee_id(TH)).is_some());
}

/// Devices of a model keep one resolution and one dispatch table; another
/// model has its own, and a device re-resolved alike keeps sharing.
#[test]
fn devices_of_a_model_share_their_resolution_and_dispatch() {
    const PLUG2: u64 = 0x5A52_5300_0002_0003;
    let mut hub = Hub::new(
        MockTransport::default(),
        HubConfig::default(),
        Box::new(MemoryCatalog::default()),
    );
    let mut sim = Sim::default();
    sim.devices = devices();
    let mut twin = devices().remove(0);
    twin.ieee = PLUG2;
    twin.nwk = 0x2003;
    sim.devices.push(twin);
    for (i, ieee) in [PLUG, TH, PLUG2].into_iter().enumerate() {
        sim.join(&mut hub, ieee, T0 + i as u64 * 100);
    }
    for k in 0..5 {
        let now = T0 + 1000 + k * 1000;
        hub.tick(now);
        sim.run(&mut hub, now);
    }
    let dev =
        |hub: &Hub<MockTransport>, ieee| hub.device(&crate::hub::zigbee_id(ieee)).unwrap().clone();
    let (a, b, th) = (dev(&hub, PLUG), dev(&hub, PLUG2), dev(&hub, TH));
    assert!(!a.entities.is_empty() && a.entities.len() == b.entities.len());
    assert!(std::sync::Arc::ptr_eq(&a.resolution, &b.resolution));
    assert!(a.dispatch.shared_with(&b.dispatch));
    assert!(!std::sync::Arc::ptr_eq(&a.resolution, &th.resolution));
    assert!(!a.dispatch.shared_with(&th.dispatch));
    // Resolved again (a definitions change): still one copy.
    hub.reresolve(None, T0 + 10_000);
    let (a, b) = (dev(&hub, PLUG), dev(&hub, PLUG2));
    assert!(std::sync::Arc::ptr_eq(&a.resolution, &b.resolution));
    assert!(a.dispatch.shared_with(&b.dispatch));
}
