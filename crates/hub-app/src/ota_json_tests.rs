//! The `ota/*` results, the `ota` snapshot and the `ota_images` event,
//! written as text, against the `serde_json::Value` building they replaced
//! (kept here as the reference): byte for byte the same keys, in the sorted
//! order `Value` objects had, the same numbers, strings and nulls. Only
//! `ota/upload/commit` changed its key order (the `ota/images/list` entry's
//! now; the same fields and values).

use std::sync::Mutex;

use hub_devices::hub::{HubConfig, HubEvent};
use hub_devices::resolve::MemoryCatalog;
use hub_devices::sim_device::{Sim, SimDevice};
use hub_devices::transport::MockTransport;
use hub_devices::zdo::LogicalType;
use hub_ota::server::{DevState, Settings};
use hub_store::Store;
use serde_json::{Value as J, json};

use super::*;

/// Made-up identifiers.
const MFR: u16 = 0x6D6B;
const TYPE: u16 = 0x0102;
const OTA_DEV: u64 = 0x5a52_5300_0000_0021;
const OTA_ID: &str = "zb:5a52530000000021";
const PLAIN_DEV: u64 = 0x5a52_5300_0000_0022;
const NOW: Millis = 5_000;

// The `Value` building of the results before the text writer.

fn old_settings(s: &Settings) -> J {
    let hm = |m: u16| format!("{:02}:{:02}", m / 60, m % 60);
    json!({
        "policy": s.policy.name(),
        "window": s.window.map(|(a, b)| json!({"start": hm(a), "end": hm(b)})),
        "max_concurrent": s.max_concurrent,
        "block_max": s.block_max,
        "min_block_period_ms": s.min_block_period_ms,
        "blocks_per_s": s.blocks_per_s,
        "upgrade_delay_s": s.upgrade_delay_s,
        "stall_s": s.stall_s,
        "index_url": s.index_url,
    })
}

/// `area`; the store's `app_slot` and `error` as this file's benches have
/// them (a plain region, or none).
fn old_area(ota: &Ota) -> J {
    #[cfg(feature = "ota-store")]
    return match &ota.store.store {
        Some(s) => json!({
            "capacity": s.capacity(),
            "used": s.used(),
            "free": s.capacity() - s.used(),
            "largest_free": s.largest_free(),
            "foreign": s.is_foreign(),
            "store": true,
            "app_slot": false,
        }),
        None => json!({"capacity": 0, "store": true, "error": "no image store region"}),
    };
    #[cfg(not(feature = "ota-store"))]
    {
        let _ = ota;
        json!({"capacity": 0, "store": false})
    }
}

fn old_tx(ota: &Ota) -> J {
    let c = &ota.tx_counts;
    let mut o = Obj::new();
    o.num("submitted", c.submitted)
        .num("queued", c.queued)
        .num("in_flight", ota.tx.len())
        .num("delivered", c.delivered)
        .num("sent", c.sent)
        .num("not_delivered", c.not_delivered)
        .num("refused", c.refused)
        .num("unknown", c.unknown);
    serde_json::from_slice(o.end().as_bytes()).unwrap_or_default()
}

fn old_status(ota: &Ota) -> J {
    let streams: Vec<J> = ota
        .streams
        .list()
        .iter()
        .map(|s| json!({"session": s.offer.id, "name": s.offer.name, "file_version": s.offer.header.file_version, "size": s.offer.size, "received": s.received, "asks": s.asks, "waits": s.waits, "memory": s.memory(), "client": s.owner.is_some()}))
        .collect();
    #[allow(unused_mut)]
    let mut r = json!({
        "area": old_area(ota),
        "store": ota.has_store(),
        "settings": old_settings(&ota.server.settings),
        "block_max": ota.server.block_cap(),
        "asdu_max": ota.server.asdu_max,
        "stream_chunk": STREAM_CHUNK,
        "stream_paused": ota.streams.low_heap(),
        "streams": streams,
        "tx": old_tx(ota),
    });
    #[cfg(feature = "ota-store")]
    {
        r["chunk_max"] = crate::ota_store::CHUNK_MAX.into();
        r["upload"] = ota
            .store
            .store
            .as_ref()
            .and_then(|s| s.upload())
            .map(|u| json!({"upload": u.id, "name": u.name, "size": u.size, "written": u.written}))
            .unwrap_or(J::Null);
    }
    r
}

fn old_summary(ota: &Ota, engine: &Engine<MockTransport>) -> J {
    let devices = engine.devices().filter(|d| ota_ep(d).is_some() || ota.server.devices.contains_key(&d.id)).count();
    json!({"area": old_area(ota), "devices": devices, "images": ota.view().offers().len()})
}

