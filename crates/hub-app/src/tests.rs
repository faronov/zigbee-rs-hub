//! The app on the host core against the simulated NCP.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use hub_ncp::lifecycle::{Hub as Ncp, HubConfig, Rng};
use hub_ncp::sim::SimNcp;
use hub_ncp::store::{MemFlash, Store};
use hub_ncp::transport::{Line, pipe};
use serde_json::{Value as J, json};
use zigbee_zrhp::msg::ids;
use zigbee_zrhp::msg::network::{EvtDeviceJoined, EvtDeviceLeft};
use zigbee_zrhp::types::Ieee;

use crate::{App, AppConfig};

pub(crate) const T: Duration = Duration::from_secs(10);
const DEV: u64 = 0x00158d0001a2b3c4;

pub(crate) fn rng() -> Rng {
    let n = Arc::new(AtomicU32::new(7));
    Arc::new(move |buf: &mut [u8]| {
        for b in buf {
            *b = (n.fetch_add(0x9E37_79B9, Ordering::Relaxed) >> 11) as u8;
        }
    })
}

pub(crate) struct Rig {
    pub ncp: Ncp,
    pub sim: SimNcp,
}

pub(crate) fn rig(store: Store) -> Rig {
    rig_with(store, |_| {})
}

/// [`rig`] with `prepare` applied to the simulated NCP before the host
/// connects.
pub(crate) fn rig_with(store: Store, prepare: impl FnOnce(&SimNcp)) -> Rig {
    let (host, ncp_end) = pipe::pair();
    let sim = SimNcp::start(ncp_end);
    prepare(&sim);
    let (rx, tx) = host.split();
    let mut cfg = HubConfig::default();
    cfg.driver.lines = vec![Line::BR_DEFAULT];
    let ncp = Ncp::start(cfg, rx, tx, None, store, rng());
    assert!(ncp.wait_ready(T));
    Rig { ncp, sim }
}

pub(crate) fn session(app: &App) -> (u64, Receiver<String>) {
    let (tx, rx) = mpsc::channel();
    let sid = app.connect(Box::new(tx)).unwrap();
    let hello: J = serde_json::from_str(&rx.recv_timeout(T).unwrap()).unwrap();
    assert_eq!(hello["type"], "auth_required");
    app.text(sid, json!({"type": "auth", "token": "secret"}).to_string());
    let ok: J = serde_json::from_str(&rx.recv_timeout(T).unwrap()).unwrap();
    assert_eq!(ok["type"], "auth_ok", "{ok}");
    (sid, rx)
}

pub(crate) fn call(app: &App, sid: u64, rx: &Receiver<String>, id: u64, body: J) -> J {
    call_seeing(app, sid, rx, id, body, &mut Vec::new())
}

/// [`call`] that keeps the other frames that came before the result in
/// `seen` (the events of a change may come before the request's result).
fn call_seeing(app: &App, sid: u64, rx: &Receiver<String>, id: u64, mut body: J, seen: &mut Vec<J>) -> J {
    // `network/reset` confirms the network the test sees now (API 1.17
    // `token`) unless the test sends its own (null: none).
    if body["type"] == "network/reset" && body.get("token").is_none() {
        let info = call_seeing(app, sid, rx, id + 1_000_000, json!({"type": "network/info"}), seen);
        body["token"] = info["result"]["token"].clone();
    }
    body["id"] = id.into();
    app.text(sid, body.to_string());
    loop {
        let f: J = serde_json::from_str(&rx.recv_timeout(T).unwrap()).unwrap();
        if f["type"] == "result" && f["id"] == id {
            return f;
        }
        seen.push(f);
    }
}

/// Stops the app and waits for its thread, however loaded the machine is
/// ([`App::shutdown`] gives up after 5 s): a thread still running writes
/// its registry later, over what the next app on the store wrote.
pub(crate) fn stop(app: &App) {
    let t = std::time::Instant::now();
    while !app.shutdown() {
        assert!(t.elapsed() < Duration::from_secs(60), "the app thread did not stop");
    }
}

pub(crate) fn cfg() -> AppConfig {
    AppConfig { api_token: "secret".into(), ..AppConfig::default() }
}

fn join(sim: &SimNcp) {
    let ev = EvtDeviceJoined { nwk: 0x1234, ieee: Ieee::from_u64(DEV), parent_nwk: 0x0000, join_type: 0, capability: 0x80, decision: 0 };
    sim.inject_event(ids::EVT_DEVICE_JOINED, hub_ncp::driver::encode_body(&ev).unwrap());
}

