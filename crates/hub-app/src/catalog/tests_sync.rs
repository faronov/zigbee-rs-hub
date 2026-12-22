//! The catalog modes and the hub's own download end to end on the
//! simulated NCP, against a mirror in memory (a stub of the platform's
//! HTTPS client that can drop a connection, refuse every request, or
//! honour `Range`): the full mode with a bank resumed within a run and
//! after a restart, the catalog on demand fetching only the shards of the
//! devices present and working on without Internet, the switch between
//! modes, and an update renewing the definitions fetched on demand.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hub_devices::HubConfig;
use hub_devices::fingerprint::{EndpointFp, Fingerprint};
use hub_devices::hub::Hub;
use hub_devices::model::LayerSource;
use hub_devices::persist::DeviceSnapshot;
use hub_devices::resolve::MemoryCatalog;
use hub_devices::sim_device::{Sim, SimDevice};
use hub_devices::transport::MockTransport;
use hub_devices::zdo::LogicalType;
use hub_ncp::store::{MemFlash, Store};
use hub_update::fetch::Fetch;
use serde_json::{Value as J, json};
use zdefc::bank::Item;

use super::data::{DataFlash, MemData, SharedFlash};
use super::mode::Profile;
use super::service::{CatalogService, DEFAULT_BASE, load_config, load_state};
use super::store::CatalogStore;
use super::tests_e2e::{
    PLUG, Rx, SML, key, layers, release_files, release_files_with, release_of, sml001_snapshot, ts011f_device,
    ts011f_release_edited, upload,
};
use super::{FetchSetup, sync};
use crate::tests::{Rig, call, cfg, rig, session, stop};
use crate::{App, AppConfig, CatalogSetup};

/// A made-up Innr SP 120 plug: in the test release's bank and shards.
const INNR: &str = "zb:00158d00000000a1";

fn innr_snapshot() -> DeviceSnapshot {
    let fp = Fingerprint {
        manufacturer_name: Some("innr".into()),
        model_id: Some("SP 120".into()),
        power_source: Some(1),
        endpoints: vec![EndpointFp {
            ep: 1,
            profile: 0x0104,
            device_id: 0x010A,
            in_clusters: vec![0x0000, 0x0003, 0x0004, 0x0005, 0x0006, 0x0702, 0x0B04],
            out_clusters: vec![0x0019],
        }],
        ..Default::default()
    };
    DeviceSnapshot {
        id: INNR.into(),
        kind: hub_devices::device::DeviceKind::Zigbee { ieee: 0x00158d00000000a1, nwk: 0x00a1 },
        fp,
        active_eps: vec![1],
        ..sml001_snapshot()
    }
}

/// The catalog mirror (`DEFAULT_BASE`) in memory.
#[derive(Default)]
struct Mirror {
    files: Mutex<BTreeMap<String, Vec<u8>>>,
    offline: AtomicBool,
    /// File and offset: its next response breaks there (once).
    cut_once: Mutex<Option<(String, usize)>>,
    /// File and offset: every response of it breaks there.
    broken_at: Mutex<Option<(String, usize)>>,
    /// Requests: file and the offset asked from.
    log: Mutex<Vec<(String, u64)>>,
    /// File and count: once it was asked for this often, it is gone (404).
    gone_after: Mutex<Option<(String, usize)>>,
}

impl Mirror {
    fn new(files: &BTreeMap<String, Vec<u8>>) -> Arc<Self> {
        let m = Mirror::default();
        m.set(files);
        Arc::new(m)
    }

    fn set(&self, files: &BTreeMap<String, Vec<u8>>) {
        *self.files.lock().unwrap() = files.clone();
    }

    /// The offsets file `name` was asked from, in order.
    fn asked(&self, name: &str) -> Vec<u64> {
        self.log.lock().unwrap().iter().filter(|(n, _)| n == name).map(|(_, o)| *o).collect()
    }

    /// Every file asked for.
    fn names(&self) -> Vec<String> {
        self.log.lock().unwrap().iter().map(|(n, _)| n.clone()).collect()
    }
}

impl Fetch for Mirror {
    fn get(
        &self,
        url: &str,
        accept: &str,
        max: u64,
        sink: &mut dyn FnMut(&[u8]) -> Result<(), String>,
    ) -> Result<u64, String> {
        self.get_from(url, accept, 0, max, sink)
    }

    fn get_from(
        &self,
        url: &str,
        _accept: &str,
        from: u64,
        max: u64,
        sink: &mut dyn FnMut(&[u8]) -> Result<(), String>,
    ) -> Result<u64, String> {
        // Only the mirror: the release downloads are another host.
        let Some(name) = url.strip_prefix(DEFAULT_BASE).and_then(|n| n.strip_prefix('/')) else {
            return Err(format!("{url}: HTTP 404"));
        };
        self.log.lock().unwrap().push((name.to_string(), from));
        let gone = self.gone_after.lock().unwrap().as_ref().is_some_and(|(n, c)| n == name && self.asked(n).len() > *c);
        if gone {
            return Err(format!("{url}: HTTP 404"));
        }
        if self.offline.load(Ordering::Relaxed) {
            return Err(format!("{url}: connect: network unreachable"));
        }
        let body = self.files.lock().unwrap().get(name).cloned().ok_or_else(|| format!("{url}: HTTP 404"))?;
        let from = from as usize;
        if from > body.len() {
            return Err(format!("{url}: HTTP 416"));
        }
        if (body.len() - from) as u64 > max {
            return Err(format!("{url}: more than {max} B"));
        }
        let mut end = body.len();
        if let Some((_, at)) = self.cut_once.lock().unwrap().take_if(|(n, _)| n == name) {
            end = at;
        }
        if let Some((_, at)) = self.broken_at.lock().unwrap().as_ref().filter(|(n, _)| n == name) {
            end = end.min(*at);
        }
        let data = &body[from..end.max(from)];
        for c in data.chunks(1500) {
            sink(c)?;
        }
        if end < body.len() { Err(format!("{url}: connection reset after {end} B")) } else { Ok(data.len() as u64) }
    }
}

fn store() -> Store {
    Store::open(Box::new(MemFlash::new(32, 4096)) as Box<dyn hub_ncp::store::Flash>).unwrap()
}

fn hubdata(size: u32) -> SharedFlash {
    Arc::new(Mutex::new(Box::new(MemData::new(size)) as Box<dyn DataFlash>))
}

fn put(r: &Rig, s: &DeviceSnapshot) {
    r.ncp.with_store(|st| st.kv_put(&format!("dev/{}", s.id), &crate::registry::encode(s))).unwrap();
}

/// The app with the catalog in `flash`, its own download through `mirror`.
fn start(r: &Rig, flash: &SharedFlash, mirror: Option<&Arc<Mirror>>, full_default: bool) -> App {
    let fetch = mirror.map(|m| FetchSetup { fetch: m.clone(), stack: 256 * 1024 });
    let setup = CatalogSetup { extra_keys: vec![key().public()], full_default, fetch, ..CatalogSetup::new(flash.clone()) };
    let app = App::start_with(r.ncp.clone(), AppConfig { builtin_catalog: false, ..cfg() }, Some(setup));
    assert!(app.wait(crate::tests::T, |s| s.endpoint_registered));
    app
}