/// An engine with a device that has an OTA client and one without, the
/// server's records loaded, the OTA device's version known.
fn bench(cfg: &crate::AppConfig) -> (Engine<MockTransport>, Mutex<Store>, Ota) {
    let mut engine = Engine::new(MockTransport::default(), HubConfig::default(), Box::new(MemoryCatalog::default()));
    let mut sim = Sim::default();
    sim.devices.push(SimDevice::new(OTA_DEV, 0x5A21, LogicalType::Router, true, MFR).endpoint(1, 0x0104, 0x0051, &[0x0000, 0x0006], &[0x0019]).basic("Made Up", "plug \"x\"", 1));
    sim.devices.push(SimDevice::new(PLAIN_DEV, 0x5A22, LogicalType::Router, true, MFR).endpoint(1, 0x0104, 0x0051, &[0x0000, 0x0006], &[]).basic("Made Up", "plain", 1));
    sim.join(&mut engine, OTA_DEV, 0);
    sim.join(&mut engine, PLAIN_DEV, 0);
    let kv = Mutex::new(Store::volatile());
    let mut ota = Ota::new(cfg);
    ota.load_devices(&kv, &engine, 0);
    ota.server.devices.insert(OTA_ID.into(), DevState { ep: Some(1), current: Some((MFR, TYPE, 0x0001_0000)), hw: Some(2), last_query_s: Some(1234), ..Default::default() });
    (engine, kv, ota)
}

fn call(ota: &mut Ota, engine: &mut Engine<MockTransport>, kv: &Mutex<Store>, ty: &str, v: J) -> String {
    match ota.request(engine, kv, 1, ty, &v, NOW) {
        Ok(r) => r.0,
        Err(e) => panic!("{ty}: {} {}", e.code, e.message),
    }
}

/// The `ota_images` events emitted since the last call.
fn image_events(engine: &mut Engine<MockTransport>) -> Vec<String> {
    engine
        .drain_events()
        .into_iter()
        .filter_map(|e| match e {
            HubEvent::AppText { topic: "ota", text } if text.contains("\"topic\":\"ota_images\"") => Some(text),
            _ => None,
        })
        .collect()
}

#[test]
fn results_are_the_text_the_value_building_wrote() {
    let (mut engine, kv, mut ota) = bench(&crate::AppConfig::default());
    let (e, k) = (&mut engine, &kv);
    assert!(engine_has_ota_ep(e), "the bench's device has an OTA client");

    // Settings: a window, an escaped URL.
    let set = call(&mut ota, e, k, "ota/settings/set", json!({"policy": "auto", "window": {"start": "22:00", "end": "05:30"}, "max_concurrent": 3, "upgrade_delay_s": 60, "index_url": "https://example.org/ota/index.json?a=\"b\"&c=\\d"}));
    assert_eq!(set, old_settings(&ota.server.settings).to_string());
    assert_eq!(ota.server.settings.to_json(), old_settings(&ota.server.settings).to_string());
    let set = call(&mut ota, e, k, "ota/settings/set", json!({"window": null, "policy": "manual"}));
    assert_eq!(set, old_settings(&ota.server.settings).to_string());
    assert!(set.contains("\"window\":null"), "{set}");

    // A stream for the device (quotes and non-ASCII in the names).
    image_events(e);
    let file = hub_ota::file::build(MFR, TYPE, 0x0001_0200, "label \"q\" é", &[7u8; 900], None);
    let b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &file[..256]);
    let offer = call(&mut ota, e, k, "ota/stream/offer", json!({"size": file.len(), "header": b64, "name": "fw \"1\" \\ é.ota", "min_file_version": 1}));
    let session = ota.streams.list()[0].offer.clone();
    let old = json!({
        "session": session.id,
        "manufacturer_code": session.header.manufacturer,
        "image_type": session.header.image_type,
        "file_version": session.header.file_version,
        "chunk": STREAM_CHUNK,
        "devices": ota.targets_of(e, session.id),
    });
    assert_eq!(offer, old.to_string());
    assert_eq!(old["devices"], json!([OTA_ID]));
    let events = image_events(e);
    let mut old_event = old_summary(&ota, e);
    old_event["topic"] = "ota_images".into();
    assert_eq!(events, vec![old_event.to_string()]);

    // The status with a stream, counters, a paused heap and the NCP's ASDU.
    ota.set_asdu(Some(82));
    ota.streams.set_low_heap(true);
    ota.tx_counts = TxCounters { submitted: 9, queued: 1, delivered: 5, sent: 2, not_delivered: 1, refused: 1, unknown: 3 };
    let status = call(&mut ota, e, k, "ota/status", json!({}));
    assert_eq!(status, old_status(&ota).to_string());
    assert!(status.contains("\"streams\":[{\"asks\":"), "{status}");

    // The snapshot.
    ota.poll(e, k, NOW);
    assert_eq!(e.app_snapshots.get("ota").map(String::as_str), Some(old_summary(&ota, e).to_string().as_str()));

    // `{"sleepy":…}` and the null results.
    assert_eq!(call(&mut ota, e, k, "ota/devices/check", json!({"device": OTA_ID})), json!({"sleepy": false}).to_string());
    assert_eq!(sleepy(true), json!({"sleepy": true}).to_string());
    assert_eq!(call(&mut ota, e, k, "ota/devices/policy", json!({"device": OTA_ID, "policy": "manual"})), J::Null.to_string());
    assert_eq!(call(&mut ota, e, k, "ota/start", json!({"device": OTA_ID, "image": session.id})), json!({"sleepy": false}).to_string());
    assert_eq!(call(&mut ota, e, k, "ota/abort", json!({"device": OTA_ID})), J::Null.to_string());
    assert_eq!(call(&mut ota, e, k, "ota/stream/close", json!({"session": session.id})), J::Null.to_string());
    let status = call(&mut ota, e, k, "ota/status", json!({}));
    assert_eq!(status, old_status(&ota).to_string());
    assert!(status.contains("\"streams\":[]"), "{status}");

    // Lists stay what they were (text entries); the frame around a result.
    let list: J = serde_json::from_str(&call(&mut ota, e, k, "ota/devices/list", json!({}))).unwrap();
    assert_eq!(list[0]["device"], OTA_ID, "{list}");
    assert_eq!(call(&mut ota, e, k, "ota/images/list", json!({})), "[]");
    let frame: J = serde_json::from_str(&Reply(status.clone()).frame(42)).unwrap();
    assert_eq!(frame, json!({"id": 42, "type": "result", "success": true, "result": old_status(&ota)}));

    // Errors are unchanged.
    let r = ota.request(e, k, 1, "ota/devices/check", &json!({"device": "zb:5a52530000000099"}), NOW);
    assert_eq!(r.err().map(|e| e.code), Some("not_found".into()));
}