#[test]
fn api_session_endpoint_and_interview_start() {
    let r = rig(Store::volatile());
    let app = App::start(r.ncp.clone(), cfg());
    assert!(app.wait(T, |s| s.endpoint_registered));
    assert_eq!(r.sim.state().endpoints, vec![1]);
    let (sid, rx) = session(&app);
    let list = call(&app, sid, &rx, 1, json!({"type": "devices/list"}));
    assert_eq!(list["success"], true, "{list}");
    assert_eq!(list["result"].as_array().map(Vec::len), Some(0), "{list}");
    // The hub identity for clients (the HA integration's unique ID).
    let info = call(&app, sid, &rx, 9, json!({"type": "hub/info"}));
    assert_eq!(info["result"]["coordinator_ieee"], "020100000000515a", "{info}");
    assert_eq!(app.status().coordinator_ieee, Some(0x0201_0000_0000_515a), "the status has it too");
    assert_eq!(info["result"]["api_version"], hub_devices::api::messages::API_VERSION);
    assert_eq!(info["result"]["devices"], 0);
    // A join reaches the engine, which starts the interview through the NCP.
    let sub = call(&app, sid, &rx, 2, json!({"type": "subscribe", "topics": ["devices"]}));
    assert_eq!(sub["success"], true);
    join(&r.sim);
    let added = loop {
        let f: J = serde_json::from_str(&rx.recv_timeout(T).unwrap()).unwrap();
        if f["type"] == "event" && f["event"]["topic"] == "device_added" {
            break f;
        }
    };
    assert_eq!(added["event"]["device"]["id"], "zb:00158d0001a2b3c4");
    let node_desc = |aps: &Vec<Vec<u8>>| {
        aps.iter().any(|p| {
            let req: zigbee_zrhp::msg::data::ApsDataRequest =
                zigbee_zrhp::codec::Wire::read(&mut zigbee_zrhp::codec::Reader::new(p)).unwrap();
            req.profile == 0 && req.cluster == 0x0002
        })
    };
    let t = std::time::Instant::now();
    while !node_desc(&r.sim.state().aps) && t.elapsed() < T {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(node_desc(&r.sim.state().aps), "Node_Desc_req sent through APS_DATA_REQUEST");
    assert!(app.wait(T, |s| s.aps.accepted > 0));
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

/// `EVT_APS_DATA_CONFIRM` outcomes: delivered ones counted, a failure
/// reaches the engine at once (the interview moves on instead of waiting
/// for its response timeout).
#[test]
fn mqtt_requests_without_the_bridge_answer_unsupported() {
    let r = rig(Store::volatile());
    let app = App::start(r.ncp.clone(), cfg());
    let (sid, rx) = session(&app);
    let st = call(&app, sid, &rx, 1, json!({"type": "mqtt/status"}));
    assert_eq!(st["success"], false, "{st}");
    assert_eq!(st["error"]["code"], "unsupported", "{st}");
    let other = call(&app, sid, &rx, 2, json!({"type": "nonexistent/request"}));
    assert_eq!(other["error"]["code"], "invalid_format", "{other}");
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

/// A build without the alarm panel (zrh-gw03): its requests answer
/// `unsupported`; with it, `alarm/get` the panel, off.
#[test]
fn alarm_requests_follow_the_build() {
    let r = rig(Store::volatile());
    let app = App::start(r.ncp.clone(), cfg());
    let (sid, rx) = session(&app);
    let st = call(&app, sid, &rx, 1, json!({"type": "alarm/get"}));
    if cfg!(feature = "no-ias-ace") {
        assert_eq!(st["error"]["code"], "unsupported", "{st}");
    } else {
        assert_eq!((&st["result"]["enabled"], &st["result"]["state"]), (&json!(false), &json!("disarmed")), "{st}");
    }
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

/// Each request goes to the hook of its type, also when another hook's
/// prefix occurs in its fields (base64 data holds `/`).
#[test]
fn hooks_serve_their_request_types_only() {
    struct Echo(&'static str);
    impl crate::RequestHook for Echo {
        fn prefix(&self) -> &'static str {
            self.0
        }
        fn request(&mut self, ty: &str, _: &J) -> Result<J, hub_devices::hub::ApiError> {
            Ok(json!({"hook": self.0, "type": ty}))
        }
    }
    let r = rig(Store::volatile());
    let app = App::start(r.ncp.clone(), cfg());
    app.add_hook(Box::new(Echo("ncp/")));
    app.add_hook(Box::new(Echo("firmware/")));
    let (sid, rx) = session(&app);
    let c = call(&app, sid, &rx, 1, json!({"type": "firmware/chunk", "offset": 0, "data": "AAncp/AA"}));
    assert_eq!(c["result"]["hook"], "firmware/", "{c}");
    let n = call(&app, sid, &rx, 2, json!({"type": "ncp/update/status"}));
    assert_eq!(n["result"]["hook"], "ncp/", "{n}");
    // A prefix only in a field: the request is not a hook's.
    let other = call(&app, sid, &rx, 3, json!({"type": "nonexistent/request", "note": "firmware/"}));
    assert_eq!(other["error"]["code"], "invalid_format", "{other}");
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

/// The hub endpoint follows the build: OTA Upgrade (0x0019) is a server
/// cluster only with the OTA server. A stored endpoint of an image with the
/// other feature set (a 4 MB hub updated from an image with OTA) is
/// registered again (`NWK_ADD_ENDPOINT` replaces an endpoint on the NCP)
/// and replaces the stored record, which the host core replays after an
/// NCP restart: no factory reset.
#[test]
fn a_changed_hub_endpoint_is_registered_again_and_replayed() {
    use zigbee_zrhp::codec::List;
    use zigbee_zrhp::msg::network::NwkAddEndpoint;
    assert_eq!(AppConfig::default().endpoint.in_clusters.contains(&0x0019), cfg!(feature = "ota"));
    let wire = |e: &hub_ncp::store::EndpointRecord| {
        let body = NwkAddEndpoint {
            ep: e.ep,
            profile: e.profile,
            device_id: e.device_id,
            version: e.version,
            in_clusters: List::new(&e.in_clusters),
            out_clusters: List::new(&e.out_clusters),
        };
        hub_ncp::driver::encode_body(&body).unwrap()
    };
    let added = |r: &Rig| -> Vec<Vec<u8>> {
        r.sim.with(|s| s.trace.iter().flatten().filter(|(id, _)| *id == ids::NWK_ADD_ENDPOINT).map(|(_, p)| p.clone()).collect())
    };
    let (with_ota, without) = (crate::app::hub_endpoint(true), crate::app::hub_endpoint(false));
    for endpoint in [&with_ota, &without] {
        assert!(endpoint.out_clusters.contains(&0x0020), "sleepy servers can discover our Poll Control client");
    }
    assert!(with_ota.in_clusters.contains(&0x0019) && !without.in_clusters.contains(&0x0019));
    let r = rig(Store::volatile());
    r.ncp.form(hub_ncp::FormRequest::default()).unwrap();
    let app = App::start(r.ncp.clone(), AppConfig { endpoint: with_ota.clone(), ..cfg() });
    assert!(app.wait(T, |s| s.endpoint_registered));
    assert_eq!(r.ncp.store_state().endpoints.get(&1), Some(&with_ota));
    app.shutdown();

    // The image without OTA on the same store and NCP.
    r.sim.with(|s| s.trace = Some(Vec::new()));
    let app = App::start(r.ncp.clone(), AppConfig { endpoint: without.clone(), ..cfg() });
    assert!(app.wait(T, |s| s.endpoint_registered));
    assert_eq!(added(&r), [wire(&without)]);
    assert_eq!(r.ncp.store_state().endpoints.get(&1), Some(&without));
    // Its start again: nothing to register.
    app.shutdown();
    r.sim.with(|s| s.trace = Some(Vec::new()));
    let app = App::start(r.ncp.clone(), AppConfig { endpoint: without.clone(), ..cfg() });
    assert!(app.wait(T, |s| s.endpoint_registered));
    assert!(added(&r).is_empty());
    // An NCP restart replays the stored endpoint: the new one.
    let resumes = r.ncp.status().resumes;
    r.sim.reboot();
    assert!(r.ncp.wait_status(T, |s| s.resumes > resumes));
    assert_eq!(added(&r), [wire(&without)]);
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

/// Without the OTA server (the 4 MB images): `ota/*` answers
/// `unsupported`, `hub/info` has no `ota`, and a device's Query Next Image
/// takes the engine's generic path as before the server existed: the
/// Default Response it asks for (SUCCESS), no Query Next Image Response.
#[cfg(not(feature = "ota"))]
#[test]
fn without_the_ota_server_ota_requests_are_unsupported_and_queries_get_a_default_response() {
    use std::sync::Mutex;
    let r = rig(Store::volatile());
    let app = App::start(r.ncp.clone(), cfg());
    assert!(app.wait(T, |s| s.endpoint_registered));
    let (sid, rx) = session(&app);
    let info = call(&app, sid, &rx, 1, json!({"type": "hub/info"}));
    assert_eq!(info["success"], true, "{info}");
    assert!(info["result"].get("ota").is_none(), "{info}");
    for (id, ty) in [(2, "ota/status"), (3, "ota/start"), (4, "ota/block_data")] {
        let f = call(&app, sid, &rx, id, json!({"type": ty, "device": "zb:00158d0001a2b3c4"}));
        assert_eq!(f["error"]["code"], "unsupported", "{f}");
    }
    let sent = Arc::new(Mutex::new(Vec::new()));
    let seen = sent.clone();
    r.sim.set_aps_hook(Box::new(move |a: &hub_ncp::sim::SimAps<'_>| {
        if a.cluster == 0x0019 {
            seen.lock().unwrap().push(a.asdu.to_vec());
        }
        Vec::new()
    }));
    join(&r.sim);
    assert!(app.wait(T, |s| s.devices == 1));
    // Query Next Image (cluster-specific, client to server, Default
    // Response wanted, TSN 0x42): field control, manufacturer, image type,
    // file version.
    let mut q = vec![0x01, 0x42, 0x01, 0x00];
    q.extend(0x115Fu16.to_le_bytes());
    q.extend(0x0001u16.to_le_bytes());
    q.extend(0x0000_0010u32.to_le_bytes());
    r.sim.inject_event(ids::EVT_APS_DATA_INDICATION, hub_ncp::sim::indication(0x1234, DEV, 1, 1, 0x0104, 0x0019, &q));
    let t = std::time::Instant::now();
    while sent.lock().unwrap().is_empty() && t.elapsed() < T {
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(200));
    // Global Default Response, server to client, for command 0x01: SUCCESS.
    assert_eq!(*sent.lock().unwrap(), vec![vec![0x18, 0x42, 0x0B, 0x01, 0x00]]);
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

#[test]
fn aps_confirms_are_counted_and_failures_reach_the_engine() {
    let r = rig(Store::volatile());
    r.sim.with(|s| s.undeliverable.push((0x1234, 0xA8)));
    let app = App::start(r.ncp.clone(), cfg());
    assert!(app.wait(T, |s| s.endpoint_registered));
    join(&r.sim);
    // Node_Desc_req (and its immediate retry) fail; the interview goes on
    // to the next steps long before the 8 s response timeout.
    assert!(app.wait(Duration::from_secs(4), |s| s.aps.not_delivered >= 3), "{:?}", app.status().aps);
    assert_eq!(app.status().aps.delivered, 0);
    // Reachable again: a re-interview's requests are confirmed delivered.
    r.sim.with(|s| s.undeliverable.clear());
    let (sid, rx) = session(&app);
    let re = call(&app, sid, &rx, 1, json!({"type": "devices/reinterview", "device": "zb:00158d0001a2b3c4"}));
    assert_eq!(re["success"], true, "{re}");
    assert!(app.wait(T, |s| s.aps.delivered > 0));
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

/// Outcomes that come after the NCP session was lost and is back (ZRHP
/// holds requests across a resume): a request the restarted NCP lost is
/// counted, and the engine goes on.
#[test]
fn outcomes_after_an_ncp_restart_reach_the_engine() {
    let r = rig(Store::volatile());
    r.ncp.form(hub_ncp::FormRequest::default()).unwrap();
    let app = App::start(r.ncp.clone(), cfg());
    assert!(app.wait(T, |s| s.endpoint_registered));
    // The interview's first request is on the wire, unanswered, when the
    // NCP restarts: its outcome is unknown.
    r.sim.with(|s| s.stall = Some(ids::APS_DATA_REQUEST));
    join(&r.sim);
    let t = std::time::Instant::now();
    while !r.sim.state().requests.iter().any(|(id, _)| *id == ids::APS_DATA_REQUEST) {
        assert!(t.elapsed() < T);
        std::thread::sleep(Duration::from_millis(5));
    }
    r.sim.with(|s| s.stall = None);
    let resumes = r.ncp.status().resumes;
    r.sim.reboot();
    assert!(r.ncp.wait_status(T, |s| s.resumes > resumes));
    assert!(app.wait(T, |s| s.aps.failed == 1), "{:?}", app.status().aps);
    // The engine takes new requests and their outcomes after the resume.
    let (sid, rx) = session(&app);
    let re = call(&app, sid, &rx, 1, json!({"type": "devices/reinterview", "device": "zb:00158d0001a2b3c4"}));
    assert_eq!(re["success"], true, "{re}");
    assert!(app.wait(T, |s| s.aps.delivered > 0), "{:?}", app.status().aps);
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

#[test]
fn registry_survives_an_app_restart() {
    let flash: Box<dyn hub_ncp::store::Flash> = Box::new(MemFlash::new(32, 4096));
    let r = rig(Store::open(flash).unwrap());
    let app = App::start(r.ncp.clone(), cfg());
    assert!(app.wait(T, |s| s.endpoint_registered));
    join(&r.sim);
    assert!(app.wait(T, |s| s.devices == 1));
    let (sid, rx) = session(&app);
    let upd = call(&app, sid, &rx, 1, json!({"type": "devices/update", "device": "zb:00158d0001a2b3c4", "name": "Kitchen"}));
    assert_eq!(upd["success"], true, "{upd}");
    // A user definition with its source text for the editor.
    let golden = format!("{}/../zdefc/tests/golden/philips-sml001-motion.cbor", env!("CARGO_MANIFEST_DIR"));
    let cbor = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, std::fs::read(golden).unwrap());
    let text = "zdef: 1\nid: philips/sml001\n# my comment\n";
    let up = call(&app, sid, &rx, 2, json!({"type": "definitions/upload", "cbor": cbor, "source": text, "source_format": "yaml"}));
    assert_eq!(up["success"], true, "{up}");
    // Written within the flush delay (2 s), not only at the sweep 30 s
    // after the start (20 s: room for a loaded machine).
    let t = std::time::Instant::now();
    let written = || r.ncp.with_store(|s| s.kv_get("usrc/philips/sml001").is_some());
    while !written() && t.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(written(), "user definition not written after {:?}", t.elapsed());
    stop(&app);
    let stored = r.ncp.with_store(|s| s.kv_get("dev/zb:00158d0001a2b3c4"));
    let snap = crate::registry::decode(&stored.expect("device persisted")).unwrap();
    assert_eq!(snap.user_name.as_deref(), Some("Kitchen"));

    // A new app on the same store restores the device.
    let app = App::start(r.ncp.clone(), cfg());
    assert!(app.wait(T, |s| s.restored == 1 && s.devices == 1));
    let (sid, rx) = session(&app);
    let dev = call(&app, sid, &rx, 1, json!({"type": "devices/get", "device": "zb:00158d0001a2b3c4"}));
    assert_eq!(dev["result"]["name"], "Kitchen", "{dev}");
    let g = call(&app, sid, &rx, 3, json!({"type": "definitions/get", "definition": "philips/sml001"}));
    assert_eq!((g["result"]["source_text"].as_str(), g["result"]["source_format"].as_str()), (Some(text), Some("yaml")), "{g}");
    // Removal deletes the record.
    let rm = call(&app, sid, &rx, 2, json!({"type": "devices/remove", "device": "zb:00158d0001a2b3c4", "force": true}));
    assert_eq!(rm["success"], true, "{rm}");
    stop(&app);
    assert!(r.ncp.with_store(|s| s.kv_get("dev/zb:00158d0001a2b3c4").is_none()));
    r.ncp.shutdown();
    r.sim.stop();
}

/// Device `i` of a network of plugs (On/Off, metering), as an import
/// brings it.
pub(crate) fn plug(i: u16) -> hub_devices::hub::import::ImportedDevice {
    use hub_devices::fingerprint::{EndpointFp, Fingerprint};
    hub_devices::hub::import::ImportedDevice {
        ieee: DEV + u64::from(i),
        nwk: 0x2000 + i,
        name: Some(format!("Plug {i}")),
        fp: Fingerprint {
            manufacturer_name: Some("zigbee-rs".into()),
            model_id: Some("SIM-PLUG".into()),
            endpoints: vec![EndpointFp { ep: 1, profile: 260, device_id: 81, in_clusters: vec![0, 3, 6, 0x0702, 0x0B04], out_clusters: vec![] }],
            ..Fingerprint::default()
        },
        node_desc: None,
        attrs: vec![],
        partial: false,
    }
}

/// The restore at the start queues no events (nobody hears them; with
/// every device's queued to its end, a hub without PSRAM did not boot).
#[test]
fn restoring_devices_at_the_start_does_not_fill_the_event_queue() {
    use hub_devices::{Hub, HubConfig as EngineConfig, resolve::MemoryCatalog, transport::MockTransport};
    const N: u16 = 12;
    let mut e = Hub::new(MockTransport::default(), EngineConfig::default(), Box::new(MemoryCatalog::default()));
    let mut store = Store::volatile();
    for i in 0..N {
        e.import_device(&plug(i), hub_devices::hub::import::IMPORT_VERIFY, 0).unwrap();
        let id = format!("zb:{:016x}", DEV + u64::from(i));
        let record = crate::registry::encode(&e.snapshot_device(&id).unwrap());
        store.kv_put(&format!("dev/{id}"), &record).unwrap();
    }
    assert!(e.drain_events().len() > 5 * usize::from(N), "their events, if queued");
    let r = rig(store);
    let app = App::start(r.ncp.clone(), cfg());
    assert!(app.wait(T, |s| s.restored == usize::from(N)));
    let peak = app.status().events_peak;
    assert!(peak < usize::from(N), "{peak} events queued at once");
    stop(&app);
    r.ncp.shutdown();
    r.sim.stop();
}

/// A device in the NCP's tables whose stored record cannot be decoded is
/// not imported (a device made then would replace the record within
/// seconds, its name and settings lost), nor replaced by any other device
/// the engine makes; paired again, its new record replaces the kept one.
#[test]
fn a_kept_record_is_not_replaced_by_the_ncp_import() {
    let r = rig(Store::volatile());
    let app = admin_app(&r, None);
    let (sid, rx) = session(&app);
    form(&app, sid, &rx, 17);
    app.shutdown();
    let (key, other) = ("dev/zb:00158d0001a2b3c4", [0xC5, 0xB3, 0xA2, 0x01, 0x00, 0x8D, 0x15, 0x00]);
    let kept = [0xB7, 0x7F, 1];
    r.ncp.with_store(|s| s.kv_put(key, &kept)).unwrap();
    r.sim.with(|s| s.table_devices = vec![(DEV.to_le_bytes(), 0x1234, Some(0x80)), (other, 0x1235, Some(0x80))]);
    let app = admin_app(&r, None);
    assert!(app.wait(T, |s| s.imported == 1 && s.registry_unreadable.0 == 1), "{:?}", app.status().registry_unreadable);
    let stored = |k: &str| r.ncp.with_store(|s| s.kv_get(k));
    let t = std::time::Instant::now();
    while stored("dev/zb:00158d0001a2b3c5").is_none() && t.elapsed() < T {
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(2 * crate::registry::FLUSH_MS));
    assert_eq!(stored(key).as_deref(), Some(&kept[..]), "kept");
    assert_eq!((app.status().devices, app.status().registry_unreadable.0), (1, 1));
    // A secured rejoin while joining is closed is no pairing: the device
    // the engine makes does not replace the record.
    let ev = EvtDeviceJoined { nwk: 0x1234, ieee: Ieee::from_u64(DEV), parent_nwk: 0, join_type: 1, capability: 0x80, decision: 0 };
    r.sim.inject_event(ids::EVT_DEVICE_JOINED, hub_ncp::driver::encode_body(&ev).unwrap());
    assert!(app.wait(T, |s| s.devices == 2));
    std::thread::sleep(Duration::from_millis(2 * crate::registry::FLUSH_MS));
    assert_eq!(stored(key).as_deref(), Some(&kept[..]), "kept through a rejoin");
    assert_eq!(app.status().registry_unreadable.0, 1);
    join(&r.sim);
    assert!(app.wait(T, |s| s.registry_unreadable.0 == 0), "paired again");
    assert!(crate::registry::decode(&stored(key).unwrap()).is_ok(), "replaced");
    app.shutdown();
}

/// A stored device record that cannot be decoded is listed by
/// `hub/system`; `devices/remove` says it is stored but not loaded, and
/// with `force` deletes it with its last values.
#[test]
fn an_undecodable_record_is_listed_and_removed_with_force() {
    let r = rig(Store::volatile());
    let app = admin_app(&r, None);
    let (sid, rx) = session(&app);
    form(&app, sid, &rx, 17);
    app.shutdown();
    let (id, key, st) = ("zb:00158d0001a2b3c5", "dev/zb:00158d0001a2b3c5", "st/zb:00158d0001a2b3c5");
    r.ncp.with_store(|s| s.kv_put(key, &[0xB7, 0x7F, 1]).and_then(|()| s.kv_put(st, b"{}"))).unwrap();
    let app = admin_app(&r, None);
    assert!(app.wait(T, |s| s.registry_unreadable.0 == 1), "{:?}", app.status().registry_unreadable);
    let (sid, rx) = session(&app);
    let sys = ok(&call(&app, sid, &rx, 1, json!({"type": "hub/system"}))).clone();
    let listed = &sys["app"]["registry_unreadable_keys"];
    assert_eq!((&sys["app"]["registry_unreadable"], &listed[0][0], listed.as_array().map(Vec::len)), (&json!(1), &json!(key), Some(1)), "{sys}");
    assert!(listed[0][1].as_str().is_some_and(|e| !e.is_empty()), "{listed}");
    let rm = call(&app, sid, &rx, 2, json!({"type": "devices/remove", "device": id}));
    assert_eq!(err_code(&rm), "not_found");
    assert!(rm.to_string().contains("force"), "{rm}");
    let none = call(&app, sid, &rx, 3, json!({"type": "devices/remove", "device": "zb:00158d0001a2b3c6", "force": true}));
    assert_eq!(err_code(&none), "not_found", "the engine's answer");
    let rm = call(&app, sid, &rx, 4, json!({"type": "devices/remove", "device": id, "force": true}));
    assert_eq!(ok(&rm)["status"], "removed");
    assert_eq!(r.ncp.with_store(|s| (s.kv_get(key), s.kv_get(st))), (None, None));
    assert!(app.wait(T, |s| s.registry_unreadable.0 == 0));
    let sys = ok(&call(&app, sid, &rx, 5, json!({"type": "hub/system"}))).clone();
    assert_eq!(sys["app"]["registry_unreadable_keys"], json!([]));
    app.shutdown();
}

/// A console's `api <json>` ([`crate::local::Local::stream`]): a list
/// result comes in pieces of at most 1 KiB (never whole in RAM), together
/// one result frame; a stuck device goes with `devices/remove` `force`;
/// what is not a request is refused.
#[test]
fn a_consoles_api_line_streams_its_result() {
    let r = rig(Store::volatile());
    let app = admin_app(&r, None);
    let (sid, rx) = session(&app);
    form(&app, sid, &rx, 17);
    app.shutdown();
    r.sim.with(|s| s.table_devices = (0..12u64).map(|i| ((DEV + i).to_le_bytes(), 0x1000 + i as u16, Some(0x80))).collect());
    let app = admin_app(&r, None);
    assert!(app.wait(T, |s| s.devices == 12), "{}", app.status().devices);
    let mut l = crate::local::Local::open(&app).unwrap();
    let mut pieces = Vec::new();
    l.stream(r#"{"type": "devices/list"}"#, T, &mut |t| pieces.push(t.to_string())).unwrap();
    assert!(pieces.len() > 1 && pieces.iter().all(|p| p.len() <= 1024), "{:?}", pieces.iter().map(String::len).collect::<Vec<_>>());
    let list: J = serde_json::from_str(&pieces.concat()).unwrap();
    assert_eq!((&list["type"], &list["success"], list["result"].as_array().map(Vec::len)), (&json!("result"), &json!(true), Some(12)));
    let mut out = String::new();
    let rm = json!({"type": "devices/remove", "device": format!("zb:{DEV:016x}"), "force": true});
    l.stream(&rm.to_string(), T, &mut |t| out.push_str(t)).unwrap();
    assert_eq!(serde_json::from_str::<J>(&out).unwrap()["result"]["status"], "removed", "{out}");
    assert!(app.wait(T, |s| s.devices == 11));
    let deep = "[".repeat(100);
    for bad in ["devices/list", "[1]", r#"{"device": "x"}"#, &deep] {
        assert!(l.stream(bad, T, &mut |t| panic!("{t}")).is_err(), "{bad}");
    }
    drop(l);
    app.shutdown();
}

/// A device imported from the NCP's tables while the records were another
/// backend's (not stored: the records are read-only) belongs to the network
/// it was imported from: `network/reset` drops it with that network, and
/// the hub does not interview it on the new one (#303).
#[test]
fn a_reset_drops_the_devices_imported_from_the_replaced_network() {
    use hub_coord::{BackendKind, OwnerTag};
    use hub_store::OWNER_KEY;
    let r = rig(Store::volatile());
    let app = admin_app(&r, None);
    let (sid, rx) = session(&app);
    form(&app, sid, &rx, 17);
    app.shutdown();
    // The records became an EZSP stick's (its network/adopt), the radio
    // switched back: the NCP still lists a child.
    r.ncp.with_store(|s| s.kv_put(OWNER_KEY, OwnerTag::new(BackendKind::Ezsp, None).encode().as_bytes())).unwrap();
    r.sim.with(|s| s.table_devices = vec![(DEV.to_le_bytes(), 0x4C21, Some(0x80))]);
    let resumes = r.ncp.status().resumes;
    r.sim.reboot();
    assert!(r.ncp.wait_status(T, |s| s.resumes > resumes));
    let app = admin_app(&r, None);
    assert!(app.wait(T, |s| s.imported == 1 && s.devices == 1), "{:?}", app.status());
    let (sid, rx) = session(&app);
    let info = call(&app, sid, &rx, 1, json!({"type": "network/info"}));
    assert_eq!(ok(&info)["registry"]["state"], "foreign", "{info}");
    let zdo_to_old = |from: usize| {
        r.sim.state().aps[from..].iter().any(|p| {
            let req: zigbee_zrhp::msg::data::ApsDataRequest =
                zigbee_zrhp::codec::Wire::read(&mut zigbee_zrhp::codec::Reader::new(p)).unwrap();
            req.profile == 0 && p.windows(2).any(|w| w == 0x4C21u16.to_le_bytes())
        })
    };
    ok(&call(&app, sid, &rx, 2, json!({"type": "network/reset", "confirm": "RESET", "skip_backup": true, "channel": 20})));
    let after = r.sim.state().aps.len();
    let gone = app.wait(T, |s| s.devices == 0);
    let list = call(&app, sid, &rx, 3, json!({"type": "devices/list"}));
    assert!(gone, "the replaced network's device is dropped: {list}");
    std::thread::sleep(Duration::from_millis(1500));
    assert!(!zdo_to_old(after), "nothing is sent to the replaced network's address");
    assert_eq!(app.status().devices, 0);
    app.shutdown();
}

#[test]
fn devices_joined_before_the_hub_are_imported_from_the_ncp() {
    let r = rig(Store::volatile());
    // Joined before this hub adopted the network: only the NCP's DEVICE
    // table knows it (DIAG_GET_CHILDREN/NEIGHBORS unsupported, as on the
    // master NCP image).
    r.sim.with(|s| s.table_devices = vec![(DEV.to_le_bytes(), 0x4C21, Some(0x80))]);
    let app = App::start(r.ncp.clone(), cfg());
    assert!(app.wait(T, |s| s.imported == 1 && s.devices == 1), "{:?}", app.status());
    let (sid, rx) = session(&app);
    let dev = call(&app, sid, &rx, 1, json!({"type": "devices/get", "device": "zb:00158d0001a2b3c4"}));
    assert_eq!(dev["success"], true, "{dev}");
    let node_desc_to_child = |aps: &Vec<Vec<u8>>| {
        aps.iter().any(|p| {
            let req: zigbee_zrhp::msg::data::ApsDataRequest =
                zigbee_zrhp::codec::Wire::read(&mut zigbee_zrhp::codec::Reader::new(p)).unwrap();
            req.profile == 0 && req.cluster == 0x0002 && p.windows(2).any(|w| w == 0x4C21u16.to_le_bytes())
        })
    };
    let t = std::time::Instant::now();
    while !node_desc_to_child(&r.sim.state().aps) && t.elapsed() < T {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(node_desc_to_child(&r.sim.state().aps), "the imported device is interviewed");
    // An NCP reboot (new session) does not import it twice.
    r.sim.reboot();
    assert!(r.ncp.wait_status(T, |s| s.resumes >= 2));
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(app.status().imported, 1);
    assert_eq!(app.status().devices, 1);
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

/// A sink that, like esp_http_server's detached sender, can only deliver
/// once the connecting thread is free again.
struct NeedsCallerFree(Arc<std::sync::atomic::AtomicBool>, mpsc::Sender<bool>);

impl crate::SessionSink for NeedsCallerFree {
    fn send(&mut self, _text: &str) -> bool {
        let t = std::time::Instant::now();
        while !self.0.load(Ordering::SeqCst) && t.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(5));
        }
        let free = self.0.load(Ordering::SeqCst);
        let _ = self.1.send(free);
        free
    }
}

#[test]
fn connect_returns_before_the_hello_is_sent() {
    let r = rig(Store::volatile());
    let app = App::start(r.ncp.clone(), cfg());
    let returned = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (tx, rx) = mpsc::channel();
    let sid = app.connect(Box::new(NeedsCallerFree(returned.clone(), tx)));
    returned.store(true, Ordering::SeqCst);
    assert!(sid.is_some());
    assert_eq!(rx.recv_timeout(T), Ok(true), "the hello waited for connect() to return");
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

#[test]
fn network_info_and_permit_join_events() {
    let r = rig(Store::volatile());
    r.ncp.form(hub_ncp::FormRequest::default()).unwrap();
    let app = App::start(r.ncp.clone(), cfg());
    assert!(app.wait(T, |s| s.endpoint_registered));
    let (sid, rx) = session(&app);
    let info = call(&app, sid, &rx, 1, json!({"type": "network/info"}));
    assert_eq!(info["success"], true, "{info}");
    let n = &info["result"];
    assert_eq!(n["state"], "up");
    assert_eq!(n["ownership"], "owned");
    assert_eq!(n["pan_id"], r.sim.state().pan_id);
    assert_eq!(n["channel"], r.sim.state().channel);
    assert!(n["ncp"]["fw"].is_string() && n["ncp"]["ieee"].as_str().map(str::len) == Some(16), "{n}");
    assert_eq!(n["permit_join_s"], 0);

    let sub = call(&app, sid, &rx, 2, json!({"type": "subscribe", "topics": ["network"]}));
    assert_eq!(sub["success"], true);
    let opened = std::time::Instant::now();
    let mut seen = Vec::new();
    let pj = call_seeing(&app, sid, &rx, 3, json!({"type": "network/permit_join", "duration_s": 60}), &mut seen);
    assert_eq!(pj["success"], true, "{pj}");
    let ev = permit_events(&rx, seen, |e| !e.is_empty());
    assert!(ev.len() == 1 && counting_down(ev[0], 60, opened), "{ev:?}");
    let info = call(&app, sid, &rx, 4, json!({"type": "network/info"}));
    let left = info["result"]["permit_join_s"].as_u64().unwrap();
    assert!(counting_down(left, 60, opened), "{left}");
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

/// `network/info` until `ok` holds for it.
fn info_until(app: &App, sid: u64, rx: &Receiver<String>, ok: impl Fn(&J) -> bool) -> J {
    let t = std::time::Instant::now();
    let mut id = 1000;
    loop {
        id += 1;
        let i = call(app, sid, rx, id, json!({"type": "network/info"}));
        if ok(&i["result"]) {
            return i["result"].clone();
        }
        assert!(t.elapsed() < T, "{i}");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[test]
fn permit_join_without_a_network_says_why_and_what_to_do() {
    let r = rig(Store::volatile());
    let app = App::start(r.ncp.clone(), cfg());
    let (sid, rx) = session(&app);
    info_until(&app, sid, &rx, |n| n["ownership"] == "no_network");
    let pj = call(&app, sid, &rx, 1, json!({"type": "network/permit_join", "duration_s": 60}));
    let e = &pj["error"];
    assert_eq!((&e["code"], &e["reason"]), (&json!("network_not_up"), &json!("no_network")), "{pj}");
    assert_eq!(e["message"], "there is no Zigbee network yet");
    assert!(e["hint"].as_str().unwrap().contains("Create network"), "{pj}");
    assert!(r.sim.state().requests.iter().all(|(id, _)| *id != ids::NWK_PERMIT_JOIN), "nothing sent");
    // Closing still goes to the NCP.
    let pj = call(&app, sid, &rx, 2, json!({"type": "network/permit_join", "duration_s": 0}));
    assert_eq!(pj["success"], true, "{pj}");
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

/// The NCP finds its network not up when the hub's facts said it was: the
/// error says so instead of a raw status.
#[test]
fn permit_join_refused_by_the_ncp_as_not_up_is_network_not_up() {
    let r = rig(Store::volatile());
    r.ncp.form(hub_ncp::FormRequest::default()).unwrap();
    let app = App::start(r.ncp.clone(), cfg());
    assert!(app.wait(T, |s| s.endpoint_registered));
    let (sid, rx) = session(&app);
    // NWK_PERMIT_JOIN answered INVALID_STATE (before: "busy", "ZRHP status 0x05").
    r.sim.with(|s| s.refusals.push((ids::NWK_PERMIT_JOIN, zigbee_zrhp::types::Status::InvalidState)));
    let pj = call(&app, sid, &rx, 1, json!({"type": "network/permit_join", "duration_s": 60}));
    let e = &pj["error"];
    assert_eq!((&e["code"], &e["reason"]), (&json!("network_not_up"), &json!("not_up")), "{pj}");
    assert_eq!(e["message"], "the radio says the Zigbee network is not up");
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

/// A 4 MB NCP image on a 2 MB H2: `network/info.fault`, and every request
/// that needs the network says so, with the image to install.
#[test]
fn a_layout_mismatch_radio_is_reported_and_refuses_with_its_fix() {
    let r = rig_with(Store::volatile(), |s| s.with(|s| s.layout_mismatch = true));
    let app = App::start(r.ncp.clone(), cfg());
    let (sid, rx) = session(&app);
    let n = info_until(&app, sid, &rx, |n| n["fault"].is_object());
    let f = &n["fault"];
    assert_eq!((&f["code"], &f["flash_kib"]), (&json!("ncp_layout_mismatch"), &json!(2048)), "{n}");
    assert!(f["message"].as_str().unwrap().contains("built for a 4 MB chip but this radio has 2 MB"), "{n}");
    assert!(f["hint"].as_str().unwrap().contains("Settings › Zigbee radio firmware"), "{n}");
    for (i, req) in [
        json!({"type": "network/permit_join", "duration_s": 60}),
        json!({"type": "network/form"}),
        json!({"type": "network/reset", "confirm": "RESET"}),
    ]
    .into_iter()
    .enumerate()
    {
        let a = call(&app, sid, &rx, 10 + i as u64, req.clone());
        assert_eq!(a["error"]["code"], "ncp_layout_mismatch", "{req}: {a}");
        assert_eq!(a["error"]["hint"], f["hint"], "{a}");
    }
    assert_eq!(r.ncp.store_state().network, None, "nothing stored");
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

/// A radio whose stack keeps failing: `network/info` `stack` warns, then
/// counts its restart, each told by an event; the diagnostics have it too.
#[test]
fn a_radio_whose_stack_keeps_failing_is_shown_and_its_restart_counted() {
    let r = rig(Store::volatile());
    r.ncp.form(hub_ncp::FormRequest::default()).unwrap();
    let app = App::start(r.ncp.clone(), cfg());
    assert!(app.wait(T, |s| s.endpoint_registered));
    let (sid, rx) = session(&app);
    assert!(info_until(&app, sid, &rx, |_| true).get("stack").is_none());
    let (other, events) = session(&app);
    ok(&call(&app, other, &events, 1, json!({"type": "subscribe", "topics": ["network"]})));
    let told = || {
        let t0 = std::time::Instant::now();
        while t0.elapsed() < T {
            let f: J = serde_json::from_str(&events.recv_timeout(T).unwrap()).unwrap();
            if f["event"]["reason"] == "stack_health" {
                return;
            }
        }
        panic!("no event");
    };
    r.sim.stack_failing(1234, 50_000);
    told();
    let n = info_until(&app, sid, &rx, |n| n["stack"]["failing"].is_object());
    let s = &n["stack"];
    assert_eq!((&s["restarts"], &s["last_restart_s"], &s["failing"]["failures"]), (&json!(0), &J::Null, &json!(1234)), "{n}");
    let text = s["failing"]["message"].as_str().unwrap();
    assert!(text.starts_with("the radio's stack keeps failing for 1") && text.ends_with(" s, the network stays"), "{text}");
    r.sim.stack_fatal(6000);
    told();
    r.sim.reboot();
    let n = info_until(&app, sid, &rx, |n| n["stack"]["failing"].is_null() && n["state"] == "up");
    assert_eq!((&n["stack"]["restarts"], &n["fault"]), (&json!(1), &J::Null), "{n}");
    assert!(n["stack"]["last_restart_s"].is_u64() && n["stack"]["previous_restart_s"].is_null(), "{n}");
    let d = call(&app, sid, &rx, 900, json!({"type": "network/diagnostics"}));
    assert_eq!(ok(&d)["stack"]["restarts"], 1, "{d}");
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

#[test]
fn refused_control_requests_answer_as_before() {
    let r = rig(Store::volatile());
    r.ncp.form(hub_ncp::FormRequest::default()).unwrap();
    r.sim.with(|s| s.unsupported.extend([ids::GP_SINK_CONFIG, ids::NWK_PERMIT_JOIN]));
    let app = App::start(r.ncp.clone(), cfg());
    assert!(app.wait(T, |s| s.endpoint_registered));
    let (sid, rx) = session(&app);
    // The result follows the NCP's answer: the code as before, its status in words.
    let c = call(&app, sid, &rx, 1, json!({"type": "gp/commissioning/open", "duration_s": 60}));
    assert_eq!(c["error"], json!({"code": "busy", "message": "the radio refused: not supported by this NCP firmware (ZRHP status 0x04)"}), "{c}");
    // The settings are the hub's: kept, and written again until they are taken.
    let c = call(&app, sid, &rx, 2, json!({"type": "gp/config", "security_level": 1}));
    assert_eq!((&c["result"]["security_level"], &c["result"]["applied"]), (&json!(1), &json!(false)), "{c}");
    // An automation's request action has its result in place.
    let rule = json!({"id": "pj", "actions": [{"type": "request", "request": {"type": "network/permit_join", "duration_s": 30}}]});
    let c = call(&app, sid, &rx, 3, json!({"type": "automations/create", "rule": rule}));
    assert_eq!(c["success"], true, "{c}");
    let c = call(&app, sid, &rx, 4, json!({"type": "automations/run", "automation": "pj"}));
    let a = &c["result"]["trace"]["actions"][0];
    assert_eq!(a["result"], "error", "{c}");
    assert_eq!(a["error"], json!({"code": "busy", "message": "the radio refused: not supported by this NCP firmware (ZRHP status 0x04)"}), "{c}");
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

/// The NCP never answers `GP_SINK_COMMISSIONING`: meanwhile the app answers API
/// requests at once, and the GP request ends as it always did, without an
/// answer after the 10 s call timeout.
#[test]
fn api_answers_while_the_ncp_stalls_a_control_request() {
    let r = rig(Store::volatile());
    r.ncp.form(hub_ncp::FormRequest::default()).unwrap();
    let app = App::start(r.ncp.clone(), cfg());
    assert!(app.wait(T, |s| s.endpoint_registered));
    let (sid, rx) = session(&app);
    r.sim.with(|s| s.stall = Some(ids::GP_SINK_COMMISSIONING));
    let t0 = std::time::Instant::now();
    app.text(sid, json!({"type": "gp/commissioning/open", "duration_s": 60, "id": 1}).to_string());
    while !r.sim.state().requests.iter().any(|(id, _)| *id == ids::GP_SINK_COMMISSIONING) {
        assert!(t0.elapsed() < T);
        std::thread::sleep(Duration::from_millis(5));
    }
    for (id, ty) in [(2, "devices/list"), (3, "network/info"), (4, "groups/list"), (5, "gp/config/get")] {
        let t = std::time::Instant::now();
        let f = call(&app, sid, &rx, id, json!({"type": ty}));
        assert_eq!(f["success"], true, "{f}");
        assert!(t.elapsed() < Duration::from_millis(500), "{ty} answered after {:?}", t.elapsed());
    }
    assert!(t0.elapsed() < Duration::from_secs(5));
    let gp = loop {
        let f: J = serde_json::from_str(&rx.recv_timeout(Duration::from_secs(15)).unwrap()).unwrap();
        if f["type"] == "result" && f["id"] == 1 {
            break f;
        }
    };
    assert!(t0.elapsed() >= Duration::from_secs(10), "{:?}", t0.elapsed());
    assert_eq!(gp["error"], json!({"code": "busy", "message": "NCP link down"}), "{gp}");
    let c = call(&app, sid, &rx, 6, json!({"type": "gp/commissioning/status"}));
    assert_eq!(c["result"]["open"], false, "{c}");
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

#[test]
fn automation_group_delete_is_done_before_the_next_action() {
    let r = rig(Store::volatile());
    r.ncp.form(hub_ncp::FormRequest::default()).unwrap();
    let app = App::start(r.ncp.clone(), cfg());
    assert!(app.wait(T, |s| s.endpoint_registered));
    let (sid, rx) = session(&app);
    let c = call(&app, sid, &rx, 1, json!({"type": "groups/create", "name": "a", "group": 5}));
    assert_eq!(c["result"]["hub_member"], true, "{c}");
    // The ID is free again for the next action.
    let rule = json!({"id": "re", "actions": [
        {"type": "request", "request": {"type": "groups/delete", "group": 5}},
        {"type": "request", "request": {"type": "groups/create", "name": "b", "group": 5}},
    ]});
    let c = call(&app, sid, &rx, 2, json!({"type": "automations/create", "rule": rule}));
    assert_eq!(c["success"], true, "{c}");
    let c = call(&app, sid, &rx, 3, json!({"type": "automations/run", "automation": "re"}));
    let t = &c["result"]["trace"];
    assert_eq!(t["actions"][0]["result"], "ok", "{c}");
    assert_eq!(t["actions"][1]["result"], "ok", "{c}");
    let c = call(&app, sid, &rx, 4, json!({"type": "groups/list"}));
    let groups = c["result"].as_array().unwrap();
    assert_eq!(groups.len(), 1, "{c}");
    assert_eq!((groups[0]["id"].as_u64(), groups[0]["name"].as_str()), (Some(5), Some("b")), "{c}");
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

/// A command action's result comes after its run (the delivery): it
/// reaches the trace, also through the event loop's frames.
#[test]
fn automation_command_results_reach_the_trace() {
    use crate::tests_baseline::{Air, PLUG, PLUG_NWK, plug};
    let r = rig_with(Store::volatile(), |sim| {
        sim.with(|s| {
            s.trace = Some(Vec::new());
            s.table_devices = vec![(PLUG.to_le_bytes(), PLUG_NWK, None)];
        })
    });
    r.ncp.form(hub_ncp::FormRequest::default()).unwrap();
    let devs = Arc::new(std::sync::Mutex::new(vec![plug()]));
    let _air = Air::start(&r.sim, devs.clone());
    let app = App::start(r.ncp.clone(), cfg());
    let (sid, rx) = session(&app);
    let id = format!("zb:{PLUG:016x}");
    let t = std::time::Instant::now();
    while call(&app, sid, &rx, 1, json!({"type": "devices/get", "device": id}))["result"]["interview"] != "complete" {
        assert!(t.elapsed() < T, "interview of {id}");
        std::thread::sleep(Duration::from_millis(20));
    }
    let rule = json!({"id": "c", "actions": [{"type": "command", "uid": format!("{id}:1:switch"), "command": "toggle"}]});
    assert_eq!(call(&app, sid, &rx, 2, json!({"type": "automations/create", "rule": rule}))["success"], true);
    let mut n = 10;
    let mut last_trace = |want: &str| {
        let t = std::time::Instant::now();
        loop {
            n += 1;
            let c = call(&app, sid, &rx, n, json!({"type": "automations/traces", "automation": "c"}));
            let trace = c["result"][0].clone();
            if trace["actions"][0]["result"] == want || t.elapsed() > T {
                return trace;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    call(&app, sid, &rx, 3, json!({"type": "automations/run", "automation": "c"}));
    let trace = last_trace("ok");
    assert_eq!((trace["actions"][0]["result"].as_str(), trace["result"].as_str()), (Some("ok"), Some("done")), "{trace}");
    // Gone (not delivered, no answer): the action and the run end in an
    // error.
    devs.lock().unwrap().clear();
    r.sim.with(|s| s.undeliverable.push((PLUG_NWK, 0xA8)));
    call(&app, sid, &rx, 4, json!({"type": "automations/run", "automation": "c"}));
    let trace = last_trace("error");
    assert_eq!((trace["actions"][0]["result"].as_str(), trace["result"].as_str()), (Some("error"), Some("error")), "{trace}");
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

/// The `remaining_s` of the `permit_join` events among `frames` (those
/// that came before a result, [`call_seeing`]), then of those from `rx`
/// until `until` holds of them.
fn permit_events(rx: &Receiver<String>, frames: Vec<J>, until: impl Fn(&[u64]) -> bool) -> Vec<u64> {
    let remaining = |f: &J| (f["type"] == "event" && f["event"]["topic"] == "permit_join").then(|| f["event"]["remaining_s"].as_u64().unwrap());
    let mut seen: Vec<u64> = frames.iter().filter_map(remaining).collect();
    let t = std::time::Instant::now();
    while !until(&seen) && t.elapsed() < T {
        let Ok(f) = rx.recv_timeout(Duration::from_millis(100)) else {
            continue;
        };
        seen.extend(remaining(&serde_json::from_str(&f).unwrap()));
    }
    seen
}

/// `left` of a window of `secs` opened at `opened` (its seconds rounded
/// up): at most `secs`, and at most as much less as has passed since,
/// however slow the machine.
fn counting_down(left: u64, secs: u64, opened: std::time::Instant) -> bool {
    left <= secs && left + opened.elapsed().as_secs() + 1 >= secs
}

#[test]
fn permit_join_events_without_ncp_reports() {
    let r = rig(Store::volatile());
    // Like the zigbee-rs NCP image: no EVT_PERMIT_JOIN_STATE at all.
    r.sim.with(|s| s.silent_permit_join = true);
    r.ncp.form(hub_ncp::FormRequest::default()).unwrap();
    let app = App::start(r.ncp.clone(), cfg());
    assert!(app.wait(T, |s| s.endpoint_registered));
    let (sid, rx) = session(&app);
    call(&app, sid, &rx, 1, json!({"type": "subscribe", "topics": ["network"]}));
    // The events of each window (they may come before the request's
    // result).
    let open = |id: u64, secs: u64, until: &dyn Fn(&[u64]) -> bool| {
        let (opened, mut seen) = (std::time::Instant::now(), Vec::new());
        let pj = call_seeing(&app, sid, &rx, id, json!({"type": "network/permit_join", "duration_s": secs}), &mut seen);
        assert_eq!(pj["success"], true, "{pj}");
        let e = permit_events(&rx, seen, until);
        assert!(!e.is_empty() && counting_down(e[0], secs, opened), "{secs} s: {e:?}");
        e
    };
    // Opened from the API: one event, then one at expiry (no countdown).
    let e = open(2, 2, &|e| e.last() == Some(&0));
    assert_eq!((e.len(), e.last()), (2, Some(&0)), "{e:?}");
    // Re-opened while open.
    assert_eq!(open(3, 30, &|e| !e.is_empty()).len(), 1);
    assert_eq!(open(4, 60, &|e| !e.is_empty()).len(), 1);
    // Closed by the NCP (its event, e.g. another commissioning tool).
    let close = zigbee_zrhp::msg::network::EvtPermitJoinState { remaining_s: 0 };
    r.sim.inject_event(ids::EVT_PERMIT_JOIN_STATE, hub_ncp::driver::encode_body(&close).unwrap());
    assert_eq!(permit_events(&rx, Vec::new(), |e| !e.is_empty()), [0]);
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

/// A WebSocket-like sink that takes messages in pieces; `busy` stands for
/// bytes the socket has not sent yet.
struct PieceSink {
    tx: mpsc::Sender<(String, Option<(bool, bool)>)>,
    busy: Arc<std::sync::atomic::AtomicUsize>,
    held: usize,
    closed: Arc<AtomicBool>,
}

impl crate::SessionSink for PieceSink {
    fn send(&mut self, text: &str) -> bool {
        self.tx.send((text.to_string(), None)).is_ok()
    }
    fn pieces(&self) -> Option<crate::Pieces> {
        Some(crate::Pieces { size: 16, backlog: 0, held: self.held })
    }
    fn backlog(&self) -> usize {
        self.busy.load(Ordering::SeqCst)
    }
    fn send_piece(&mut self, text: String, first: bool, last: bool) -> bool {
        self.tx.send((text, Some((first, last)))).is_ok()
    }
    fn close(&mut self) {
        self.closed.store(true, Ordering::SeqCst);
    }
}

/// What was loaded together is told only with memory to spare; when that
/// stays short, the clients are dropped and the hub goes on.
#[test]
fn a_load_is_told_with_memory_to_spare() {
    let r = rig(Store::volatile());
    let p = Arc::new(TestPlatform::default());
    let free = |n: usize| *p.heap.lock().unwrap() = Some((n, n));
    free(1_000_000);
    let app = App::start(r.ncp.clone(), AppConfig { platform: Some(p.clone()), load_min_free: Some(900_000), ..cfg() });
    assert!(app.wait(T, |s| s.endpoint_registered && s.session_up));
    let (sid, rx) = session(&app);
    let (tx, client) = mpsc::channel();
    let closed = Arc::new(AtomicBool::new(false));
    let c = app.connect(Box::new(PieceSink { tx, busy: Arc::default(), held: 64 * 1024, closed: closed.clone() })).unwrap();
    app.text(c, json!({"type": "auth", "token": "secret"}).to_string());
    app.text(c, json!({"id": 1, "type": "subscribe", "topics": ["devices"]}).to_string());
    let added = |ms: u64| {
        let end = std::time::Instant::now() + Duration::from_millis(ms);
        let mut n = 0;
        while let Ok(f) = client.recv_timeout(end.saturating_duration_since(std::time::Instant::now())) {
            n += usize::from(f.0.contains("\"device_added\""));
        }
        n
    };
    added(500);
    free(500_000);
    let list = |from: u16| (from..from + 3).map(|i| import_entry(i, "SIM-PLUG", 1)).collect::<Vec<_>>();
    ok(&import(&app, sid, &rx, 1, "a1", list(0), json!({})));
    assert_eq!(added(500), 0);
    free(1_000_000);
    assert_eq!(added(500), 3);
    // Nor is a device resolved again for an attribute it shows (On/Off's
    // power-on behaviour, reported).
    free(500_000);
    let ind = zigbee_zrhp::msg::data::EvtApsDataIndication {
        dst_mode: 0x02,
        dst: 0,
        dst_ep: 1,
        src_nwk: 0x2000,
        src_ieee: Ieee::from_u64(DEV),
        src_ep: 1,
        profile: 0x0104,
        cluster: 6,
        flags: zigbee_zrhp::msg::data::indication_flags::SRC_IEEE_VALID,
        lqi: 177,
        rssi: -61,
        last_hop_nwk: 0x2000,
        aps_counter: 1,
        key_source: 0,
        rx_time_ms: 5,
        asdu: zigbee_zrhp::codec::Bytes16(&[0x18, 0x01, 0x0A, 0x03, 0x40, 0x30, 0xFF]),
    };
    r.sim.inject_event(ids::EVT_APS_DATA_INDICATION, hub_ncp::driver::encode_body(&ind).unwrap());
    let known = || call(&app, sid, &rx, 9, json!({"type": "devices/get", "device": "zb:00158d0001a2b3c4"})).to_string();
    let end = std::time::Instant::now() + T;
    while !known().contains("177") {
        assert!(std::time::Instant::now() < end, "{}", known());
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!known().contains("power_on_behavior"));
    free(1_000_000);
    while !known().contains("power_on_behavior") {
        assert!(std::time::Instant::now() < end, "{}", known());
        std::thread::sleep(Duration::from_millis(20));
    }
    let rule = |id: &str, dev: &str, op: &str| json!({"id": id, "triggers": [{"type": "state", "uid": format!("zb:00158d0001a2b3c{dev}:1:switch"), "op": op}], "actions": [{"type": "notify", "message": "x"}]});
    for (i, id, dev, op) in [(20, "reported", "7", "reported"), (21, "changed", "7", "changed"), (23, "known", "4", "reported")] {
        ok(&call(&app, sid, &rx, i, json!({"type": "automations/create", "rule": rule(id, dev, op)})));
    }
    let runs = || {
        let l = call(&app, sid, &rx, 22, json!({"type": "automations/list"}));
        let of = |id: &str| l["result"]["rules"].as_array().unwrap().iter().find(|r| r["id"] == id).unwrap()["runs"].as_u64().unwrap();
        (of("reported"), of("changed"), of("known"))
    };
    free(500_000);
    ok(&import(&app, sid, &rx, 2, "a1", list(3), json!({})));
    // Automations do not wait for the clients: each report of a device not
    // told of yet, the repeated one and the way there and back; and one of
    // a device they know.
    for (i, (dev, on)) in [(3, 1u8), (3, 1), (3, 0), (3, 1), (0, 1)].into_iter().enumerate() {
        let mut ind = ind.clone();
        (ind.src_nwk, ind.last_hop_nwk, ind.src_ieee) = (0x2000 + dev, 0x2000 + dev, Ieee::from_u64(DEV + u64::from(dev)));
        ind.aps_counter = 10 + i as u8;
        let asdu = [0x18, 0x10 + i as u8, 0x0A, 0, 0, 0x10, on];
        ind.asdu = zigbee_zrhp::codec::Bytes16(&asdu);
        r.sim.inject_event(ids::EVT_APS_DATA_INDICATION, hub_ncp::driver::encode_body(&ind).unwrap());
    }
    let begun = std::time::Instant::now();
    while runs() != (4, 2, 1) {
        assert!(begun.elapsed() < Duration::from_secs(3), "{:?}", runs());
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(app.status().telling && added(0) == 0);
    assert!(app.wait(T, |s| !s.telling));
    assert_eq!(runs(), (4, 2, 1), "once");
    assert!(closed.load(Ordering::SeqCst) && added(100) == 0);
    ok(&call(&app, sid, &rx, 3, json!({"type": "devices/list"})));
    stop(&app);
    r.ncp.shutdown();
    r.sim.stop();
}

#[test]
fn snapshot_waits_for_the_sink_and_later_frames_wait_for_the_snapshot() {
    let r = rig(Store::volatile());
    let app = App::start(r.ncp.clone(), cfg());
    // Started: its own events (`hub_updated`, `network_state`) come before
    // the subscription, not between it and the request below.
    assert!(app.wait(T, |s| s.endpoint_registered && s.session_up));
    let (tx, rx) = mpsc::channel();
    let busy = Arc::new(std::sync::atomic::AtomicUsize::new(1));
    let sid = app.connect(Box::new(PieceSink { tx, busy: busy.clone(), held: 64 * 1024, closed: Arc::default() })).unwrap();
    let next = || rx.recv_timeout(T).unwrap();
    assert!(next().0.contains("auth_required"));
    app.text(sid, json!({"type": "auth", "token": "secret"}).to_string());
    assert!(next().0.contains("auth_ok"));
    app.text(sid, json!({"id": 1, "type": "subscribe", "topics": ["devices", "entities", "network"]}).to_string());
    let ok: J = serde_json::from_str(&next().0).unwrap();
    assert_eq!((ok["id"].clone(), ok["success"].clone()), (json!(1), json!(true)));
    app.text(sid, json!({"id": 2, "type": "hub/info"}).to_string());
    // The socket is busy: neither a piece nor the later result goes.
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
    busy.store(0, Ordering::SeqCst);
    let mut text = String::new();
    let mut pieces = 0;
    loop {
        let (piece, flags) = next();
        let (first, last) = flags.expect("a whole frame between the pieces of the snapshot");
        assert_eq!(first, pieces == 0);
        text.push_str(&piece);
        pieces += 1;
        if last {
            break;
        }
    }
    assert!(pieces > 2, "{pieces} pieces");
    let snap: J = serde_json::from_str(&text).unwrap();
    assert_eq!(snap["event"]["topic"], "snapshot");
    // Whole frames after the snapshot: events of the subscription that
    // came meanwhile, then the result.
    let info = loop {
        let (f, flags) = next();
        assert!(flags.is_none());
        let f: J = serde_json::from_str(&f).unwrap();
        if f["type"] != "event" {
            break f;
        }
    };
    assert_eq!(info["id"], 2);
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

/// `automations/list` and `automations/traces` go to such a sink piece by
/// piece, as it takes them, the next answer after them; to any other in one
/// message, the same.
#[test]
fn automation_lists_are_sent_in_pieces() {
    let r = rig(Store::volatile());
    let app = App::start(r.ncp.clone(), cfg());
    assert!(app.wait(T, |s| s.endpoint_registered && s.session_up));
    let (whole, answers) = session(&app);
    for i in 0..3 {
        let rule = json!({"id": format!("r{i}"), "name": "Flur \u{2600}", "actions": [{"type": "notify", "message": "x"}]});
        ok(&call(&app, whole, &answers, i, json!({"type": "automations/create", "rule": rule})));
        ok(&call(&app, whole, &answers, i, json!({"type": "automations/run", "automation": format!("r{i}")})));
    }
    let (tx, rx) = mpsc::channel();
    let busy = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let sid = app.connect(Box::new(PieceSink { tx, busy: busy.clone(), held: 64 * 1024, closed: Arc::default() })).unwrap();
    app.text(sid, json!({"type": "auth", "token": "secret"}).to_string());
    let next = || rx.recv_timeout(T).unwrap();
    assert!(next().0.contains("auth_required") && next().0.contains("auth_ok"));
    for (i, ty) in [(5, "automations/list"), (6, "automations/traces")] {
        busy.store(1, Ordering::SeqCst);
        app.text(sid, json!({"id": i, "type": ty}).to_string());
        app.text(sid, json!({"id": 9, "type": "automations/get", "automation": "r1"}).to_string());
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err(), "it takes nothing");
        busy.store(0, Ordering::SeqCst);
        let mut got = Vec::new();
        for _ in 0..2 {
            let mut text = String::new();
            loop {
                let (piece, flags) = next();
                let (first, last) = flags.unwrap();
                assert!(piece.len() <= 16 && first == text.is_empty(), "{piece}");
                text += &piece;
                if last {
                    break;
                }
            }
            got.push(text.parse::<J>().unwrap());
        }
        // The minute may have changed between the two.
        let timeless = |mut v: J| {
            v["result"].as_object_mut().map(|r| r.remove("local_time"));
            v
        };
        assert_eq!(timeless(got[0].take()), timeless(call(&app, whole, &answers, i, json!({"type": ty}))));
        assert_eq!((&got[1]["id"], &got[1]["result"]["name"]), (&json!(9), &json!("Flur \u{2600}")));
    }
    stop(&app);
    r.ncp.shutdown();
    r.sim.stop();
}

/// Where memory is short one client's snapshot goes at a time, above a
/// floor of free memory; another client has its answer at once, waits
/// without events or a close, and then gets all there is.
#[test]
fn snapshots_wait_for_their_turn_and_for_memory() {
    let r = rig(Store::volatile());
    let p = Arc::new(TestPlatform::default());
    let app = App::start(
        r.ncp.clone(),
        AppConfig { platform: Some(p.clone()), load_min_free: Some(30_000), ..cfg() },
    );
    assert!(app.wait(T, |s| s.endpoint_registered && s.session_up));
    let free = |n: usize| *p.heap.lock().unwrap() = Some((n, n));
    free(50_000);
    let connect = |busy: usize, held: usize| {
        let (tx, rx) = mpsc::channel();
        let busy = Arc::new(std::sync::atomic::AtomicUsize::new(busy));
        let closed = Arc::new(AtomicBool::new(false));
        let sid = app.connect(Box::new(PieceSink { tx, busy: busy.clone(), held, closed: closed.clone() })).unwrap();
        app.text(sid, json!({"type": "auth", "token": "secret"}).to_string());
        app.text(sid, json!({"id": 1, "type": "subscribe", "topics": ["devices", "groups"]}).to_string());
        let next = move |ms: u64| rx.recv_timeout(Duration::from_millis(ms)).ok();
        for what in ["auth_required", "auth_ok", "\"success\":true"] {
            let f = next(5000).unwrap();
            assert!(f.0.contains(what) && f.1.is_none(), "{f:?}");
        }
        (sid, next, busy, closed)
    };
    // The text of a snapshot in pieces, nothing else between them.
    let snapshot = |next: &dyn Fn(u64) -> Option<(String, Option<(bool, bool)>)>| -> J {
        let mut text = String::new();
        loop {
            let (piece, flags) = next(5000).unwrap();
            let (first, last) = flags.unwrap_or_else(|| panic!("a frame: {piece}"));
            assert_eq!(first, text.is_empty());
            text += &piece;
            if last {
                break serde_json::from_str(&text).unwrap();
            }
        }
    };
    let names = |s: &J| s["event"]["groups"].as_array().unwrap().iter().map(|g| g["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    let (_, a, a_busy, _) = connect(1, 64 * 1024);
    let (b_sid, b, _, b_closed) = connect(0, 200);
    let (c_sid, c, ..) = connect(0, 200);
    // More events than a client may have held: none of them is sent, and
    // requests are answered.
    let (d_sid, d) = session(&app);
    for i in 1..=6 {
        ok(&call(&app, d_sid, &d, i, json!({"type": "groups/create", "name": format!("Room {i}")})));
    }
    assert_eq!(b(200), None, "its turn has not come");
    app.text(b_sid, json!({"id": 2, "type": "hub/info"}).to_string());
    let answer: J = serde_json::from_str(&b(5000).unwrap().0).unwrap();
    assert_eq!((&answer["id"], &answer["success"]), (&json!(2), &json!(true)));
    app.disconnect(c_sid);
    // Answered once that is done.
    ok(&call(&app, d_sid, &d, 8, json!({"type": "hub/info"})));
    a_busy.store(0, Ordering::SeqCst);
    assert_eq!(names(&snapshot(&a)), Vec::<String>::new());
    assert_eq!(names(&snapshot(&b)).len(), 6, "all there is by then");
    ok(&call(&app, d_sid, &d, 7, json!({"type": "groups/create", "name": "Attic"})));
    assert!(b(5000).unwrap().0.contains("Attic"), "the events after it");
    assert!(!b_closed.load(Ordering::SeqCst));
    assert_eq!(c(100), None, "it was gone before its turn");
    // Below the floor: until memory is free, or for SNAPSHOT_WAIT.
    free(20_000);
    let (_, e, ..) = connect(0, 200);
    assert!(e(300).is_none());
    free(40_000);
    assert_eq!(names(&snapshot(&e)).len(), 7);
    free(20_000);
    let t = std::time::Instant::now();
    let (_, f, ..) = connect(0, 200);
    assert_eq!(names(&snapshot(&f)).len(), 7);
    let waited = t.elapsed();
    assert!(waited > Duration::from_millis(1900) && waited < Duration::from_secs(4), "{waited:?}");
    stop(&app);
    r.ncp.shutdown();
    r.sim.stop();
}

/// A client that takes nothing for a while is not sent every report, which
/// would close it: when it goes on, it is told how things are by then, once.
/// Its requests are answered in turn. The others get every report.
#[test]
fn a_slow_client_is_told_how_things_are_once_it_takes_more() {
    let r = rig(Store::volatile());
    let app = App::start(r.ncp.clone(), cfg());
    assert!(app.wait(T, |s| s.endpoint_registered && s.session_up));
    let (sid, rx) = session(&app);
    ok(&import(&app, sid, &rx, 1, "a1", vec![import_entry(0, "SIM-PLUG", 1)], json!({})));
    ok(&call(&app, sid, &rx, 2, json!({"type": "subscribe", "topics": ["entities"]})));
    let (tx, client) = mpsc::channel();
    let busy = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let closed = Arc::new(AtomicBool::new(false));
    let c = app.connect(Box::new(PieceSink { tx, busy: busy.clone(), held: 4000, closed: closed.clone() })).unwrap();
    app.text(c, json!({"type": "auth", "token": "secret"}).to_string());
    app.text(c, json!({"id": 1, "type": "subscribe", "topics": ["devices", "entities"]}).to_string());
    let next = |ms: u64| client.recv_timeout(Duration::from_millis(ms)).ok();
    while next(1500).is_some() {}
    busy.store(1, Ordering::SeqCst);
    let uid = "zb:00158d0001a2b3c4:1:switch";
    let on = |f: &str| {
        let v: J = f.parse().unwrap();
        (v["event"]["topic"] == "entity_state" && v["event"]["uid"] == uid).then(|| v["event"]["state"] == true)
    };
    const N: u8 = 41;
    for i in 0..N {
        let ind = zigbee_zrhp::msg::data::EvtApsDataIndication {
            dst_mode: 0x02,
            dst: 0,
            dst_ep: 1,
            src_nwk: 0x2000,
            src_ieee: Ieee::from_u64(DEV),
            src_ep: 1,
            profile: 0x0104,
            cluster: 6,
            flags: zigbee_zrhp::msg::data::indication_flags::SRC_IEEE_VALID,
            lqi: 177,
            rssi: -61,
            last_hop_nwk: 0x2000,
            aps_counter: i,
            key_source: 0,
            rx_time_ms: 5,
            asdu: zigbee_zrhp::codec::Bytes16(&[0x18, i, 0x0A, 0x00, 0x00, 0x10, (i + 1) % 2]),
        };
        r.sim.inject_event(ids::EVT_APS_DATA_INDICATION, hub_ncp::driver::encode_body(&ind).unwrap());
    }
    let mut all = Vec::new();
    while all.len() < usize::from(N) {
        all.extend(on(&rx.recv_timeout(T).unwrap()));
    }
    assert!(all.iter().enumerate().all(|(i, x)| *x == (i % 2 == 0)), "{all:?}");
    app.text(c, json!({"id": 7, "type": "hub/info"}).to_string());
    assert!(next(200).is_none_or(|f| f.0.contains("\"id\":7")), "more than it can take");
    assert!(!closed.load(Ordering::SeqCst));
    busy.store(0, Ordering::SeqCst);
    let mut got = Vec::new();
    while let Some((f, _)) = next(1500) {
        got.push(f);
    }
    assert_eq!(got.iter().filter_map(|f| on(f)).collect::<Vec<_>>(), [true], "{got:?}");
    let uids: Vec<J> = got.iter().map(|f| f.parse::<J>().unwrap()["event"]["uid"].clone()).filter(|u| !u.is_null()).collect();
    assert!(uids.iter().all(|u| uids.iter().filter(|x| *x == u).count() == 1), "{uids:?}");
    assert!(!closed.load(Ordering::SeqCst));
    stop(&app);
    r.ncp.shutdown();
    r.sim.stop();
}

#[test]
fn too_much_held_behind_a_stuck_snapshot_drops_the_session() {
    let r = rig(Store::volatile());
    let app = App::start(r.ncp.clone(), cfg());
    let (tx, rx) = mpsc::channel();
    let busy = Arc::new(std::sync::atomic::AtomicUsize::new(1));
    let closed = Arc::new(AtomicBool::new(false));
    let sid = app.connect(Box::new(PieceSink { tx, busy, held: 32, closed: closed.clone() })).unwrap();
    app.text(sid, json!({"type": "auth", "token": "secret"}).to_string());
    app.text(sid, json!({"id": 1, "type": "subscribe", "topics": ["devices"]}).to_string());
    assert!(app.wait(T, |s| s.sessions == 1));
    app.text(sid, json!({"id": 2, "type": "hub/info"}).to_string());
    assert!(app.wait(T, |s| s.sessions == 0), "{:?}", app.status());
    assert!(closed.load(Ordering::SeqCst), "the connection of a dropped session stays open");
    drop(rx);
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

/// A connection that goes away without a close notification.
struct Vanishing(Arc<std::sync::atomic::AtomicBool>);

impl crate::SessionSink for Vanishing {
    fn send(&mut self, _text: &str) -> bool {
        true
    }
    fn alive(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

#[test]
fn silently_closed_connections_lose_their_session() {
    let r = rig(Store::volatile());
    let app = App::start(r.ncp.clone(), cfg());
    let alive = Arc::new(std::sync::atomic::AtomicBool::new(true));
    assert!(app.connect(Box::new(Vanishing(alive.clone()))).is_some());
    assert!(app.wait(T, |s| s.sessions == 1));
    alive.store(false, Ordering::SeqCst);
    assert!(app.wait(T, |s| s.sessions == 0), "{:?}", app.status());
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

/// A sink that, like esp_http_server's detached sender, needs the
/// transport's thread (here: a mutex the "server thread" holds).
struct NeedsServerThread(Arc<std::sync::Mutex<()>>);

impl crate::SessionSink for NeedsServerThread {
    fn send(&mut self, _text: &str) -> bool {
        drop(self.0.lock().unwrap());
        true
    }
}

#[test]
fn connect_never_waits_for_the_app_thread() {
    let r = rig(Store::volatile());
    let app = App::start(r.ncp.clone(), cfg());
    let server = Arc::new(std::sync::Mutex::new(()));
    let (done_tx, done_rx) = mpsc::channel();
    let (a, s) = (app.clone(), server.clone());
    std::thread::spawn(move || {
        // The server thread is busy in its handler (holds the lock) while
        // the app thread blocks sending the first session's hello to it.
        let _busy = s.lock().unwrap();
        let first = a.connect(Box::new(NeedsServerThread(s.clone())));
        std::thread::sleep(Duration::from_millis(100));
        let second = a.connect(Box::new(NeedsServerThread(s.clone())));
        done_tx.send((first, second)).unwrap();
    });
    let (first, second) = done_rx.recv_timeout(T).expect("connect() blocked on the app thread");
    assert!(first.is_some() && second.is_some() && first != second);
    assert!(app.wait(T, |st| st.sessions == 2));
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

// ── Maintenance API (admin) ─────────────────────────────────────────────

#[derive(Default)]
pub(crate) struct TestPlatform {
    token: std::sync::Mutex<Option<String>>,
    wifi: std::sync::Mutex<Option<(String, String)>>,
    reboots: AtomicU32,
    ring: Option<crate::LogRing>,
    /// Free heap the platform reports (None: unknown): byte-accessible
    /// internal RAM (`Platform::heap`).
    pub(crate) heap: std::sync::Mutex<Option<(usize, usize)>>,
    /// All internal RAM, IRAM only 32-bit accesses reach included, as the
    /// Dongle Max's `hub/system` `heap` reports it (with `heap` as `dram`).
    heap_all: std::sync::Mutex<Option<(usize, usize)>>,
    /// Free bytes of the heap the application's data come from, PSRAM
    /// included (`Platform::data_heap_free`; None: unknown).
    data_heap: std::sync::Mutex<Option<usize>>,
    /// The previous boot's crash, the core dump in flash, this boot's ID.
    crash: std::sync::Mutex<Option<crate::crash::Report>>,
    dump: std::sync::Mutex<Option<(crate::crash::Coredump, Vec<u8>)>>,
    boot: Option<u32>,
    /// `crash_stored` calls.
    stored: AtomicU32,
    /// No core dumps kept (the 4 MB S3 layout).
    no_coredump: bool,
    /// `hub/identify` durations (ms); `None`: no buzzer (the default).
    identified: Option<std::sync::Mutex<Vec<u32>>>,
}

impl crate::Platform for TestPlatform {
    fn heap(&self) -> Option<(usize, usize)> {
        *self.heap.lock().unwrap()
    }
    fn data_heap_free(&self) -> Option<usize> {
        *self.data_heap.lock().unwrap()
    }
    fn system(&self) -> J {
        let mut v = json!({"version": "test", "uptime_s": 12, "heap": {"free": 65000, "min_free": 57000}, "crash": {"crashed": false}});
        if let (Some((free, largest)), Some((dram, dram_largest))) = (*self.heap_all.lock().unwrap(), *self.heap.lock().unwrap()) {
            v["heap"] = json!({"free": free, "largest_block": largest, "dram": {"free": dram, "largest_block": dram_largest}});
        }
        v
    }
    fn wifi_channel(&self) -> Option<u8> {
        Some(6)
    }
    fn set_wifi(&self, ssid: &str, password: &str) -> Result<(), String> {
        *self.wifi.lock().unwrap() = Some((ssid.into(), password.into()));
        Ok(())
    }
    fn save_token(&self, token: &str) -> Result<(), String> {
        *self.token.lock().unwrap() = Some(token.into());
        Ok(())
    }
    fn reboot(&self) -> Result<(), String> {
        self.reboots.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn identify(&self, ms: u32) -> Option<Result<(), String>> {
        self.identified.as_ref().map(|v| {
            v.lock().unwrap().push(ms);
            Ok(())
        })
    }
    fn random(&self, buf: &mut [u8]) {
        for (i, b) in buf.iter_mut().enumerate() {
            *b = 0xA0 + i as u8;
        }
    }
    fn logs(&self, max: usize) -> Vec<String> {
        self.ring.as_ref().map(|r| r.lines(max)).unwrap_or_default()
    }
    fn features(&self) -> Vec<&'static str> {
        vec!["wifi", "reboot", "logs", "token_rotate", "crash"]
    }
    fn take_crash(&self) -> Option<crate::crash::Report> {
        self.crash.lock().unwrap().take()
    }
    fn crash_stored(&self) {
        self.stored.fetch_add(1, Ordering::SeqCst);
    }
    fn firmware(&self) -> Option<crate::crash::Firmware> {
        Some(crate::crash::Firmware { version: "tbr-hub-9.9.9".into(), commit: "c0ffee".into(), elf_sha256: "ab".repeat(32), release: true })
    }
    fn coredump_kept(&self) -> bool {
        !self.no_coredump
    }
    fn coredump(&self) -> Option<crate::crash::Coredump> {
        self.dump.lock().unwrap().as_ref().map(|d| d.0)
    }
    fn coredump_read(&self, offset: usize, buf: &mut [u8]) -> Result<usize, String> {
        let g = self.dump.lock().unwrap();
        let b = &g.as_ref().ok_or("erased")?.1;
        let n = buf.len().min(b.len().saturating_sub(offset));
        buf[..n].copy_from_slice(&b[offset..offset + n]);
        Ok(n)
    }
    fn coredump_erase(&self) -> Result<(), String> {
        *self.dump.lock().unwrap() = None;
        Ok(())
    }
    fn boot_id(&self) -> Option<u32> {
        self.boot
    }
}

fn admin_app(r: &Rig, platform: Option<Arc<TestPlatform>>) -> App {
    let mut c = cfg();
    c.platform = platform.map(|p| p as Arc<dyn crate::Platform>);
    let app = App::start(r.ncp.clone(), c);
    assert!(app.wait(T, |s| s.endpoint_registered));
    app
}

/// A background job: the start answer, then its final `job_result`
/// (shaped like a result frame for `ok`/`err_code`); `progress` collects
/// the `job_progress` events and partial results seen meanwhile.
fn job_with(app: &App, sid: u64, rx: &Receiver<String>, id: u64, body: J, progress: &mut Vec<J>) -> J {
    let start = call(app, sid, rx, id, body);
    let Some(job) = start["result"]["job"].as_u64() else {
        return start;
    };
    loop {
        let f: J = serde_json::from_str(&rx.recv_timeout(T).unwrap()).unwrap();
        if f["type"] == "job_result" && f["job"] == job {
            if f["partial"] == true {
                progress.push(f);
                continue;
            }
            return match f.get("error") {
                Some(e) => json!({"success": false, "error": e}),
                None => json!({"success": true, "result": f["result"]}),
            };
        }
        if f["type"] == "event" && f["event"]["job"] == job {
            progress.push(f["event"].clone());
        }
    }
}

fn job(app: &App, sid: u64, rx: &Receiver<String>, id: u64, body: J) -> J {
    job_with(app, sid, rx, id, body, &mut Vec::new())
}

pub(crate) fn ok(f: &J) -> &J {
    assert_eq!(f["success"], true, "{f}");
    &f["result"]
}

fn err_code(f: &J) -> String {
    assert_eq!(f["success"], false, "{f}");
    f["error"]["code"].as_str().unwrap().to_string()
}

pub(crate) fn form(app: &App, sid: u64, rx: &Receiver<String>, channel: u8) -> J {
    let f = call(app, sid, rx, 900, json!({"type": "network/reset", "confirm": "RESET", "channel": channel}));
    ok(&f).clone()
}

#[test]
fn maintenance_requests_need_an_authenticated_session() {
    let r = rig(Store::volatile());
    let app = admin_app(&r, None);
    let (tx, rx) = mpsc::channel();
    let sid = app.connect(Box::new(tx)).unwrap();
    let _hello = rx.recv_timeout(T).unwrap();
    app.text(sid, json!({"id": 1, "type": "network/reset", "confirm": "RESET"}).to_string());
    let f: J = serde_json::from_str(&rx.recv_timeout(T).unwrap()).unwrap();
    assert_eq!(f["type"], "auth_invalid");
    std::thread::sleep(Duration::from_millis(100));
    assert!(!r.sim.state().requests.iter().any(|(id, _)| *id == ids::NWK_FORM));
}

#[test]
fn energy_scan_channel_change_tx_power_and_diagnostics() {
    let r = rig(Store::volatile());
    let app = admin_app(&r, Some(Arc::new(TestPlatform::default())));
    let (sid, rx) = session(&app);
    let formed = form(&app, sid, &rx, 15);
    assert_eq!(formed["network"]["channel"], 15);
    assert_eq!(formed["backup"], J::Null, "no network before: nothing to back up");
    let info = call(&app, sid, &rx, 1, json!({"type": "hub/info"}));
    let maint = ok(&info)["maintenance"].as_array().unwrap().clone();
    for f in ["energy_scan", "active_scan", "tx_power", "backup", "restore", "topology", "wifi", "ncp_log", "green_power"] {
        assert!(maint.contains(&json!(f)), "{f} in {maint:?}");
    }

    let scan = job(&app, sid, &rx, 2, json!({"type": "network/energy_scan", "duration_exp": 2}));
    let scan = ok(&scan);
    assert_eq!(scan["channels"].as_array().unwrap().len(), 16);
    assert_eq!(scan["wifi_channel"], 6);
    assert_eq!(scan["current"], 15);
    let overlap: Vec<u64> = scan["channels"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["wifi_overlap"] == true)
        .map(|c| c["channel"].as_u64().unwrap())
        .collect();
    assert_eq!(overlap, vec![16, 17, 18, 19]);
    // The sim's quietest channel, a Light Link primary away from Wi-Fi 6.
    assert_eq!(scan["recommended"], 25, "{scan}");
    // Active scan: the beacons around; our own network is marked.
    let own = r.ncp.status().network.unwrap();
    r.sim.with(|s| {
        s.beacons = vec![
            (20, 0x6A0B, [0xA0; 8], 0, 90, -84, true),
            (15, own.pan_id, own.ext_pan_id, 0x1234, 200, -50, false),
            (25, 0x1111, [1; 8], 0, 30, -95, false),
            (20, 0x6A0B, [0xA0; 8], 0x5555, 120, -70, true),
        ];
    });
    let a = job(&app, sid, &rx, 30, json!({"type": "network/active_scan", "channels": [15, 20]}));
    let nets = ok(&a)["networks"].as_array().unwrap().clone();
    assert_eq!(nets.len(), 2, "channel 25 not scanned");
    assert_eq!((nets[0]["pan_id"].as_u64(), nets[0]["permit_join"].as_bool(), nets[0]["own"].as_bool()), (Some(0x6A0B), Some(true), Some(false)));
    assert_eq!(nets[0]["ext_pan_id"], "a0a0a0a0a0a0a0a0");
    // Two routers of that network beaconed: one entry, the better link.
    assert_eq!((nets[0]["beacons"].as_u64(), nets[0]["src"].as_u64(), nets[0]["lqi"].as_u64()), (Some(2), Some(0x5555), Some(120)));
    assert_eq!(nets[1]["own"], true);
    r.sim.with(|s| s.unsupported.push(ids::NWK_ACTIVE_SCAN));
    let a = job(&app, sid, &rx, 31, json!({"type": "network/active_scan"}));
    assert_eq!(err_code(&a), "unsupported");
    let bad = job(&app, sid, &rx, 3, json!({"type": "network/energy_scan", "channels": [10]}));
    assert_eq!(err_code(&bad), "invalid_value");

    let sub = call(&app, sid, &rx, 4, json!({"type": "subscribe", "topics": ["network"]}));
    ok(&sub);
    app.text(sid, json!({"id": 5, "type": "network/change_channel", "channel": 20}).to_string());
    let (mut moved, mut ev) = (J::Null, J::Null);
    while moved.is_null() || ev.is_null() {
        let f: J = serde_json::from_str(&rx.recv_timeout(T).unwrap()).unwrap();
        if f["type"] == "result" && f["id"] == 5 {
            moved = f;
        } else if f["type"] == "event" && f["event"]["topic"] == "network_updated" {
            ev = f;
        }
    }
    assert_eq!(ok(&moved)["channel"], 20);
    assert_eq!(ok(&moved)["nwk_update_id"], 1);
    assert_eq!(ev["event"]["reason"], "channel_changed");
    let net = call(&app, sid, &rx, 6, json!({"type": "network/info"}));
    assert_eq!(ok(&net)["channel"], 20);

    let tx = call(&app, sid, &rx, 7, json!({"type": "network/set_tx_power", "dbm": 25}));
    assert_eq!(ok(&tx)["applied_dbm"], 20);
    assert_eq!(r.ncp.stored_tx_power(), Some(25));
    let net = call(&app, sid, &rx, 70, json!({"type": "network/info"}));
    assert_eq!((ok(&net)["tx_power"].as_i64(), ok(&net)["tx_power_requested"].as_i64()), (Some(20), Some(25)));

    let d = call(&app, sid, &rx, 8, json!({"type": "network/diagnostics"}));
    let d = ok(&d);
    assert_eq!(d["ncp"]["uptime_s"], 3600);
    assert!(d["counters"].as_array().unwrap().iter().any(|c| c["name"] == "tx_frames"), "{d}");
    assert_eq!(d["pta"]["capable"], false);
    assert!(d["host_link"].as_array().unwrap().iter().any(|c| c["name"] == "tx_frames"));
    assert_eq!((&d["ezsp_hashed_tclk"], &d["ncp_log"]["level"]), (&json!(false), &json!(3)), "{d}");
    let d = call(&app, sid, &rx, 9, json!({"type": "network/diagnostics", "reset": true, "groups": 1}));
    assert!(ok(&d)["counters"].as_array().unwrap().iter().all(|c| c["value"] == 0));

    // The NCP's log: its level goes to the NCP and is kept.
    let l = call(&app, sid, &rx, 90, json!({"type": "network/ncp_log", "level": 4}));
    assert_eq!(ok(&l)["level"], 4, "{l}");
    assert_eq!((r.sim.state().log_level, r.ncp.ncp_log().level), (Some(4), 4));
    let l = call(&app, sid, &rx, 91, json!({"type": "network/ncp_log"}));
    assert_eq!(ok(&l)["level"], 4);
    assert_eq!(err_code(&call(&app, sid, &rx, 92, json!({"type": "network/ncp_log", "level": 6}))), "invalid_value");

    // An NCP image without NWK_SET_TX_POWER.
    r.sim.with(|s| s.unsupported.push(ids::NWK_SET_TX_POWER));
    let tx = call(&app, sid, &rx, 10, json!({"type": "network/set_tx_power", "dbm": 3}));
    assert_eq!(err_code(&tx), "unsupported");
    app.shutdown();
}

/// The TX power range the NCP reports (ZRHP capacities 20/21, e.g. the
/// MG24's 10 dBm PA) is in `network/info`, and `network/set_tx_power` keeps
/// to it: the clamped value is what is sent, stored and replayed. An NCP
/// that reports none (0.1.3, the sim's default) has no range fields.
#[test]
fn the_ncps_tx_power_range_bounds_the_setting() {
    let r = rig_with(Store::volatile(), |sim| sim.with(|s| s.tx_power_range = Some((-30, 10))));
    let app = admin_app(&r, None);
    let (sid, rx) = session(&app);
    form(&app, sid, &rx, 15);
    let net = call(&app, sid, &rx, 1, json!({"type": "network/info"}));
    assert_eq!((ok(&net)["tx_power_min"].as_i64(), ok(&net)["tx_power_max"].as_i64()), (Some(-30), Some(10)));
    let tx = call(&app, sid, &rx, 2, json!({"type": "network/set_tx_power", "dbm": 20}));
    assert_eq!((ok(&tx)["requested_dbm"].as_i64(), ok(&tx)["applied_dbm"].as_i64()), (Some(20), Some(10)));
    assert_eq!(r.ncp.stored_tx_power(), Some(10));
    let sent: Vec<_> = r.sim.state().log.into_iter().filter(|(id, _)| *id == ids::NWK_SET_TX_POWER).map(|(_, p)| p).collect();
    assert_eq!(sent, [vec![10]]);
    let net = call(&app, sid, &rx, 3, json!({"type": "network/info"}));
    assert_eq!((ok(&net)["tx_power"].as_i64(), ok(&net)["tx_power_requested"].as_i64()), (Some(10), Some(10)));
    app.shutdown();

    let r = rig(Store::volatile());
    let app = admin_app(&r, None);
    let (sid, rx) = session(&app);
    let net = call(&app, sid, &rx, 1, json!({"type": "network/info"}));
    assert!(ok(&net).get("tx_power_min").is_none() && ok(&net).get("tx_power_max").is_none(), "{net}");
    app.shutdown();
}

#[test]
fn network_map_from_coordinator_tables_and_router_answers() {
    use hub_ncp::sim::SimRemote;
    let r = rig(Store::volatile());
    let app = admin_app(&r, None);
    let (sid, rx) = session(&app);
    form(&app, sid, &rx, 15);
    let (r1, r2, e1, e2) = ([0x11; 8], [0x22; 8], [0xE1; 8], [0xE2; 8]);
    let own = r.ncp.client().session().unwrap().info.as_ref().unwrap().ieee_active;
    r.sim.with(|s| {
        s.neighbors = Some(vec![(r1, 0x1111, 1, 2), (e1, 0x3333, 2, 1)]);
        s.children = Some(vec![(e1, 0x3333, 0x80)]);
        s.routes = vec![(0x2222, 0x1111, 0)];
        s.remotes = vec![
            SimRemote {
                nwk: 0x1111,
                ieee: r1,
                neighbors: vec![(own, 0x0000, 0, 2, 220), (r2, 0x2222, 1, 2, 150), (e2, 0x4444, 2, 1, 90), ([0x99; 8], 0x9999, 2, 4, 10)],
                routes: vec![(0x0000, 0x0000, 0), (0x2222, 0x2222, 0)],
            },
            SimRemote { nwk: 0x2222, ieee: r2, neighbors: vec![(r1, 0x1111, 1, 2, 140)], routes: vec![] },
        ];
        s.route_records = true;
    });
    // The passive map: the routers' own frames and an end device behind
    // them that no neighbour table lists (it moved, or its parent's table
    // is full).
    r.sim.route(0x1111, 0x11, &[]);
    r.sim.route(0x2222, 0x22, &[0x1111]);
    r.sim.route(0x5555, 0x55, &[0x2222, 0x1111]);
    for (nwk, ieee) in [(0x1111, 0x11), (0x2222, 0x22), (0x5555, 0x55)] {
        r.sim.inject_event(ids::EVT_APS_DATA_INDICATION, hub_ncp::sim::indication(nwk, ieee, 1, 1, 0x0104, 0x0006, &[0x18, 1, 0x0B, 0, 0]));
    }
    let heard = || ok(&call(&app, sid, &rx, 9, json!({"type": "network/paths"})))["paths"].as_array().unwrap().iter().filter(|p| p["frames"] == 1).count();
    let t = std::time::Instant::now();
    while heard() < 3 {
        assert!(t.elapsed() < T, "the passive map");
        std::thread::sleep(Duration::from_millis(10));
    }
    let sub = call(&app, sid, &rx, 1, json!({"type": "subscribe", "topics": ["network"]}));
    ok(&sub);
    let mut evs = Vec::new();
    let map = job_with(&app, sid, &rx, 2, json!({"type": "network/topology"}), &mut evs);
    let map = ok(&map).clone();
    // Every `network` subscriber hears of the new map (API 1.4), without
    // it: `network/job/result` has it.
    let ev = loop {
        if let Some(e) = evs.iter().find(|e| e["topic"] == "topology_updated") {
            break e.clone();
        }
        let f: J = serde_json::from_str(&rx.recv_timeout(T).unwrap()).unwrap();
        evs.push(f["event"].clone());
    };
    assert_eq!((ev.get("map"), ev["job"].as_u64().is_some()), (None, true), "{ev}");
    let kept = call(&app, sid, &rx, 4, json!({"type": "network/job/result", "job": ev["job"]}));
    assert_eq!(ok(&kept)["result"], map);
    let nodes = map["nodes"].as_array().unwrap();
    let nwks: Vec<u64> = nodes.iter().map(|n| n["nwk"].as_u64().unwrap()).collect();
    assert_eq!(nwks, vec![0, 0x1111, 0x2222, 0x3333, 0x4444, 0x5555], "the previous child is left out: {map}");
    let node = |nwk: u64| nodes.iter().find(|n| n["nwk"] == nwk).unwrap();
    assert_eq!(node(0)["type"], "coordinator");
    assert_eq!(node(0x2222)["type"], "router");
    assert_eq!(node(0x2222)["scanned"], true, "found through 0x1111 and asked too");
    assert_eq!(node(0x4444)["ieee"], "e2e2e2e2e2e2e2e2");
    let links = map["links"].as_array().unwrap();
    assert!(links.iter().any(|l| l["source"] == 0x1111 && l["target"] == 0x2222 && l["lqi"] == 150));
    assert!(links.iter().any(|l| l["source"] == 0 && l["target"] == 0x3333 && l["relationship"] == "child"));
    // Merged with the passive map: a hop both know, one only the scan
    // found, one only the traffic shows (and its device).
    let link = |s: u64, t: u64| links.iter().find(|l| l["source"] == s && l["target"] == t).unwrap();
    assert_eq!(link(0, 0x1111)["origin"], "both", "{map}");
    assert!(link(0, 0x1111)["age_s"].is_u64());
    assert_eq!((&link(0x1111, 0x2222)["origin"], &link(0x2222, 0x1111)["origin"]), (&json!("both"), &json!("both")));
    assert_eq!(link(0, 0x3333)["origin"], "active");
    let only = link(0x2222, 0x5555);
    assert_eq!((&only["origin"], &only["relationship"], &only["exact"]), (&json!("passive"), &J::Null, &json!(true)), "{only}");
    assert!(only["age_s"].is_u64());
    assert_eq!((&node(0x5555)["origin"], &node(0x5555)["scanned"], &node(0x1111)["origin"]), (&json!("passive"), &json!(false), &json!("both")));
    assert_eq!((link(0, 0x1111).get("devices"), &link(0x2222, 0x5555)["devices"]), (None, &json!(1)), "the passive hop's details where the scan has none");
    let routes = map["routes"].as_array().unwrap();
    assert!(routes.iter().any(|x| x["source"] == 0 && x["dst"] == 0x2222 && x["next_hop"] == 0x1111));
    assert!(routes.iter().any(|x| x["source"] == 0x1111 && x["dst"] == 0x2222));
    // The cached map without a new scan.
    let aps = r.sim.state().aps.len();
    let cached = call(&app, sid, &rx, 3, json!({"type": "network/topology", "refresh": false}));
    assert_eq!(ok(&cached)["nodes"], map["nodes"]);
    assert_eq!(r.sim.state().aps.len(), aps, "no requests for the cached map");
    app.shutdown();
}

/// The passive map holds `passive_paths` devices at most (the least
/// recently heard goes), and a device that left, or took a new address,
/// loses its path.
#[test]
fn the_passive_map_is_bounded() {
    let r = rig(Store::volatile());
    let app = App::start(r.ncp.clone(), AppConfig { passive_paths: 2, ..cfg() });
    assert!(app.wait(T, |s| s.endpoint_registered));
    let (sid, rx) = session(&app);
    form(&app, sid, &rx, 15);
    let map = |id| ok(&call(&app, sid, &rx, id, json!({"type": "network/paths"}))).clone();
    let nwks = |m: &J| m["paths"].as_array().unwrap().iter().map(|p| p["nwk"].as_u64().unwrap()).collect::<Vec<_>>();
    for (i, nwk) in [0x1111u16, 0x2222, 0x3333].into_iter().enumerate() {
        r.sim.inject_event(ids::EVT_APS_DATA_INDICATION, hub_ncp::sim::indication(nwk, u64::from(nwk), 1, 1, 0x0104, 0x0006, &[0x18, 1, 0x0B, 0, 0]));
        let t = std::time::Instant::now();
        while !nwks(&map(1)).contains(&u64::from(nwk)) {
            assert!(t.elapsed() < T, "{i}: heard");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    let m = map(2);
    assert_eq!((nwks(&m), &m["capacity"], &m["evicted"]), (vec![0x2222, 0x3333], &json!(2), &json!(1)), "{m}");
    let left = EvtDeviceLeft { nwk: 0x3333, ieee: Ieee::from_u64(0x3333), flags: 0, reason: 1 };
    r.sim.inject_event(ids::EVT_DEVICE_LEFT, hub_ncp::driver::encode_body(&left).unwrap());
    let t = std::time::Instant::now();
    while nwks(&map(3)) != [0x2222] {
        assert!(t.elapsed() < T, "left: its path goes");
        std::thread::sleep(Duration::from_millis(10));
    }
    // A new address: the old one's path goes too.
    let joined = EvtDeviceJoined { nwk: 0x2A2A, ieee: Ieee::from_u64(0x2222), parent_nwk: 0, join_type: 1, capability: 0x8E, decision: 0 };
    r.sim.inject_event(ids::EVT_DEVICE_JOINED, hub_ncp::driver::encode_body(&joined).unwrap());
    let t = std::time::Instant::now();
    while !nwks(&map(4)).is_empty() {
        assert!(t.elapsed() < T, "a new address");
        std::thread::sleep(Duration::from_millis(10));
    }
    app.shutdown();
}

/// A network map over the 8 KiB the other results share: with PSRAM it is
/// kept for every client (`topology_updated`, `network/job/result`,
/// `network/topology` without a scan); with an 8 KiB limit, only the
/// requester gets it, no `topology_updated` says otherwise and the previous
/// map stays.
#[test]
fn a_large_network_map_is_kept_for_every_client_with_psram() {
    use hub_core::resources::Resources;
    for (psram, kept) in [(2 * 1024 * 1024, Resources::for_psram(1).kept_map_bytes), (0, 8 * 1024)] {
        let r = rig(Store::volatile());
        let app = App::start(r.ncp.clone(), AppConfig { kept_map_bytes: kept, ..cfg() });
        assert!(app.wait(T, |s| s.endpoint_registered));
        let (sid, rx) = session(&app);
        form(&app, sid, &rx, 15);
        ok(&call(&app, sid, &rx, 1, json!({"type": "subscribe", "topics": ["network"]})));
        // A scan: its job, the requester's map, whether `topology_updated` came.
        let scan = |id: u64| {
            let job = ok(&call(&app, sid, &rx, id, json!({"type": "network/topology"})))["job"].as_u64().unwrap();
            let (mut map, mut updated) = (J::Null, false);
            loop {
                let f: J = serde_json::from_str(&rx.recv_timeout(T).unwrap()).unwrap();
                let e = &f["event"];
                if f["type"] == "job_result" && f["job"] == job && f["partial"] == false {
                    map = f["result"].clone();
                } else if e["job"] == job && e["topic"] == "topology_updated" {
                    updated = true;
                } else if e["job"] == job && e["topic"] == "job_done" {
                    return (job, map, updated);
                }
            }
        };
        let (small_job, small, updated) = scan(2);
        assert!(updated && small["nodes"].is_array(), "{small}");
        r.sim.with(|s| {
            s.neighbors = Some((0..60u8).map(|i| ([0xA0, i, 0, 0, 0, 0, 0, 0], 0x4000 + u16::from(i), 2, 1)).collect());
            s.children = Some((0..60u8).map(|i| ([0xB0, i, 0, 0, 0, 0, 0, 0], 0x5000 + u16::from(i), 0x80)).collect());
        });
        let (job, map, updated) = scan(3);
        let len = map.to_string().len();
        assert_eq!(map["nodes"].as_array().map(Vec::len), Some(121));
        assert!(len > 8 * 1024 && len <= Resources::for_psram(1).kept_map_bytes, "{len} B");
        let cached = call(&app, sid, &rx, 4, json!({"type": "network/topology", "refresh": false}));
        let by_job = call(&app, sid, &rx, 5, json!({"type": "network/job/result", "job": job}));
        if psram > 0 {
            assert!(updated);
            assert_eq!(ok(&cached), &map);
            assert_eq!(ok(&by_job)["result"], map);
        } else {
            assert!(!updated, "a map the other clients cannot fetch");
            assert_eq!(ok(&cached), &small, "the previous map stays");
            assert_eq!(err_code(&by_job), "not_found");
            let prev = call(&app, sid, &rx, 6, json!({"type": "network/job/result", "job": small_job}));
            assert_eq!(ok(&prev)["result"], small);
        }
        app.shutdown();
    }
}

/// Without PSRAM joining opens only with the internal heap a new device
/// needs; closing always goes.
#[test]
fn joining_needs_free_internal_heap_without_psram() {
    let r = rig(Store::volatile());
    let p = Arc::new(TestPlatform::default());
    *p.heap.lock().unwrap() = Some((30 * 1024, 16 * 1024));
    let mut c = cfg();
    c.platform = Some(p.clone() as Arc<dyn crate::Platform>);
    c.join_min_free = hub_core::resources::Resources::no_psram().join_min_free;
    let app = App::start(r.ncp.clone(), c);
    assert!(app.wait(T, |s| s.endpoint_registered));
    let (sid, rx) = session(&app);
    form(&app, sid, &rx, 15);
    let refused = call(&app, sid, &rx, 2, json!({"type": "network/permit_join", "duration_s": 60}));
    assert_eq!(err_code(&refused), "low_memory", "{refused}");
    #[cfg(feature = "green-power")]
    {
        let refused = call(&app, sid, &rx, 5, json!({"type": "gp/commissioning/open", "duration_s": 60}));
        assert_eq!(err_code(&refused), "low_memory", "{refused}");
    }
    ok(&call(&app, sid, &rx, 3, json!({"type": "network/permit_join", "duration_s": 0})));
    *p.heap.lock().unwrap() = Some((90 * 1024, 32 * 1024));
    ok(&call(&app, sid, &rx, 4, json!({"type": "network/permit_join", "duration_s": 60})));
    app.shutdown();
}

/// A device that joins while joining is open and leaves the internal heap
/// below the guard closes joining, with the event saying why.
#[test]
fn a_join_below_the_free_heap_guard_closes_joining() {
    let r = rig(Store::volatile());
    let p = Arc::new(TestPlatform::default());
    *p.heap.lock().unwrap() = Some((90 * 1024, 32 * 1024));
    let mut c = cfg();
    c.platform = Some(p.clone() as Arc<dyn crate::Platform>);
    c.join_min_free = hub_core::resources::Resources::no_psram().join_min_free;
    let app = App::start(r.ncp.clone(), c);
    assert!(app.wait(T, |s| s.endpoint_registered));
    let (sid, rx) = session(&app);
    form(&app, sid, &rx, 15);
    ok(&call(&app, sid, &rx, 2, json!({"type": "subscribe", "topics": ["network"]})));
    ok(&call(&app, sid, &rx, 3, json!({"type": "network/permit_join", "duration_s": 60})));
    assert!(app.wait(T, |s| s.permit_join_s > 0));
    *p.heap.lock().unwrap() = Some((40 * 1024, 16 * 1024));
    join(&r.sim);
    let ev = loop {
        let f: J = serde_json::from_str(&rx.recv_timeout(T).unwrap()).unwrap();
        if f["type"] == "event" && f["event"]["topic"] == "join_closed" {
            break f;
        }
    };
    assert_eq!(ev["event"]["reason"], "low_memory", "{ev}");
    assert_eq!(ev["event"]["free"], 40 * 1024);
    assert!(app.wait(T, |s| s.permit_join_s == 0));
    assert!(app.wait(T, |s| s.devices == 1), "the device that joined stays");
    app.shutdown();
}

/// A host store that could not be opened (the hub runs on a RAM store):
/// `hub/system` says so, and joining opens only when confirmed (a device
/// paired then is lost at the next restart), from a session or an
/// automation's request action; closing always goes.
#[test]
fn an_unavailable_store_is_reported_and_joining_needs_a_confirm() {
    let r = rig(Store::unavailable(&std::io::Error::other("sector 7: read-back mismatch")));
    let app = admin_app(&r, Some(Arc::new(TestPlatform::default())));
    let (sid, rx) = session(&app);
    let sys = call(&app, sid, &rx, 1, json!({"type": "hub/system"}));
    let store = &ok(&sys)["store"];
    assert_eq!(store["state"], "unavailable", "{store}");
    assert_eq!(store["error"], "sector 7: read-back mismatch");
    form(&app, sid, &rx, 15);
    let refused = call(&app, sid, &rx, 2, json!({"type": "network/permit_join", "duration_s": 60}));
    assert_eq!(err_code(&refused), "store_unavailable", "{refused}");
    assert!(refused.to_string().contains(crate::app::CONFIRM_UNSAVED), "{refused}");
    ok(&call(&app, sid, &rx, 3, json!({"type": "network/permit_join", "duration_s": 0})));
    // The Green Power window likewise.
    #[cfg(feature = "green-power")]
    {
        let open = |confirm| call(&app, sid, &rx, 10, json!({"type": "gp/commissioning/open", "duration_s": 60, "confirm_unsaved": confirm}));
        assert_eq!(err_code(&open(false)), "store_unavailable");
        ok(&open(true));
        ok(&call(&app, sid, &rx, 11, json!({"type": "gp/commissioning/close"})));
    }
    // An automation's request action, as a session's.
    let open = |id: &str, confirm: bool| {
        let req = json!({"type": "network/permit_join", "duration_s": 60, "confirm_unsaved": confirm});
        json!({"id": id, "actions": [{"type": "request", "request": req}]})
    };
    ok(&call(&app, sid, &rx, 4, json!({"type": "automations/create", "rule": open("pj", false)})));
    ok(&call(&app, sid, &rx, 5, json!({"type": "automations/create", "rule": open("pj_confirmed", true)})));
    let c = call(&app, sid, &rx, 6, json!({"type": "automations/run", "automation": "pj"}));
    let a = &ok(&c)["trace"]["actions"][0];
    assert_eq!((&a["result"], &a["error"]["code"]), (&json!("error"), &json!("store_unavailable")), "{c}");
    assert!(app.wait(T, |s| s.permit_join_s == 0));
    let c = call(&app, sid, &rx, 7, json!({"type": "automations/run", "automation": "pj_confirmed"}));
    assert_ne!(ok(&c)["trace"]["actions"][0]["result"], "error", "{c}");
    assert!(app.wait(T, |s| s.permit_join_s > 0));
    ok(&call(&app, sid, &rx, 8, json!({"type": "network/permit_join", "duration_s": 0})));
    assert!(app.wait(T, |s| s.permit_join_s == 0));
    let pj = call(&app, sid, &rx, 9, json!({"type": "network/permit_join", "duration_s": 60, "confirm_unsaved": true}));
    ok(&pj);
    assert!(app.wait(T, |s| s.permit_join_s > 0));
    app.shutdown();
}

/// The no-PSRAM profile keeps no network map: the requester gets its
/// map, nobody else can fetch it afterwards.
#[test]
fn the_no_psram_profile_keeps_no_network_map() {
    use hub_core::resources::Resources;
    let r = rig(Store::volatile());
    let app = App::start(r.ncp.clone(), AppConfig { kept_map_bytes: Resources::no_psram().kept_map_bytes, ..cfg() });
    assert!(app.wait(T, |s| s.endpoint_registered));
    let (sid, rx) = session(&app);
    form(&app, sid, &rx, 15);
    let job = ok(&call(&app, sid, &rx, 2, json!({"type": "network/topology"})))["job"].as_u64().unwrap();
    let map = loop {
        let f: J = serde_json::from_str(&rx.recv_timeout(T).unwrap()).unwrap();
        if f["type"] == "job_result" && f["job"] == job && f["partial"] == false {
            break f["result"].clone();
        }
    };
    assert!(map["nodes"].is_array(), "{map}");
    let cached = call(&app, sid, &rx, 3, json!({"type": "network/topology", "refresh": false}));
    assert_eq!(ok(&cached), &J::Null);
    let by_job = call(&app, sid, &rx, 4, json!({"type": "network/job/result", "job": job}));
    assert_eq!(err_code(&by_job), "not_found");
    app.shutdown();
}

/// A large backup is kept with its devices packed (~30 B each instead of
/// ~160) and in parts (no value of the journal larger than a sector, so
/// its reserve does not grow with the network), and returned as it was; a
/// smaller one replaces it, parts and all.
#[test]
fn a_large_backup_is_kept_in_parts() {
    let r = rig(Store::volatile());
    let app = admin_app(&r, None);
    let (sid, rx) = session(&app);
    form(&app, sid, &rx, 17);
    let devs: Vec<[u8; 8]> = (0..160u8).map(|i| [i, 0xB3, 0xA2, 0x01, 0x00, 0x8D, 0x15, 0x00]).collect();
    r.sim.with(|s| {
        s.table_devices = devs.iter().enumerate().map(|(i, d)| (*d, 0x1000 + i as u16, Some(0x80))).collect();
        s.link_keys = devs.iter().map(|d| (*d, [0x42; 16])).collect();
    });
    let backup = ok(&call(&app, sid, &rx, 1, json!({"type": "network/backup"}))).clone();
    assert_eq!(backup["devices"].as_array().unwrap().len(), 160);
    let state = r.ncp.store_state();
    let stored: u32 = state.kv.iter().filter(|(k, _)| k.starts_with("bkp/last")).map(|(_, e)| e.len).sum();
    assert!(stored * 3 < backup.to_string().len() as u32, "packed: {stored} B");
    let parts: Vec<&hub_store::KvKey> = state.kv.keys().filter(|k| k.starts_with("bkp/last/")).collect();
    assert!(parts.len() > 1, "{parts:?}");
    assert!(state.kv.values().all(|e| e.len as usize <= hub_store::kv::PART.max(1024)), "no value larger than a part");
    let last = call(&app, sid, &rx, 2, json!({"type": "network/backup/last"}));
    assert_eq!(ok(&last)["backup"], backup);
    r.sim.with(|s| s.table_devices.truncate(1));
    let small = ok(&call(&app, sid, &rx, 3, json!({"type": "network/backup"}))).clone();
    assert!(!r.ncp.store_state().kv.keys().any(|k| k.starts_with("bkp/last/")), "parts deleted");
    assert_eq!(ok(&call(&app, sid, &rx, 4, json!({"type": "network/backup/last"})))["backup"], small);
    app.shutdown();
}

/// A full store keeps taking the backup in parts no larger than the last
/// one; one it cannot take is still answered, the last one stays.
#[test]
fn a_full_store_still_answers_the_backup() {
    let r = rig(Store::volatile());
    let app = admin_app(&r, None);
    let (sid, rx) = session(&app);
    form(&app, sid, &rx, 17);
    let devs: Vec<[u8; 8]> = (0..200u8).map(|i| [i, 0xB3, 0xA2, 0x01, 0x00, 0x8D, 0x15, 0x00]).collect();
    let net = |n: usize| {
        r.sim.with(|s| {
            s.table_devices = devs[..n].iter().enumerate().map(|(i, d)| (*d, 0x1000 + i as u16, Some(0x80))).collect();
            s.link_keys = devs[..n].iter().map(|d| (*d, [0x42; 16])).collect();
        })
    };
    net(160);
    ok(&call(&app, sid, &rx, 1, json!({"type": "network/backup"})));
    let filled = r.ncp.with_store(|s| (0..2000u32).take_while(|i| s.kv_put(&format!("x/{i:04}"), &[*i as u8; 260]).is_ok()).count());
    assert!(r.ncp.with_store(|s| s.stats().refusing), "full after {filled}");
    net(159);
    let same = ok(&call(&app, sid, &rx, 2, json!({"type": "network/backup"}))).clone();
    assert_eq!(same["devices"].as_array().unwrap().len(), 159);
    assert_eq!(ok(&call(&app, sid, &rx, 3, json!({"type": "network/backup/last"})))["backup"], same, "rewritten");
    net(200);
    let larger = ok(&call(&app, sid, &rx, 4, json!({"type": "network/backup"}))).clone();
    assert_eq!(larger["devices"].as_array().unwrap().len(), 200, "answered, not stored");
    assert_eq!(ok(&call(&app, sid, &rx, 5, json!({"type": "network/backup/last"})))["backup"], same, "the last one stays");
    app.shutdown();
}

#[test]
fn backup_then_restore_onto_a_fresh_ncp_in_batches() {
    let r = rig(Store::volatile());
    let app = admin_app(&r, None);
    let (sid, rx) = session(&app);
    form(&app, sid, &rx, 17);
    let dev = [0xC4, 0xB3, 0xA2, 0x01, 0x00, 0x8D, 0x15, 0x00];
    r.sim.with(|s| {
        s.table_devices = vec![(dev, 0x1234, Some(0x80))];
        s.link_keys = vec![(dev, [0x42; 16])];
    });
    let b = call(&app, sid, &rx, 1, json!({"type": "network/backup"}));
    let backup = ok(&b).clone();
    assert_eq!(backup["metadata"]["format"], "zigpy/open-coordinator-backup");
    assert_eq!(backup["channel"], 17);
    let key: String = r.sim.state().key.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(backup["network_key"]["key"], key);
    assert_eq!(backup["devices"][0]["ieee_address"], "00158d0001a2b3c4");
    assert_eq!(backup["devices"][0]["link_key"]["key"], "42".repeat(16));
    let last = call(&app, sid, &rx, 2, json!({"type": "network/backup/last"}));
    assert_eq!(ok(&last)["backup"], backup, "kept in the host store");
    // Restoring over a running network needs `force`.
    let refused = call(&app, sid, &rx, 3, json!({"type": "network/restore", "backup": backup}));
    assert_eq!(err_code(&refused), "invalid_value");
    app.shutdown();

    let r2 = rig(Store::volatile());
    let app2 = admin_app(&r2, None);
    let (sid2, rx2) = session(&app2);
    // The backup, then its devices in batches (one here).
    let mut head = backup.clone();
    let devices = head["devices"].take();
    head["devices"] = json!([]);
    let staged = call(&app2, sid2, &rx2, 10, json!({"type": "network/restore", "backup": head, "more": true}));
    assert_eq!(ok(&staged)["staged_devices"], 0);
    let last = call(&app2, sid2, &rx2, 11, json!({"type": "network/restore", "devices": devices}));
    let rep = ok(&last);
    assert_eq!(rep["channel"], 17);
    assert_eq!(rep["children"], 1);
    assert_eq!(rep["link_keys_on_ncp"], 1);
    assert_eq!(rep["previous_network_backed_up"], false);
    let s1 = r.sim.state();
    let s2 = r2.sim.state();
    assert_eq!((s2.pan_id, s2.ext_pan_id, s2.key, s2.channel, s2.network_state), (s1.pan_id, s1.ext_pan_id, s1.key, 17, 2));
    assert!(s2.nwk_limit >= s1.nwk_limit + 10_000);
    let net = call(&app2, sid2, &rx2, 50, json!({"type": "network/info"}));
    assert_eq!(ok(&net)["ownership"], "owned");
    // The restored device is imported and interviewed.
    assert!(app2.wait(T, |s| s.imported == 1), "{:?}", app2.status());
    // A batch without a staged backup is refused.
    let oo = call(&app2, sid2, &rx2, 60, json!({"type": "network/restore", "devices": []}));
    assert_eq!(err_code(&oo), "invalid_value");
    app2.shutdown();
}

#[test]
fn reset_backs_up_leaves_and_forms_a_new_network() {
    let r = rig(Store::volatile());
    let app = admin_app(&r, None);
    let (sid, rx) = session(&app);
    let first = form(&app, sid, &rx, 15);
    let wrong = call(&app, sid, &rx, 1, json!({"type": "network/reset", "confirm": "reset"}));
    assert_eq!(err_code(&wrong), "invalid_value");
    let f = call(
        &app,
        sid,
        &rx,
        2,
        json!({"type": "network/reset", "confirm": "RESET", "channels": [25], "pan_id": 0x1A2B, "ext_pan_id": "00112233445566ff", "tx_power": 4}),
    );
    let res = ok(&f);
    assert_eq!(res["network"]["channel"], 25);
    assert_eq!(res["network"]["pan_id"], 0x1A2B);
    assert_eq!(res["network"]["ext_pan_id"], "00112233445566ff");
    let prev = &res["previous_backup"];
    assert_eq!(prev["pan_id"], first["network"]["pan_id"], "the old network was backed up: {res}");
    assert_eq!((prev["channel"].as_u64(), prev["kept"].as_str()), (Some(15), Some("network/backup/replaced")));
    assert!(!f.to_string().contains("\"key\""), "no keys in the answer: {f}");
    let kept = call(&app, sid, &rx, 3, json!({"type": "network/backup/replaced", "ext_pan_id": prev["ext_pan_id"]}));
    assert_eq!(ok(&kept)["backup"]["pan_id"], format!("{:04x}", first["network"]["pan_id"].as_u64().unwrap()), "the file: {kept}");
    assert!(ok(&kept)["backup"]["network_key"]["key"].is_string(), "keys through the backup request only");
    // A wipe before a new formation is local (flags bit2 clear); the
    // operator's explicit leave is announced on air.
    let leaves = || r.sim.state().log.iter().filter(|(id, _)| *id == ids::NWK_LEAVE_RESET).map(|(_, p)| p[0]).collect::<Vec<_>>();
    assert_eq!(leaves(), [0x03]);
    ok(&call(&app, sid, &rx, 4, json!({"type": "network/reset", "confirm": "RESET", "channel": 20, "leave": true})));
    assert_eq!(leaves(), [0x03, 0x07]);
    assert_eq!(r.sim.state().tx_power, 4);
    assert_eq!(r.ncp.store_state().network.unwrap().channel, 20);
    app.shutdown();
}

/// Two clients: the first confirms a reset of the network it was shown
/// (A) and sends it only after the second replaced A with B. The token of A
/// erases nothing of B, not even a backup is taken; B stays as it is.
#[test]
fn a_reset_confirmed_for_one_network_does_not_erase_the_next() {
    let r = rig(Store::volatile());
    let app = admin_app(&r, None);
    let (sid, rx) = session(&app);
    let (sid2, rx2) = session(&app);
    form(&app, sid, &rx, 15);
    let a = call(&app, sid, &rx, 1, json!({"type": "network/info"}));
    let a = ok(&a)["token"].as_str().unwrap().to_string();
    let b = ok(&call(&app, sid2, &rx2, 2, json!({"type": "network/reset", "confirm": "RESET", "channel": 20})))["network"].clone();
    let leaves = || r.sim.state().log.iter().filter(|(id, _)| *id == ids::NWK_LEAVE_RESET).count();
    assert_eq!(leaves(), 1);
    let f = call(&app, sid, &rx, 3, json!({"type": "network/reset", "confirm": "RESET", "channel": 25, "token": a}));
    assert_eq!(err_code(&f), "network_changed", "{f}");
    assert_eq!(leaves(), 1, "B was erased with A's confirmation");
    let i = call(&app, sid, &rx, 4, json!({"type": "network/info"}));
    assert_eq!((ok(&i)["ext_pan_id"].clone(), ok(&i)["state"].as_str()), (b["ext_pan_id"].clone(), Some("up")), "{i}");
    app.shutdown();
}

/// The store belongs to another NCP (the hub ran another radio before) and
/// the connected one holds a network of its own, formed but down: the
/// ownership is `mismatch`, `network/info` shows the radio's network
/// state, and `network/reset` leaves it before forming (#294). Also with
/// the records tagged by another backend (an EZSP stick's before, #295).
#[test]
fn reset_replaces_the_formed_down_network_of_another_ncp() {
    use hub_coord::{BackendKind, OwnerTag};
    use hub_ncp::store::{Change, Meta};
    use hub_store::OWNER_KEY;
    for ezsp_records in [false, true] {
        let mut store = Store::volatile();
        store.commit(Change::Meta(Meta { ncp_ieee: [9; 8], ..Default::default() })).unwrap();
        if ezsp_records {
            store.kv_put(OWNER_KEY, OwnerTag::new(BackendKind::Ezsp, None).encode().as_bytes()).unwrap();
        }
        let r = rig_with(store, |sim| {
            sim.with(|s| {
                s.network_state = 1;
                s.pan_id = 0x4D2;
                s.ext_pan_id = [0x42; 8];
                s.channel = 11;
            })
        });
        let app = admin_app(&r, None);
        let (sid, rx) = session(&app);
        let info = call(&app, sid, &rx, 1, json!({"type": "network/info"}));
        let st = |i: &J| (ok(i)["ownership"].as_str().map(str::to_owned), ok(i)["state"].as_str().map(str::to_owned));
        assert_eq!(st(&info), (Some("mismatch".into()), Some("formed_down".into())), "{info}");
        assert_eq!(ok(&info)["registry"]["state"], if ezsp_records { "foreign" } else { "unverified" }, "{info}");
        // An erase confirms the network shown (its token); a stored network
        // that is not up is replaced only with skip_backup too.
        let f = call(&app, sid, &rx, 2, json!({"type": "network/reset", "confirm": "RESET", "skip_backup": true, "token": null, "channel": 20}));
        assert_eq!(f["error"]["code"], "token_required", "{f}");
        let f = call(&app, sid, &rx, 2, json!({"type": "network/reset", "confirm": "RESET", "channel": 20}));
        assert_eq!(f["error"]["code"], "stored_network_not_up", "{f}");
        let f = call(&app, sid, &rx, 2, json!({"type": "network/reset", "confirm": "RESET", "skip_backup": true, "token": "00", "channel": 20}));
        assert_eq!(f["error"]["code"], "network_changed", "{f}");
        let f = call(&app, sid, &rx, 2, json!({"type": "network/reset", "confirm": "RESET", "skip_backup": true, "channel": 20}));
        assert_eq!(ok(&f)["network"]["channel"], 20, "{f}");
        let leaves = r.sim.state().log.iter().filter(|(id, _)| *id == ids::NWK_LEAVE_RESET).count();
        assert_eq!(leaves, 1, "the radio's own network was left first");
        let info = call(&app, sid, &rx, 3, json!({"type": "network/info"}));
        assert_eq!(st(&info), (Some("owned".into()), Some("up".into())), "{info}");
        assert_eq!(ok(&info)["registry"]["state"], "owned", "{info}");
        assert_ne!(r.ncp.store_state().meta.ncp_ieee, [9; 8], "the store is the connected NCP's now");
        app.shutdown();
    }
}

/// Keys leave the hub only with an API token: without one the automatic
/// backup of `network/reset` is kept (the network is not lost) and only
/// summarised (as with a token), and `network/backup/last` refuses as
/// `network/backup` does.
#[test]
fn keyed_backups_need_a_token_also_when_kept() {
    let r = rig(Store::volatile());
    let app = App::start(r.ncp.clone(), AppConfig { api_token: String::new(), ..AppConfig::default() });
    assert!(app.wait(T, |s| s.endpoint_registered));
    let (tx, rx) = mpsc::channel();
    let sid = app.connect(Box::new(tx)).unwrap();
    rx.recv_timeout(T).unwrap();
    app.text(sid, json!({"type": "auth", "token": ""}).to_string());
    let hello: J = serde_json::from_str(&rx.recv_timeout(T).unwrap()).unwrap();
    assert_eq!(hello["type"], "auth_ok", "{hello}");
    let reset = |id: u64| call(&app, sid, &rx, id, json!({"type": "network/reset", "confirm": "RESET", "channel": 15}));
    ok(&reset(1));
    let again = reset(2);
    assert_eq!(ok(&again)["previous_backup"]["kept"], "network/backup/replaced", "{again}");
    assert!(!again.to_string().contains("\"key\""), "no keys in the answer: {again}");
    assert!(r.ncp.store_state().kv.contains_key(crate::admin::LAST_BACKUP_KEY), "kept in the host store");
    assert!(r.ncp.store_state().kv.keys().any(|k| k.starts_with(crate::admin::REPLACED_BACKUP_PREFIX)), "kept as the replaced network's");
    assert_eq!(err_code(&call(&app, sid, &rx, 3, json!({"type": "network/backup/last"}))), "unauthorized");
    assert_eq!(err_code(&call(&app, sid, &rx, 5, json!({"type": "network/backup/replaced"}))), "unauthorized");
    assert_eq!(err_code(&call(&app, sid, &rx, 4, json!({"type": "network/backup"}))), "unauthorized");
    app.shutdown();
}

#[test]
fn hub_settings_through_the_platform() {
    let r = rig(Store::volatile());
    let ring = crate::LogRing::new(1024);
    ring.push("INFO hub: started");
    let p = Arc::new(TestPlatform { ring: Some(ring), ..TestPlatform::default() });
    let app = admin_app(&r, Some(p.clone()));
    let (sid, rx) = session(&app);
    let sys = call(&app, sid, &rx, 1, json!({"type": "hub/system"}));
    let sys = ok(&sys);
    assert_eq!(sys["heap"]["free"], 65000);
    assert_eq!(sys["app"]["sessions"], 1);
    assert_eq!(sys["ncp"]["fw"], "sim-ncp 0.1.0");
    // Random per start of the app (API 1.4).
    assert_eq!(sys["boot_id"].as_str().map(str::len), Some(8), "{sys}");
    let logs = call(&app, sid, &rx, 2, json!({"type": "hub/logs", "lines": 5}));
    assert_eq!(ok(&logs)["lines"], json!(["INFO hub: started"]));
    let w = call(&app, sid, &rx, 3, json!({"type": "hub/wifi/set", "ssid": "home", "password": "short"}));
    assert_eq!(err_code(&w), "invalid_value");
    let w = call(&app, sid, &rx, 4, json!({"type": "hub/wifi/set", "ssid": "home", "password": "longenough"}));
    ok(&w);
    assert_eq!(p.wifi.lock().unwrap().clone(), Some(("home".into(), "longenough".into())));
    let t = call(&app, sid, &rx, 5, json!({"type": "hub/token/rotate"}));
    let token = ok(&t)["token"].as_str().unwrap().to_string();
    assert_eq!(token, "a0a1a2a3a4a5a6a7a8a9aaab");
    assert_eq!(p.token.lock().unwrap().as_deref(), Some(token.as_str()));
    // A new connection needs the new token; this one stays.
    let (tx2, rx2) = mpsc::channel();
    let s2 = app.connect(Box::new(tx2)).unwrap();
    let _ = rx2.recv_timeout(T).unwrap();
    app.text(s2, json!({"type": "auth", "token": "secret"}).to_string());
    let f: J = serde_json::from_str(&rx2.recv_timeout(T).unwrap()).unwrap();
    assert_eq!(f["type"], "auth_invalid");
    let (tx3, rx3) = mpsc::channel();
    let s3 = app.connect(Box::new(tx3)).unwrap();
    let _ = rx3.recv_timeout(T).unwrap();
    app.text(s3, json!({"type": "auth", "token": token}).to_string());
    let f: J = serde_json::from_str(&rx3.recv_timeout(T).unwrap()).unwrap();
    assert_eq!(f["type"], "auth_ok");
    let still = call(&app, sid, &rx, 6, json!({"type": "hub/reboot"}));
    assert_eq!(ok(&still)["rebooting"], true);
    assert_eq!(p.reboots.load(Ordering::SeqCst), 1);
    let m = call(&app, sid, &rx, 7, json!({"type": "hub/mode/set", "mode": "bridge"}));
    assert_eq!(err_code(&m), "failed", "the test platform has no boot modes");
    app.shutdown();
}

/// `hub/identify`: `unsupported` on a hub without a buzzer; with one, the
/// duration (default 5 s, 1–30 s) goes to the platform.
#[test]
fn hub_identify_needs_a_buzzer() {
    let r = rig(Store::volatile());
    let app = admin_app(&r, Some(Arc::new(TestPlatform::default())));
    let (sid, rx) = session(&app);
    assert_eq!(err_code(&call(&app, sid, &rx, 1, json!({"type": "hub/identify"}))), "unsupported");
    app.shutdown();
    let p = Arc::new(TestPlatform { identified: Some(std::sync::Mutex::new(Vec::new())), ..TestPlatform::default() });
    let app = admin_app(&r, Some(p.clone()));
    let (sid, rx) = session(&app);
    assert_eq!(ok(&call(&app, sid, &rx, 1, json!({"type": "hub/identify"})))["duration_s"], 5);
    assert_eq!(ok(&call(&app, sid, &rx, 2, json!({"type": "hub/identify", "duration_s": 30})))["identifying"], true);
    for bad in [json!(0), json!(31), json!("5")] {
        assert_eq!(err_code(&call(&app, sid, &rx, 3, json!({"type": "hub/identify", "duration_s": bad}))), "invalid_value");
    }
    assert_eq!(*p.identified.as_ref().unwrap().lock().unwrap(), [5000, 30_000]);
    app.shutdown();
}

/// `hub/info` fields that follow the NCP session (its features, the
/// coordinator, the NCP's board) are announced when they change:
/// `hub_updated` (topic `network`, API 1.4).
#[test]
fn hub_info_changes_are_announced() {
    let r = rig(Store::volatile());
    let app = admin_app(&r, None);
    let (sid, rx) = session(&app);
    ok(&call(&app, sid, &rx, 1, json!({"type": "subscribe", "topics": ["network"]})));
    let maint = |id| ok(&call(&app, sid, &rx, id, json!({"type": "hub/info"})))["maintenance"].clone();
    let t = std::time::Instant::now();
    while !maint(2).as_array().is_some_and(|m| m.contains(&json!("tx_power"))) {
        assert!(t.elapsed() < T, "the session's features");
        std::thread::sleep(Duration::from_millis(20));
    }
    // The NCP restarts without TX power control.
    r.sim.with(|s| s.unsupported.push(ids::NWK_SET_TX_POWER));
    r.sim.reboot();
    let ev = loop {
        let f: J = serde_json::from_str(&rx.recv_timeout(T).unwrap()).unwrap();
        if f["event"]["topic"] == "hub_updated" {
            break f["event"].clone();
        }
    };
    let m = ev["maintenance"].as_array().unwrap();
    assert!(!m.contains(&json!("tx_power")) && m.contains(&json!("ncp_log")), "{ev}");
    assert_eq!(ev.get("coordinator_ieee"), None, "unchanged fields are not repeated: {ev}");
    assert_eq!(maint(3), ev["maintenance"]);
    app.shutdown();
}

/// Before the NCP session is up (a radio firmware its backend refuses)
/// `hub/info` `maintenance` has what works without it: the hooks' (the
/// radio's firmware update, its way out) and the platform's, none of the
/// NCP's. Once the session is up the list is made again with the NCP's
/// and announced (`hub_updated`).
#[test]
fn hook_features_are_listed_before_the_ncp_is_ready() {
    struct Flash;
    impl crate::RequestHook for Flash {
        fn prefix(&self) -> &'static str {
            "ncp/"
        }
        fn feature(&self) -> Option<&'static str> {
            Some("ncp_update")
        }
        fn request(&mut self, _: &str, _: &J) -> Result<J, hub_devices::hub::ApiError> {
            Ok(json!({}))
        }
    }
    // Nothing answers on the NCP's line yet.
    let (host, ncp_end) = pipe::pair();
    let (rx, tx) = host.split();
    let mut hc = HubConfig::default();
    hc.driver.lines = vec![Line::BR_DEFAULT];
    let ncp = Ncp::start(hc, rx, tx, None, Store::volatile(), rng());
    let mut c = cfg();
    c.platform = Some(Arc::new(TestPlatform::default()));
    let app = App::start(ncp.clone(), c);
    app.add_hook(Box::new(Flash));
    let (sid, rx) = session(&app);
    ok(&call(&app, sid, &rx, 1, json!({"type": "subscribe", "topics": ["network"]})));
    let maint = |id| ok(&call(&app, sid, &rx, id, json!({"type": "hub/info"})))["maintenance"].clone();
    let m = maint(2);
    for f in ["ncp_update", "wifi", "reboot"] {
        assert!(m.as_array().unwrap().contains(&json!(f)), "{f} in {m}");
    }
    for f in ["diagnostics", "reset", "change_channel", "tx_power", "energy_scan", "backup"] {
        assert!(!m.as_array().unwrap().contains(&json!(f)), "{f} without the NCP: {m}");
    }
    assert!(!app.status().session_up);
    // The NCP answers.
    let sim = SimNcp::start(ncp_end);
    let ev = loop {
        let f: J = serde_json::from_str(&rx.recv_timeout(T).unwrap()).unwrap();
        if f["event"]["topic"] == "hub_updated" && f["event"].get("maintenance").is_some() {
            break f["event"].clone();
        }
    };
    let m = ev["maintenance"].as_array().unwrap();
    for f in ["ncp_update", "wifi", "diagnostics", "reset", "tx_power", "energy_scan", "backup"] {
        assert!(m.contains(&json!(f)), "{f} once the NCP is up: {ev}");
    }
    assert_eq!(maint(3), ev["maintenance"]);
    app.shutdown();
    ncp.shutdown();
    sim.stop();
}

#[test]
fn crash_reports_and_the_core_dump_in_chunks() {
    use base64::Engine;
    use crate::crash::{Coredump, Firmware, Report};
    let r = rig(Store::volatile());
    let fw = Firmware { version: "tbr-hub-9.9.8".into(), commit: "0123456789ab".into(), elf_sha256: "cd".repeat(32), release: false };
    let dump = Coredump { size: 10_000, checksum: 0xfeed_beef };
    let bytes: Vec<u8> = (0..10_000u32).map(|i| (i * 7 % 251) as u8).collect();
    let crashed = Report {
        reset: "panic".into(),
        kind: "abort".into(),
        reason: "abort() was called at PC 0x421bd48c on core 0".into(),
        firmware: fw.clone(),
        boot_id: Some("0badf00d".into()),
        pc: 0x4037_c318,
        backtrace: vec![0x4037_c315, 0x421b_d489],
        coredump: Some(dump),
        log: vec!["+1.000 INFO hub: started".into()],
        ..Report::default()
    };
    let p = Arc::new(TestPlatform {
        crash: std::sync::Mutex::new(Some(crashed)),
        dump: std::sync::Mutex::new(Some((dump, bytes.clone()))),
        boot: Some(0x1234_abcd),
        ..TestPlatform::default()
    });
    let app = admin_app(&r, Some(p.clone()));
    let (sid, rx) = session(&app);
    let sys = call(&app, sid, &rx, 1, json!({"type": "hub/system"}));
    let sys = ok(&sys);
    // Told once the record is kept (the platform drops its copy then).
    assert_eq!(p.stored.load(Ordering::SeqCst), 1);
    // The platform's boot ID is the one its crash records keep.
    assert_eq!(sys["boot_id"], "1234abcd");
    assert_eq!((sys["crash"]["records"].as_u64(), sys["crash"]["unacked"].as_u64()), (Some(1), Some(1)), "{sys}");
    let info = call(&app, sid, &rx, 2, json!({"type": "hub/info"}));
    assert!(ok(&info)["maintenance"].as_array().unwrap().contains(&json!("crash")));
    // The list: the records without their logs.
    let l = call(&app, sid, &rx, 3, json!({"type": "hub/crash"}));
    let l = ok(&l);
    let rec = &l["records"][0];
    assert_eq!((rec["id"].as_u64(), rec["acked"].as_bool(), rec["running"].as_bool()), (Some(1), Some(false), Some(false)), "{l}");
    assert_eq!(rec["coredump_available"], true);
    assert_eq!(rec["backtrace"], json!(["0x4037c315", "0x421bd489"]));
    assert_eq!(rec["firmware"], json!({"version": "tbr-hub-9.9.8", "commit": "0123456789ab", "elf_sha256": "cd".repeat(32), "release": false}));
    assert_eq!(rec["coredump"], json!({"size": 10_000, "checksum": "feedbeef"}));
    assert!(rec.get("log").is_none() && rec.get("report").is_none(), "{rec}");
    assert_eq!(l["coredump"], json!({"size": 10_000, "checksum": "feedbeef", "record": 1, "mismatch": false}));
    assert_eq!(l["firmware"], json!({"version": "tbr-hub-9.9.9", "commit": "c0ffee", "elf_sha256": "ab".repeat(32), "release": true}));
    assert_eq!(l["coredump_kept"], true);
    // One record with its log.
    let one = call(&app, sid, &rx, 4, json!({"type": "hub/crash", "record": 1}));
    let one = ok(&one);
    assert_eq!(one["records"].as_array().map(Vec::len), Some(1));
    assert_eq!(one["records"][0]["log"], json!(["+1.000 INFO hub: started"]));
    assert_eq!(one["records"][0]["reason"], rec["reason"]);
    let c = call(&app, sid, &rx, 5, json!({"type": "hub/crash", "record": 2}));
    assert_eq!(err_code(&c), "not_found");
    // The dump's ELF in chunks.
    let mut got = Vec::new();
    for (i, want_done) in [false, false, true].into_iter().enumerate() {
        let c = call(&app, sid, &rx, 10 + i as u64, json!({"type": "hub/crash/coredump", "offset": got.len(), "length": 4096}));
        let c = ok(&c);
        assert_eq!((c["size"].as_u64(), c["done"].as_bool(), c["record"].as_u64(), c["mismatch"].as_bool()), (Some(10_000), Some(want_done), Some(1), Some(false)));
        got.extend(base64::engine::general_purpose::STANDARD.decode(c["data"].as_str().unwrap()).unwrap());
    }
    assert_eq!(got, bytes);
    let c = call(&app, sid, &rx, 20, json!({"type": "hub/crash/coredump", "length": 1_000_000}));
    assert_eq!(base64::engine::general_purpose::STANDARD.decode(ok(&c)["data"].as_str().unwrap()).unwrap().len(), crate::crash::CHUNK_MAX);
    let c = call(&app, sid, &rx, 21, json!({"type": "hub/crash/coredump", "offset": 10_001}));
    assert_eq!(err_code(&c), "invalid_value");
    // A dump no record claims (another crash's) is a mismatch.
    p.dump.lock().unwrap().as_mut().unwrap().0.checksum = 1;
    let l = call(&app, sid, &rx, 22, json!({"type": "hub/crash"}));
    assert_eq!((&ok(&l)["coredump"]["record"], &ok(&l)["coredump"]["mismatch"]), (&J::Null, &json!(true)));
    assert_eq!(ok(&l)["records"][0]["coredump_available"], false);
    p.dump.lock().unwrap().as_mut().unwrap().0.checksum = 0xfeed_beef;
    // Seen, then removed with the dump it owns.
    let a = call(&app, sid, &rx, 30, json!({"type": "hub/crash/ack", "record": 1}));
    assert_eq!(ok(&a), &json!({"acked": 1}));
    let sys = call(&app, sid, &rx, 31, json!({"type": "hub/system"}));
    assert_eq!(ok(&sys)["crash"]["unacked"], 0);
    let l = call(&app, sid, &rx, 32, json!({"type": "hub/crash"}));
    assert_eq!(ok(&l)["records"][0]["acked"], true);
    let c = call(&app, sid, &rx, 33, json!({"type": "hub/crash/clear", "record": 7}));
    assert_eq!(err_code(&c), "not_found");
    let c = call(&app, sid, &rx, 34, json!({"type": "hub/crash/clear", "record": 1}));
    assert_eq!(ok(&c), &json!({"cleared": 1, "coredump_erased": true}));
    assert!(p.dump.lock().unwrap().is_none());
    let l = call(&app, sid, &rx, 35, json!({"type": "hub/crash"}));
    assert_eq!((ok(&l)["records"].as_array().map(Vec::len), &ok(&l)["coredump"]), (Some(0), &J::Null));
    let c = call(&app, sid, &rx, 36, json!({"type": "hub/crash/coredump"}));
    assert_eq!(err_code(&c), "not_found");
    app.shutdown();
}

#[test]
fn crash_records_of_an_earlier_format_go_at_the_start() {
    let mut st = Store::volatile();
    st.kv_put("crash/seq", b"3").unwrap();
    // A development build's record (`acked` and `log` inside): spliced, it
    // gave a second `acked` that hid the seen marker.
    st.kv_put("crash/r/2", br#"{"acked":true,"id":2,"log":["x"],"reset":"panic"}"#).unwrap();
    let kept = crate::crash::Report { reset: "task_watchdog".into(), ..Default::default() };
    st.kv_put("crash/r/3", kept.record_json(3, None).unwrap().as_bytes()).unwrap();
    let r = rig(st);
    // A board without a core dump partition (the 4 MB S3) says so.
    let app = admin_app(&r, Some(Arc::new(TestPlatform { no_coredump: true, ..TestPlatform::default() })));
    let (sid, rx) = session(&app);
    let sys = call(&app, sid, &rx, 1, json!({"type": "hub/system"}));
    assert_eq!(ok(&sys)["crash"], json!({"crashed": false, "records": 1, "unacked": 1}));
    let l = call(&app, sid, &rx, 6, json!({"type": "hub/crash"}));
    assert_eq!((&ok(&l)["coredump_kept"], &ok(&l)["coredump"]), (&json!(false), &J::Null));
    let l = call(&app, sid, &rx, 2, json!({"type": "hub/crash"}));
    let recs = ok(&l)["records"].as_array().unwrap().clone();
    assert_eq!(recs.iter().map(|r| (r["id"].as_u64(), r["acked"].as_bool())).collect::<Vec<_>>(), [(Some(3), Some(false))]);
    let a = call(&app, sid, &rx, 3, json!({"type": "hub/crash/ack"}));
    assert_eq!(ok(&a), &json!({"acked": 1}));
    let l = call(&app, sid, &rx, 4, json!({"type": "hub/crash"}));
    assert_eq!(ok(&l)["records"][0]["acked"], true);
    let sys = call(&app, sid, &rx, 5, json!({"type": "hub/system"}));
    assert_eq!(ok(&sys)["crash"]["unacked"], 0);
    app.shutdown();
}

#[test]
fn hub_settings_without_a_platform_are_unsupported() {
    let r = rig(Store::volatile());
    let app = admin_app(&r, None);
    let (sid, rx) = session(&app);
    let f = call(&app, sid, &rx, 1, json!({"type": "hub/token/rotate"}));
    assert_eq!(err_code(&f), "unsupported");
    let f = call(&app, sid, &rx, 2, json!({"type": "hub/system"}));
    assert!(ok(&f)["app"].is_object());
    app.shutdown();
}

#[test]
fn cached_network_map_is_null_before_the_first_scan() {
    let r = rig(Store::volatile());
    let app = admin_app(&r, None);
    let (sid, rx) = session(&app);
    let f = call(&app, sid, &rx, 1, json!({"type": "network/topology", "refresh": false}));
    assert_eq!(ok(&f), &J::Null);
    assert!(r.sim.state().aps.iter().all(|p| p.get(5..7) != Some(&[0x31, 0x00])), "no scan started");
    app.shutdown();
}

#[test]
fn large_network_map_and_full_diagnostics_are_valid_frames() {
    use hub_ncp::sim::SimRemote;
    let r = rig(Store::volatile());
    let app = admin_app(&r, None);
    let (sid, rx) = session(&app);
    form(&app, sid, &rx, 15);
    // 8 routers in a chain, each with 6 end devices.
    let ieee = |n: u16| { let mut b = [0x77; 8]; b[..2].copy_from_slice(&n.to_le_bytes()); b };
    r.sim.with(|s| {
        s.neighbors = Some(vec![(ieee(0x100), 0x100, 1, 2)]);
        s.remotes = (0..8u16)
            .map(|i| {
                let nwk = 0x100 + i;
                let mut nb: Vec<_> = (0..6u16).map(|e| (ieee(0x1000 + i * 16 + e), 0x1000 + i * 16 + e, 2, 1, 100)).collect();
                if i < 7 {
                    nb.push((ieee(nwk + 1), nwk + 1, 1, 2, 150));
                }
                SimRemote { nwk, ieee: ieee(nwk), neighbors: nb, routes: vec![(0, 0, 0)] }
            })
            .collect();
        s.counters = (0x0101u16..0x0119).chain(0x0201..0x0209).chain(0x0301..0x0307).map(|i| (i, 7)).collect();
    });
    let map = job(&app, sid, &rx, 1, json!({"type": "network/topology"}));
    let map = ok(&map);
    assert_eq!(map["nodes"].as_array().unwrap().len(), 1 + 8 + 48);
    assert!(map["nodes"].as_array().unwrap().iter().filter(|n| n["type"] == "router").all(|n| n["scanned"] == true));
    let d = call(&app, sid, &rx, 2, json!({"type": "network/diagnostics"}));
    let d = ok(&d);
    assert_eq!(d["counters"].as_array().unwrap().len(), 38);
    assert!(d["counters"].as_array().unwrap().iter().any(|c| c["name"] == "mac_tx_no_ack" && c["group"] == "mac"));
    app.shutdown();
}

#[test]
fn restore_of_many_devices_in_batches() {
    let r = rig(Store::volatile());
    let app = admin_app(&r, None);
    let (sid, rx) = session(&app);
    let devices: Vec<J> = (0..45u16)
        .map(
            |i| json!({"ieee_address": format!("00158d00{:08x}", 0x1000 + u32::from(i)), "nwk_address": format!("{:04x}", 0x2000 + i), "is_child": i % 3 == 0}),
        )
        .collect();
    let backup = json!({
        "metadata": {"format": "zigpy/open-coordinator-backup", "version": 1},
        "coordinator_ieee": "020100000000515a", "pan_id": "1234", "extended_pan_id": "00112233aabbccdd",
        "channel": 20, "channel_mask": [20], "security_level": 5,
        "network_key": {"key": "0102030405060708090a0b0c0d0e0f10", "sequence_number": 0, "frame_counter": 5000},
        "devices": devices[..20],
    });
    let f = call(&app, sid, &rx, 1, json!({"type": "network/restore", "backup": backup, "more": true}));
    assert_eq!(ok(&f)["staged_devices"], 20);
    let f = call(&app, sid, &rx, 2, json!({"type": "network/restore", "devices": devices[20..40], "more": true}));
    assert_eq!(ok(&f)["staged_devices"], 40);
    let f = call(&app, sid, &rx, 3, json!({"type": "network/restore", "devices": devices[40..]}));
    assert_eq!(ok(&f)["devices"], 45);
    assert_eq!(ok(&f)["children"], 15);
    let st = r.sim.state();
    assert_eq!((st.pan_id, st.channel, st.table_devices.len()), (0x1234, 20, 45));
    app.shutdown();
}

/// NCP 0.1.13 and before take 64 keys and do not say so.
#[test]
fn an_older_radio_is_to_be_updated_before_a_large_restore() {
    let r = rig(Store::volatile());
    let app = admin_app(&r, None);
    let (sid, rx) = session(&app);
    let link = json!({"key": "42".repeat(16), "tx_counter": 1, "rx_counter": 1});
    let mut devices: Vec<J> = (0..65u32).map(|i| json!({"ieee_address": format!("00158d00{i:08x}"), "is_child": false, "link_key": link})).collect();
    let mut backup = json!({
        "metadata": {"format": "zigpy/open-coordinator-backup", "version": 1},
        "coordinator_ieee": "020100000000515a", "pan_id": "1234", "extended_pan_id": "00112233aabbccdd",
        "channel": 20, "channel_mask": [20], "security_level": 5,
        "network_key": {"key": "0102030405060708090a0b0c0d0e0f10", "sequence_number": 0, "frame_counter": 5000},
        "devices": devices,
    });
    let f = call(&app, sid, &rx, 1, json!({"type": "network/restore", "backup": backup}));
    let e = f["error"]["message"].as_str().unwrap_or_else(|| panic!("{f}"));
    assert!(e.contains("only 64 of the backup's 65 devices") && e.contains("Update the radio first") && e.contains("0.1.14"), "{e}");
    assert_eq!(r.sim.state().network_state, 0);
    devices.pop();
    backup["devices"] = J::Array(devices);
    let f = call(&app, sid, &rx, 2, json!({"type": "network/restore", "backup": backup}));
    assert_eq!((&ok(&f)["link_keys_on_ncp"], &ok(&f)["devices_without_key"]["count"]), (&json!(64), &json!(0)));
    app.shutdown();
}

/// The energy scan requests the simulated NCP got (one a pass).
fn energy_scans(r: &Rig) -> usize {
    r.sim.with(|s| s.requests.iter().filter(|(id, retry)| *id == ids::NWK_ENERGY_SCAN && !retry).count())
}

#[test]
fn scans_are_background_jobs_that_leave_the_api_usable() {
    let r = rig(Store::volatile());
    let app = admin_app(&r, Some(Arc::new(TestPlatform::default())));
    let (sid, rx) = session(&app);
    form(&app, sid, &rx, 15);
    ok(&call(&app, sid, &rx, 1, json!({"type": "subscribe", "topics": ["network"]})));
    // Each pass waits for the test (the NCP holds its request): the job
    // runs while the test looks at it.
    r.sim.with(|s| s.hold = Some(ids::NWK_ENERGY_SCAN));
    let start = call(&app, sid, &rx, 2, json!({"type": "network/energy_scan", "passes": 3}));
    let job = ok(&start)["job"].as_u64().unwrap();
    assert_eq!(ok(&start)["passes"], 3);
    // The firmware sees it (the Dongle-M refuses a return to stock then).
    assert!(app.wait(T, |s| s.jobs == 1), "{:?}", app.status());

    // The rest of the API answers; only another radio job is busy.
    let info = call(&app, sid, &rx, 3, json!({"type": "network/info"}));
    ok(&info);
    let d = call(&app, sid, &rx, 4, json!({"type": "network/diagnostics"}));
    ok(&d);
    let again = call(&app, sid, &rx, 5, json!({"type": "network/active_scan"}));
    assert_eq!(err_code(&again), "busy");
    // A second client (a reconnecting UI) finds the running job.
    let (sid2, rx2) = session(&app);
    let jobs = call(&app, sid2, &rx2, 1, json!({"type": "network/jobs"}));
    let running = ok(&jobs)["running"].as_array().unwrap().clone();
    assert_eq!((running.len(), running[0]["job"].as_u64(), running[0]["kind"].as_str()), (1, Some(job), Some("energy_scan")));
    assert_eq!(running[0]["passes"], 3);

    // Progress events (once a second) and a partial result after pass 1;
    // then cancel during pass 2: the scan stops after it.
    r.sim.with(|s| s.release_held += 1);
    let mut progress = Vec::new();
    let mut partial = None;
    while partial.is_none() {
        let f: J = serde_json::from_str(&rx.recv_timeout(T).unwrap()).unwrap();
        if f["type"] == "job_result" && f["partial"] == true {
            partial = Some(f);
        } else if f["type"] == "event" && f["event"]["topic"] == "job_progress" {
            progress.push(f["event"].clone());
        }
    }
    let partial = partial.unwrap();
    assert_eq!((partial["job"].as_u64(), partial["result"]["passes"].as_u64()), (Some(job), Some(1)));
    assert!(progress.iter().all(|p| p["job"] == job && p["progress"].as_f64().unwrap() <= 1.0), "{progress:?}");
    let t = std::time::Instant::now();
    while energy_scans(&r) < 2 {
        assert!(t.elapsed() < T, "pass 2 never started");
        std::thread::sleep(Duration::from_millis(5));
    }
    let c = call(&app, sid, &rx, 6, json!({"type": "network/job/cancel", "job": job}));
    assert_eq!(ok(&c)["cancelling"], true);
    r.sim.with(|s| s.release_held += 1);
    let (mut result, mut done) = (None, None);
    while result.is_none() || done.is_none() {
        let f: J = serde_json::from_str(&rx.recv_timeout(T).unwrap()).unwrap();
        if f["type"] == "job_result" && f["partial"] == false {
            result = Some(f);
        } else if f["type"] == "event" && f["event"]["topic"] == "job_done" {
            done = Some(f["event"].clone());
        }
    }
    let (result, done) = (result.unwrap(), done.unwrap());
    assert_eq!(done["cancelled"], true);
    assert_eq!(result["result"]["cancelled"], true);
    assert_eq!(result["result"]["passes"], 2, "{result}");
    assert_eq!(result["result"]["channels"].as_array().unwrap().len(), 16);
    assert_eq!(energy_scans(&r), 2, "no pass 3");
    r.sim.with(|s| s.hold = None);
    // Kept for clients that come later; the job is gone from the board.
    let kept = call(&app, sid2, &rx2, 2, json!({"type": "network/job/result", "kind": "energy_scan"}));
    assert_eq!((ok(&kept)["job"].as_u64(), ok(&kept)["result"]["cancelled"].as_bool()), (Some(job), Some(true)));
    let jobs = call(&app, sid2, &rx2, 3, json!({"type": "network/jobs"}));
    assert_eq!(ok(&jobs)["running"], json!([]));
    assert!(app.wait(T, |s| s.jobs == 0), "{:?}", app.status());
    let gone = call(&app, sid, &rx, 7, json!({"type": "network/job/cancel", "job": job}));
    assert_eq!(err_code(&gone), "not_found");

    // A failing job reports to its session and as `job_failed`.
    r.sim.with(|s| s.unsupported.push(ids::NWK_ACTIVE_SCAN));
    let a = self::job(&app, sid, &rx, 8, json!({"type": "network/active_scan"}));
    assert_eq!(err_code(&a), "unsupported");
}

#[test]
fn jobs_run_on_the_worker_and_only_a_second_one_needs_heap() {
    let r = rig(Store::volatile());
    let p = Arc::new(TestPlatform::default());
    let app = admin_app(&r, Some(p.clone()));
    let (sid, rx) = session(&app);
    form(&app, sid, &rx, 15);
    // Fragmented heap: no block for a job stack. The worker's stack
    // exists already, so jobs one at a time still run, again and again.
    *p.heap.lock().unwrap() = Some((30 * 1024, 8 * 1024));
    for i in 1..=5 {
        ok(&call(&app, sid, &rx, i, json!({"type": "network/diagnostics"})));
    }
    // A second job while the worker scans (the NCP holds the scan until
    // the end) needs a thread of its own.
    r.sim.with(|s| s.hold = Some(ids::NWK_ENERGY_SCAN));
    let s = call(&app, sid, &rx, 10, json!({"type": "network/energy_scan"}));
    ok(&s);
    let d = call(&app, sid, &rx, 11, json!({"type": "network/diagnostics"}));
    assert_eq!(err_code(&d), "busy");
    assert!(d["error"]["message"].as_str().unwrap().contains("low memory (30 KB free, largest block 8 KB"), "{d}");
    *p.heap.lock().unwrap() = Some((60 * 1024, 31 * 1024));
    ok(&call(&app, sid, &rx, 12, json!({"type": "network/diagnostics"})));
    // Requests that need no job thread are not affected.
    *p.heap.lock().unwrap() = Some((4 * 1024, 4 * 1024));
    ok(&call(&app, sid, &rx, 13, json!({"type": "network/jobs"})));
    r.sim.with(|s| s.hold = None);
}

/// The admission's `busy` path with the figures of a Dongle Max: no block
/// of byte-accessible RAM for a job thread's stack (`Platform::heap`)
/// while `hub/system` shows plenty of internal RAM in all. The job is
/// refused `busy` with the free bytes and the largest block in its
/// message, and never starts; the API and the radio's running job go on.
/// This checks the app's side only: the bug was the firmware's wiring
/// (`Platform::heap` gave the internal RAM in all, IRAM only 32-bit
/// accesses reach included), now `logs::dram_heap()` in `firmware/gateway`
/// and `firmware/hub`, which no host test reaches: the Dongle Max HIL list
/// checks it (`docs/dongle-max.md`).
#[test]
fn a_job_without_a_stack_block_is_refused_busy_with_its_figures() {
    let r = rig(Store::volatile());
    let p = Arc::new(TestPlatform::default());
    *p.heap_all.lock().unwrap() = Some((150 * 1024, 90 * 1024));
    *p.heap.lock().unwrap() = Some((40 * 1024, 8 * 1024));
    let app = admin_app(&r, Some(p.clone()));
    let (sid, rx) = session(&app);
    form(&app, sid, &rx, 15);
    let sys = call(&app, sid, &rx, 1, json!({"type": "hub/system"}));
    assert_eq!((&ok(&sys)["heap"]["free"], &ok(&sys)["heap"]["dram"]["largest_block"]), (&json!(150 * 1024), &json!(8 * 1024)));
    // A scan keeps the worker (the NCP holds it until the checks are
    // done): the next job needs a stack of its own.
    r.sim.with(|s| s.hold = Some(ids::NWK_ENERGY_SCAN));
    let scan = call(&app, sid, &rx, 2, json!({"type": "network/energy_scan"}));
    let scan = ok(&scan)["job"].as_u64().unwrap();
    let d = call(&app, sid, &rx, 3, json!({"type": "network/diagnostics"}));
    assert_eq!(err_code(&d), "busy");
    assert!(d["error"]["message"].as_str().unwrap().contains("(40 KB free, largest block 8 KB, of byte-accessible internal RAM)"), "{d}");
    let jobs = call(&app, sid, &rx, 4, json!({"type": "network/jobs"}));
    let running = ok(&jobs)["running"].as_array().unwrap().clone();
    assert_eq!((running.len(), running[0]["job"].as_u64()), (1, Some(scan)), "not started: {jobs}");
    ok(&call(&app, sid, &rx, 5, json!({"type": "network/info"})));
    // The scan ends with its result.
    r.sim.with(|s| s.hold = None);
    loop {
        let f: J = serde_json::from_str(&rx.recv_timeout(T).unwrap()).unwrap();
        if f["type"] == "job_result" && f["job"] == scan && f["partial"] == false {
            assert!(f.get("error").is_none(), "{f}");
            break;
        }
    }
    assert!(app.wait(T, |s| s.jobs == 0), "{:?}", app.status());
    // A block for the stack: the job runs.
    *p.heap.lock().unwrap() = Some((40 * 1024, 20 * 1024));
    ok(&call(&app, sid, &rx, 6, json!({"type": "network/diagnostics"})));
}

/// An import's staging keeps 24 KiB free in the heap its data come from
/// (`Platform::data_heap_free`, PSRAM included), not in byte-accessible
/// internal RAM: with little of that but ample PSRAM (the Dongle Max) it is
/// staged; with both low it is refused `busy` and dropped. A platform that
/// does not tell its data heap is judged by `Platform::heap`.
#[test]
fn an_import_is_staged_by_the_heap_its_data_come_from() {
    let r = rig(Store::volatile());
    let p = Arc::new(TestPlatform::default());
    let app = admin_app(&r, Some(p.clone()));
    let (sid, rx) = session(&app);
    // The network part of an import document (generated values) and no
    // devices yet.
    let doc = json!({
        "format": "zigbee-rs-hub/import", "version": 1, "source": {"kind": "z2m", "name": "Zigbee2MQTT 2.1.3"},
        "devices": [],
        "network": {
            "metadata": {"format": "zigpy/open-coordinator-backup", "version": 1, "source": "zigbee-herdsman@3.2.0",
                "internal": {"date": "2026-11-20T10:00:00.000Z", "znpVersion": 2}},
            "stack_specific": {"zstack": {"tclk_seed": "77777777777777777777777777777777"}},
            "coordinator_ieee": "020100000000515a", "pan_id": "1b2c", "extended_pan_id": "a1a1a1a1a1a1a1a1",
            "nwk_update_id": 0, "security_level": 5, "channel": 15, "channel_mask": [15],
            "network_key": {"key": "8899aabbccddeeff0011223344556677", "sequence_number": 0, "frame_counter": 5000},
            "devices": []
        }
    });
    let stage = |id: u64| call(&app, sid, &rx, id, json!({"type": "network/import/preview", "document": doc, "more": true}));
    let next = |id: u64| call(&app, sid, &rx, id, json!({"type": "network/import/preview", "devices": [], "more": true}));
    *p.heap.lock().unwrap() = Some((20 * 1024, 10 * 1024));
    *p.data_heap.lock().unwrap() = Some(1500 * 1024);
    assert_eq!(ok(&stage(1))["staged_devices"], 0);
    assert_eq!(ok(&next(2))["staged_devices"], 0, "still staged");
    *p.data_heap.lock().unwrap() = Some(20 * 1024);
    let low = next(3);
    assert_eq!(err_code(&low), "busy");
    assert!(low["error"]["message"].as_str().unwrap().contains("low memory (20 KB free)"), "{low}");
    assert_eq!(err_code(&next(4)), "invalid_value", "the staging was dropped");
    assert_eq!(err_code(&stage(5)), "busy");
    // No data heap figure: byte-accessible internal RAM decides.
    *p.data_heap.lock().unwrap() = None;
    assert_eq!(err_code(&stage(6)), "busy");
    *p.heap.lock().unwrap() = Some((80 * 1024, 40 * 1024));
    ok(&stage(7));
}

/// A coordinator backup of network `ext` (each byte), without devices.
pub(crate) fn network_backup(ext: &str) -> J {
    json!({
        "metadata": {"format": "zigpy/open-coordinator-backup", "version": 1, "source": "zigbee-herdsman@3.2.0", "internal": {}},
        "stack_specific": {"zstack": {"tclk_seed": "77777777777777777777777777777777"}},
        "coordinator_ieee": "020100000000515a", "pan_id": "1b2c", "extended_pan_id": ext.repeat(8),
        "nwk_update_id": 0, "security_level": 5, "channel": 15, "channel_mask": [15],
        "network_key": {"key": "8899aabbccddeeff0011223344556677", "sequence_number": 0, "frame_counter": 5000},
        "devices": []
    })
}

/// An import of `devices` that puts the radio on network `ext` (each byte)
/// with `force` and `confirm`.
pub(crate) fn import(app: &App, sid: u64, rx: &Receiver<String>, id: u64, ext: &str, devices: Vec<J>, more: J) -> J {
    let doc = json!({
        "format": "zigbee-rs-hub/import", "version": 1, "source": {"kind": "z2m", "name": "Zigbee2MQTT 2.1.3"}, "devices": devices,
        "network": network_backup(ext)
    });
    let mut req = json!({"type": "network/import", "document": doc, "force": true, "confirm": true});
    for (k, v) in more.as_object().unwrap() {
        req[k] = v.clone();
    }
    call(app, sid, rx, id, req)
}

/// Device `i` of an import, of `model`, with `eps` endpoints (several: a
/// metering strip).
pub(crate) fn import_entry(i: u16, model: &str, eps: u8) -> J {
    let clusters = if eps > 1 { [0x0006, 0x0702, 0x0B04] } else { [0, 3, 6] };
    let ep = |e: u8| json!({"id": e, "profile": 260, "device_id": 81, "in": clusters, "out": []});
    json!({"ieee": format!("{:016x}", DEV + u64::from(i)), "nwk": 0x2000 + i, "name": format!("Plug {i}"), "type": "router",
        "manufacturer": "zigbee-rs", "model": model, "power_source": 1, "endpoints": (1..=eps).map(ep).collect::<Vec<_>>()})
}

fn ext_pan_id(app: &App, sid: u64, rx: &Receiver<String>) -> J {
    ok(&call(app, sid, rx, 90, json!({"type": "network/info"})))["ext_pan_id"].clone()
}

/// An import the hub has no memory for is refused before the radio leaves
/// its network: by the endpoints of its devices, not by their number or
/// their models' names (what definitions make of them is kept once).
#[test]
fn an_import_without_the_memory_for_it_changes_nothing() {
    let r = rig(Store::volatile());
    r.ncp.form(hub_ncp::FormRequest::default()).unwrap();
    let p = Arc::new(TestPlatform::default());
    let app = admin_app(&r, Some(p.clone()));
    let (sid, rx) = session(&app);
    let before = ext_pan_id(&app, sid, &rx);
    *p.heap.lock().unwrap() = Some((95 * 1024, 60 * 1024));
    // Imported once with one endpoint, now with all it has.
    let small = import(&app, sid, &rx, 1, "a1", vec![import_entry(0, "SIM-STRIP", 1)], json!({}));
    assert_eq!(ok(&small)["stored"], true, "{small}");
    assert_ne!(ext_pan_id(&app, sid, &rx), before);
    for (i, eps, needs) in [(0, 14, "these devices need"), (1, 14, "these devices need"), (1, 200, "with 200 endpoints needs")] {
        let low = import(&app, sid, &rx, 2, "a2", vec![import_entry(i, "SIM-STRIP", eps)], json!({}));
        assert_eq!(err_code(&low), "busy", "{low}");
        let m = low["error"]["message"].as_str().unwrap();
        assert!(m.contains("95 KB free") && m.contains(needs) && m.contains("nothing was changed"), "{m}");
        assert_eq!(ext_pan_id(&app, sid, &rx), "a1a1a1a1a1a1a1a1", "the radio's network stays");
    }
    // Generic devices, every one another model.
    let fleet: Vec<J> = (0..24).map(|i| import_entry(i, &format!("SIM-PLUG-{i}"), 1)).collect();
    let done = import(&app, sid, &rx, 3, "a3", fleet.clone(), json!({}));
    let n = |k: &str| ok(&done)["devices"][k].as_u64();
    assert_eq!((n("new"), n("replace"), &ok(&done)["stored"]), (Some(23), Some(1), &json!(true)), "{done}");
    // What is left with them in is enough to repeat an import cut short.
    *p.heap.lock().unwrap() = Some((45 * 1024, 30 * 1024));
    let again = import(&app, sid, &rx, 4, "a3", fleet, json!({}));
    assert_eq!((&ok(&again)["network"]["action"], &ok(&again)["devices"]["replace"]), (&json!("same"), &json!(24)), "{again}");
    stop(&app);
    r.ncp.shutdown();
    r.sim.stop();
}

/// An import that would exceed the hub's device limit, or for whose records
/// the store has no room, is refused before the radio leaves its network;
/// nothing is removed for it.
#[test]
fn an_import_beyond_the_device_limit_or_the_store_changes_nothing() {
    let r = rig(Store::volatile());
    r.ncp.form(hub_ncp::FormRequest::default()).unwrap();
    // A Green Power device: not one of the Zigbee devices, but it counts.
    let gp = {
        use hub_devices::{device::DeviceKind, hub::import::snapshot};
        let gpd_id = hub_coord::gp::GpdId::SrcId(0x0171_1122);
        let mut s = snapshot(&plug(0), 0);
        (s.id, s.kind) = (gpd_id.device_id(), DeviceKind::Gp { gpd_id });
        s
    };
    r.ncp.with_store(|s| s.kv_put(&format!("dev/{}", gp.id), &crate::registry::encode(&gp))).unwrap();
    let app = App::start(r.ncp.clone(), AppConfig { max_devices: Some(6), ..cfg() });
    assert!(app.wait(T, |s| s.endpoint_registered && s.devices == 1));
    let (sid, rx) = session(&app);
    let list = |from: u16| (from..from + 4).map(|i| import_entry(i, "SIM-PLUG", 1)).collect::<Vec<_>>();
    ok(&import(&app, sid, &rx, 1, "a1", list(0), json!({})));
    let unchanged = |what: &str| {
        assert_eq!(ext_pan_id(&app, sid, &rx), "a1a1a1a1a1a1a1a1", "{what}: the radio's network stays");
        let devices = ok(&call(&app, sid, &rx, 91, json!({"type": "devices/list"}))).as_array().unwrap().len();
        let stored = r.ncp.with_store(|s| s.kv_keys("dev/").len());
        assert_eq!((devices, stored), (5, 5), "{what}");
    };
    unchanged("imported");
    let full = import(&app, sid, &rx, 2, "a2", list(2), json!({"remove_missing": true}));
    assert_eq!(err_code(&full), "device_limit", "{full}");
    unchanged("beyond the limit");
    let filled = r.ncp.with_store(|s| (0..3000u32).take_while(|i| s.kv_put(&format!("x/{i:04}"), &[*i as u8; 100]).is_ok()).count());
    assert!(filled < 3000);
    let full = import(&app, sid, &rx, 3, "a2", vec![import_entry(4, "SIM-PLUG", 1)], json!({"remove_missing": true}));
    assert_eq!(err_code(&full), "store_full", "{full}");
    unchanged("a full store");
    // Records of devices it has, which may grow, and groups count, too.
    let mut named = list(0);
    for d in &mut named {
        d["name"] = "n".repeat(60).into();
    }
    let full = import(&app, sid, &rx, 4, "a1", named, json!({}));
    assert_eq!(err_code(&full), "store_full", "{full}");
    let groups: Vec<J> = (1..=100).map(|i| json!({"id": i, "name": format!("Group {i}"), "members": []})).collect();
    let full = import(&app, sid, &rx, 5, "a1", Vec::new(), json!({"groups": groups}));
    assert_eq!(err_code(&full), "store_full", "{full}");
    unchanged("a full store");
    stop(&app);
    r.ncp.shutdown();
    r.sim.stop();
}

/// `network/registry/clear` deletes a record that could not be read, too:
/// the device imported afterwards is stored.
#[test]
fn a_device_whose_unreadable_record_was_cleared_is_stored() {
    let r = rig(Store::volatile());
    r.ncp.form(hub_ncp::FormRequest::default()).unwrap();
    let key = format!("dev/{}", hub_devices::hub::zigbee_id(DEV));
    r.ncp.with_store(|s| s.kv_put(&key, &[0xB7, 0x7F, 1])).unwrap();
    let app = admin_app(&r, None);
    assert!(app.wait(T, |s| s.registry_unreadable.0 == 1), "{:?}", app.status().registry_unreadable);
    let (sid, rx) = session(&app);
    ok(&call(&app, sid, &rx, 1, json!({"type": "network/registry/clear", "confirm": true})));
    assert!(app.wait(T, |s| s.registry_unreadable.0 == 0), "deleted");
    let done = import(&app, sid, &rx, 2, "a1", vec![import_entry(0, "SIM-PLUG", 1)], json!({}));
    assert_eq!(ok(&done)["stored"], true, "{done}");
    let stored = || r.ncp.with_store(|s| s.kv_get(&key)).is_some_and(|v| v.len() > 3);
    assert!(stored(), "with the answer");
    // Not cleared: the import replaces it, as pairing the device again does.
    stop(&app);
    r.ncp.with_store(|s| s.kv_put(&key, &[0xB7, 0x7F, 1])).unwrap();
    let app = admin_app(&r, None);
    assert!(app.wait(T, |s| s.registry_unreadable.0 == 1));
    let (sid, rx) = session(&app);
    let done = import(&app, sid, &rx, 2, "a2", vec![import_entry(0, "SIM-PLUG", 1)], json!({}));
    assert_eq!((&ok(&done)["stored"], stored()), (&json!(true), true), "{done}");
    stop(&app);
    r.ncp.shutdown();
    r.sim.stop();
}

#[test]
fn without_a_worker_every_job_takes_its_stack_when_it_runs() {
    let r = rig(Store::volatile());
    let p = Arc::new(TestPlatform::default());
    let app = App::start(r.ncp.clone(), AppConfig { platform: Some(p.clone()), job_worker: false, ..cfg() });
    assert!(app.wait(T, |s| s.endpoint_registered));
    let (sid, rx) = session(&app);
    form(&app, sid, &rx, 15);
    ok(&call(&app, sid, &rx, 1, json!({"type": "network/diagnostics"})));
    // No stack kept between jobs: a fragmented heap refuses the next one.
    *p.heap.lock().unwrap() = Some((30 * 1024, 8 * 1024));
    let d = call(&app, sid, &rx, 2, json!({"type": "network/diagnostics"}));
    assert_eq!(err_code(&d), "busy");
    *p.heap.lock().unwrap() = Some((60 * 1024, 31 * 1024));
    ok(&call(&app, sid, &rx, 3, json!({"type": "network/diagnostics"})));
}

#[test]
fn time_zone_and_servers_are_set_kept_and_reported() {
    let store = Store::volatile();
    let r = rig(store);
    let app = admin_app(&r, Some(Arc::new(TestPlatform::default())));
    let (sid, rx) = session(&app);
    let t = call(&app, sid, &rx, 1, json!({"type": "hub/time"}));
    let t = ok(&t);
    assert_eq!((t["time_synced"].as_bool(), t["tz"].as_str(), t["servers"][0].as_str()), (Some(true), Some("UTC0"), Some("pool.ntp.org")));
    assert_eq!(t["tz_name"], J::Null);
    let set = call(&app, sid, &rx, 2, json!({"type": "hub/time/set", "tz": "EET-2EEST,M3.5.0/3,M10.5.0/4", "tz_name": "Europe/Kyiv", "servers": ["time.cloudflare.com", "pool.ntp.org"]}));
    let set = ok(&set).clone();
    assert_eq!(set["tz_name"], "Europe/Kyiv");
    assert!([7200, 10_800].contains(&set["tz_offset_s"].as_i64().unwrap()), "{set}");
    assert_eq!(set["servers"], json!(["time.cloudflare.com", "pool.ntp.org"]));
    assert!(set["dst"]["start"].as_i64().unwrap() < set["dst"]["end"].as_i64().unwrap());
    assert_eq!(set["local"].as_str().unwrap().len(), 19);
    let bad = call(&app, sid, &rx, 3, json!({"type": "hub/time/set", "tz": "Europe/Kyiv"}));
    assert_eq!(err_code(&bad), "invalid_value");
    let bad = call(&app, sid, &rx, 4, json!({"type": "hub/time/set", "servers": []}));
    assert_eq!(err_code(&bad), "invalid_value");
    // The name is a plain token, set with a zone only; nothing changed.
    for (i, req) in [
        json!({"type": "hub/time/set", "tz": "UTC0", "tz_name": "../Kyiv"}),
        json!({"type": "hub/time/set", "tz": "UTC0", "tz_name": "Europe Kyiv"}),
        json!({"type": "hub/time/set", "tz": "UTC0", "tz_name": "x".repeat(65)}),
        json!({"type": "hub/time/set", "tz_name": "Europe/Kyiv"}),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(err_code(&call(&app, sid, &rx, 20 + i as u64, req)), "invalid_value");
    }
    // Kept in the host store; network/info carries the wall clock.
    let kept = |k| r.ncp.with_store(|s| s.kv_get(k));
    assert_eq!(kept(crate::admin::TZ_KEY).as_deref(), Some(&b"EET-2EEST,M3.5.0/3,M10.5.0/4"[..]));
    assert_eq!(kept(crate::admin::TZ_NAME_KEY).as_deref(), Some(&b"Europe/Kyiv"[..]));
    // A zone without a name drops the old one.
    let set = call(&app, sid, &rx, 30, json!({"type": "hub/time/set", "tz": "<+0530>-5:30"}));
    assert_eq!((ok(&set)["tz_offset_s"].as_i64(), &ok(&set)["tz_name"]), (Some(19_800), &J::Null));
    assert_eq!(kept(crate::admin::TZ_NAME_KEY), None);
    std::thread::sleep(Duration::from_millis(1100));
    let n = call(&app, sid, &rx, 5, json!({"type": "network/info"}));
    let n = ok(&n);
    assert_eq!(n["time_synced"], true);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
    assert!((n["time_utc"].as_f64().unwrap() - now).abs() < 5.0, "{n}");
}

/// Developer mode (images with the advanced console): off at first, set
/// and reported in hub/info, announced to the other sessions
/// (`hub_updated`, topic `network`), kept over a restart and shared with
/// the HTTP server (which serves the developer tools' web modules only
/// then); `unsupported` without the console. `edition` tells the developer
/// edition.
#[test]
fn developer_mode_is_set_kept_and_shared() {
    let flash: Box<dyn hub_ncp::store::Flash> = Box::new(MemFlash::new(32, 4096));
    let r = rig(Store::open(flash).unwrap());
    let app = admin_app(&r, None);
    let (sid, rx) = session(&app);
    let (other, orx) = session(&app);
    ok(&call(&app, other, &orx, 1, json!({"type": "subscribe", "topics": ["network"]})));
    let info = call(&app, sid, &rx, 1, json!({"type": "hub/info"}));
    assert_eq!(ok(&info)["edition"], if cfg!(feature = "dev") { "devtools" } else { "standard" }, "{info}");
    assert!(!app.developer_mode());
    let on = call(&app, sid, &rx, 2, json!({"type": "hub/developer/set", "enabled": true}));
    if !cfg!(feature = "advanced") {
        assert!(ok(&info).get("developer_mode").is_none(), "{info}");
        assert_eq!(err_code(&on), "unsupported");
        assert!(!app.developer_mode());
        return;
    }
    assert_eq!(ok(&info)["developer_mode"], false, "{info}");
    assert_eq!(ok(&on)["developer_mode"], true);
    assert!(app.developer_mode());
    let ev = loop {
        let f: J = serde_json::from_str(&orx.recv_timeout(T).unwrap()).unwrap();
        if f["type"] == "event" && f["event"]["topic"] == "hub_updated" {
            break f;
        }
    };
    assert_eq!(ev["event"], json!({"topic": "hub_updated", "developer_mode": true}));
    assert_eq!(ok(&call(&app, sid, &rx, 3, json!({"type": "hub/info"})))["developer_mode"], true);
    let bad = call(&app, sid, &rx, 4, json!({"type": "hub/developer/set", "enabled": "yes"}));
    assert_eq!(err_code(&bad), "invalid_value");
    app.shutdown();
    let app = admin_app(&r, None);
    assert!(app.developer_mode(), "kept over a restart");
    let (sid, rx) = session(&app);
    assert_eq!(ok(&call(&app, sid, &rx, 1, json!({"type": "hub/info"})))["developer_mode"], true);
    let off = call(&app, sid, &rx, 2, json!({"type": "hub/developer/set", "enabled": false}));
    assert_eq!(ok(&off)["developer_mode"], false);
    assert!(!app.developer_mode());
    assert_eq!(r.ncp.with_store(|s| s.kv_get(crate::admin::DEVELOPER_KEY)), None);
    app.shutdown();
}

#[test]
fn the_time_zone_name_is_read_back_at_start() {
    let mut store = Store::volatile();
    store.kv_put(crate::admin::TZ_KEY, b"GMT0BST,M3.5.0/1,M10.5.0").unwrap();
    store.kv_put(crate::admin::TZ_NAME_KEY, b"Europe/London").unwrap();
    let r = rig(store);
    let app = admin_app(&r, Some(Arc::new(TestPlatform::default())));
    let (sid, rx) = session(&app);
    let t = call(&app, sid, &rx, 1, json!({"type": "hub/time"}));
    assert_eq!((ok(&t)["tz"].as_str(), ok(&t)["tz_name"].as_str()), (Some("GMT0BST,M3.5.0/1,M10.5.0"), Some("Europe/London")), "{t}");
}

#[test]
fn last_values_are_kept_over_a_restart() {
    use zigbee_zrhp::codec::Bytes16;
    use zigbee_zrhp::msg::data::{EvtApsDataIndication, indication_flags};
    let flash: Box<dyn hub_ncp::store::Flash> = Box::new(MemFlash::new(32, 4096));
    let r = rig(Store::open(flash).unwrap());
    let app = App::start(r.ncp.clone(), cfg());
    assert!(app.wait(T, |s| s.endpoint_registered));
    join(&r.sim);
    assert!(app.wait(T, |s| s.devices == 1));
    // A frame from the device: its LQI and last_seen.
    let ind = EvtApsDataIndication {
        dst_mode: 0x02,
        dst: 0,
        dst_ep: 1,
        src_nwk: 0x1234,
        src_ieee: Ieee::from_u64(DEV),
        src_ep: 1,
        profile: 0x0104,
        cluster: 0x0402,
        flags: indication_flags::SRC_IEEE_VALID,
        lqi: 177,
        rssi: -61,
        last_hop_nwk: 0x1234,
        aps_counter: 1,
        key_source: 0,
        rx_time_ms: 5,
        asdu: Bytes16(&[0x18, 0x01, 0x0A, 0x00, 0x00, 0x29, 0x59, 0x08]),
    };
    r.sim.inject_event(ids::EVT_APS_DATA_INDICATION, hub_ncp::driver::encode_body(&ind).unwrap());
    let (sid, rx) = session(&app);
    let t = std::time::Instant::now();
    while call(&app, sid, &rx, 1, json!({"type": "devices/get", "device": "zb:00158d0001a2b3c4"}))["result"]["lqi"] != 177 {
        assert!(t.elapsed() < T, "no LQI");
        std::thread::sleep(Duration::from_millis(50));
    }
    // A clean stop writes them at once (else every 10 min).
    app.shutdown();
    let kept = r.ncp.with_store(|s| s.kv_get("st/zb:00158d0001a2b3c4")).expect("kept");
    assert_eq!(kept[0], hub_devices::record::last::MAGIC, "compact");
    let kept = crate::laststate::decode(&kept).unwrap();
    assert_eq!((kept["lqi"].as_u64(), kept["rssi"].as_i64()), (Some(177), Some(-61)));
    assert!(kept["seen"].as_i64().unwrap() > 1_700_000_000_000, "Unix ms: {kept}");

    let app = App::start(r.ncp.clone(), cfg());
    assert!(app.wait(T, |s| s.restored == 1 && s.devices == 1));
    let (sid, rx) = session(&app);
    let dev = call(&app, sid, &rx, 1, json!({"type": "devices/get", "device": "zb:00158d0001a2b3c4"}));
    assert_eq!(dev["result"]["lqi"], 177, "{dev}");
    // Not the time of the start (#497).
    assert_eq!(dev["result"]["last_seen"], kept["seen"].as_i64().unwrap() as f64 / 1000.0, "{dev}");
    let sys = call(&app, sid, &rx, 2, json!({"type": "hub/system"}));
    assert!(sys["result"]["app"]["last_values"][1].is_u64(), "{sys}");
    app.shutdown();
}

/// The NCP health watchdog resets a stuck NCP through its reset line: the
/// network log has the coordinator's `ncp_reset` (also as the
/// `device_network` event), and `network/diagnostics` counts it.
#[test]
fn watchdog_reset_is_logged_and_counted() {
    struct Lines(SimNcp);
    impl hub_ncp::transport::NcpControl for Lines {
        fn reset(&mut self) -> std::io::Result<()> {
            self.0.with(|s| s.stuck = false);
            self.0.reboot();
            Ok(())
        }
        fn enter_rom_loader(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let (host, ncp_end) = pipe::pair();
    let sim = SimNcp::start(ncp_end);
    let (rx, tx) = host.split();
    let mut hc = HubConfig::default();
    hc.driver.lines = vec![Line::BR_DEFAULT];
    hc.watchdog = Some(hub_coord::watchdog::WatchdogConfig {
        probe_every: Duration::from_millis(200),
        probe_timeout: Duration::from_millis(300),
        grace: Duration::from_millis(500),
        ..Default::default()
    });
    let ncp = Ncp::start(hc, rx, tx, Some(Box::new(Lines(sim.clone()))), Store::volatile(), rng());
    assert!(ncp.wait_ready(T));
    let app = App::start(ncp.clone(), cfg());
    assert!(app.wait(T, |s| s.endpoint_registered));
    let (sid, rx) = session(&app);
    ok(&call(&app, sid, &rx, 1, json!({"type": "subscribe", "topics": ["network"]})));
    sim.with(|s| s.stuck = true);
    let event = loop {
        let f: J = serde_json::from_str(&rx.recv_timeout(Duration::from_secs(20)).unwrap()).unwrap();
        if f["event"]["topic"] == "device_network" {
            break f["event"].clone();
        }
    };
    let info = call(&app, sid, &rx, 2, json!({"type": "hub/info"}));
    let coordinator = format!("zb:{}", ok(&info)["coordinator_ieee"].as_str().unwrap());
    assert_eq!((&event["event"], &event["reason"], &event["nwk"]), (&json!("ncp_reset"), &json!("keepalive"), &json!(0)), "{event}");
    assert_eq!(event["device"], coordinator.as_str());
    let log = call(&app, sid, &rx, 3, json!({"type": "network/events"}));
    assert!(ok(&log).as_array().unwrap().iter().any(|e| e["event"] == "ncp_reset"), "{log}");
    assert!(ncp.wait_ready(T));
    let d = call(&app, sid, &rx, 4, json!({"type": "network/diagnostics"}));
    let w = &ok(&d)["watchdog"];
    assert_eq!((&w["resets"], &w["last_reason"], &w["reset_line"]), (&json!(1), &json!("keepalive"), &json!(true)), "{w}");
    assert_eq!(w["backoff_s"].as_u64().map(|s| s > 200), Some(true), "{w}");
    stop(&app);
    ncp.shutdown();
    sim.stop();
}

// ── Remote radio (`hub/radio`, the link's status) ───────────────────────

#[derive(Default)]
struct RadioPlatform {
    setting: std::sync::Mutex<Option<String>>,
}

impl crate::Platform for RadioPlatform {
    fn random(&self, buf: &mut [u8]) {
        buf.fill(0x5A);
    }
    /// Facts of its own about the radio (as the Linux daemon's).
    fn system(&self) -> J {
        json!({"radio": {"setting": "platform's"}})
    }
    fn radio_setting(&self) -> Option<String> {
        self.setting.lock().unwrap().clone()
    }
    fn set_radio_setting(&self, json: &str) -> Result<(), String> {
        *self.setting.lock().unwrap() = Some(json.into());
        Ok(())
    }
    fn features(&self) -> Vec<&'static str> {
        vec!["radio"]
    }
}

/// An image without the feature `remote-radio` (the SLZB-06's): the remote
/// radio is unsupported, also where the platform keeps a radio setting;
/// `maintenance` has no `radio` (the web UI hides its card).
#[cfg(not(feature = "remote-radio"))]
#[test]
fn without_the_remote_radio_it_is_unsupported() {
    let r = rig(Store::volatile());
    let p = Arc::new(RadioPlatform::default());
    let mut c = cfg();
    c.platform = Some(p.clone());
    let app = App::start(r.ncp.clone(), c);
    assert!(app.wait(T, |s| s.endpoint_registered));
    let (sid, rx) = session(&app);
    let info = call(&app, sid, &rx, 1, json!({"type": "hub/info"}));
    assert!(!ok(&info)["maintenance"].as_array().unwrap().contains(&json!("radio")), "{info}");
    assert_eq!(ok(&info).get("radio"), None);
    for (i, ty) in [(2, "hub/radio"), (3, "hub/radio/set")] {
        let a = call(&app, sid, &rx, i, json!({"type": ty, "radio": "tcp://gw:6638"}));
        assert_eq!(err_code(&a), "unsupported", "{ty}: {a}");
    }
    assert_eq!(*p.setting.lock().unwrap(), None);
    app.shutdown();
}

/// A simulated ZRHP NCP behind a loopback serial-over-TCP bridge.
#[cfg(feature = "remote-radio")]
fn bridged_ncp() -> (hub_link::bridge::Bridge, SimNcp) {
    let (host, ncp_end) = pipe::pair();
    let sim = SimNcp::start(ncp_end);
    let (rx, tx) = host.split();
    (hub_link::bridge::Bridge::start(hub_link::bridge::ZrhpSim(rx, tx)), sim)
}

#[cfg(feature = "remote-radio")]
#[test]
fn the_app_on_a_remote_radio_reports_it_and_sets_the_next_one() {
    use hub_link::{TcpConfig, TcpLink};
    let (bridge, sim) = bridged_ncp();
    let link = TcpLink::start(TcpConfig::new(bridge.addr())).unwrap();
    let mut hc = HubConfig::default();
    hub_link::zrhp::driver(&mut hc.driver, None);
    let ncp = Ncp::start(hc, link.port(), link.port(), None, Store::volatile(), rng());
    let p = Arc::new(RadioPlatform::default());
    let mut c = cfg();
    c.platform = Some(p.clone());
    let backend = crate::Backend::zrhp(ncp.clone()).remote(link.clone());
    assert!(backend.radio.is_none(), "no Wi-Fi coexistence on a remote radio");
    let app = App::start_backend(backend, c, None);
    assert!(app.wait(T, |s| s.session_up));
    let (sid, rx) = session(&app);
    let url = link.url().to_string();
    let info = call(&app, sid, &rx, 1, json!({"type": "hub/info"}));
    assert_eq!(ok(&info)["radio"], json!({"url": url, "backend": "zrhp", "state": "connected", "warning": null}));
    let net = call(&app, sid, &rx, 2, json!({"type": "network/info"}));
    assert_eq!(ok(&net)["radio"]["state"], "connected");
    assert!(ok(&net)["radio"]["rx_bytes"].as_u64() > Some(0));
    let r = call(&app, sid, &rx, 3, json!({"type": "hub/radio"}));
    let r = ok(&r);
    assert_eq!((&r["running"]["radio"], &r["running"]["backend"]), (&json!(url), &json!("zrhp")));
    assert_eq!(r["configured"]["radio"], "local");
    assert_eq!(r["restart_required"], true);
    assert!(r["backends"].as_array().unwrap().contains(&json!("zrhp")));

    // `auto` on the radio running: what runs, without a probe (it would be
    // a second client on the bridge).
    let s = call(&app, sid, &rx, 4, json!({"type": "hub/radio/set", "radio": url, "backend": "auto", "baud": 115200}));
    assert_eq!(ok(&s)["configured"], json!({"radio": url, "backend": "auto", "baud": 115200, "detected": "zrhp"}));
    assert_eq!(bridge.clients(), 1);
    let r = call(&app, sid, &rx, 5, json!({"type": "hub/radio"}));
    assert_eq!(ok(&r)["restart_required"], false);

    // `auto` on another radio: asked now.
    let (other, other_sim) = bridged_ncp();
    let other_url = format!("tcp://{}", other.addr());
    let s = call(&app, sid, &rx, 6, json!({"type": "hub/radio/set", "radio": other_url, "backend": "auto"}));
    assert_eq!(ok(&s)["configured"]["detected"], "zrhp", "{s}");
    assert!(ok(&s)["found"].as_str().unwrap().contains("zigbee-rs ZRHP NCP"), "{s}");
    let stored = crate::radio::RadioConfig::load(p.setting.lock().unwrap().as_deref());
    assert_eq!(stored.radio.url(), other_url);

    // Nothing there: refused, the setting stays.
    let gone = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let s = call(&app, sid, &rx, 7, json!({"type": "hub/radio/set", "radio": format!("tcp://127.0.0.1:{gone}")}));
    assert_eq!(err_code(&s), "failed");
    assert!(s["error"]["message"].as_str().unwrap().contains("127.0.0.1"), "{s}");
    assert_eq!(crate::radio::RadioConfig::load(p.setting.lock().unwrap().as_deref()), stored);
    let s = call(&app, sid, &rx, 8, json!({"type": "hub/radio/set", "radio": "tcp://user@gw:6638"}));
    assert_eq!(err_code(&s), "invalid_value");
    #[cfg(not(feature = "ezsp"))]
    assert_eq!(err_code(&call(&app, sid, &rx, 9, json!({"type": "hub/radio/set", "radio": url, "backend": "ezsp"}))), "unsupported");
    let s = call(&app, sid, &rx, 10, json!({"type": "hub/radio/set", "radio": "local"}));
    assert_eq!(ok(&s)["configured"]["radio"], "local");

    // The bridge goes away: `hub/info` follows, the diagnostics say so;
    // then the session is back.
    bridge.outage(Duration::from_secs(4));
    let down = |app: &App| {
        let (s2, rx2) = session(app);
        let i = call(app, s2, &rx2, 11, json!({"type": "hub/info"}));
        ok(&i)["radio"]["state"] == "disconnected"
    };
    let t0 = std::time::Instant::now();
    while !down(&app) {
        assert!(t0.elapsed() < T, "hub/info radio never disconnected");
        std::thread::sleep(Duration::from_millis(100));
    }
    let d = call(&app, sid, &rx, 12, json!({"type": "network/diagnostics"}));
    let d = ok(&d);
    assert_eq!(d["radio"]["state"], "disconnected");
    assert!(d["errors"].as_array().unwrap().iter().any(|e| e.as_str().unwrap().starts_with(&format!("remote radio {url} disconnected"))), "{d}");
    assert!(ncp.wait_ready(Duration::from_secs(30)), "no session after the outage");
    assert!(app.wait(T, |s| s.session_up));
    let sys = call(&app, sid, &rx, 13, json!({"type": "hub/system"}));
    // The link joins the platform's facts.
    assert_eq!((&ok(&sys)["radio"]["drops"], &ok(&sys)["radio"]["setting"]), (&json!(1), &json!("platform's")), "{sys}");
    stop(&app);
    ncp.shutdown();
    link.shutdown();
    sim.stop();
    other_sim.stop();
}

/// The NCP is not the store's (a remote radio with its own network, a
/// swapped NCP): the hub's records stay as they are, read-only, until a
/// restore or a network reset, and nothing goes out to that network's
/// devices; adopt and clear are refused (the store does not hold that
/// network), deleting nothing; the store's NCP back, they are the hub's
/// again.
#[test]
fn another_ncp_leaves_the_records_alone() {
    use hub_ncp::store::{Change, Meta};
    let mut store = Store::volatile();
    store.commit(Change::Meta(Meta { ncp_ieee: [9; 8], ..Meta::default() })).unwrap();
    store.kv_put("bkp/last", b"{}").unwrap();
    store.kv_put("auto/r1", b"{}").unwrap();
    let r = rig(store);
    let app = App::start(r.ncp.clone(), cfg());
    let (sid, rx) = session(&app);
    let n = call(&app, sid, &rx, 1, json!({"type": "network/info"}));
    assert_eq!((&ok(&n)["ownership"], &ok(&n)["registry"]["state"]), (&json!("mismatch"), &json!("unverified")), "{n}");
    let a = call(&app, sid, &rx, 2, json!({"type": "automations/create", "automation": {"name": "x", "triggers": [], "actions": []}}));
    assert_eq!(err_code(&a), "registry_read_only");
    join(&r.sim);
    std::thread::sleep(Duration::from_millis(2500));
    assert!(r.ncp.with_store(|s| s.kv_get("dev/zb:00158d0001a2b3c4").is_none()), "a record of another network's device");
    assert!(r.ncp.store_state().devices.is_empty());
    assert_eq!(app.status().aps.accepted, 0, "no traffic to that network");
    for (i, ty) in [(10, "network/registry/adopt"), (11, "network/registry/clear")] {
        let a = call(&app, sid, &rx, i, json!({"type": ty, "confirm": true}));
        assert_eq!(err_code(&a), "registry_read_only", "{ty}: {a}");
        assert!(a["error"]["message"].as_str().unwrap().contains("network/restore"), "{a}");
    }
    assert!(r.ncp.with_store(|s| s.kv_get("bkp/last").is_some() && s.kv_get("auto/r1").is_some()), "a record deleted");
    assert_eq!(r.ncp.registry(), hub_coord::RegistryState::Unverified);
    assert!(r.ncp.registry_clear().is_err() && r.ncp.registry_adopt().is_err());

    let own = r.ncp.store_state().meta;
    r.ncp.with_store(|s| s.commit(Change::Meta(Meta { ncp_ieee: [0x5A, 0x51, 0, 0, 0, 0, 0x01, 0x02], ..own }))).unwrap();
    r.sim.reboot();
    let t0 = std::time::Instant::now();
    while r.ncp.ncp_mismatch() {
        assert!(t0.elapsed() < T, "still a mismatch with the store's NCP");
        std::thread::sleep(Duration::from_millis(20));
    }
    let n = call(&app, sid, &rx, 3, json!({"type": "network/info"}));
    assert_ne!(ok(&n)["registry"]["state"], "unverified", "{n}");
    stop(&app);
    r.ncp.shutdown();
    r.sim.stop();
}

/// The link health counts the confirms of each device's acknowledged
/// unicasts: a device whose requests are not delivered becomes a weak link
/// (`delivery_failures`), the event `health` (topic `network`) says so,
/// and `network/health` shows it.
#[test]
fn undelivered_requests_make_a_weak_link_and_an_event() {
    let r = rig(Store::volatile());
    r.sim.with(|s| s.undeliverable.push((0x1234, 0xA8)));
    let app = App::start(r.ncp.clone(), AppConfig { health_eval_s: 1, ..cfg() });
    assert!(app.wait(T, |s| s.endpoint_registered));
    let (sid, rx) = session(&app);
    ok(&call(&app, sid, &rx, 1, json!({"type": "subscribe", "topics": ["network"]})));
    join(&r.sim);
    // The interview's requests and a second interview's: none delivered.
    assert!(app.wait(Duration::from_secs(4), |s| s.aps.not_delivered >= 3), "{:?}", app.status().aps);
    ok(&call(&app, sid, &rx, 9, json!({"type": "devices/reinterview", "device": "zb:00158d0001a2b3c4"})));
    let ev = loop {
        let f: J = serde_json::from_str(&rx.recv_timeout(T).unwrap()).unwrap();
        if f["type"] == "event" && f["event"]["topic"] == "health" && f["event"].get("device").is_some() {
            break f["event"].clone();
        }
    };
    assert_eq!((&ev["device"], &ev["weak_link"], &ev["reasons"]), (&json!("zb:00158d0001a2b3c4"), &json!(true), &json!(["delivery_failures"])), "{ev}");
    let d = call(&app, sid, &rx, 2, json!({"type": "devices/health", "device": "zb:00158d0001a2b3c4"}));
    let d = ok(&d);
    assert!(d["failed"].as_u64() >= Some(5) && d["failed"] == d["sent"], "{d}");
    let n = call(&app, sid, &rx, 3, json!({"type": "network/health"}));
    assert_eq!(ok(&n)["network"]["weak_links"], 1, "{n}");
    assert!(ok(&n).get("incidents").is_none());
    let n = call(&app, sid, &rx, 4, json!({"type": "network/health", "incidents": true}));
    assert!(ok(&n)["incidents"].as_array().unwrap().iter().any(|x| x["kind"] == "weak_link" && x["device"] == ev["device"]));
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

/// The health page's energy scans (the operator's are kept) and its
/// setting, the periodic light scan's interval, kept in the host store;
/// without `health-extras` neither.
#[test]
fn energy_scans_are_kept_and_the_light_scan_is_set() {
    let r = rig(Store::volatile());
    let app = admin_app(&r, Some(Arc::new(TestPlatform::default())));
    let (sid, rx) = session(&app);
    form(&app, sid, &rx, 15);
    ok(&job(&app, sid, &rx, 2, json!({"type": "network/energy_scan", "duration_exp": 2, "channels": [15, 22, 25]})));
    let h = call(&app, sid, &rx, 3, json!({"type": "network/health"}));
    if !cfg!(feature = "health-extras") {
        assert!(ok(&h).get("energy").is_none(), "{h}");
        assert_eq!(err_code(&call(&app, sid, &rx, 4, json!({"type": "network/health/set", "light_scan_h": 6}))), "unsupported");
        app.shutdown();
        r.ncp.shutdown();
        r.sim.stop();
        return;
    }
    let e = &ok(&h)["energy"];
    assert_eq!((&e["channel"], &e["light_scan_h"]), (&json!(15), &json!(0)), "{e}");
    let scans = e["scans"].as_array().unwrap();
    assert_eq!((scans.len(), &scans[0]["light"]), (1, &json!(false)), "{e}");
    let ch = scans[0]["channels"].as_array().unwrap();
    assert_eq!((ch.len(), &ch[0], ch[4].is_u64()), (16, &J::Null, true), "channels 11–26, the unscanned null: {e}");
    let set = call(&app, sid, &rx, 4, json!({"type": "network/health/set", "light_scan_h": 6}));
    assert_eq!(ok(&set)["light_scan_h"], 6);
    assert_eq!(err_code(&call(&app, sid, &rx, 5, json!({"type": "network/health/set", "light_scan_h": 25}))), "invalid_value");
    let kept = r.ncp.with_store(|s| s.kv_get(crate::admin::HEALTH_KEY));
    assert_eq!(kept.as_deref(), Some(&br#"{"light_scan_h":6}"#[..]));
    assert_eq!(ok(&call(&app, sid, &rx, 6, json!({"type": "network/health"})))["energy"]["light_scan_h"], 6);
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

/// Holds the app thread for a while (`test/stall`).
struct Stall(Duration);

impl crate::RequestHook for Stall {
    fn prefix(&self) -> &'static str {
        "test/"
    }

    fn request(&mut self, _: &str, _: &J) -> Result<J, hub_devices::hub::ApiError> {
        std::thread::sleep(self.0);
        Ok(json!(true))
    }
}

/// While the app thread is busy, a client's requests wait within its own
/// budget and the hub's (`AppConfig::inbound`): beyond them `App::text`
/// refuses at once. Connections, disconnections and the radio's events
/// still reach the app; once it is free every accepted request is
/// answered, in order, the room comes back and `hub/system` counts the
/// refusals.
#[test]
fn requests_wait_within_their_budget_and_control_goes_on() {
    let r = rig(Store::volatile());
    let limits = crate::InboundLimits { session_bytes: 4096, total_bytes: 6144 };
    let app = App::start(r.ncp.clone(), AppConfig { inbound: limits, ..cfg() });
    assert!(app.wait(T, |s| s.endpoint_registered));
    app.add_hook(Box::new(Stall(Duration::from_millis(1500))));
    let (a, rx_a) = session(&app);
    let (b, _rx_b) = session(&app);
    ok(&call(&app, a, &rx_a, 1, json!({"type": "subscribe", "topics": ["devices"]})));
    assert!(app.text(a, json!({"id": 2, "type": "test/stall"}).to_string()));
    std::thread::sleep(Duration::from_millis(200));

    let req = |id: u64| json!({"id": id, "type": "hub/info", "pad": "x".repeat(200)}).to_string();
    let t = std::time::Instant::now();
    let sent_a: Vec<u64> = (10..).take_while(|id| app.text(a, req(*id))).collect();
    assert!(app.inbound().queued <= limits.session_bytes, "{:?}", app.inbound());
    let sent_b: Vec<u64> = (100..).take_while(|id| app.text(b, req(*id))).collect();
    assert!(t.elapsed() < Duration::from_millis(500), "refused without waiting");
    let st = app.inbound();
    assert!(sent_a.len() >= 8 && !sent_b.is_empty(), "{sent_a:?} {sent_b:?}");
    assert!(st.queued <= limits.total_bytes && st.refused == 2, "{st:?}");
    // Control inputs are never refused.
    let (tx_c, rx_c) = mpsc::channel();
    let _c = app.connect(Box::new(tx_c)).unwrap();
    app.disconnect(b);
    join(&r.sim);

    let mut answered = Vec::new();
    let mut added = false;
    while answered.len() < sent_a.len() + 1 || !added {
        let f: J = serde_json::from_str(&rx_a.recv_timeout(T).unwrap()).unwrap();
        if f["type"] == "result" {
            assert_eq!(f["success"], true, "{f}");
            answered.push(f["id"].as_u64().unwrap());
        }
        added |= f["type"] == "event" && f["event"]["topic"] == "device_added";
    }
    assert_eq!(answered, [2].into_iter().chain(sent_a).collect::<Vec<_>>());
    let hello: J = serde_json::from_str(&rx_c.recv_timeout(T).unwrap()).unwrap();
    assert_eq!(hello["type"], "auth_required");
    let sys = call(&app, a, &rx_a, 3, json!({"type": "hub/system"}));
    let inbound = &ok(&sys)["app"]["inbound"];
    assert_eq!(inbound["refused"], 2, "{inbound}");
    assert!(inbound["high_water"].as_u64().unwrap() as usize > limits.session_bytes, "{inbound}");
    assert!(app.inbound().queued <= limits.session_bytes, "the room came back: {:?}", app.inbound());
    app.shutdown();
}

/// `hub/link/start` before `auth` (API 1.12, `hub_core::link`): the hub's
/// link button gives the API token to the one client that waits for it,
/// once per press; two clients void each other, a request ends after its
/// window, one whose client went away is never granted; without a button
/// the request is `unsupported`.
#[test]
fn the_link_button_gives_the_token_to_the_client_that_waits() {
    use hub_core::link::Press;
    let r = rig(Store::volatile());
    let button = Arc::new(crate::LinkButton::with_window("hold the hub's button for 3–10 s", 2_000));
    let app = App::start(r.ncp.clone(), AppConfig { link: Some(button.clone()), ..cfg() });
    let open = |app: &App| {
        let (tx, rx) = mpsc::channel();
        let sid = app.connect(Box::new(tx)).unwrap();
        let hello: J = serde_json::from_str(&rx.recv_timeout(T).unwrap()).unwrap();
        (sid, rx, hello)
    };
    let next = |rx: &Receiver<String>| -> J { serde_json::from_str(&rx.recv_timeout(T).unwrap()).unwrap() };
    let ask = |sid: u64, id: u64| app.text(sid, json!({"id": id, "type": "hub/link/start"}).to_string());
    let until = |f: &dyn Fn() -> bool| {
        let t = std::time::Instant::now();
        while !f() {
            assert!(t.elapsed() < T, "timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
    };

    let (a, rxa, hello) = open(&app);
    assert_eq!(hello["link"], json!({"press": "hold the hub's button for 3–10 s", "window_s": 2}));
    ask(a, 1);
    assert_eq!(next(&rxa), json!({"type": "link_waiting", "id": 1, "left_s": 2}), "the page knows its request waits");
    until(&|| button.waiting());
    assert!(rxa.recv_timeout(Duration::from_millis(1200)).is_err(), "no answer before the press");
    assert_eq!(button.press(0), Press::Granted);
    let got = next(&rxa);
    assert_eq!((got["id"].clone(), got["success"].clone(), got["result"]["token"].clone()), (json!(1), json!(true), json!("secret")), "{got}");
    app.text(a, json!({"type": "auth", "token": got["result"]["token"]}).to_string());
    assert_eq!(next(&rxa)["type"], "auth_ok");
    // One press, one token.
    assert_eq!(button.press(0), Press::Nothing);

    // Two clients: neither gets it.
    let (b, rxb, _) = open(&app);
    let (c, rxc, _) = open(&app);
    ask(b, 2);
    assert_eq!(next(&rxb)["type"], "link_waiting");
    until(&|| button.waiting());
    ask(c, 3);
    for (rx, id) in [(&rxb, 2), (&rxc, 3)] {
        let f = next(rx);
        assert_eq!((f["id"].clone(), f["error"]["code"].clone()), (json!(id), json!("conflict")), "{f}");
    }
    assert_eq!(button.press(0), Press::Nothing);
    // The same client twice: the first request stays.
    std::thread::sleep(Duration::from_millis(2100));
    ask(b, 4);
    assert_eq!(next(&rxb)["type"], "link_waiting");
    until(&|| button.waiting());
    ask(b, 5);
    let f = next(&rxb);
    assert_eq!((f["id"].clone(), f["error"]["code"].clone()), (json!(5), json!("busy")), "{f}");
    // Its window passes: `timeout`.
    let f = next(&rxb);
    assert_eq!((f["id"].clone(), f["error"]["code"].clone()), (json!(4), json!("timeout")), "{f}");

    // A connection the transport does not let ask (a browser page that is
    // not the hub's: `hub_core::link::may_link`): `forbidden`.
    struct Foreign(mpsc::Sender<String>);
    impl crate::SessionSink for Foreign {
        fn send(&mut self, text: &str) -> bool {
            self.0.send(text.to_string()).is_ok()
        }
        fn may_link(&self) -> bool {
            false
        }
    }
    let (tx, rxf) = mpsc::channel();
    let f = app.connect(Box::new(Foreign(tx))).unwrap();
    next(&rxf);
    ask(f, 9);
    let fr = next(&rxf);
    assert_eq!((fr["id"].clone(), fr["error"]["code"].clone()), (json!(9), json!("forbidden")), "{fr}");
    assert!(!button.waiting());

    // A client that went away is never granted.
    let (d, _rxd, _) = open(&app);
    ask(d, 6);
    until(&|| button.waiting());
    app.disconnect(d);
    until(&|| !button.waiting());
    assert_eq!(button.press(0), Press::Nothing);
    // A request after `auth` is not the link's (an authenticated client has the token).
    let f = call(&app, a, &rxa, 7, json!({"type": "hub/link/start"}));
    assert_eq!(f["success"], false, "{f}");
    stop(&app);

    // No button: `unsupported`, and `auth_required` has no `link`.
    let app = App::start(r.ncp.clone(), cfg());
    let (e, rxe, hello) = open(&app);
    assert!(hello.get("link").is_none(), "{hello}");
    app.text(e, json!({"id": 1, "type": "hub/link/start"}).to_string());
    let f = next(&rxe);
    assert_eq!((f["id"].clone(), f["error"]["code"].clone()), (json!(1), json!("unsupported")), "{f}");
    stop(&app);
}
