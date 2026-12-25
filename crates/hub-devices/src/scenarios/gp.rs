//! Green Power: FlowerX GP model variants, BGT1 GP refresh, zigbee-rs GP
//! sensor and switch, EnOcean PTM 216Z and the generic GP tier.

use serde_json::json;
use zigbee_gp::commissioning::{
    ApplicationInfo, CommissioningPayload, CommissioningSecurity, SwitchInformation,
};
use zigbee_gp::types::{KeyType, SecurityLevel};

use super::*;
use crate::gp::types::*;
use crate::transport::Sent;
use crate::zcl::{TypedValue, ZclType};

pub(super) const ALL_GP: [&str; 5] = [
    "gp-diyruz-flowerx",
    "gp-efektalab-bgt1",
    "gp-zigbee-rs-sensor",
    "gp-zigbee-rs-switch",
    "gp-enocean-ptm216z",
];

pub(super) fn payload(
    device_id: u8,
    mfr: Option<u16>,
    model: Option<u16>,
    cmds: &[u8],
    server: &[u16],
    level: u8,
    switch: Option<u8>,
) -> Vec<u8> {
    let p = CommissioningPayload {
        device_id,
        mac_seq_num_capability: true,
        rx_on_capability: false,
        pan_id_request: false,
        security_key_request: false,
        fixed_location: false,
        security: (level > 0).then_some(CommissioningSecurity {
            level: if level == 3 {
                SecurityLevel::Encrypted
            } else {
                SecurityLevel::FullCounterMic
            },
            key_type: KeyType::IndividualKey,
            key: None,
            outgoing_counter: Some(1),
        }),
        app_info: Some(ApplicationInfo {
            manufacturer_id: mfr,
            model_id: model,
            gpd_commands: (!cmds.is_empty()).then(|| heapless::Vec::from_slice(cmds).unwrap()),
            clusters: (!server.is_empty()).then(|| {
                (
                    heapless::Vec::from_slice(server).unwrap(),
                    heapless::Vec::new(),
                )
            }),
            switch_info: switch.map(|n| SwitchInformation {
                num_contacts: n,
                switch_type: 1,
                contact_status: 0,
            }),
            app_description_follows: false,
        }),
    };
    let mut out = [0u8; 64];
    let n = p.encode(&mut out).unwrap();
    out[..n].to_vec()
}

pub(super) fn frame(
    gpd: GpdId,
    device_id: u8,
    cmd: u8,
    payload: Vec<u8>,
    counter: u32,
    level: u8,
    result: u8,
) -> GpEvent {
    GpEvent::Frame(GpFrame {
        origin: 2,
        result,
        gpd_id: gpd,
        device_id,
        command_id: cmd,
        frame_counter: counter,
        security_level: level,
        key_type: 4,
        flags: 0,
        proxy_nwk: 0x1234,
        gpp_gpd_link: 0xC8,
        rssi: -60,
        lqi: 180,
        payload,
    })
}

pub(super) fn sink(gpd: GpdId, device_id: u8, level: u8, counter: u32) -> GpSinkRecord {
    GpSinkRecord {
        gpd_id: gpd,
        device_id,
        communication_mode: 2,
        group: 0x0B84,
        assigned_alias: 0xFFFF,
        flags: 0,
        security_level: level,
        key_type: 4,
        key: (level > 0).then_some([0xAB; 16]),
        frame_counter: counter,
        groupcast_radius: 0,
    }
}

/// Unidirectional commissioning: the payload frame (result 2), then
/// `EVT_GP_COMMISSIONED`.
pub(super) fn commission(
    hub: &mut Hub<MockTransport>,
    gpd: GpdId,
    device_id: u8,
    p: Vec<u8>,
    level: u8,
    now: u64,
) {
    hub.on_gp_event(
        frame(
            gpd,
            device_id,
            0xE0,
            p,
            1,
            level,
            frame_result::COMMISSIONED,
        ),
        now,
    );
    hub.on_gp_event(
        GpEvent::Commissioned {
            gpd_id: gpd,
            device_id,
            flags: 0,
            record: sink(gpd, device_id, level, 1),
        },
        now,
    );
}