fn engine_has_ota_ep(e: &Engine<MockTransport>) -> bool {
    e.device(OTA_ID).and_then(ota_ep) == Some(1)
}

/// The image store's results (8 MB images, the Dongle Max, the SLZB-06).
#[cfg(feature = "ota-store")]
#[test]
fn store_results_are_the_text_the_value_building_wrote() {
    use crate::ota_store::CHUNK_MAX;

    // No region: the area says why.
    let (mut engine, kv, mut ota) = bench(&crate::AppConfig::default());
    let status = call(&mut ota, &mut engine, &kv, "ota/status", json!({}));
    assert_eq!(status, old_status(&ota).to_string());
    assert!(status.contains("\"error\":\"no image store region\""), "{status}");

    let cfg = crate::AppConfig { ota_flash: crate::OtaFlash::new(Box::new(hub_store::MemFlash::new(64, 4096))), ..Default::default() };
    let (mut engine, kv, mut ota) = bench(&cfg);
    let (e, k) = (&mut engine, &kv);
    let file = hub_ota::file::build(MFR, TYPE, 0x0001_0300, "stored \"1\"", &[9u8; 6000], Some((1, 3)));
    let begin = call(&mut ota, e, k, "ota/upload/begin", json!({"size": file.len(), "name": "s \"x\".ota"}));
    let b: J = serde_json::from_str(&begin).unwrap();
    let id = b["upload"].as_u64().unwrap();
    assert_eq!(begin, json!({"upload": id, "offset": 0, "chunk_max": CHUNK_MAX}).to_string());
    let b64 = |b: &[u8]| base64::Engine::encode(&base64::engine::general_purpose::STANDARD, b);
    let chunk = call(&mut ota, e, k, "ota/upload/chunk", json!({"upload": id, "offset": 0, "data": b64(&file[..4096])}));
    assert_eq!(chunk, json!({"written": 4096}).to_string());
    // The text path of a chunk.
    let frame = ota.block_data_text(1, &json!({"id": 5, "type": "ota/upload/chunk", "upload": id, "offset": 4096, "data": b64(&file[4096..])}).to_string()).unwrap();
    let frame: J = serde_json::from_str(&frame).unwrap();
    assert_eq!(frame, json!({"id": 5, "type": "result", "success": true, "result": {"written": file.len()}}));
    // An upload in progress: `upload` of the status.
    let status = call(&mut ota, e, k, "ota/status", json!({}));
    assert_eq!(status, old_status(&ota).to_string());
    assert!(status.contains("\"upload\":{\"name\":"), "{status}");
    image_events(e);
    let commit = call(&mut ota, e, k, "ota/upload/commit", json!({"upload": id}));
    let list: J = serde_json::from_str(&call(&mut ota, e, k, "ota/images/list", json!({}))).unwrap();
    let commit: J = serde_json::from_str(&commit).unwrap();
    assert_eq!(commit, list[0], "the image as listed");
    assert_eq!(commit["devices"], json!([OTA_ID]));
    let mut old_event = old_summary(&ota, e);
    old_event["topic"] = "ota_images".into();
    assert_eq!(image_events(e), vec![old_event.to_string()]);
    let status = call(&mut ota, e, k, "ota/status", json!({}));
    assert_eq!(status, old_status(&ota).to_string());
    assert!(status.contains("\"upload\":null"), "{status}");
    assert_eq!(call(&mut ota, e, k, "ota/images/delete", json!({"image": id})), J::Null.to_string());
    let format = call(&mut ota, e, k, "ota/store/format", json!({"confirm": "FORMAT"}));
    assert_eq!(format, old_area(&ota).to_string());
    ota.poll(e, k, NOW);
    assert_eq!(e.app_snapshots.get("ota").map(String::as_str), Some(old_summary(&ota, e).to_string().as_str()));
}
