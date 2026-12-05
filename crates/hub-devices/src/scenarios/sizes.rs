//! The largest messages a legitimate install sends a client: 200 catalog
//! devices (thermostats, CO2 monitors, motion sensors with their settings)
//! in a subscription snapshot and the list requests. Clients size their
//! message limit from these (the Home Assistant integration's
//! `max_msg_size`, docs/device-support.md 14.1 "Flow control").

use serde_json::{Value as J, json};

use super::*;
use crate::api::ApiServer;
use crate::testutil::sim::{Sim, SimDevice};
use crate::zcl::{TypedValue, ZclType, ZclValue};
use crate::zdo::LogicalType;

const DEVICES: u64 = 200;

fn device(i: u64) -> SimDevice {
    let nwk = 0x1000 + i as u16;
    match i % 3 {
        0 => SimDevice::new(
            0xa4c1_3800_0000_0000 | i,
            nwk,
            LogicalType::EndDevice,
            false,
            0x1002,
        )
        .endpoint(
            1,
            0x0104,
            0x0051,
            &[0x0000, 0x0004, 0x0005, 0xEF00],
            &[0x000A, 0x0019],
        )
        .basic("_TZE200_bvu2wnxz", "TS0601", 0x03),
        1 => SimDevice::new(
            0x0012_4b00_0000_0000 | i,
            nwk,
            LogicalType::Router,
            true,
            0x1234,
        )
        .endpoint(
            1,
            0x0104,
            0x000C,
            &[0x0000, 0x0003, 0x0402, 0x0405, 0x040D],
            &[],
        )
        .basic("EfektaLab", "EFEKTA_CO2_Smart_Monitor", 0x01)
        .attr(
            1,
            0x040D,
            0x0000,
            TypedValue::new(ZclType::SINGLE, ZclValue::Float(f64::from(0.000_412f32))),
        )
        .attr(1, 0x0402, 0x0000, TypedValue::int(ZclType::I16, 2350))
        .attr(1, 0x0405, 0x0000, TypedValue::uint(ZclType::U16, 4120)),
        _ => {
            let mut d = SimDevice::new(
                0x54ef_4410_0000_0000 | i,
                nwk,
                LogicalType::EndDevice,
                false,
                0x115F,
            )
            .endpoint(
                1,
                0x0104,
                0x0107,
                &[0x0000, 0x0001, 0x0003, 0xFCC0],
                &[0x0019],
            )
            .basic("LUMI", "lumi.motion.ac02", 0x03)
            .attr(1, 0x0001, 0x0020, TypedValue::uint(ZclType::U8, 30));
            for (a, v) in [(0x0102u16, 30u64), (0x010C, 2), (0x0152, 1)] {
                d.attrs.insert(
                    (1, 0xFCC0, a, Some(0x115F)),
                    TypedValue::uint(ZclType::U8, v),
                );
            }
            d
        }
    }
}

fn result_len(
    api: &mut ApiServer,
    hub: &mut Hub<MockTransport>,
    s: u64,
    id: u64,
    ty: &str,
) -> usize {
    let req = json!({"id": id, "type": ty}).to_string();
    let out = api.handle_text(hub, s, &req, T0 + 60_000);
    let v: J = serde_json::from_str(&out[0]).unwrap();
    assert_eq!(v["success"], true, "{ty}: {v}");
    out[0].len()
}

#[test]
fn messages_of_200_catalog_devices() {
    let mut hub = hub_with(&[
        "tuya-ts0601-trv-me167",
        "efekta-co2-smart-monitor",
        "aqara-rtcgq14lm-motion-p1",
    ]);
    let mut sim = Sim::default();
    for i in 0..DEVICES {
        let d = device(i);
        let ieee = d.ieee;
        sim.devices.push(d);
        sim.join(&mut hub, ieee, T0 + i * 10);
    }
    hub.drain_events();
    assert_eq!(hub.devices().count() as u64, DEVICES);
    let entities: usize = hub.devices().map(|d| d.entities.len()).sum();
    let mut api = ApiServer::new("sizes", "t");
    let (s, _) = api.connect();
    api.handle_text(&mut hub, s, r#"{"type":"auth","token":"t"}"#, T0);
    let sub = json!({"id": 1, "type": "subscribe", "topics": crate::api::TOPICS.iter().filter(|t| **t != "frames").collect::<Vec<_>>()});
    let out = api.handle_text(&mut hub, s, &sub.to_string(), T0 + 60_000);
    let snapshot = out[1].len();
    let v: J = serde_json::from_str(&out[1]).unwrap();
    assert_eq!(
        v["event"]["devices"].as_array().map(Vec::len),
        Some(DEVICES as usize)
    );
    let devices = result_len(&mut api, &mut hub, s, 2, "devices/list");
    let ents = result_len(&mut api, &mut hub, s, 3, "entities/list");
    eprintln!(
        "{DEVICES} catalog devices, {entities} entities: snapshot {snapshot} B ({} B a device), devices/list {devices} B, \
         entities/list {ents} B",
        snapshot / DEVICES as usize
    );
    // Measured: ~9.8 KB a device (17 entities each), 1.95 MB for the 200.
    // docs/device-support.md and the Home Assistant integration's 32 MiB
    // `max_msg_size` assume at most 16 KiB a device (2 000 such devices).
    assert!(snapshot / (DEVICES as usize) < 16 * 1024, "{snapshot} B");
    assert!(devices < snapshot && ents < snapshot);
}