fn a2(recs: &[(u16, u16, TypedValue)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (c, a, v) in recs {
        out.extend_from_slice(&c.to_le_bytes());
        out.extend_from_slice(&a.to_le_bytes());
        out.push(v.ty.0);
        crate::zcl::types::encode_value(v.ty, &v.value, &mut out).unwrap();
    }
    out
}

fn gp_keys(hub: &Hub<MockTransport>, id: &str) -> Vec<String> {
    let mut k: Vec<String> = keys(hub, id)
        .into_iter()
        .map(|k| k.trim_start_matches("242:").to_string())
        .collect();
    k.sort();
    k
}

#[test]
fn flowerx_gp_model_bit_variants() {
    let base = [
        "battery",
        "battery_voltage",
        "frame_counter",
        "illuminance",
        "last_seen",
        "linkquality",
        "rssi",
        "security_level",
        "soil_moisture",
        "temperature",
    ];
    for (model, extra) in [
        (0xF100u16, vec![]),
        (0xF102, vec![]),
        (0xF101, vec!["humidity", "pressure"]),
        (0xF103, vec!["humidity", "pressure", "soil_temperature"]),
    ] {
        let mut hub = hub_with(&ALL_GP);
        let gpd = GpdId::SrcId(0x0BAD_0000 | u32::from(model));
        commission(
            &mut hub,
            gpd,
            0x33,
            payload(0x33, Some(0x6D6B), Some(model), &[0xA2], &[], 0, None),
            0,
            T0,
        );
        let id = gpd.device_id();
        let d = hub.device(&id).unwrap();
        assert_eq!(
            d.resolution.layers[1].id, "diyruz/flowerx-gp",
            "{model:04x}"
        );
        // Spec 13.3: manufacturer + model ID = 600 (GP rows have no extras).
        assert_eq!(d.resolution.layers[1].score, Some(600));
        let mut want: Vec<String> = base
            .iter()
            .chain(extra.iter())
            .map(|s| s.to_string())
            .collect();
        want.sort();
        assert_eq!(gp_keys(&hub, &id), want, "model 0x{model:04x}");
        assert_eq!(
            d.cold.warnings,
            ["gp_unsecured"],
            "level 0 commissioning is flagged"
        );
        assert_eq!(d.record()["model_id"], format!("0x6D6B/0x{model:04X}"));
        assert_eq!(d.record()["manufacturer"], "DIYRuZ");
    }
    // Reports of the full variant.
    let mut hub = hub_with(&ALL_GP);
    let gpd = GpdId::SrcId(0x0100_F103);
    commission(
        &mut hub,
        gpd,
        0x33,
        payload(0x33, Some(0x6D6B), Some(0xF103), &[0xA2], &[], 0, None),
        0,
        T0,
    );
    let id = gpd.device_id();
    let p = a2(&[
        (0x0408, 0, TypedValue::uint(ZclType::U16, 4567)),
        (0x0402, 0, TypedValue::int(ZclType::I16, 2210)),
        (0x0400, 0, TypedValue::uint(ZclType::U16, 30001)),
        (0x0001, 0x0021, TypedValue::uint(ZclType::U8, 150)),
        (0x0001, 0x0020, TypedValue::uint(ZclType::U8, 29)),
        (0x0405, 0, TypedValue::uint(ZclType::U16, 6000)),
        (0x0403, 0, TypedValue::int(ZclType::I16, 1013)),
        (0x0402, 0x5000, TypedValue::int(ZclType::I16, 1450)),
    ]);
    hub.on_gp_event(
        frame(gpd, 0x33, 0xA2, p, 2, 0, frame_result::PASSED_THROUGH),
        T0 + 1000,
    );
    let u = |k: &str| format!("{id}:242:{k}");
    assert_eq!(state(&hub, &u("soil_moisture")), json!(45.67));
    assert_eq!(state(&hub, &u("temperature")), json!(22.1));
    assert_eq!(state(&hub, &u("illuminance")), json!(1000));
    assert_eq!(state(&hub, &u("battery")), json!(75.0));
    assert_eq!(state(&hub, &u("battery_voltage")), json!(2.9));
    assert_eq!(state(&hub, &u("humidity")), json!(60.0));
    assert_eq!(state(&hub, &u("pressure")), json!(1013));
    assert_eq!(state(&hub, &u("soil_temperature")), json!(14.5));
    assert_eq!(state(&hub, &u("frame_counter")), json!(2));
    assert_eq!(state(&hub, &u("rssi")), json!(-60));
    // No known report interval: unavailable after 25 h (D19).
    hub.tick(T0 + 1000 + 25 * 3_600_000 - 1);
    assert!(hub.device(&id).unwrap().available);
    hub.tick(T0 + 1000 + 25 * 3_600_000);
    assert!(!hub.device(&id).unwrap().available);
}

#[test]
fn bgt1_identical_reports_refresh_every_time() {
    let mut hub = hub_with(&ALL_GP);
    let gpd = GpdId::SrcId(0x0200_F202);
    commission(
        &mut hub,
        gpd,
        0x30,
        payload(0x30, Some(0x6D6B), Some(0xF202), &[0xA2], &[], 3, None),
        3,
        T0,
    );
    let id = gpd.device_id();
    assert!(
        hub.device(&id).unwrap().cold.warnings.is_empty(),
        "level 3 ≥ security_min 3"
    );
    hub.drain_events();
    let p = a2(&[
        (0x0402, 0, TypedValue::int(ZclType::I16, 2050)),
        (0x0001, 0x0021, TypedValue::uint(ZclType::U8, 200)),
        (0x0001, 0x0020, TypedValue::uint(ZclType::U8, 30)),
    ]);
    hub.on_gp_event(frame(gpd, 0x30, 0xA2, p.clone(), 10, 3, 1), T0 + 600_000);
    hub.on_gp_event(frame(gpd, 0x30, 0xA2, p, 11, 3, 1), T0 + 1_200_000);
    let ev = hub.drain_events();
    for k in ["temperature", "battery", "battery_voltage"] {
        let st = states(&ev, &format!("{id}:242:{k}"));
        assert_eq!(st.len(), 2, "{k}: one state per report even when unchanged");
        assert_eq!(
            st[1]["last_reported"],
            json!((T0 + 1_200_000) as f64 / 1000.0)
        );
        assert_eq!(st[1]["last_changed"], json!((T0 + 600_000) as f64 / 1000.0));
    }
    assert_eq!(
        hub.device(&id).unwrap().last_seen.get(),
        Some(T0 + 1_200_000)
    );
}

#[test]
fn zigbee_rs_gp_sensor_and_switch() {
    let mut hub = hub_with(&ALL_GP);
    let sensor = GpdId::SrcId(0x00F3_0001);
    commission(
        &mut hub,
        sensor,
        0x33,
        payload(0x33, Some(0x6D6B), Some(0xF300), &[0xA2], &[], 3, None),
        3,
        T0,
    );
    let sid = sensor.device_id();
    assert_eq!(
        hub.device(&sid).unwrap().resolution.layers[1].id,
        "zigbee-rs/gpd-sensor-mg22"
    );
    assert_eq!(
        hub.availability_timeout_s(hub.device(&sid).unwrap()),
        Some(180),
        "3 × report_interval_s"
    );
    let p = a2(&[
        (0x0402, 0, TypedValue::int(ZclType::I16, 2138)),
        (0x0405, 0, TypedValue::uint(ZclType::U16, 5000)),
    ]);
    hub.on_gp_event(frame(sensor, 0x33, 0xA2, p, 2, 3, 1), T0 + 1000);
    assert_eq!(state(&hub, &format!("{sid}:242:temperature")), json!(21.38));
    hub.tick(T0 + 1000 + 180_001);
    assert!(!hub.device(&sid).unwrap().available);

    let sw = GpdId::SrcId(0x00F4_0001);
    commission(
        &mut hub,
        sw,
        0x02,
        payload(
            0x02,
            Some(0x6D6B),
            Some(0xF400),
            &[0x20, 0x21, 0x22],
            &[],
            3,
            None,
        ),
        3,
        T0,
    );
    let wid = sw.device_id();
    let uid = format!("{wid}:242:action");
    let (_, e) = hub.entity(&uid).unwrap();
    assert_eq!(e.r.source, crate::model::LayerSource::Catalog);
    assert_eq!(
        e.record(&wid)["capabilities"]["event_types"],
        json!(["off", "on", "toggle"])
    );
    hub.drain_events();
    hub.on_gp_event(frame(sw, 0x02, 0x22, vec![], 5, 3, 1), T0 + 2000);
    hub.on_gp_event(frame(sw, 0x02, 0x22, vec![], 5, 3, 1), T0 + 2050); // second proxy
    hub.on_gp_event(frame(sw, 0x02, 0x20, vec![], 6, 3, 1), T0 + 3000);
    let f = fired(&hub.drain_events(), &uid);
    assert_eq!(
        f.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(),
        ["toggle", "off"]
    );
    // Switches are never unavailable.
    assert_eq!(hub.availability_timeout_s(hub.device(&wid).unwrap()), None);
    hub.tick(T0 + 100 * 3_600_000);
    assert!(hub.device(&wid).unwrap().available);
}

/// At the device limit a new switch is refused and taken off the sink
/// again, and the presses of one the radio still has do nothing.
#[test]
fn a_switch_beyond_the_device_limit_is_refused() {
    let mut hub = hub_with(&ALL_GP);
    let (known, new) = (GpdId::SrcId(0x00F4_0001), GpdId::SrcId(0x00F4_0002));
    let p = || payload(0x02, Some(0x6D6B), Some(0xF400), &[0x22], &[], 3, None);
    let press = |gpd, counter| frame(gpd, 0x02, 0x22, vec![], counter, 3, 1);
    commission(&mut hub, known, 0x02, p(), 3, T0);
    hub.cfg.max_devices = Some(hub.devices().count());
    hub.transport.take();
    hub.drain_events();

    commission(&mut hub, new, 0x02, p(), 3, T0 + 1000);
    assert!(hub.device(&new.device_id()).is_none());
    assert!(
        hub.transport.take().iter().any(|s| matches!(
            s,
            Sent::Gp(GpRequest::SinkRemove { gpd_id, flags: 1 }, _) if *gpd_id == new
        )),
        "the radio keeps no pairing the hub has no room for"
    );
    let failed = hub.drain_events().into_iter().find_map(|e| match e {
        HubEvent::Gp { kind, body } if kind == "gp/failed" => Some(body),
        _ => None,
    });
    assert_eq!(failed.unwrap()["reason"], "TableFull");

    hub.on_gp_event(press(new, 5), T0 + 2000);
    assert!(hub.device(&new.device_id()).is_none());
    assert_eq!(hub.full_refused(), 2);
    let e = hub.gp_commissioning_open(60, true, false, T0 + 3000);
    assert_eq!(e.unwrap_err().code, "device_limit");

    // The known one works, and may be paired again.
    commission(&mut hub, known, 0x02, p(), 3, T0 + 4000);
    hub.on_gp_event(press(known, 6), T0 + 5000);
    let uid = format!("{}:242:action", known.device_id());
    assert_eq!(fired(&hub.drain_events(), &uid).len(), 1);
}

#[test]
fn enocean_ptm216z_contacts() {
    let mut hub = hub_with(&ALL_GP);
    let gpd = GpdId::SrcId(0x0150_1234);
    // Imported from the Sink Table: no commissioning payload, DeviceID only.
    hub.on_gp_event(
        GpEvent::Commissioned {
            gpd_id: gpd,
            device_id: 0x07,
            flags: 0,
            record: sink(gpd, 0x07, 0, 1),
        },
        T0,
    );
    let id = gpd.device_id();
    assert_eq!(
        hub.device(&id).unwrap().resolution.layers[1].id,
        "enocean/ptm216z"
    );
    assert_eq!(
        hub.device(&id).unwrap().resolution.layers[1].score,
        Some(600)
    );
    hub.drain_events();
    let seq = [
        (0x69u8, 0b0001u8),
        (0x6A, 0b0000),
        (0x69, 0b0010),
        (0x69, 0b0110),
        (0x6A, 0b0100),
    ];
    for (i, (c, bits)) in seq.iter().enumerate() {
        hub.on_gp_event(
            frame(gpd, 0x07, *c, vec![*bits], 10 + i as u32, 0, 1),
            T0 + 1000 * (i as u64 + 1),
        );
    }
    let ev = hub.drain_events();
    let at = fired(&ev, &format!("{id}:242:rocker_a_top"));
    assert_eq!(
        at.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(),
        ["press", "release"]
    );
    let ab = fired(&ev, &format!("{id}:242:rocker_a_bottom"));
    assert_eq!(
        ab.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(),
        ["press", "release"]
    );
    let bt = fired(&ev, &format!("{id}:242:rocker_b_top"));
    assert_eq!(
        bt.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(),
        ["press"]
    );
    assert_eq!(
        hub.availability_timeout_s(hub.device(&id).unwrap()),
        None,
        "energy harvesting"
    );
}

#[test]
fn generic_gp_tier() {
    let mut hub = hub_with(&ALL_GP);
    // Hue Tap: DeviceID 0x02 without application information.
    let tap = GpdId::SrcId(0x0040_0001);
    hub.on_gp_event(
        frame(
            tap,
            0x02,
            0xE0,
            payload(0x02, None, None, &[], &[], 0, None)[..2].to_vec(),
            1,
            0,
            2,
        ),
        T0,
    );
    hub.on_gp_event(
        GpEvent::Commissioned {
            gpd_id: tap,
            device_id: 0x02,
            flags: 0,
            record: sink(tap, 0x02, 0, 1),
        },
        T0,
    );
    let id = tap.device_id();
    let uid = format!("{id}:242:action");
    let (_, e) = hub.entity(&uid).unwrap();
    assert_eq!(e.r.def.event_types, ["off", "on", "toggle"]);
    assert_eq!(hub.device(&id).unwrap().record()["model"], "GPD 0x02");
    hub.drain_events();
    hub.on_gp_event(frame(tap, 0x02, 0x22, vec![], 2, 0, 1), T0 + 1000);
    hub.on_gp_event(frame(tap, 0x02, 0x11, vec![], 3, 0, 1), T0 + 2000);
    let ev = hub.drain_events();
    assert!(
        ev.iter()
            .any(|e| matches!(e, HubEvent::EntityUpdated(u) if *u == uid)),
        "event types grow as commands appear"
    );
    let f = fired(&ev, &uid);
    assert_eq!(
        f.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(),
        ["toggle", "recall_scene_1"]
    );
    assert_eq!(f[0].1["command"], 0x22);
    // A GP temperature sensor without a definition: entities from reports.
    let s = GpdId::SrcId(0x0123_4567);
    commission(
        &mut hub,
        s,
        0x30,
        payload(
            0x30,
            Some(0x1234),
            Some(0x0001),
            &[0xA0],
            &[0x0001],
            3,
            None,
        ),
        3,
        T0,
    );
    let sid = s.device_id();
    assert!(
        keys(&hub, &sid).contains(&"242:battery".to_string()),
        "announced clusters up front"
    );
    assert!(!keys(&hub, &sid).contains(&"242:temperature".to_string()));
    let mut p = 0x0402u16.to_le_bytes().to_vec();
    p.extend_from_slice(&[0x00, 0x00, 0x29, 0x34, 0x08]);
    hub.on_gp_event(frame(s, 0x30, 0xA0, p, 2, 3, 1), T0 + 5000);
    assert_eq!(state(&hub, &format!("{sid}:242:temperature")), json!(21.0));
    // Manufacturer-defined commands without a definition are diagnostics.
    hub.on_gp_event(
        frame(s, 0x30, 0xB0, vec![0x34, 0x12, 0x01], 3, 3, 1),
        T0 + 6000,
    );
    assert_eq!(hub.diagnostics(&sid).unwrap()["gp_data"]["176"], "341201");
    // Generic 8-bit vector switch with switch information: per-contact events.
    let v = GpdId::SrcId(0x0222_0001);
    commission(
        &mut hub,
        v,
        0x07,
        payload(0x07, None, None, &[0x69, 0x6A], &[], 0, Some(2)),
        0,
        T0,
    );
    let vid = v.device_id();
    assert!(keys(&hub, &vid).contains(&"242:button_2".to_string()));
    hub.drain_events();
    hub.on_gp_event(frame(v, 0x07, 0x69, vec![0b10], 2, 0, 1), T0 + 7000);
    hub.on_gp_event(frame(v, 0x07, 0x6A, vec![0b00], 3, 0, 1), T0 + 7100);
    let ev = hub.drain_events();
    assert_eq!(
        fired(&ev, &format!("{vid}:242:button_2"))
            .iter()
            .map(|x| x.0.as_str())
            .collect::<Vec<_>>(),
        ["press", "release"]
    );
    assert!(fired(&ev, &format!("{vid}:242:button_1")).is_empty());
}

/// A GPD without a definition (support coverage, spec 5.6): complete while
/// its reports are of clusters the generic tier shows; what it reports or
/// sends beyond them (a cluster without a rule, a manufacturer's attribute
/// or cluster, a manufacturer command seen only at run time) makes it
/// partial, each at once (`device_updated`).
#[test]
fn gp_support_gaps_follow_the_reports() {
    let mut hub = hub_with(&[]);
    let s = GpdId::SrcId(0x0123_4568);
    commission(
        &mut hub,
        s,
        0x30,
        payload(
            0x30,
            Some(0x1234),
            Some(0x0001),
            &[0xA0, 0xA2],
            &[0x0001, 0x0402],
            3,
            None,
        ),
        3,
        T0,
    );
    let id = s.device_id();
    let support = |hub: &Hub<MockTransport>| {
        let r = hub.device(&id).unwrap().record();
        (r["support"].clone(), r["support_gaps"].clone())
    };
    assert_eq!(support(&hub), (json!("generic_complete"), J::Null));
    let mut n = 1;
    let mut send = |hub: &mut Hub<MockTransport>, cmd: u8, p: Vec<u8>| {
        n += 1;
        hub.drain_events();
        hub.on_gp_event(frame(s, 0x30, cmd, p, n, 3, 1), T0 + u64::from(n) * 1000);
        assert!(
            hub.drain_events()
                .iter()
                .any(|e| matches!(e, HubEvent::DeviceUpdated(i) if *i == id)),
            "command 0x{cmd:02x}"
        );
    };
    // A standard attribute no generic rule shows.
    send(
        &mut hub,
        0xA2,
        a2(&[(0x0102, 0x0008, TypedValue::uint(ZclType::U8, 50))]),
    );
    // A manufacturer's attribute of a standard cluster, and a manufacturer
    // cluster (0xA1: manufacturer, cluster, records).
    let a1 = |c: u16, a: u16| {
        let mut p = 0x1234u16.to_le_bytes().to_vec();
        p.extend_from_slice(&c.to_le_bytes());
        p.extend_from_slice(&a.to_le_bytes());
        p.extend_from_slice(&[0x29, 0x10, 0x00]);
        p
    };
    send(&mut hub, 0xA1, a1(0x0402, 0x4000));
    send(&mut hub, 0xA1, a1(0xFC10, 0x0001));
    // A manufacturer command it never announced.
    send(&mut hub, 0xB1, vec![0x01]);
    assert_eq!(
        support(&hub),
        (
            json!("generic_partial"),
            json!([
                {"kind": "gp_manufacturer"},
                {"kind": "unmapped_cluster", "endpoint": 242, "cluster": 0x0102},
                {"kind": "mfr_cluster", "endpoint": 242, "cluster": 0xFC10},
                {"kind": "mfr_attribute", "endpoint": 242, "cluster": 0x0402, "attribute": 0x4000, "manufacturer": 0x1234},
            ])
        )
    );
}