/// [`start`] without a download of its own, the hub's clock never set.
fn start_unsynced(r: &Rig, flash: &SharedFlash) -> App {
    let setup = CatalogSetup { extra_keys: vec![key().public()], unsynced: true, ..CatalogSetup::new(flash.clone()) };
    let app = App::start_with(r.ncp.clone(), AppConfig { builtin_catalog: false, ..cfg() }, Some(setup));
    assert!(app.wait(crate::tests::T, |s| s.endpoint_registered));
    app
}

/// `catalog/status` once `pred` holds (30 s at most).
fn status_when(app: &App, sid: u64, rx: &Rx, pred: impl Fn(&J) -> bool) -> J {
    let until = Instant::now() + Duration::from_secs(30);
    let mut id = 10_000;
    loop {
        id += 1;
        let st = call(app, sid, rx, id, json!({"type": "catalog/status"}))["result"].clone();
        if pred(&st) {
            return st;
        }
        assert!(Instant::now() < until, "catalog/status never got there: {st}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn idle(st: &J) -> bool {
    st["sync"]["state"] == "idle"
}

fn top(app: &App, sid: u64, rx: &Rx, dev: &str) -> J {
    let d = call(app, sid, rx, 9000, json!({"type": "devices/get", "device": dev}))["result"].clone();
    d["resolution"]["layers"].as_array().unwrap().last().cloned().unwrap_or(J::Null)
}

/// Full mode: the hub fetches the manifest, the bank (a dropped connection
/// continues with a `Range` request) and the web tools, and the shard of a
/// device the bank lacks.
#[test]
fn full_mode_downloads_the_release_and_resumes_a_dropped_bank() {
    let files = release_files_with(3, 600);
    let cut = files["bank-4m.zdb"].len() / 2;
    let mirror = Mirror::new(&files);
    *mirror.cut_once.lock().unwrap() = Some(("bank-4m.zdb".into(), cut));
    let r = rig(store());
    put(&r, &sml001_snapshot());
    let flash = hubdata(1 << 20);
    let app = start(&r, &flash, Some(&mirror), true);
    let (sid, rx) = session(&app);
    let st =
        status_when(&app, sid, &rx, |s| idle(s) && s["installed"]["generation"] == 3 && s["sync"]["last_check_age_s"].is_u64());
    assert_eq!(mirror.asked("bank-4m.zdb"), [0, cut as u64], "the rest asked for after the drop");
    assert_eq!(st["mode"]["mode"], "full", "{st}");
    assert_eq!(st["mode"]["self_fetch"], true, "{st}");
    assert_eq!(st["space"]["bank"], files["bank-4m.zdb"].len(), "{st}");
    assert_eq!(st["sync"]["last_error"], J::Null, "{st}");
    assert!(st["last_update_age_s"].as_u64().is_some_and(|a| a < 60), "{st}");
    assert_eq!(st["web_tools"]["installed"], true, "{st}");
    // The motion sensor is not in the bank: its shard came in the same run.
    let st = status_when(&app, sid, &rx, |s| idle(s) && s["local"]["definitions"] == 1);
    assert_eq!(st["missing"], json!([]), "{st}");
    assert_eq!(layers(&app, sid, &rx, 1).as_array().unwrap().last().unwrap()["source"], "fetched");
    // Nothing newer: an update now asks for the manifest only.
    let before = mirror.names().len();
    let u = call(&app, sid, &rx, 2, json!({"type": "catalog/update"}));
    assert_eq!(u["success"], true, "{u}");
    status_when(&app, sid, &rx, |s| idle(s) && mirror.names().len() > before);
    assert_eq!(mirror.names()[before..], ["manifest.cose"]);
    stop(&app);
    r.ncp.shutdown();
    r.sim.stop();
}

/// A newer bank whose download breaks off: the active bank stays, the
/// progress is kept, and after a restart the download continues from the
/// last saved sector instead of the start.
#[test]
fn a_bank_download_continues_after_a_restart() {
    let mirror = Mirror::new(&release_files_with(3, 600));
    let r = rig(store());
    let flash = hubdata(1 << 20);
    let app = start(&r, &flash, Some(&mirror), true);
    let (sid, rx) = session(&app);
    status_when(&app, sid, &rx, |s| idle(s) && s["installed"]["generation"] == 3);
    let newer = release_files_with(5, 600);
    mirror.set(&newer);
    let len = newer["bank-4m.zdb"].len();
    let at = len * 2 / 3;
    let saved = (at as u32 / sync::SAVE_EVERY * sync::SAVE_EVERY) as u64;
    assert!(saved >= 2 * sync::SAVE_EVERY as u64, "a bank of {len} B");
    *mirror.broken_at.lock().unwrap() = Some(("bank-4m.zdb".into(), at));
    call(&app, sid, &rx, 1, json!({"type": "catalog/update"}));
    let st = status_when(&app, sid, &rx, |s| idle(s) && s["sync"]["last_error"].is_string());
    assert!(st["sync"]["last_error"].as_str().unwrap().contains("connection reset"), "{st}");
    assert_eq!(st["installed"]["generation"], 3, "the active bank stays: {st}");
    assert_eq!(st["manifest"]["catalog_serial"], 5, "{st}");
    assert_eq!(st["wants"]["bank"]["name"], "bank-4m.zdb", "{st}");
    let state: J = serde_json::from_slice(&r.ncp.with_store(|s| s.kv_get("cat/state")).unwrap()).unwrap();
    assert_eq!(state["r"]["at"].as_u64(), Some(saved), "{state}");
    stop(&app);

    // Restarted with the mirror whole again.
    *mirror.broken_at.lock().unwrap() = None;
    let from = mirror.asked("bank-4m.zdb").len();
    let app = start(&r, &flash, Some(&mirror), true);
    let (sid, rx) = session(&app);
    let st = status_when(&app, sid, &rx, |s| idle(s) && s["installed"]["generation"] == 5);
    assert_eq!(mirror.asked("bank-4m.zdb")[from..], [saved], "{st}");
    assert_eq!(st["sync"]["last_error"], J::Null, "{st}");
    assert_eq!(st["space"]["bank"], newer["bank-4m.zdb"].len(), "{st}");
    stop(&app);
    r.ncp.shutdown();
    r.sim.stop();
}

/// On demand (a board without PSRAM): no bank, only the shards of the
/// devices present; without Internet the hub keeps what it has, also
/// across a restart.
#[test]
fn on_demand_fetches_only_the_devices_shards_and_works_offline() {
    let files = release_files(3);
    let mirror = Mirror::new(&files);
    let r = rig(store());
    put(&r, &sml001_snapshot());
    put(&r, &innr_snapshot());
    let flash = hubdata(1 << 20);
    let app = start(&r, &flash, Some(&mirror), false);
    let (sid, rx) = session(&app);
    let st = status_when(&app, sid, &rx, |s| idle(s) && s["local"]["definitions"] == 2);
    assert_eq!((st["mode"]["mode"].as_str(), st["mode"]["default"].as_str()), (Some("on_demand"), Some("on_demand")));
    assert_eq!(st["mode"]["available"], json!(["full", "on_demand"]), "{st}");
    assert_eq!((st["installed"].clone(), st["wants"]["bank"].clone()), (J::Null, J::Null), "{st}");
    assert_eq!(st["space"]["bank"], 0, "{st}");
    // The shards asked for are the two devices' and no others; no bank.
    let mut want: Vec<String> = Vec::new();
    for (i, d) in [SML, INNR].iter().enumerate() {
        let f = call(&app, sid, &rx, 100 + i as u64, json!({"type": "definitions/fetch", "device": d}));
        want.extend(f["result"]["shards"].as_array().unwrap().iter().map(|n| format!("shard-{:02x}.cbor", n.as_u64().unwrap())));
    }
    want.sort();
    want.dedup();
    let mut asked: Vec<String> = mirror.names().into_iter().filter(|n| n.starts_with("shard-")).collect();
    asked.sort();
    asked.dedup();
    assert_eq!(asked, want);
    assert!(!mirror.names().iter().any(|n| n.ends_with(".zdb")), "{:?}", mirror.names());
    assert!(st["space"]["shards"].as_u64().unwrap() >= 1, "{st}");
    assert_eq!(top(&app, sid, &rx, INNR)["id"], "innr/sp-120");
    assert_eq!(top(&app, sid, &rx, SML)["source"], "fetched");

    // No Internet: the check fails, nothing is lost.
    mirror.offline.store(true, Ordering::Relaxed);
    call(&app, sid, &rx, 1, json!({"type": "catalog/update"}));
    let st = status_when(&app, sid, &rx, |s| idle(s) && s["sync"]["last_error"].is_string());
    assert!(st["sync"]["last_error"].as_str().unwrap().contains("unreachable"), "{st}");
    assert!(st["sync"]["next_check_s"].as_u64().unwrap() >= sync::RETRY_MIN_MS / 1000 - 1, "{st}");
    assert_eq!(st["local"]["definitions"], 2, "{st}");
    stop(&app);
    let app = start(&r, &flash, Some(&mirror), false);
    let (sid, rx) = session(&app);
    let st = status_when(&app, sid, &rx, |s| idle(s) && s["sync"]["last_error"].is_string());
    assert_eq!(st["missing"], json!([]), "{st}");
    assert_eq!(top(&app, sid, &rx, INNR)["source"], "fetched");
    assert_eq!(top(&app, sid, &rx, SML)["id"], "philips/sml001");
    stop(&app);
    r.ncp.shutdown();
    r.sim.stop();
}

/// Clients' hub (no download of its own): `catalog/missing`; full to on
/// demand keeps the definitions the devices run from the bank and frees
/// the bank, and back; a board without bank slots has no full mode; a hub
/// that holds a bank keeps the full mode whatever its default.
#[test]
fn switching_modes_keeps_the_devices_and_frees_the_bank() {
    let files = release_files(3);
    let r = rig(store());
    put(&r, &sml001_snapshot());
    put(&r, &innr_snapshot());
    let flash = hubdata(1 << 20);
    let app = start(&r, &flash, None, true);
    let (sid, rx) = session(&app);
    let mut id = 0;
    upload(&app, sid, &rx, &mut id, "manifest", &files["manifest.cose"], 0, json!({}));
    let b = upload(&app, sid, &rx, &mut id, "bank", &files["bank-4m.zdb"], 0, json!({}));
    assert_eq!(b["result"]["generation"], 3, "{b}");
    assert_eq!(top(&app, sid, &rx, INNR)["source"], "catalog");
    let m = call(&app, sid, &rx, 900, json!({"type": "catalog/missing"}))["result"].clone();
    assert_eq!(m["missing"][0]["device"], SML, "{m}");
    assert_eq!((m["shards"].clone(), m["self_fetch"].clone()), (m["missing"][0]["shards"].clone(), json!(false)), "{m}");
    let u = call(&app, sid, &rx, 901, json!({"type": "catalog/update"}));
    assert_eq!(u["error"]["code"], "unsupported", "{u}");
    stop(&app);

    // Restarted as a board without PSRAM (default on demand): the bank it
    // holds keeps it full.
    let app = start(&r, &flash, None, false);
    let (sid, rx) = session(&app);
    let g = call(&app, sid, &rx, 1, json!({"type": "catalog/mode/get"}))["result"].clone();
    assert_eq!(
        (g["mode"].as_str(), g["default"].as_str(), g["explicit"].as_bool()),
        (Some("full"), Some("on_demand"), Some(true)),
        "{g}"
    );
    let bad = call(&app, sid, &rx, 2, json!({"type": "catalog/mode/set", "mode": "most"}));
    assert_eq!(bad["error"]["code"], "invalid_value", "{bad}");
    let s = call(&app, sid, &rx, 3, json!({"type": "catalog/mode/set", "mode": "on_demand"}))["result"].clone();
    assert_eq!(s["mode"], "on_demand", "{s}");
    assert_eq!(s["freed"], files["bank-4m.zdb"].len(), "{s}");
    assert_eq!(s["kept"], json!(["innr/sp-120"]), "{s}");
    let st = call(&app, sid, &rx, 4, json!({"type": "catalog/status"}))["result"].clone();
    assert_eq!((st["installed"].clone(), st["wants"]["bank"].clone()), (J::Null, J::Null), "{st}");
    assert_eq!((st["space"]["bank"].clone(), st["space"]["definitions"].clone()), (json!(0), json!(1)), "{st}");
    let t = top(&app, sid, &rx, INNR);
    assert_eq!((t["id"].as_str(), t["source"].as_str()), (Some("innr/sp-120"), Some("fetched")), "{t}");
    let no = call(
        &app,
        sid,
        &rx,
        5,
        json!({"type": "catalog/upload_chunk", "target": "bank", "offset": 0, "data": "AAAA", "size": 3}),
    );
    assert_eq!(no["error"]["code"], "invalid_value", "a bank is refused on demand: {no}");
    stop(&app);

    // The choice and the kept definition survive a restart; back to full.
    let app = start(&r, &flash, None, true);
    let (sid, rx) = session(&app);
    assert_eq!(top(&app, sid, &rx, INNR)["source"], "fetched");
    let g = call(&app, sid, &rx, 1, json!({"type": "catalog/mode/get"}))["result"].clone();
    assert_eq!(g["mode"], "on_demand", "{g}");
    let s = call(&app, sid, &rx, 2, json!({"type": "catalog/mode/set", "mode": "full"}))["result"].clone();
    assert_eq!((s["mode"].as_str(), s["wants"]["bank"]["name"].as_str()), (Some("full"), Some("bank-4m.zdb")), "{s}");
    stop(&app);
    r.ncp.shutdown();
    r.sim.stop();

    // The 4 MB S3's map: no bank slots, on demand only.
    let r = rig(store());
    let app = start(&r, &hubdata(256 * 1024), None, true);
    let (sid, rx) = session(&app);
    let g = call(&app, sid, &rx, 1, json!({"type": "catalog/mode/get"}))["result"].clone();
    assert_eq!((g["mode"].clone(), g["available"].clone()), (json!("on_demand"), json!(["on_demand"])), "{g}");
    let no = call(&app, sid, &rx, 2, json!({"type": "catalog/mode/set", "mode": "full"}));
    assert_eq!(no["error"]["code"], "unsupported", "{no}");
    stop(&app);
    r.ncp.shutdown();
    r.sim.stop();
}

/// A catalog update on demand: the shard a device's fetched definition
/// came from changed in the newer release (`stale`); fetched again, the
/// device runs the new revision.
#[test]
fn an_update_renews_the_definitions_fetched_on_demand() {
    let old = ts011f_release_edited(&["ts011f_plug_1"], 1, |s| s.to_string());
    let new = ts011f_release_edited(&["ts011f_plug_1"], 2, |s| s.replace("revision: 2", "revision: 3"));
    let mirror = Mirror::new(&old);
    let r = rig(store());
    put(&r, &ts011f_device(0xa4c1380000000001, "_TZ3000_gjnozsaz", 77, 1));
    let flash = hubdata(1 << 20);
    let app = start(&r, &flash, Some(&mirror), false);
    let (sid, rx) = session(&app);
    status_when(&app, sid, &rx, |s| idle(s) && s["local"]["definitions"] == 1);
    let t = top(&app, sid, &rx, PLUG);
    assert_eq!((t["id"].as_str(), t["revision"].as_u64()), (Some("tuya/ts011f_plug_1"), Some(2)), "{t}");

    // A client installs the newer manifest while the hub is offline: the
    // shard is stale, for clients and the hub alike.
    mirror.offline.store(true, Ordering::Relaxed);
    let mut id = 0;
    upload(&app, sid, &rx, &mut id, "manifest", &new["manifest.cose"], 0, json!({}));
    let m = call(&app, sid, &rx, 1, json!({"type": "catalog/missing"}))["result"].clone();
    assert_eq!(m["stale"].as_array().map(Vec::len), Some(1), "{m}");
    assert_eq!(m["shards"], m["stale"], "{m}");
    let n = m["stale"][0].as_u64().unwrap();
    // Online again: the hub fetches it.
    mirror.set(&new);
    mirror.offline.store(false, Ordering::Relaxed);
    let before = mirror.names().len();
    call(&app, sid, &rx, 2, json!({"type": "catalog/update"}));
    let st = status_when(&app, sid, &rx, |s| idle(s) && s["stale"] == json!([]) && mirror.names().len() > before);
    assert!(mirror.names()[before..].contains(&format!("shard-{n:02x}.cbor")), "{:?}", mirror.names());
    assert_eq!(st["sync"]["last_error"], J::Null, "{st}");
    let t = top(&app, sid, &rx, PLUG);
    assert_eq!((t["id"].as_str(), t["revision"].as_u64()), (Some("tuya/ts011f_plug_1"), Some(3)), "{t}");
    stop(&app);
    r.ncp.shutdown();
    r.sim.stop();
}

/// The mirror serves an older release than the one a client installed: a
/// shard the hub fetches for a device differs from the installed manifest,
/// the hub checks the mirror's manifest once (older: not installed), the
/// shard still differs, and the run ends with that error (it looped between
/// the manifest and the shard, about one request a second).
#[test]
fn a_shard_that_still_differs_after_the_manifest_check_ends_the_run() {
    let old = ts011f_release_edited(&["ts011f_plug_1"], 1, |s| s.to_string());
    let new = ts011f_release_edited(&["ts011f_plug_1"], 2, |s| s.replace("revision: 2", "revision: 3"));
    let mirror = Mirror::new(&old);
    mirror.offline.store(true, Ordering::Relaxed);
    let r = rig(store());
    put(&r, &ts011f_device(0xa4c1380000000001, "_TZ3000_gjnozsaz", 77, 1));
    let app = start(&r, &hubdata(1 << 20), Some(&mirror), false);
    let (sid, rx) = session(&app);
    // The first check fails (offline): the next one is a while away.
    status_when(&app, sid, &rx, |s| idle(s) && s["sync"]["failures"] == 1);
    mirror.offline.store(false, Ordering::Relaxed);
    let before = mirror.names().len();
    let mut id = 0;
    upload(&app, sid, &rx, &mut id, "manifest", &new["manifest.cose"], 0, json!({}));
    let shards = call(&app, sid, &rx, 1, json!({"type": "catalog/missing"}))["result"]["shards"].as_array().unwrap().len();
    assert!(shards >= 1);
    let st = status_when(&app, sid, &rx, |s| idle(s) && s["sync"]["last_error"].as_str().is_some_and(|e| e.contains(sync::DIFFERS)));
    std::thread::sleep(Duration::from_secs(3));
    let asked = mirror.names()[before..].to_vec();
    assert_eq!(asked.iter().filter(|n| *n == "manifest.cose").count(), 1, "{asked:?}");
    assert!(asked.len() <= shards + 2, "{asked:?}");
    assert_eq!(status_when(&app, sid, &rx, idle)["sync"]["state"], "idle", "{st}");
    stop(&app);
    r.ncp.shutdown();
    r.sim.stop();
}

/// On demand from a bank older than the installed manifest, on a hub whose
/// clock was never set: the kept definitions' shards are stale at once, also
/// after a restart; fetched again, they are current.
#[test]
fn definitions_kept_from_an_older_bank_are_stale() {
    let (bank3, newer) = (release_files(3), release_files(5));
    let r = rig(store());
    put(&r, &innr_snapshot());
    let flash = hubdata(1 << 20);
    let app = start_unsynced(&r, &flash);
    let (sid, rx) = session(&app);
    let mut id = 0;
    upload(&app, sid, &rx, &mut id, "manifest", &bank3["manifest.cose"], 0, json!({}));
    upload(&app, sid, &rx, &mut id, "bank", &bank3["bank-4m.zdb"], 0, json!({}));
    upload(&app, sid, &rx, &mut id, "manifest", &newer["manifest.cose"], 0, json!({}));
    let s = call(&app, sid, &rx, 1, json!({"type": "catalog/mode/set", "mode": "on_demand"}))["result"].clone();
    assert_eq!(s["kept"], json!(["innr/sp-120"]), "{s}");
    let m = call(&app, sid, &rx, 2, json!({"type": "catalog/missing"}))["result"].clone();
    let stale: Vec<u64> = m["stale"].as_array().unwrap().iter().map(|n| n.as_u64().unwrap()).collect();
    assert!(!stale.is_empty(), "{m}");
    stop(&app);

    let app = start_unsynced(&r, &flash);
    let (sid, rx) = session(&app);
    let m = call(&app, sid, &rx, 1, json!({"type": "catalog/missing"}))["result"].clone();
    assert_eq!(m["stale"], json!(stale), "still tracked after a restart: {m}");
    for n in stale {
        let c = upload(&app, sid, &rx, &mut id, "shard", &newer[&format!("shard-{n:02x}.cbor")], 0, json!({"shard": n}));
        assert_eq!(c["success"], true, "{c}");
    }
    let st = call(&app, sid, &rx, 3, json!({"type": "catalog/status"}))["result"].clone();
    assert_eq!(st["stale"], json!([]), "{st}");
    assert_eq!(top(&app, sid, &rx, INNR)["id"], "innr/sp-120");
    stop(&app);
    r.ncp.shutdown();
    r.sim.stop();
}

/// Four made-up models whose model keys fall into one shard, with a
/// release of a definition for each of the first three (that shard only).
fn one_shard_release() -> ([String; 4], u8, BTreeMap<String, Vec<u8>>) {
    let first = "SIM-SHARED-0".to_string();
    let mut models = vec![first.clone()];
    for i in 1.. {
        let m = format!("SIM-SHARED-{i}");
        if model_shard(&m) == model_shard(&first) {
            models.push(m);
            if models.len() == 4 {
                break;
            }
        }
    }
    let items = models[..3].iter().enumerate().map(|(i, m)| item(&format!("test/m{i}"), m, 1, 0)).collect();
    (models.try_into().unwrap(), model_shard(&first), release_of(items, 1))
}

/// The shard of the model key of `model`.
fn model_shard(model: &str) -> u8 {
    zdef::bank::shard_of(zdef::matching::IndexKey::Model(model).hash())
}

/// A definition `id` of `model` (a model-only match), `pad` bytes of
/// description.
fn item(id: &str, model: &str, revision: u32, pad: usize) -> Item {
    item_with(id, model, revision, pad, 0)
}

/// [`item`] with a priority (it wins a tie of match scores).
fn item_with(id: &str, model: &str, revision: u32, pad: usize, priority: i32) -> Item {
    item_matching(id, model, &format!("{{model: {model}}}"), revision, pad, priority)
}

/// [`item_with`] with the match clause `clause`.
fn item_matching(id: &str, model: &str, clause: &str, revision: u32, pad: usize, priority: i32) -> Item {
    let d = "x".repeat(pad);
    let src = format!(
        "zdef: 1\nid: {id}\nrevision: {revision}\nvendor: Test\nmodel: {model}\ndescription: \"{d}\"\n\
         priority: {priority}\nmatch: [{clause}]\n"
    );
    Item::new(id, zdefc::compile_str(&src, zdefc::Format::Yaml, &Default::default()).unwrap().cbor).unwrap()
}

/// A mains device of `model` (the manufacturer, code and endpoint of
/// [`dev_fp`]).
fn sim_dev(ieee: u64, model: &str) -> SimDevice {
    SimDevice::new(ieee, ieee as u16, LogicalType::Router, true, 0x1234)
        .endpoint(1, 0x0104, 0x0051, &[0x0000, 0x0006], &[])
        .basic("zigbee-rs", model, 1)
}

/// The index keys of a [`sim_dev`] of `model`.
fn dev_fp(model: &str) -> Vec<u64> {
    hub_devices::bankcat::fingerprint_keys(&Fingerprint {
        manufacturer_name: Some("zigbee-rs".into()),
        model_id: Some(model.into()),
        mfr_code: Some(0x1234),
        endpoints: vec![EndpointFp {
            ep: 1,
            profile: 0x0104,
            device_id: 0x0051,
            in_clusters: Vec::new(),
            out_clusters: Vec::new(),
        }],
        ..Default::default()
    })
}

/// The shards `catalog/status` `missing` lists for device `id`.
fn listed(hub: &Hub<MockTransport>, svc: &CatalogService, id: &str) -> Option<Vec<u8>> {
    let version = super::service::manifest_version(&svc.store);
    super::service::to_fetch(hub, &svc.store, version).find(|(x, _, _)| x.id == id).map(|(_, s, _)| s)
}

/// The catalog on demand with its own download through `mirror`, over the
/// engine directly (devices join while it runs).
fn on_demand_service(mirror: &Arc<Mirror>) -> CatalogService {
    let flash = hubdata(1 << 20);
    let map = hub_core::layout::HubdataMap::for_size(1 << 20).unwrap();
    let mut keys = super::trusted_keys();
    keys.push(zdef::sign::TrustedKey::new(key().public()));
    let (store, _) = CatalogStore::open(&mut **flash.lock().unwrap(), map, keys).unwrap();
    let profile = Profile { slot_size: map.bank_a.size, full_default: false, self_fetch: false };
    let fetch = FetchSetup { fetch: mirror.clone(), stack: 256 * 1024 };
    CatalogService::new(flash, store, load_config(None), Default::default(), profile, load_state(None), Some(fetch))
}

/// Polls the catalog at engine time `now` until its download is idle and
/// `pred` holds (10 s at most).
fn settle(
    svc: &mut CatalogService,
    hub: &mut Hub<MockTransport>,
    now: u64,
    pred: impl Fn(&Hub<MockTransport>, &CatalogService) -> bool,
) {
    let until = Instant::now() + Duration::from_secs(10);
    svc.poll(hub, now);
    while !(idle(&svc.status(hub)) && pred(hub, svc)) {
        assert!(Instant::now() < until, "never settled: {}", svc.status(hub));
        std::thread::sleep(Duration::from_millis(5));
        svc.poll(hub, now);
    }
}

/// A device's definition and where it came from.
fn runs(hub: &Hub<MockTransport>, id: &str) -> Option<(String, LayerSource)> {
    let l = hub.device(id)?.resolution.layers.last()?;
    Some((l.id.to_string(), l.source))
}

/// On demand, a shard fetched for one device is not fetched again within
/// the hour for a device whose definition it holds but the hub did not
/// keep (another model in the same shard): that device was configured
/// generically first. Now it is fetched at once; a device whose definition
/// the hub kept resolves from it without a fetch; only a shard whose
/// download failed waits for its retry.
#[test]
fn a_shard_fetched_for_one_device_is_fetched_again_for_another() {
    let (models, shard, files) = one_shard_release();
    let name = format!("shard-{shard:02x}.cbor");
    let mirror = Mirror::new(&files);
    let mut svc = on_demand_service(&mirror);
    let mut hub = Hub::new(MockTransport::default(), HubConfig::default(), Box::new(MemoryCatalog::default()));
    let mut sim = Sim::default();
    let ieee = |i: u64| 0x5a52_5300_0000_0a00 + i;
    let id = |i: u64| format!("zb:{:016x}", ieee(i));
    let fetched = |i: usize| Some((format!("test/m{i}"), LayerSource::Fetched));
    let mut now = 1_000;
    settle(&mut svc, &mut hub, now, |_, _| true);
    assert!(svc.store.manifest.is_some());
    // A (model 0): its shard is fetched.
    sim.devices.push(sim_dev(ieee(1), &models[0]));
    sim.join(&mut hub, ieee(1), now);
    assert_eq!(listed(&hub, &svc, &id(1)), Some(vec![shard]));
    settle(&mut svc, &mut hub, now, |h, _| runs(h, &id(1)) == fetched(0));
    assert_eq!(mirror.asked(&name).len(), 1);
    // A minute later B (model 1, the same shard): fetched again for it.
    now += 60_000;
    sim.devices.push(sim_dev(ieee(2), &models[1]));
    sim.join(&mut hub, ieee(2), now);
    assert_eq!(listed(&hub, &svc, &id(2)), Some(vec![shard]));
    settle(&mut svc, &mut hub, now, |h, _| runs(h, &id(2)) == fetched(1));
    assert_eq!(mirror.asked(&name).len(), 2);
    // C (model 0, as A): resolves from the hub's copy, nothing fetched.
    now += 60_000;
    sim.devices.push(sim_dev(ieee(3), &models[0]));
    sim.join(&mut hub, ieee(3), now);
    assert_eq!(runs(&hub, &id(3)), fetched(0));
    settle(&mut svc, &mut hub, now, |_, _| true);
    assert_eq!(mirror.asked(&name).len(), 2);
    // D (model 2) while the mirror is down: the failed shard waits for its
    // retry, then D gets its definition.
    now += 60_000;
    mirror.offline.store(true, Ordering::Relaxed);
    sim.devices.push(sim_dev(ieee(4), &models[2]));
    sim.join(&mut hub, ieee(4), now);
    settle(&mut svc, &mut hub, now, |_, _| true);
    let failed = mirror.asked(&name).len();
    assert!(failed > 2, "tried while offline");
    mirror.offline.store(false, Ordering::Relaxed);
    settle(&mut svc, &mut hub, now + 60_000, |_, _| true);
    assert_eq!(mirror.asked(&name).len(), failed, "a failed shard waits for its retry");
    assert_eq!(runs(&hub, &id(4)).map(|r| r.1), Some(LayerSource::Generic));
    now += sync::SHARD_RETRY_MS;
    settle(&mut svc, &mut hub, now, |h, _| runs(h, &id(4)) == fetched(2));
    assert_eq!(mirror.asked(&name).len(), failed + 1);
    // E (model 3, the same shard, no definition anywhere): checked once,
    // never fetched again for it.
    now += 60_000;
    sim.devices.push(sim_dev(ieee(5), &models[3]));
    sim.join(&mut hub, ieee(5), now);
    settle(&mut svc, &mut hub, now, |h, s| listed(h, s, &id(5)).is_some_and(|s| s.is_empty()));
    assert_eq!(mirror.asked(&name).len(), failed + 2);
    for later in [60_000, sync::SHARD_RETRY_MS, 5 * sync::SHARD_RETRY_MS] {
        settle(&mut svc, &mut hub, now + later, |_, _| true);
    }
    assert_eq!(mirror.asked(&name).len(), failed + 2, "a model without a definition is not fetched again");
    assert_eq!(runs(&hub, &id(5)).map(|r| r.1), Some(LayerSource::Generic));
}

/// A device of a model whose key shards include one above its model key's
/// shard: the model, that shard (`lo`), the higher one (`hi`).
fn two_shard_model() -> (String, u8, u8) {
    (0..)
        .find_map(|i| {
            let m = format!("SIM-TWO-{i}");
            let lo = model_shard(&m);
            let hi = dev_fp(&m).iter().map(|k| zdef::bank::shard_of(*k)).filter(|n| *n > lo).max()?;
            Some((m, lo, hi))
        })
        .unwrap()
}

/// A device's keys span two shards: its definition is in the lower one,
/// and the higher one (fetched first) differs from the installed manifest
/// (the mirror moved on to a newer release). The run checks the manifest
/// and plans again: the lower shard, not downloaded yet, is fetched in the
/// same run, not an hour later.
#[test]
fn a_manifest_recheck_does_not_hold_back_the_shards_not_fetched_yet() {
    // The device's model key in shard `lo`, another of its keys in `hi`.
    let (model, lo, hi) = two_shard_model();
    let other = (0..).map(|i| format!("SIM-OTHER-{i}")).find(|m| model_shard(m) == hi).unwrap();
    let release = |serial: u16| {
        release_of(vec![item("test/two", &model, 1, 0), item("test/other", &other, u32::from(serial), 0)], serial)
    };
    let mirror = Mirror::new(&release(1));
    let mut svc = on_demand_service(&mirror);
    let mut hub = Hub::new(MockTransport::default(), HubConfig::default(), Box::new(MemoryCatalog::default()));
    let mut sim = Sim::default();
    let now = 1_000;
    settle(&mut svc, &mut hub, now, |_, _| true);
    // A newer release on the mirror (only `hi` changed).
    mirror.set(&release(2));
    let ieee = 0x5a52_5300_0000_0b01;
    let id = format!("zb:{ieee:016x}");
    sim.devices.push(sim_dev(ieee, &model));
    sim.join(&mut hub, ieee, now);
    assert_eq!(listed(&hub, &svc, &id), Some(vec![lo, hi]));
    settle(&mut svc, &mut hub, now, |h, _| runs(h, &id) == Some(("test/two".into(), LayerSource::Fetched)));
    assert_eq!(svc.status(&hub)["manifest"]["catalog_serial"], 2);
    assert_eq!(mirror.asked(&format!("shard-{lo:02x}.cbor")).len(), 1);
    assert_eq!(mirror.asked(&format!("shard-{hi:02x}.cbor")).len(), 2);
}

/// A newer release changes the definition two devices run, and the new
/// one does not fit beside the records the devices pin: the shard stays
/// `stale` (a client fetching for a hub sees it too), the devices keep
/// the old definition, and the hub fetches it again at most hourly, not
/// once per device or poll.
#[test]
fn a_renewal_without_room_stays_stale_and_is_retried_hourly() {
    let model = "SIM-BIG-0";
    let shard = model_shard(model);
    let name = format!("shard-{shard:02x}.cbor");
    // The local area's half is 32 KiB: the old 3 KB record and the new
    // 30 KB one do not fit together.
    let release = |serial: u16, pad: usize| release_of(vec![item("test/big", model, u32::from(serial), pad)], serial);
    let mirror = Mirror::new(&release(1, 3_000));
    let mut svc = on_demand_service(&mirror);
    let mut hub = Hub::new(MockTransport::default(), HubConfig::default(), Box::new(MemoryCatalog::default()));
    let mut sim = Sim::default();
    let mut now = 1_000;
    settle(&mut svc, &mut hub, now, |_, _| true);
    let ids: Vec<String> = (1..=2u64)
        .map(|i| {
            let ieee = 0x5a52_5300_0000_0c00 + i;
            sim.devices.push(sim_dev(ieee, model));
            sim.join(&mut hub, ieee, now);
            format!("zb:{ieee:016x}")
        })
        .collect();
    let runs_old = |h: &Hub<MockTransport>| {
        ids.iter().all(|d| {
            h.device(d).and_then(|d| d.resolution.layers.last()).is_some_and(|l| {
                l.id.to_string() == "test/big" && l.source == LayerSource::Fetched && l.revision == 1
            })
        })
    };
    settle(&mut svc, &mut hub, now, |h, _| runs_old(h));
    assert_eq!(mirror.asked(&name).len(), 1);
    // The daily check finds the newer release; the renewal has no room.
    mirror.set(&release(2, 30_000));
    now += sync::CHECK_EVERY_MS;
    settle(&mut svc, &mut hub, now, |_, _| true);
    let st = svc.status(&hub);
    assert_eq!(st["manifest"]["catalog_serial"], 2, "{st}");
    assert_eq!(mirror.asked(&name).len(), 2);
    assert_eq!(st["stale"], json!([shard]), "{st}");
    assert!(runs_old(&hub));
    // Not again within the hour, once after it (still no room).
    for t in [60_000, 30 * 60_000] {
        settle(&mut svc, &mut hub, now + t, |_, _| true);
    }
    assert_eq!(mirror.asked(&name).len(), 2);
    settle(&mut svc, &mut hub, now + sync::SHARD_RETRY_MS, |_, _| true);
    assert_eq!(mirror.asked(&name).len(), 3);
    assert_eq!(svc.status(&hub)["stale"], json!([shard]));
    assert!(runs_old(&hub));
}

/// As [`a_manifest_recheck_does_not_hold_back_the_shards_not_fetched_yet`],
/// but the higher shard is gone from the mirror after the manifest check
/// (a brief outage): the run ends offline. The lower shard, never tried,
/// is not held back with it: the next manifest check (the failed run's
/// retry) fetches it; the failed one waits for its hour.
#[test]
fn an_outage_after_a_manifest_recheck_holds_back_no_shard_it_did_not_try() {
    let (model, lo, hi) = two_shard_model();
    let other = (0..).map(|i| format!("SIM-OTHER-{i}")).find(|m| model_shard(m) == hi).unwrap();
    let release = |serial: u16| {
        release_of(vec![item("test/two", &model, 1, 0), item("test/other", &other, u32::from(serial), 0)], serial)
    };
    let (lo_name, hi_name) = (format!("shard-{lo:02x}.cbor"), format!("shard-{hi:02x}.cbor"));
    let mirror = Mirror::new(&release(1));
    let mut svc = on_demand_service(&mirror);
    let mut hub = Hub::new(MockTransport::default(), HubConfig::default(), Box::new(MemoryCatalog::default()));
    let mut sim = Sim::default();
    let now = 1_000;
    settle(&mut svc, &mut hub, now, |_, _| true);
    mirror.set(&release(2));
    *mirror.gone_after.lock().unwrap() = Some((hi_name.clone(), 1));
    let ieee = 0x5a52_5300_0000_0d01;
    let id = format!("zb:{ieee:016x}");
    sim.devices.push(sim_dev(ieee, &model));
    sim.join(&mut hub, ieee, now);
    assert_eq!(listed(&hub, &svc, &id), Some(vec![lo, hi]));
    settle(&mut svc, &mut hub, now, |_, _| true);
    let st = svc.status(&hub);
    assert_eq!(st["manifest"]["catalog_serial"], 2, "{st}");
    assert!(st["sync"]["last_error"].as_str().is_some_and(|e| e.contains(&hi_name)), "{st}");
    assert_eq!(mirror.asked(&lo_name).len(), 0);
    let hi_asked = mirror.asked(&hi_name).len();
    let manifests = mirror.asked("manifest.cose").len();
    // No run of its own for the shard left (and no manifest check) at once.
    settle(&mut svc, &mut hub, now + 60_000, |_, _| true);
    assert_eq!(mirror.asked("manifest.cose").len(), manifests);
    let retry = now + st["sync"]["next_check_s"].as_u64().unwrap() * 1000 + 1_000;
    assert!(retry < now + sync::SHARD_RETRY_MS, "{st}");
    settle(&mut svc, &mut hub, retry, |h, _| runs(h, &id) == Some(("test/two".into(), LayerSource::Fetched)));
    assert_eq!(mirror.asked(&lo_name).len(), 1);
    assert_eq!(mirror.asked(&hi_name).len(), hi_asked, "the failed shard waits for its hour");
}

/// A pinned record of `pad` bytes: a device of a model of its own (not in
/// shard `not`) runs it. Its model and its definition.
fn pin_model(not: u8, pad: usize) -> (String, Item) {
    let m = (0..).map(|i| format!("SIM-PIN-{i}")).find(|m| model_shard(m) != not).unwrap();
    let it = item("test/pin", &m, 1, pad);
    (m, it)
}

/// The first fetch of a shard: the device's better definition does not
/// fit beside a pinned record, a smaller one of the same shard does and
/// the device runs it. The shard is stale (it had no tag before), and the
/// better one is fetched again hourly, the device keeping the smaller.
#[test]
fn a_better_definition_without_room_on_a_first_fetch_stays_stale() {
    let model = "SIM-FALLBACK-0";
    let shard = model_shard(model);
    let name = format!("shard-{shard:02x}.cbor");
    let (pin, pin_def) = pin_model(shard, 15_000);
    let files = release_of(
        vec![pin_def, item_with("test/better", model, 1, 20_000, 10), item_with("test/fallback", model, 1, 0, 0)],
        1,
    );
    let mirror = Mirror::new(&files);
    let mut svc = on_demand_service(&mirror);
    let mut hub = Hub::new(MockTransport::default(), HubConfig::default(), Box::new(MemoryCatalog::default()));
    let mut sim = Sim::default();
    let now = 1_000;
    settle(&mut svc, &mut hub, now, |_, _| true);
    let (p, q) = (0x5a52_5300_0000_0e01, 0x5a52_5300_0000_0e02);
    let (pid, qid) = (format!("zb:{p:016x}"), format!("zb:{q:016x}"));
    sim.devices.push(sim_dev(p, &pin));
    sim.join(&mut hub, p, now);
    settle(&mut svc, &mut hub, now, |h, _| runs(h, &pid) == Some(("test/pin".into(), LayerSource::Fetched)));
    sim.devices.push(sim_dev(q, model));
    sim.join(&mut hub, q, now);
    let fallback = Some(("test/fallback".to_string(), LayerSource::Fetched));
    settle(&mut svc, &mut hub, now, |h, _| runs(h, &qid) == fallback);
    assert_eq!(mirror.asked(&name).len(), 1);
    assert_eq!(svc.status(&hub)["stale"], json!([shard]));
    for t in [60_000, 30 * 60_000] {
        settle(&mut svc, &mut hub, now + t, |_, _| true);
    }
    assert_eq!(mirror.asked(&name).len(), 1);
    settle(&mut svc, &mut hub, now + sync::SHARD_RETRY_MS, |_, _| true);
    assert_eq!(mirror.asked(&name).len(), 2);
    assert_eq!(svc.status(&hub)["stale"], json!([shard]));
    assert_eq!(runs(&hub, &qid), fallback);
    assert_eq!(runs(&hub, &pid), Some(("test/pin".into(), LayerSource::Fetched)));
}

/// Two devices' definitions in one shard do not fit together beside a
/// pinned record. The record stored first stays (it is pinned while the
/// second is appended); the second counts as failed: its device stays
/// listed, the shard stale, and the hourly retry changes nothing (no
/// eviction back and forth between the two).
#[test]
fn two_definitions_of_one_shard_without_room_for_both_settle() {
    let a = "SIM-PAIR-0".to_string();
    let shard = model_shard(&a);
    let b = (1..).map(|i| format!("SIM-PAIR-{i}")).find(|m| model_shard(m) == shard).unwrap();
    let name = format!("shard-{shard:02x}.cbor");
    let (pin, pin_def) = pin_model(shard, 14_000);
    let files =
        release_of(vec![pin_def, item("test/pair-a", &a, 1, 10_000), item("test/pair-b", &b, 1, 10_000)], 1);
    let mirror = Mirror::new(&files);
    let mut svc = on_demand_service(&mirror);
    let mut hub = Hub::new(MockTransport::default(), HubConfig::default(), Box::new(MemoryCatalog::default()));
    let mut sim = Sim::default();
    let mut now = 1_000;
    settle(&mut svc, &mut hub, now, |_, _| true);
    let ieee = |i: u64| 0x5a52_5300_0000_0f00 + i;
    let id = |i: u64| format!("zb:{:016x}", ieee(i));
    sim.devices.push(sim_dev(ieee(1), &pin));
    sim.join(&mut hub, ieee(1), now);
    settle(&mut svc, &mut hub, now, |h, _| runs(h, &id(1)) == Some(("test/pin".into(), LayerSource::Fetched)));
    for (i, m) in [(2, &a), (3, &b)] {
        sim.devices.push(sim_dev(ieee(i), m));
        sim.join(&mut hub, ieee(i), now);
    }
    // Which one resolved, and the other one (generic, still listed).
    let outcome = |h: &Hub<MockTransport>, s: &CatalogService| {
        let fetched = |i| runs(h, &id(i)).is_some_and(|r| r.1 == LayerSource::Fetched);
        let (won, lost) = match (fetched(2), fetched(3)) {
            (true, false) => (2, 3),
            (false, true) => (3, 2),
            other => panic!("one of the two: {other:?}"),
        };
        assert_eq!(listed(h, s, &id(lost)), Some(vec![shard]), "the other one is still to fetch");
        assert_eq!(listed(h, s, &id(won)), None);
        won
    };
    settle(&mut svc, &mut hub, now, |h, _| runs(h, &id(2)).is_some_and(|r| r.1 == LayerSource::Fetched)
        || runs(h, &id(3)).is_some_and(|r| r.1 == LayerSource::Fetched));
    let won = outcome(&hub, &svc);
    assert_eq!(mirror.asked(&name).len(), 1);
    assert_eq!(svc.status(&hub)["stale"], json!([shard]));
    for n in 1..=3u64 {
        now += 30 * 60_000;
        settle(&mut svc, &mut hub, now, |_, _| true);
        assert_eq!(mirror.asked(&name).len(), 1 + (n as usize) / 2, "at most hourly");
        assert_eq!(outcome(&hub, &svc), won, "the same one keeps its definition");
    }
    assert_eq!(runs(&hub, &id(1)), Some(("test/pin".into(), LayerSource::Fetched)));
}

/// A's shard-only run goes offline on one of its two shards (`hi`); the
/// other (`lo`, with A's definition) waits. The mirror is back at once: C,
/// joining then, needs another shard and gets it at once, without a
/// manifest check; B, joining later and waiting for its definition in the
/// held shard, takes it out of the hold (A gets its definition with it).
#[test]
fn a_failed_shard_run_holds_back_only_the_shards_it_had_left() {
    let (model, lo, hi) = two_shard_model();
    let other = (0..).map(|i| format!("SIM-OTHER-{i}")).find(|m| model_shard(m) == hi).unwrap();
    let b = (0..).map(|i| format!("SIM-LO-{i}")).find(|m| model_shard(m) == lo).unwrap();
    let keys = |m: &str| dev_fp(m).iter().map(|k| zdef::bank::shard_of(*k)).collect::<Vec<u8>>();
    let c = (0..)
        .map(|i| format!("SIM-C-{i}"))
        .find(|m| {
            let n = model_shard(m);
            ![lo, hi].contains(&n) && !keys(&model).contains(&n) && !keys(&b).contains(&n) && !keys(m).contains(&lo)
        })
        .unwrap();
    let files = release_of(
        vec![
            item("test/two", &model, 1, 0),
            item("test/other", &other, 1, 0),
            item("test/b", &b, 1, 0),
            item("test/c", &c, 1, 0),
        ],
        1,
    );
    let (lo_name, hi_name) = (format!("shard-{lo:02x}.cbor"), format!("shard-{hi:02x}.cbor"));
    let mirror = Mirror::new(&files);
    let mut svc = on_demand_service(&mirror);
    let mut hub = Hub::new(MockTransport::default(), HubConfig::default(), Box::new(MemoryCatalog::default()));
    let mut sim = Sim::default();
    let ieee = |i: u64| 0x5a52_5300_0000_1000 + i;
    let id = |i: u64| format!("zb:{:016x}", ieee(i));
    let fetched = |d: &str| Some((d.to_string(), LayerSource::Fetched));
    let now = 1_000;
    settle(&mut svc, &mut hub, now, |_, _| true);
    let manifests = mirror.asked("manifest.cose").len();
    // A: `hi` is gone for a moment, the run goes offline on it.
    *mirror.gone_after.lock().unwrap() = Some((hi_name.clone(), 0));
    sim.devices.push(sim_dev(ieee(1), &model));
    sim.join(&mut hub, ieee(1), now);
    assert_eq!(listed(&hub, &svc, &id(1)), Some(vec![lo, hi]));
    settle(&mut svc, &mut hub, now, |_, _| true);
    assert!(mirror.asked(&hi_name).len() > 0);
    assert_eq!(mirror.asked(&lo_name).len(), 0);
    *mirror.gone_after.lock().unwrap() = None;
    settle(&mut svc, &mut hub, now + 60_000, |_, _| true);
    assert_eq!(mirror.asked(&lo_name).len(), 0, "held");
    // C: another shard, at once.
    sim.devices.push(sim_dev(ieee(3), &c));
    sim.join(&mut hub, ieee(3), now + 120_000);
    settle(&mut svc, &mut hub, now + 120_000, |h, _| runs(h, &id(3)) == fetched("test/c"));
    assert_eq!(mirror.asked(&lo_name).len(), 0, "still held");
    // B: its definition in the held shard.
    sim.devices.push(sim_dev(ieee(2), &b));
    sim.join(&mut hub, ieee(2), now + 180_000);
    settle(&mut svc, &mut hub, now + 180_000, |h, _| {
        runs(h, &id(2)) == fetched("test/b") && runs(h, &id(1)) == fetched("test/two")
    });
    assert_eq!(mirror.asked(&lo_name).len(), 1);
    assert_eq!(mirror.asked("manifest.cose").len(), manifests, "no manifest check");
}

/// The better definition (manufacturer and model) does not fit beside a
/// pinned record; a model-only one from another shard does and the device
/// runs it. Nothing of the better one's shard is stored, yet it stays
/// stale and is fetched again hourly.
#[test]
fn a_better_definition_of_another_shard_without_room_stays_stale() {
    let (model, names, own) = (0..)
        .find_map(|i| {
            let m = format!("SIM-NAMES-{i}");
            let n = zdef::bank::shard_of(zdef::matching::IndexKey::Names("zigbee-rs", &m).hash());
            (n != model_shard(&m)).then(|| (m.clone(), n, model_shard(&m)))
        })
        .unwrap();
    let pin = (0..).map(|i| format!("SIM-PIN-{i}")).find(|m| ![names, own].contains(&model_shard(m))).unwrap();
    let clause = format!("{{manufacturer: zigbee-rs, model: {model}}}");
    let files = release_of(
        vec![
            item("test/pin", &pin, 1, 15_000),
            item_matching("test/better", &model, &clause, 1, 20_000, 10),
            item_with("test/fallback", &model, 1, 0, 0),
        ],
        1,
    );
    let name = format!("shard-{names:02x}.cbor");
    assert_eq!(files.len(), 4, "pin, names, model shards: {:?}", files.keys());
    assert!(files.contains_key(&name));
    let mirror = Mirror::new(&files);
    let mut svc = on_demand_service(&mirror);
    let mut hub = Hub::new(MockTransport::default(), HubConfig::default(), Box::new(MemoryCatalog::default()));
    let mut sim = Sim::default();
    let now = 1_000;
    settle(&mut svc, &mut hub, now, |_, _| true);
    let (p, q) = (0x5a52_5300_0000_1101, 0x5a52_5300_0000_1102);
    let (pid, qid) = (format!("zb:{p:016x}"), format!("zb:{q:016x}"));
    sim.devices.push(sim_dev(p, &pin));
    sim.join(&mut hub, p, now);
    settle(&mut svc, &mut hub, now, |h, _| runs(h, &pid) == Some(("test/pin".into(), LayerSource::Fetched)));
    sim.devices.push(sim_dev(q, &model));
    sim.join(&mut hub, q, now);
    let fallback = Some(("test/fallback".to_string(), LayerSource::Fetched));
    settle(&mut svc, &mut hub, now, |h, _| runs(h, &qid) == fallback);
    assert_eq!(mirror.asked(&name).len(), 1);
    let stale = |svc: &CatalogService, hub: &Hub<MockTransport>| {
        svc.status(hub)["stale"].as_array().unwrap().contains(&json!(names))
    };
    assert!(stale(&svc, &hub), "{}", svc.status(&hub));
    settle(&mut svc, &mut hub, now + 60_000, |_, _| true);
    assert_eq!(mirror.asked(&name).len(), 1);
    settle(&mut svc, &mut hub, now + sync::SHARD_RETRY_MS, |_, _| true);
    assert_eq!(mirror.asked(&name).len(), 2);
    assert!(stale(&svc, &hub));
    assert_eq!(runs(&hub, &qid), fallback);
}
