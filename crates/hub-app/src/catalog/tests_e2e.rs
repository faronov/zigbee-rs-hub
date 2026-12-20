//! The catalog service end to end on the simulated NCP: a signed release in
//! a directory (manifest, bank, shards), `hubdata` in RAM; update, on-demand
//! fetch, restart, chunked upload with anti-rollback, a corrupted bank; a
//! `hubdata` without bank slots, the same with and without the feature
//! `catalog-full`.

use std::collections::BTreeMap;
#[cfg(feature = "catalog-full")]
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use hub_devices::device::DeviceKind;
use hub_devices::fingerprint::{EndpointFp, Fingerprint};
use hub_devices::persist::DeviceSnapshot;
use hub_ncp::store::{MemFlash, Store};
use serde_json::{Value as J, json};
use zdefc::bank::{BankFile, BankParams, Item, SigningKey};

use super::service::UPLOAD_CHUNK_MAX;

use super::data::{DataFlash, MemData, SharedFlash};
use crate::tests::{T, call, cfg, rig, session};
use crate::{App, CatalogSetup};

pub(super) const SML: &str = "zb:0017880103334444";

pub(super) fn key() -> SigningKey {
    SigningKey::from_seed([42; 32])
}

pub(super) fn items() -> Vec<Item> {
    let dir = format!("{}/../../definitions/examples", env!("CARGO_MANIFEST_DIR"));
    let mut paths: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
    paths.sort();
    let mut out = Vec::new();
    for p in paths {
        let c =
            zdefc::compile_str(&std::fs::read_to_string(&p).unwrap(), zdefc::Format::Yaml, &zdefc::Options::default())
                .unwrap();
        if !c.def.is_fragment() {
            out.push(Item::new(&p.display().to_string(), c.cbor).unwrap());
        }
    }
    out
}

#[cfg(feature = "catalog-full")]
/// A signed release: the bank leaves out the Philips motion sensor (only
/// in the shards, for the on-demand fetch).
fn release(dir: &Path, generation: u32) -> Vec<u8> {
    std::fs::create_dir_all(dir).unwrap();
    let files = release_files(generation);
    for (name, bytes) in &files {
        std::fs::write(dir.join(name), bytes).unwrap();
    }
    files["bank-4m.zdb"].clone()
}

/// The files of [`release`] by name.
pub(super) fn release_files(generation: u32) -> BTreeMap<String, Vec<u8>> {
    release_files_with(generation, 0)
}

/// [`release_files`] with `filler` made-up definitions more (a bank of
/// some tens of KiB: downloads that break off and resume).
pub(super) fn release_files_with(generation: u32, filler: usize) -> BTreeMap<String, Vec<u8>> {
    let mut all = items();
    for i in 0..filler {
        let noise = hex(&sha256(format!("{i}").as_bytes()));
        let src = format!(
            "zdef: 1\nid: test/filler-{i}\nrevision: 1\nvendor: Filler\nmodel: F{i}\ndescription: {noise}\nmatch: [{{model: F{i}}}]\n"
        );
        let c = zdefc::compile_str(&src, zdefc::Format::Yaml, &zdefc::Options::default()).unwrap();
        all.push(Item::new(&format!("filler-{i}"), c.cbor).unwrap());
    }
    let refs: Vec<&Item> = all.iter().collect();
    let bank_items: Vec<&Item> = all.iter().filter(|i| !i.name.contains("sml001")).collect();
    let params = BankParams {
        generation,
        catalog_date: 20261121,
        catalog_serial: generation as u16,
        max_size: 256 * 1024,
        ..Default::default()
    };
    let bank = zdefc::bank::build_bank(&bank_items, &params).unwrap();
    let bank = zdefc::bank::sign_bank(&bank.bytes, &key()).unwrap();
    let (shards, digest) = zdefc::bank::build_shards(&refs).unwrap();
    let mut m = zdefc::bank::manifest(
        &params,
        &[BankFile {
            name: "bank-4m.zdb".into(),
            bytes: &bank,
            definitions: bank_items.len() as u32,
            generation,
        }],
        &shards,
        vec![],
        Some(digest),
        vec![],
    );
    let tools = web_bundle();
    m.tools.push(zdef::sign::ManifestAsset {
        name: "zdefc-web.zwb".into(),
        sha256: sha256(&tools),
        size: tools.len() as u64,
        definitions: 0,
        generation: 0,
    });
    let mut files = BTreeMap::new();
    files.insert("zdefc-web.zwb".to_string(), tools);
    files.insert(
        "manifest.cose".to_string(),
        key().cose_sign1(&m.encode(), false),
    );
    files.insert("bank-4m.zdb".to_string(), bank);
    for (n, s) in shards {
        files.insert(format!("shard-{n:02x}.cbor"), s);
    }
    files
}

pub(super) fn sml001_snapshot() -> DeviceSnapshot {
    let fp = Fingerprint {
        manufacturer_name: Some("Signify Netherlands B.V.".into()),
        model_id: Some("SML001".into()),
        mfr_code: Some(0x100B),
        endpoints: vec![
            EndpointFp {
                ep: 1,
                profile: 0xC05E,
                device_id: 0x0850,
                in_clusters: vec![0x0000],
                out_clusters: vec![0x0006],
            },
            EndpointFp {
                ep: 2,
                profile: 0x0104,
                device_id: 0x0107,
                in_clusters: vec![0x0000, 0x0001, 0x0406, 0x0400, 0x0402],
                out_clusters: vec![0x0019],
            },
        ],
        ..Default::default()
    };
    DeviceSnapshot {
        v: hub_devices::persist::SNAPSHOT_VERSION,
        id: SML.into(),
        kind: DeviceKind::Zigbee { ieee: 0x0017880103334444, nwk: 0x6003 },
        fp,
        node_desc: None,
        active_eps: vec![1, 2],
        interviewed: true,
        interview_partial: false,
        attrs: vec![],
        user_name: None,
        disabled: false,
        pinned: None,
        options: Default::default(),
        configure_hash: None,
        configure_done: Default::default(),
        unreportable: vec![],
        warnings: vec![],
        gp: None,
        schema: None,
        entities: vec![],
        reporting: vec![],
        imported: 0,
        refused: vec![],
        refused_version: 0,
        refused_checked: vec![],
        refused_recheck: false,
        paired: 0,
    }
}

#[cfg(feature = "catalog-full")]
fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("hub-catalog-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

pub(super) fn web_bundle() -> Vec<u8> {
    let files = vec![
        ("zdefc_wasm.js".to_string(), "text/javascript".to_string(), zdefc::web::gzip(b"export default 1;")),
        ("zdefc_wasm_bg.wasm".to_string(), "application/wasm".to_string(), zdefc::web::gzip(&[0, 0x61, 0x73, 0x6d])),
    ];
    zdef::webtools::build(&files).unwrap()
}

fn start(r: &crate::tests::Rig, flash: &SharedFlash) -> App {
    let setup = CatalogSetup { extra_keys: vec![key().public()], ..CatalogSetup::new(flash.clone()) };
    let app = App::start_with(r.ncp.clone(), crate::AppConfig { builtin_catalog: false, ..cfg() }, Some(setup));
    assert!(app.wait(T, |s| s.endpoint_registered));
    app
}

pub(super) type Rx = std::sync::mpsc::Receiver<String>;

/// Uploads `bytes` to `target` in 8 KiB chunks from `from`, then commits.
pub(super) fn upload(app: &App, sid: u64, rx: &Rx, id: &mut u64, target: &str, bytes: &[u8], from: usize, commit: J) -> J {
    for (i, c) in bytes[from..].chunks(UPLOAD_CHUNK_MAX).enumerate() {
        let off = from + i * UPLOAD_CHUNK_MAX;
        let mut req = json!({"type": "catalog/upload_chunk", "target": target, "offset": off,
            "data": base64::engine::general_purpose::STANDARD.encode(c)});
        if off == 0 {
            req["size"] = bytes.len().into();
            req["sha256"] = hex(&sha256(bytes)).into();
        }
        *id += 1;
        let w = call(app, sid, rx, *id, req);
        assert_eq!(w["success"], true, "{target} chunk at {off}: {w}");
    }
    let mut c = commit;
    c["type"] = "catalog/commit".into();
    c["target"] = target.into();
    *id += 1;
    call(app, sid, rx, *id, c)
}

pub(super) fn layers(app: &App, sid: u64, rx: &Rx, id: u64) -> J {
    call(app, sid, rx, id, json!({"type": "devices/get", "device": SML}))["result"]["resolution"]["layers"].clone()
}

#[cfg(feature = "catalog-full")]
#[test]
fn uploads_install_fetch_restart_resume_and_corruption() {
    let dir = tmp("rel");
    release(&dir, 3);
    let file = |n: &str| std::fs::read(dir.join(n)).unwrap();
    let store = Store::open(Box::new(MemFlash::new(32, 4096)) as Box<dyn hub_ncp::store::Flash>).unwrap();
    let r = rig(store);
    r.ncp.with_store(|s| s.kv_put(&format!("dev/{SML}"), &crate::registry::encode(&sml001_snapshot()))).unwrap();
    let flash: SharedFlash = Arc::new(Mutex::new(Box::new(MemData::new(1 << 20)) as Box<dyn DataFlash>));
    let mut id = 0;

    let app = start(&r, &flash);
    let (sid, rx) = session(&app);
    let st = call(&app, sid, &rx, 1, json!({"type": "catalog/status"}));
    assert_eq!((st["result"]["installed"].clone(), st["result"]["wants"].clone()), (J::Null, J::Null), "{st}");
    assert!(st["result"]["config"]["base_url"].as_str().unwrap().contains("github.io"));
    // A web bundle needs a manifest that lists it.
    let no =
        call(&app, sid, &rx, 2, json!({"type": "catalog/upload_chunk", "target": "web", "offset": 0, "data": "AA=="}));
    assert_eq!(no["success"], false, "{no}");
    // Chunks above 4 KiB are refused (a hub without PSRAM holds a request
    // three times while handling it).
    let big = base64::engine::general_purpose::STANDARD.encode(vec![0u8; UPLOAD_CHUNK_MAX + 1]);
    let no = call(
        &app,
        sid,
        &rx,
        3,
        json!({"type": "catalog/upload_chunk", "target": "manifest", "offset": 0, "data": big}),
    );
    assert_eq!(no["error"]["code"], "invalid_value", "{no}");

    // 1. The manifest: what the hub wants.
    let m = upload(&app, sid, &rx, &mut id, "manifest", &file("manifest.cose"), 0, json!({}));
    assert_eq!(m["result"]["wants"]["bank"]["name"], "bank-4m.zdb", "{m}");
    assert_eq!(m["result"]["wants"]["web"]["name"], "zdefc-web.zwb", "{m}");
    // 2. The bank, interrupted after one chunk and resumed from the status.
    let bank = file("bank-4m.zdb");
    upload_part(&app, sid, &rx, &mut id, "bank", &bank, 1024);
    let st = call(&app, sid, &rx, 900, json!({"type": "catalog/status"}));
    let at = st["result"]["upload"]["written"].as_u64().unwrap() as usize;
    assert_eq!((st["result"]["upload"]["target"].as_str(), at), (Some("bank"), 1024), "{st}");
    // Another target meanwhile (a second client, the page's own
    // definition_needed fetch): refused, the bank upload goes on.
    let other = call(
        &app,
        sid,
        &rx,
        899,
        json!({"type": "catalog/upload_chunk", "target": "shard", "offset": 0, "data": "AA=="}),
    );
    assert_eq!(other["error"]["code"], "busy", "{other}");
    let b = upload(&app, sid, &rx, &mut id, "bank", &bank, at, json!({}));
    assert_eq!(b["result"]["generation"], 3, "{b}");
    // 3. The web tools: served at /zdefc/.
    let w = upload(&app, sid, &rx, &mut id, "web", &file("zdefc-web.zwb"), 0, json!({}));
    assert_eq!(w["success"], true, "{w}");
    assert!(app.web().serve("zdefc_wasm_bg.wasm", |f| f.is_some_and(|f| f.content_type == "application/wasm")));
    let st = call(&app, sid, &rx, 901, json!({"type": "catalog/status"}));
    assert_eq!(st["result"]["wants"], json!({"bank": null, "web": null}), "{st}");
    // The same manifest again (a client's periodic check): nothing in
    // hubdata changes (the staging area gets the same bytes).
    let before = flash.lock().unwrap().view(0, 1 << 20).to_vec();
    let again = upload(&app, sid, &rx, &mut id, "manifest", &file("manifest.cose"), 0, json!({}));
    assert_eq!(again["success"], true, "{again}");
    assert!(*flash.lock().unwrap().view(0, 1 << 20) == before[..], "manifest or record rewritten");
    // 4. The motion sensor is not in the bank: the hub names its shards,
    // the client uploads them.
    assert!(layers(&app, sid, &rx, 902).as_array().unwrap().iter().all(|x| x["source"] == "generic"));
    let miss = st["result"]["missing"].as_array().unwrap().clone();
    assert_eq!(miss.len(), 1, "{st}");
    let f = call(&app, sid, &rx, 903, json!({"type": "definitions/fetch", "device": SML}));
    assert_eq!(f["result"]["shards"], miss[0]["shards"], "{f}");
    // A shard that is not the published one is refused.
    let n0 = miss[0]["shards"][0].as_u64().unwrap();
    let wrong = upload(&app, sid, &rx, &mut id, "shard", b"\x80", 0, json!({"shard": n0}));
    assert_eq!(wrong["error"]["code"], "verification_failed", "{wrong}");
    let mut got = Vec::new();
    for n in miss[0]["shards"].as_array().unwrap() {
        let n = n.as_u64().unwrap();
        let s = upload(&app, sid, &rx, &mut id, "shard", &file(&format!("shard-{n:02x}.cbor")), 0, json!({"shard": n}));
        assert_eq!(s["success"], true, "{s}");
        got.extend(s["result"]["definitions"].as_array().unwrap().clone());
    }
    assert_eq!(got, [json!("philips/sml001")]);
    let l = layers(&app, sid, &rx, 904);
    assert_eq!(l.as_array().unwrap().last().unwrap()["source"], "fetched", "{l}");
    app.shutdown();

    // A restart keeps the bank, the fetched definition and the web tools.
    let app = start(&r, &flash);
    let (sid, rx) = session(&app);
    let st = call(&app, sid, &rx, 1, json!({"type": "catalog/status"}));
    assert_eq!(st["result"]["installed"]["generation"], 3, "{st}");
    assert_eq!(st["result"]["local"]["definitions"], 1, "{st}");
    assert_eq!(st["result"]["web_tools"]["installed"], true, "{st}");
    assert_eq!(layers(&app, sid, &rx, 2).as_array().unwrap().last().unwrap()["id"], "philips/sml001");

    // A newer bank (not in the installed manifest: signature only) goes
    // into the other slot; an older one is refused (anti-rollback).
    let newer = release(&tmp("rel5"), 5);
    let b = upload(&app, sid, &rx, &mut id, "bank", &newer, 0, json!({}));
    assert_eq!(b["result"]["generation"], 5, "{b}");
    let no = upload(&app, sid, &rx, &mut id, "bank", &bank, 0, json!({}));
    assert!(no["error"]["message"].as_str().unwrap().contains("anti-rollback"), "{no}");
    let st = call(&app, sid, &rx, 3, json!({"type": "catalog/status"}));
    assert_eq!(
        (st["result"]["active_slot"].clone(), st["result"]["installed"]["generation"].clone()),
        (json!("b"), json!(5))
    );
    app.shutdown();

    // A corrupted active bank is not used at the next start.
    let map = hub_core::layout::HubdataMap::for_size(1 << 20).unwrap();
    flash.lock().unwrap().write(map.bank_b.offset + 2000, &[0x00; 16]).unwrap();
    let app = start(&r, &flash);
    let (sid, rx) = session(&app);
    let st = call(&app, sid, &rx, 1, json!({"type": "catalog/status"}));
    assert_eq!(st["result"]["installed"], J::Null, "{st}");
    assert!(st["result"]["warnings"][0].as_str().unwrap().contains("slot 1"), "{st}");
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

pub(super) const PLUG: &str = "zb:a4c1380000000001";

/// A Tuya TS011F plug as the interview stores it.
pub(super) fn ts011f_snapshot(manufacturer: &str, app: u32) -> DeviceSnapshot {
    ts011f_device(0xa4c1380000000001, manufacturer, app, 1)
}

/// A Tuya TS011F at `ieee` with `gangs` outlets (endpoints 1..=gangs; the
/// first with metering).
pub(super) fn ts011f_device(ieee: u64, manufacturer: &str, app: u32, gangs: u8) -> DeviceSnapshot {
    tuya_device(ieee, manufacturer, "TS011F", app, gangs)
}

/// A Tuya device (model ID `model`) shaped like [`ts011f_device`].
pub(super) fn tuya_device(ieee: u64, manufacturer: &str, model: &str, app: u32, gangs: u8) -> DeviceSnapshot {
    let endpoints = (1..=gangs)
        .map(|ep| EndpointFp {
            ep,
            profile: 0x0104,
            device_id: 0x0051,
            in_clusters: if ep == 1 {
                vec![0x0000, 0x0003, 0x0004, 0x0005, 0x0006, 0x0702, 0x0B04, 0xE000, 0xE001]
            } else {
                vec![0x0004, 0x0005, 0x0006]
            },
            out_clusters: if ep == 1 { vec![0x000A, 0x0019] } else { vec![] },
        })
        .collect();
    let fp = Fingerprint {
        manufacturer_name: Some(manufacturer.into()),
        model_id: Some(model.into()),
        app_version: Some(app),
        power_source: Some(1),
        mfr_code: Some(0x1002),
        endpoints,
        ..Default::default()
    };
    DeviceSnapshot {
        id: format!("zb:{ieee:016x}"),
        kind: DeviceKind::Zigbee { ieee, nwk: ieee as u16 },
        fp,
        active_eps: (1..=gangs).collect(),
        ..sml001_snapshot()
    }
}

/// A release of the TS011F fixtures `names`, each source passed through
/// `edit`: signed manifest and shards (no bank: shard-only definitions).
pub(super) fn ts011f_release_edited(names: &[&str], serial: u16, edit: fn(&str) -> String) -> BTreeMap<String, Vec<u8>> {
    let items = names.iter().map(|n| Item::new(n, ts011f_fixture(n, edit)).unwrap()).collect();
    release_of(items, serial)
}

/// A TS011F fixture, passed through `edit`, as standalone CBOR.
pub(super) fn ts011f_fixture(name: &str, edit: fn(&str) -> String) -> Vec<u8> {
    let p = format!("{}/../hub-devices/tests/fixtures/ts011f/{name}.yaml", env!("CARGO_MANIFEST_DIR"));
    let src = edit(&std::fs::read_to_string(&p).unwrap());
    zdefc::compile_str(&src, zdefc::Format::Yaml, &Default::default()).unwrap().cbor
}

/// A fixture without its `templates:` entry (and its indented lines).
fn without_templates(s: &str) -> String {
    let mut skip = false;
    let keep = |l: &&str| {
        skip = l.starts_with("templates:") || (skip && l.starts_with(' '));
        !skip
    };
    s.lines().filter(keep).collect::<Vec<_>>().join("\n")
}

/// A fixture whose `tuya_on_off` asks for the Tuya inching switch as well,
/// which this firmware does not implement: a definition it refuses.
fn with_inching(s: &str) -> String {
    s.replace("tuya_on_off: {", "tuya_on_off: {inchingSwitch: true, ")
}

/// What [`with_inching`] makes a definition need.
const INCHING: &str = "template.tuya.tuya_on_off.inchingSwitch";

/// A signed manifest and the shards of `items` (no bank).
pub(super) fn release_of(items: Vec<Item>, serial: u16) -> BTreeMap<String, Vec<u8>> {
    let (shards, digest) = zdefc::bank::build_shards(&items.iter().collect::<Vec<_>>()).unwrap();
    let params = BankParams { catalog_date: 20261124, catalog_serial: serial, ..Default::default() };
    let m = zdefc::bank::manifest(&params, &[], &shards, vec![], Some(digest), vec![]);
    let mut files: BTreeMap<String, Vec<u8>> =
        shards.into_iter().map(|(n, s)| (format!("shard-{n:02x}.cbor"), s)).collect();
    files.insert("manifest.cose".into(), key().cose_sign1(&m.encode(), false));
    files
}

/// zigbee-rs-hub 0.3.0 kept a Tuya TS011F plug (`_TZ3000_gjnozsaz`)
/// generic and its Find definition said "the catalog has no definition":
/// the published catalog's shards hold its definitions, but they need
/// vendor templates and were dropped without a word (`skipped: ["invalid:
/// requires feature 23 ..."]`). Replayed against the published
/// catalog-2026.11.24 (signed manifest and the shards the plug asks for,
/// unchanged): the plug gets zhc's choice, `TS011F_plug_1` (template
/// `tuya_metering_zero_debounce`, white label NEO NAS-WR01B), or with
/// application version 69 `TS011F_plug_3` (template `tuya`; 0.4 refused it
/// and ran plug_1, marked approximate), and nothing is refused.
#[test]
fn published_catalog_resolves_a_ts011f_plug() {
    let dir = format!("{}/../hub-devices/tests/fixtures/catalog-2026.11.24", env!("CARGO_MANIFEST_DIR"));
    let file = |n: &str| std::fs::read(format!("{dir}/{n}")).unwrap();
    let cases = [
        (77, "tuya/ts011f_plug_1", ("NEO", "NAS-WR01B", "TS011F_plug_1"), &["tuya/ts011f_plug_1"][..]),
        (
            69,
            "tuya/ts011f_plug_3",
            ("Tuya", "TS011F_plug_3", "TS011F_plug_3"),
            &["tuya/ts011f_plug_1", "tuya/ts011f_plug_3"][..],
        ),
    ];
    for (app, top_id, named_want, stored_want) in cases {
        let store = Store::open(Box::new(MemFlash::new(32, 4096)) as Box<dyn hub_ncp::store::Flash>).unwrap();
        let r = rig(store);
        let snap = ts011f_snapshot("_TZ3000_gjnozsaz", app);
        r.ncp.with_store(|s| s.kv_put(&format!("dev/{PLUG}"), &crate::registry::encode(&snap))).unwrap();
        let flash: SharedFlash = Arc::new(Mutex::new(Box::new(MemData::new(1 << 20)) as Box<dyn DataFlash>));
        let app_ = start(&r, &flash);
        let (sid, rx) = session(&app_);
        let mut id = 0;
        // Verified with the firmware's built-in key.
        let m = upload(&app_, sid, &rx, &mut id, "manifest", &file("manifest.cose"), 0, json!({}));
        assert_eq!(m["result"]["catalog_date"], 20261124, "{m}");
        let st = call(&app_, sid, &rx, 900, json!({"type": "catalog/status"}));
        let miss = st["result"]["missing"].clone();
        // Hub 0.3.0's shards, and 0x01 of the lowercase model key (6.2).
        assert_eq!(miss, json!([{"device": PLUG, "shards": [0x01, 0x08, 0x7d, 0xb0, 0xc6, 0xd9]}]), "{st}");
        let (mut stored, mut said) = (Vec::new(), json!([]));
        for n in miss[0]["shards"].as_array().unwrap() {
            let n = n.as_u64().unwrap();
            let c = upload(&app_, sid, &rx, &mut id, "shard", &file(&format!("shard-{n:02x}.cbor")), 0, json!({"shard": n}));
            stored.extend(c["result"]["definitions"].as_array().unwrap().clone());
            if let Some(w) = c["result"]["refused"].get(PLUG) {
                said = w.clone();
            }
        }
        assert_eq!(stored, stored_want, "app {app}");
        assert_eq!(said, json!([]), "app {app}");
        let d = call(&app_, sid, &rx, 901, json!({"type": "devices/get", "device": PLUG}))["result"].clone();
        let top = d["resolution"]["layers"].as_array().unwrap().last().unwrap().clone();
        assert_eq!((top["id"].as_str(), top["source"].as_str()), (Some(top_id), Some("fetched")), "{d}");
        // The white label and the definition's model: the web UI's device
        // pictures (Zigbee2MQTT's NAS-WR01B.png, then TS011F_plug_1.png).
        let named = (d["manufacturer"].as_str(), d["model"].as_str(), d["definition_model"].as_str());
        assert_eq!(named, (Some(named_want.0), Some(named_want.1), Some(named_want.2)), "{d}");
        assert_eq!(d.get("definition_approximate"), None, "{d}");
        let st = call(&app_, sid, &rx, 902, json!({"type": "catalog/status"}));
        assert_eq!(st["result"]["missing"], json!([]), "{st}");
        let f = call(&app_, sid, &rx, 903, json!({"type": "definitions/fetch", "device": PLUG}));
        assert_eq!(f["result"].get("refused").cloned().unwrap_or(json!([])), json!([]), "{f}");
        let g = call(&app_, sid, &rx, 904, json!({"type": "devices/diagnostics", "device": PLUG}));
        assert_eq!(g["result"]["catalog_refused"], json!([]), "{g}");
        app_.shutdown();
        r.ncp.shutdown();
        r.sim.stop();
    }
}

/// The fallback to TS011F_plug_1 is marked approximate where zhc picks a
/// definition this firmware cannot run (here: template `tuya` with the
/// inching switch): a TS011F_plug_3-class plug (application version 69)
/// and a 3-gang strip (TS011F_3_gang), not the reported `_TZ3000_gjnozsaz`
/// (77), whose zhc choice is TS011F_plug_1. The mark survives a restart
/// (device records).
#[test]
fn fallbacks_to_ts011f_plug_1_are_marked_approximate() {
    let files = ts011f_release_edited(&["ts011f_plug_1", "ts011f_plug_3", "ts011f_3_gang"], 1, with_inching);
    let devices = [
        (ts011f_device(0xa4c1380000000011, "_TZ3000_zzzzzzzz", 69, 1), Some(("tuya/ts011f_plug_3 (Tuya TS011F_plug_3)", 1))),
        (ts011f_device(0xa4c1380000000012, "_TZ3000_dlug3kbc", 77, 3), Some(("tuya/ts011f_3_gang (Tuya TS011F_3_gang)", 3))),
        (ts011f_device(0xa4c1380000000013, "_TZ3000_gjnozsaz", 77, 1), None),
    ];
    let store = Store::open(Box::new(MemFlash::new(32, 4096)) as Box<dyn hub_ncp::store::Flash>).unwrap();
    let r = rig(store);
    for (s, _) in &devices {
        r.ncp.with_store(|st| st.kv_put(&format!("dev/{}", s.id), &crate::registry::encode(&s))).unwrap();
    }
    let flash: SharedFlash = Arc::new(Mutex::new(Box::new(MemData::new(1 << 20)) as Box<dyn DataFlash>));
    let check = |app: &App, sid: u64, rx: &Rx| {
        for (i, (s, want)) in devices.iter().enumerate() {
            let d = call(app, sid, rx, 950 + i as u64, json!({"type": "devices/get", "device": s.id}))["result"].clone();
            assert_eq!(d["definition_model"], "TS011F_plug_1", "{d}");
            let approx = want.map(|(better, _)| json!({"better": better, "needs": [INCHING]}));
            assert_eq!(d.get("definition_approximate"), approx.as_ref(), "{d}");
            if let Some((_, gangs)) = want {
                assert_eq!(d["endpoints"].as_array().map(Vec::len), Some(*gangs as usize), "{d}");
            }
        }
    };
    let app = start(&r, &flash);
    let (sid, rx) = session(&app);
    let mut id = 0;
    let m = upload(&app, sid, &rx, &mut id, "manifest", &files["manifest.cose"], 0, json!({}));
    assert_eq!(m["success"], true, "{m}");
    let st = call(&app, sid, &rx, 900, json!({"type": "catalog/status"}));
    let mut shards: Vec<u64> = st["result"]["missing"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|e| e["shards"].as_array().unwrap().iter().map(|n| n.as_u64().unwrap()))
        .collect();
    shards.sort();
    shards.dedup();
    for n in shards {
        let c = upload(&app, sid, &rx, &mut id, "shard", &files[&format!("shard-{n:02x}.cbor")], 0, json!({"shard": n}));
        assert_eq!(c["success"], true, "{c}");
    }
    check(&app, sid, &rx);
    app.shutdown();
    // Restarted: the same records, nothing to fetch again.
    let app = start(&r, &flash);
    let (sid, rx) = session(&app);
    check(&app, sid, &rx);
    let st = call(&app, sid, &rx, 901, json!({"type": "catalog/status"}));
    assert_eq!(st["result"]["missing"], json!([]), "{st}");
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

/// A shard uploaded for another device checks only that shard for a
/// device to be checked again: P (TS011F, version 69: TS011F_plug_1, plug_3
/// refused, [`with_inching`]) and A (same manufacturer, another model) share the shard of the
/// manufacturer key. Under a newer catalog, uploading A's shard alone left
/// P without its refusals and out of `missing` (never checked again); now P
/// stays approximate and listed, with the shards not checked yet only.
#[test]
fn a_shard_of_another_device_does_not_end_a_recheck() {
    let v1 = ts011f_release_edited(&["ts011f_plug_1", "ts011f_plug_3"], 1, with_inching);
    let mut items: Vec<Item> =
        ["ts011f_plug_1", "ts011f_plug_3"].iter().map(|n| Item::new(n, ts011f_fixture(n, with_inching)).unwrap()).collect();
    let any = "zdef: 1\nid: test/zzzzzzzz_switch\nrevision: 1\nvendor: Tuya\nmodel: TS0001_test\nmatch: [{manufacturer: _TZ3000_zzzzzzzz}]\n";
    items.push(Item::new("any", zdefc::compile_str(any, zdefc::Format::Yaml, &Default::default()).unwrap().cbor).unwrap());
    let v2 = release_of(items, 2);
    let (p, a) = (
        tuya_device(0xa4c1380000000021, "_TZ3000_zzzzzzzz", "TS011F", 69, 1),
        tuya_device(0xa4c1380000000022, "_TZ3000_zzzzzzzz", "TS0001", 69, 1),
    );
    let store = Store::open(Box::new(MemFlash::new(32, 4096)) as Box<dyn hub_ncp::store::Flash>).unwrap();
    let r = rig(store);
    for s in [&p, &a] {
        r.ncp.with_store(|st| st.kv_put(&format!("dev/{}", s.id), &crate::registry::encode(&s))).unwrap();
    }
    let flash: SharedFlash = Arc::new(Mutex::new(Box::new(MemData::new(1 << 20)) as Box<dyn DataFlash>));
    let app = start(&r, &flash);
    let (sid, rx) = session(&app);
    let mut id = 0;
    let missing = |id: u64| call(&app, sid, &rx, id, json!({"type": "catalog/status"}))["result"]["missing"].clone();
    let entry = |m: &J, dev: &str| m.as_array().unwrap().iter().find(|e| e["device"] == dev).cloned();
    let shards = |e: &J| e["shards"].as_array().unwrap().iter().map(|n| n.as_u64().unwrap()).collect::<Vec<_>>();
    let approx = |id: u64| {
        call(&app, sid, &rx, id, json!({"type": "devices/get", "device": p.id}))["result"]["definition_approximate"].clone()
    };
    let plug_3 = json!({"better": "tuya/ts011f_plug_3 (Tuya TS011F_plug_3)", "needs": [INCHING]});
    // Catalog 1: P gets TS011F_plug_1, approximate.
    let m = upload(&app, sid, &rx, &mut id, "manifest", &v1["manifest.cose"], 0, json!({}));
    assert_eq!(m["success"], true, "{m}");
    let e = entry(&missing(900), &p.id).unwrap();
    for n in shards(&e) {
        upload(&app, sid, &rx, &mut id, "shard", &v1[&format!("shard-{n:02x}.cbor")], 0, json!({"shard": n}));
    }
    assert_eq!(approx(901), plug_3);
    // Catalog 2: P is to be checked again on all its shards.
    let m = upload(&app, sid, &rx, &mut id, "manifest", &v2["manifest.cose"], 0, json!({}));
    assert_eq!(m["success"], true, "{m}");
    let m2 = missing(902);
    let (ep, ea) = (entry(&m2, &p.id).unwrap(), entry(&m2, &a.id).unwrap());
    assert_eq!(ep["recheck"], true, "{m2}");
    let (sp, sa) = (shards(&ep), shards(&ea));
    // A's shard of the manufacturer key, shared with P (A's other shards,
    // such as that of its lowercase model key, hold nothing for it).
    let shared: Vec<u64> = sa.iter().copied().filter(|n| sp.contains(n)).collect();
    assert!(shared.len() == 1 && sp.len() > 1, "{m2}");
    let shared = shared[0];
    // That shard alone: A gets its definition, P stays approximate and
    // listed with the rest of its shards.
    let c = upload(&app, sid, &rx, &mut id, "shard", &v2[&format!("shard-{shared:02x}.cbor")], 0, json!({"shard": shared}));
    assert_eq!(c["result"]["definitions"], json!(["test/zzzzzzzz_switch"]), "{c}");
    let m3 = missing(903);
    assert!(entry(&m3, &a.id).is_none(), "{m3}");
    let ep = entry(&m3, &p.id).expect("P still to check");
    assert_eq!((ep["recheck"].clone(), shards(&ep)), (json!(true), sp.iter().copied().filter(|n| *n != shared).collect::<Vec<_>>()));
    assert_eq!(approx(904), plug_3);
    // The rest: checked, still approximate (plug_3 still needs the inching switch).
    for n in shards(&ep) {
        upload(&app, sid, &rx, &mut id, "shard", &v2[&format!("shard-{n:02x}.cbor")], 0, json!({"shard": n}));
    }
    assert_eq!(missing(905), json!([]));
    assert_eq!(approx(906), plug_3);
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

/// After a firmware update that gained what a refused definition needs,
/// the device is restored without it and to be checked again on all its
/// shards: a shard checked for another device sharing it (A, same
/// manufacturer) must not end that. P (TS011F, version 69) runs
/// TS011F_plug_1 with TS011F_plug_3 refused (d9, [`with_inching`]); the saved refusal is
/// made to need a feature this build has (the update), and the newer
/// catalog's plug_3 runs. After A's shared shard alone P stays listed with
/// its own shard, and after that one it resolves to TS011F_plug_3.
#[test]
fn an_update_recheck_survives_a_shared_shard() {
    let any = "zdef: 1\nid: test/zzzzzzzz_switch\nrevision: 1\nvendor: Tuya\nmodel: TS0001_test\nmatch: [{manufacturer: _TZ3000_zzzzzzzz}]\n";
    let release = |serial: u16, edit: fn(&str) -> String| {
        let mut items: Vec<Item> =
            ["ts011f_plug_1", "ts011f_plug_3"].iter().map(|n| Item::new(n, ts011f_fixture(n, edit)).unwrap()).collect();
        items.push(Item::new("any", zdefc::compile_str(any, zdefc::Format::Yaml, &Default::default()).unwrap().cbor).unwrap());
        release_of(items, serial)
    };
    let (v1, v2) = (release(1, with_inching), release(2, without_templates));
    let (p, a) = (
        tuya_device(0xa4c1380000000031, "_TZ3000_zzzzzzzz", "TS011F", 69, 1),
        tuya_device(0xa4c1380000000032, "_TZ3000_zzzzzzzz", "TS0001", 69, 1),
    );
    let store = Store::open(Box::new(MemFlash::new(32, 4096)) as Box<dyn hub_ncp::store::Flash>).unwrap();
    let r = rig(store);
    for s in [&p, &a] {
        r.ncp.with_store(|st| st.kv_put(&format!("dev/{}", s.id), &crate::registry::encode(&s))).unwrap();
    }
    let flash: SharedFlash = Arc::new(Mutex::new(Box::new(MemData::new(1 << 20)) as Box<dyn DataFlash>));
    let shards = |e: &J| e["shards"].as_array().unwrap().iter().map(|n| n.as_u64().unwrap()).collect::<Vec<_>>();
    let entry = |m: &J, dev: &str| m.as_array().unwrap().iter().find(|e| e["device"] == dev).cloned();
    // Catalog 1, every shard of both: P on TS011F_plug_1, plug_3 refused.
    let app = start(&r, &flash);
    let (sid, rx) = session(&app);
    let mut id = 0;
    upload(&app, sid, &rx, &mut id, "manifest", &v1["manifest.cose"], 0, json!({}));
    let st = call(&app, sid, &rx, 900, json!({"type": "catalog/status"}));
    let mut all: Vec<u64> = st["result"]["missing"].as_array().unwrap().iter().flat_map(&shards).collect();
    all.sort();
    all.dedup();
    for n in all {
        upload(&app, sid, &rx, &mut id, "shard", &v1[&format!("shard-{n:02x}.cbor")], 0, json!({"shard": n}));
    }
    let d = call(&app, sid, &rx, 901, json!({"type": "devices/get", "device": p.id}))["result"].clone();
    assert_eq!(d["definition_approximate"]["better"], "tuya/ts011f_plug_3 (Tuya TS011F_plug_3)", "{d}");
    app.shutdown();
    // The update: the saved refusal needs a feature this build has.
    let key = format!("dev/{}", p.id);
    let mut snap = crate::registry::decode(&r.ncp.with_store(|s| s.kv_get(&key).unwrap().to_vec())).unwrap();
    assert!(!snap.refused.is_empty());
    for x in &mut snap.refused {
        x.requires = vec!["tuya".into()];
    }
    r.ncp.with_store(|s| s.kv_put(&key, &crate::registry::encode(&snap))).unwrap();
    let app = start(&r, &flash);
    let (sid, rx) = session(&app);
    upload(&app, sid, &rx, &mut id, "manifest", &v2["manifest.cose"], 0, json!({}));
    let st = call(&app, sid, &rx, 902, json!({"type": "catalog/status"}));
    let m = st["result"]["missing"].clone();
    let ep = entry(&m, &p.id).expect("P to be checked again");
    assert!(entry(&m, &a.id).is_none(), "{m}");
    let sp = shards(&ep);
    // A's shard: the one of the manufacturer key, shared with P.
    let shared = zdef::bank::shard_of(zdef::matching::IndexKey::Manufacturer("_TZ3000_zzzzzzzz").hash()) as u64;
    assert!(ep["recheck"] == true && sp.contains(&shared) && sp.len() > 1, "{m}");
    upload(&app, sid, &rx, &mut id, "shard", &v2[&format!("shard-{shared:02x}.cbor")], 0, json!({"shard": shared}));
    let st = call(&app, sid, &rx, 903, json!({"type": "catalog/status"}));
    let m = st["result"]["missing"].clone();
    let ep = entry(&m, &p.id).expect("P still to be checked");
    let rest: Vec<u64> = sp.iter().copied().filter(|n| *n != shared).collect();
    assert_eq!(shards(&ep), rest, "{m}");
    for n in rest {
        upload(&app, sid, &rx, &mut id, "shard", &v2[&format!("shard-{n:02x}.cbor")], 0, json!({"shard": n}));
    }
    let l = call(&app, sid, &rx, 904, json!({"type": "devices/get", "device": p.id}))["result"]["resolution"]["layers"]
        .clone();
    assert_eq!(l.as_array().unwrap().last().unwrap()["id"], "tuya/ts011f_plug_3", "{l}");
    let st = call(&app, sid, &rx, 905, json!({"type": "catalog/status"}));
    assert_eq!(st["result"]["missing"], json!([]), "{st}");
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

/// A device's keys span several shards (TS011F `_TZ3000_gjnozsaz`: its
/// white-label match in shard b0, the model and version match in d9), and
/// clients upload them in turn. A definition from an earlier shard must
/// not keep a better one of a later shard out: with application version
/// 69 zhc picks TS011F_plug_3 (d9) over TS011F_plug_1 (b0). Both runnable
/// here (the fixtures without their vendor templates).
#[test]
fn a_later_shard_can_still_improve_a_fetched_definition() {
    let files = ts011f_release_edited(&["ts011f_plug_1", "ts011f_plug_3"], 1, without_templates);
    let store = Store::open(Box::new(MemFlash::new(32, 4096)) as Box<dyn hub_ncp::store::Flash>).unwrap();
    let r = rig(store);
    r.ncp.with_store(|s| s.kv_put(&format!("dev/{PLUG}"), &crate::registry::encode(&ts011f_snapshot("_TZ3000_gjnozsaz", 69)))).unwrap();
    let flash: SharedFlash = Arc::new(Mutex::new(Box::new(MemData::new(1 << 20)) as Box<dyn DataFlash>));
    let app = start(&r, &flash);
    let (sid, rx) = session(&app);
    let mut id = 0;
    let m = upload(&app, sid, &rx, &mut id, "manifest", &files["manifest.cose"], 0, json!({}));
    assert_eq!(m["success"], true, "{m}");
    let st = call(&app, sid, &rx, 900, json!({"type": "catalog/status"}));
    let shards: Vec<u64> =
        st["result"]["missing"][0]["shards"].as_array().unwrap().iter().map(|n| n.as_u64().unwrap()).collect();
    assert_eq!(shards, [0xb0, 0xd9], "{st}");
    let mut stored = Vec::new();
    for n in shards {
        let c = upload(&app, sid, &rx, &mut id, "shard", &files[&format!("shard-{n:02x}.cbor")], 0, json!({"shard": n}));
        stored.extend(c["result"]["definitions"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()));
    }
    assert_eq!(stored, ["tuya/ts011f_plug_1", "tuya/ts011f_plug_3"]);
    let l = call(&app, sid, &rx, 901, json!({"type": "devices/get", "device": PLUG}))["result"]["resolution"]["layers"]
        .clone();
    assert_eq!(l.as_array().unwrap().last().unwrap()["id"], "tuya/ts011f_plug_3", "{l}");
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

/// A definition that needs a feature this build does not even know (a
/// newer catalog's): refused and named (`feature 13`), never written to
/// flash, also not on a second install of its shard. It used to be stored
/// and reported under `definitions` (the feature dropped while adapting),
/// then not loaded: the device stayed generic, "no definition" again.
#[test]
fn a_definition_needing_an_unknown_feature_is_refused() {
    let mut def = zdef::decode(&ts011f_fixture("ts011f_plug_1", without_templates)).unwrap();
    assert!(zdef::Feature::from_code(13).is_none(), "pick a code this build does not know");
    def.requires.push(13);
    def.requires.sort();
    let files = release_of(vec![Item::new("future", def.encode().unwrap()).unwrap()], 1);
    let store = Store::open(Box::new(MemFlash::new(32, 4096)) as Box<dyn hub_ncp::store::Flash>).unwrap();
    let r = rig(store);
    r.ncp.with_store(|s| s.kv_put(&format!("dev/{PLUG}"), &crate::registry::encode(&ts011f_snapshot("_TZ3000_gjnozsaz", 77)))).unwrap();
    let flash: SharedFlash = Arc::new(Mutex::new(Box::new(MemData::new(1 << 20)) as Box<dyn DataFlash>));
    let app = start(&r, &flash);
    let (sid, rx) = session(&app);
    let (esid, erx) = session(&app);
    assert_eq!(call(&app, esid, &erx, 1, json!({"type": "subscribe", "topics": ["catalog"]}))["success"], true);
    let mut id = 0;
    let m = upload(&app, sid, &rx, &mut id, "manifest", &files["manifest.cose"], 0, json!({}));
    assert_eq!(m["success"], true, "{m}");
    let st = call(&app, sid, &rx, 900, json!({"type": "catalog/status"}));
    let local = st["result"]["local"].clone();
    let shards = st["result"]["missing"][0]["shards"].clone();
    let want = json!(["tuya/ts011f_plug_1 (NEO NAS-WR01B) requires feature 13"]);
    for round in 0..2 {
        let mut said = J::Null;
        for n in shards.as_array().unwrap() {
            let n = n.as_u64().unwrap();
            let c = upload(&app, sid, &rx, &mut id, "shard", &files[&format!("shard-{n:02x}.cbor")], 0, json!({"shard": n}));
            assert_eq!(c["result"]["definitions"], json!([]), "round {round}: {c}");
            if let Some(w) = c["result"]["refused"].get(PLUG) {
                said = w.clone();
            }
        }
        assert_eq!(said, want, "round {round}");
        let st = call(&app, sid, &rx, 901 + round, json!({"type": "catalog/status"}));
        assert_eq!(st["result"]["local"], local, "round {round}: nothing written");
        assert_eq!(st["result"]["missing"][0]["refused"], want, "{st}");
    }
    let g = call(&app, sid, &rx, 910, json!({"type": "devices/diagnostics", "device": PLUG}));
    assert_eq!(g["result"]["catalog_refused"], want, "{g}");
    // Every shard checked, no definition it can run: said once (API 1.4).
    let ev = loop {
        let f: J = serde_json::from_str(&erx.recv_timeout(T).unwrap()).unwrap();
        if f["event"]["topic"] == "definition_missing" {
            break f["event"].clone();
        }
    };
    assert_eq!((&ev["device"], &ev["status"], &ev["refused"]), (&json!(PLUG), &json!("refused"), &want), "{ev}");
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();
}

#[cfg(feature = "catalog-full")]
/// The first `n` bytes of an upload, no commit (a dropped connection).
fn upload_part(app: &App, sid: u64, rx: &Rx, id: &mut u64, target: &str, bytes: &[u8], n: usize) {
    *id += 1;
    let req = json!({"type": "catalog/upload_chunk", "target": target, "offset": 0, "size": bytes.len(),
        "data": base64::engine::general_purpose::STANDARD.encode(&bytes[..n])});
    assert_eq!(call(app, sid, rx, *id, req)["success"], true);
}

pub(super) fn sha256(b: &[u8]) -> [u8; 32] {
    use sha2::Digest;
    sha2::Sha256::digest(b).into()
}

pub(super) fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Coordinator-boundary baseline (`docs/coordinator-boundary.md` §7 PR A):
/// the catalog areas of `hubdata` after installing a release (manifest,
/// bank, web tools) and the on-demand fetch of a definition from its
/// shards, byte for byte. The release is frozen in
/// `tests/golden/baseline/catalog/` (built from `definitions/examples` when
/// that directory is absent), so that the golden pins the catalog store,
/// not the compiler or the examples.
#[cfg(feature = "catalog-full")]
#[test]
fn catalog_areas_golden() {
    let file = frozen_release();
    let store =
        Store::open(Box::new(MemFlash::new(32, 4096)) as Box<dyn hub_ncp::store::Flash>).unwrap();
    let r = rig(store);
    r.ncp
        .with_store(|s| s.kv_put(&format!("dev/{SML}"), &crate::registry::encode(&sml001_snapshot())))
        .unwrap();
    let flash: SharedFlash = Arc::new(Mutex::new(
        Box::new(MemData::new(1 << 20)) as Box<dyn DataFlash>
    ));
    let app = start(&r, &flash);
    let (sid, rx) = session(&app);
    let mut id = 0;
    for (target, name) in [
        ("manifest", "manifest.cose"),
        ("bank", "bank-4m.zdb"),
        ("web", "zdefc-web.zwb"),
    ] {
        let c = upload(&app, sid, &rx, &mut id, target, &file(name), 0, json!({}));
        assert_eq!(c["success"], true, "{target}: {c}");
    }
    let f = call(
        &app,
        sid,
        &rx,
        900,
        json!({"type": "definitions/fetch", "device": SML}),
    );
    let shards = f["result"]["shards"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(!shards.is_empty(), "{f}");
    for n in shards {
        let n = n.as_u64().unwrap();
        let s = upload(
            &app,
            sid,
            &rx,
            &mut id,
            "shard",
            &file(&format!("shard-{n:02x}.cbor")),
            0,
            json!({"shard": n}),
        );
        assert_eq!(s["success"], true, "shard {n}: {s}");
    }
    assert_eq!(
        layers(&app, sid, &rx, 901)
            .as_array()
            .unwrap()
            .last()
            .unwrap()["source"],
        "fetched"
    );
    app.shutdown();
    r.ncp.shutdown();
    r.sim.stop();

    let map = hub_core::layout::HubdataMap::for_size(1 << 20).unwrap();
    let mut text = String::from(
        "# hubdata catalog areas after the install and fetch of catalog_areas_golden (erased runs collapsed).\n",
    );
    for (name, a) in [
        ("catalog_state", map.catalog_state),
        ("manifest", map.manifest),
        ("bank_a", map.bank_a),
        ("bank_b", map.bank_b),
        ("local", map.local),
        ("scratch", map.scratch),
        ("web", map.web),
    ] {
        text += &format!("@ {name} offset 0x{:06x} size 0x{:06x}\n", a.offset, a.size);
        text += &crate::baseline::hexdump(&flash.lock().unwrap().view(a.offset, a.size));
    }
    crate::baseline::assert_all(vec![crate::baseline::check("catalog_areas.hex", &text)]);
}

/// The frozen release of the baselines (`tests/golden/baseline/catalog/`,
/// built from `definitions/examples` when that directory is absent): its
/// files by name.
fn frozen_release() -> impl Fn(&str) -> Vec<u8> {
    let dir = crate::baseline::path("catalog");
    let generated = (!dir.join("manifest.cose").exists()).then(|| release_files(3));
    move |n: &str| {
        if let Some(files) = &generated {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(n), &files[n]).unwrap();
        }
        std::fs::read(dir.join(n)).unwrap_or_else(|e| panic!("{n}: {e} (remove {} to rebuild the release)", dir.display()))
    }
}

/// What a client sees of a hub whose `hubdata` has no bank slots and no web
/// tools area (the 4 MB map), and what that leaves in `hubdata`: the
/// manifest and the shards a device needs installed, the bank, the web
/// tools and the full mode refused as `unsupported`, a restart. The same
/// goldens with and without the feature `catalog-full` (which the images
/// with this map leave out): the specialization changes nothing a client
/// or the flash can tell.
#[test]
fn catalog_noslot_golden() {
    let file = frozen_release();
    let size = hub_core::layout::HUBDATA_4MB;
    let map = hub_core::layout::HubdataMap::for_size(size).unwrap();
    assert_eq!((map.bank_a.size, map.bank_b.size, map.web.size), (0, 0, 0));
    let store = Store::open(Box::new(MemFlash::new(32, 4096)) as Box<dyn hub_ncp::store::Flash>).unwrap();
    let r = rig(store);
    r.ncp.with_store(|s| s.kv_put(&format!("dev/{SML}"), &crate::registry::encode(&sml001_snapshot()))).unwrap();
    let flash: SharedFlash = Arc::new(Mutex::new(Box::new(MemData::new(size)) as Box<dyn DataFlash>));
    let app = start(&r, &flash);
    let (sid, rx) = session(&app);
    let mut id = 0;
    let mut steps = serde_json::Map::new();
    let mut step = |name: &str, resp: J| {
        let body = if resp["success"] == true { json!({"result": resp["result"]}) } else { json!({"error": resp["error"]}) };
        steps.insert(format!("{:02} {name}", steps.len()), body);
    };
    let req = |app: &App, id: &mut u64, body: J| {
        *id += 1;
        call(app, sid, &rx, *id, body)
    };
    step("status, nothing installed", req(&app, &mut id, json!({"type": "catalog/status"})));
    step("mode/get", req(&app, &mut id, json!({"type": "catalog/mode/get"})));
    step("mode/set full", req(&app, &mut id, json!({"type": "catalog/mode/set", "mode": "full"})));
    let bank = file("bank-4m.zdb");
    for (target, bytes) in [("bank", &bank), ("web", &file("zdefc-web.zwb"))] {
        let first = base64::engine::general_purpose::STANDARD.encode(&bytes[..bytes.len().min(UPLOAD_CHUNK_MAX)]);
        let body = json!({"type": "catalog/upload_chunk", "target": target, "offset": 0, "size": bytes.len(),
            "sha256": hex(&sha256(bytes)), "data": first});
        step(&format!("upload {target}"), req(&app, &mut id, body));
    }
    step("manifest", upload(&app, sid, &rx, &mut id, "manifest", &file("manifest.cose"), 0, json!({})));
    // An upload in progress goes on past a refused target.
    let body = json!({"type": "catalog/upload_chunk", "target": "shard", "offset": 0,
        "data": base64::engine::general_purpose::STANDARD.encode(b"x")});
    assert_eq!(req(&app, &mut id, body)["success"], true);
    let body = json!({"type": "catalog/upload_chunk", "target": "bank", "offset": 0,
        "data": base64::engine::general_purpose::STANDARD.encode(&bank[..64])});
    step("upload bank during a shard upload", req(&app, &mut id, body));
    step("status, shard upload kept", req(&app, &mut id, json!({"type": "catalog/status"})));
    step("abort", req(&app, &mut id, json!({"type": "catalog/abort"})));
    step("status, manifest installed", req(&app, &mut id, json!({"type": "catalog/status"})));
    let f = req(&app, &mut id, json!({"type": "definitions/fetch", "device": SML}));
    let shards = f["result"]["shards"].as_array().cloned().unwrap_or_default();
    assert!(!shards.is_empty(), "{f}");
    step("definitions/fetch", f);
    for n in shards {
        let n = n.as_u64().unwrap();
        let c = upload(&app, sid, &rx, &mut id, "shard", &file(&format!("shard-{n:02x}.cbor")), 0, json!({"shard": n}));
        step(&format!("shard {n:02x}"), c);
    }
    step("mode/set on_demand", req(&app, &mut id, json!({"type": "catalog/mode/set", "mode": "on_demand"})));
    step("status, definition fetched", req(&app, &mut id, json!({"type": "catalog/status"})));
    step("layers", json!({"success": true, "result": layers(&app, sid, &rx, 900)}));
    crate::tests::stop(&app);
    let app = start(&r, &flash);
    let (sid, rx) = session(&app);
    let req = |app: &App, id: &mut u64, body: J| {
        *id += 1;
        call(app, sid, &rx, *id, body)
    };
    step("status after a restart", req(&app, &mut id, json!({"type": "catalog/status"})));
    step("layers after a restart", json!({"success": true, "result": layers(&app, sid, &rx, 901)}));
    crate::tests::stop(&app);
    r.ncp.shutdown();
    r.sim.stop();

    let volatile = ["/*/result/last_update", "/*/result/last_update_age_s"];
    let api = crate::baseline::json(&J::Object(steps), &volatile);
    let mut text = String::from(
        "# hubdata catalog areas (the 4 MB map) after catalog_noslot_golden (erased runs collapsed).\n",
    );
    for (name, a) in [
        ("catalog_state", map.catalog_state),
        ("manifest", map.manifest),
        ("local", map.local),
        ("scratch", map.scratch),
    ] {
        text += &format!("@ {name} offset 0x{:06x} size 0x{:06x}\n", a.offset, a.size);
        text += &crate::baseline::hexdump(&flash.lock().unwrap().view(a.offset, a.size));
    }
    crate::baseline::assert_all(vec![
        crate::baseline::check("catalog_noslot.json", &api),
        crate::baseline::check("catalog_areas_noslot.hex", &text),
    ]);
}

/// An image without the feature `catalog-full` on a `hubdata` with bank
/// slots (a 4 MB S3 image on a table before 0.5.0, 1 MiB): on demand only.
/// The bank a full image installed there (the areas of
/// `catalog_areas_golden`) is not used, and nothing of it, of the web tools
/// or of the record is written; the fetched definition and the manifest
/// still serve.
#[cfg(not(feature = "catalog-full"))]
#[test]
fn an_image_without_banks_leaves_a_stored_bank_alone() {
    let size = 1 << 20;
    let mut f = MemData::new(size);
    let golden = std::fs::read_to_string(crate::baseline::path("catalog_areas.hex")).unwrap();
    for section in golden.split("\n@ ").skip(1) {
        let (head, dump) = section.split_once('\n').unwrap();
        let offset = head.split(' ').nth(2).and_then(|o| u32::from_str_radix(o.trim_start_matches("0x"), 16).ok()).unwrap();
        f.write(offset, &crate::baseline::unhexdump(dump)).unwrap();
    }
    let before = f.view(0, size).to_vec();
    let map = hub_core::layout::HubdataMap::for_size(size).unwrap();
    assert_ne!(*f.view(map.bank_a.offset, 64), [0xFF; 64], "a bank in slot A");
    let store = Store::open(Box::new(MemFlash::new(32, 4096)) as Box<dyn hub_ncp::store::Flash>).unwrap();
    let r = rig(store);
    r.ncp.with_store(|s| s.kv_put(&format!("dev/{SML}"), &crate::registry::encode(&sml001_snapshot()))).unwrap();
    let flash: SharedFlash = Arc::new(Mutex::new(Box::new(f) as Box<dyn DataFlash>));
    let app = start(&r, &flash);
    let (sid, rx) = session(&app);
    let st = call(&app, sid, &rx, 1, json!({"type": "catalog/status"}))["result"].clone();
    assert_eq!((st["installed"].clone(), st["active_slot"].clone(), st["slot_size"].clone()), (J::Null, J::Null, json!(0)), "{st}");
    assert_eq!((st["mode"]["mode"].clone(), st["mode"]["available"].clone()), (json!("on_demand"), json!(["on_demand"])), "{st}");
    assert_eq!((st["local"]["definitions"].clone(), st["wants"].clone()), (json!(1), json!({"bank": null, "web": null})), "{st}");
    assert_eq!(st["manifest"]["catalog_serial"], 3, "{st}");
    let top = layers(&app, sid, &rx, 2).as_array().unwrap().last().unwrap().clone();
    assert_eq!((top["id"].as_str(), top["source"].as_str()), (Some("philips/sml001"), Some("fetched")), "{top}");
    let full = call(&app, sid, &rx, 3, json!({"type": "catalog/mode/set", "mode": "full"}));
    assert_eq!(full["error"]["code"], "unsupported", "{full}");
    assert_eq!(call(&app, sid, &rx, 4, json!({"type": "catalog/mode/set", "mode": "on_demand"}))["success"], true);
    assert!(!app.web().serve("zdefc_wasm.js", |f| f.is_some()), "web tools served");
    crate::tests::stop(&app);
    r.ncp.shutdown();
    r.sim.stop();
    assert!(*flash.lock().unwrap().view(0, size) == before[..], "hubdata written");
}

/// A bank read across a change of generation (the next bank installed into
/// the other slot and activated) stays the bytes its reader started on;
/// its slot is written again only once nothing reads it.
#[cfg(feature = "catalog-full")]
#[test]
fn a_bank_read_across_a_generation_change_keeps_its_bytes() {
    use hub_devices::resolve::Catalog as _;

    use super::store::CatalogStore;

    let size = 1 << 20;
    let map = hub_core::layout::HubdataMap::for_size(size).unwrap();
    let mut f = MemData::new(size);
    let keys = vec![zdef::sign::TrustedKey::new(key().public())];
    let (mut store, none) = CatalogStore::open(&mut f, map, keys).unwrap();
    assert!(none.is_none());
    let bank = |g: u32| release_files(g).remove("bank-4m.zdb").unwrap();
    let write = |store: &mut CatalogStore, f: &mut MemData, bytes: &[u8]| -> Result<super::store::Install, String> {
        let mut ins = store.begin_install(Some(bytes.len() as u32), None)?;
        for c in bytes.chunks(4096) {
            if let Err(e) = ins.write(f, c) {
                store.end_install();
                return Err(format!("{:?}: {e}", e.kind()));
            }
        }
        Ok(ins)
    };
    let install = |store: &mut CatalogStore, f: &mut MemData, bytes: &[u8]| {
        let ins = write(store, f, bytes)?;
        let checked = ins.finish(f)?;
        store.activate(f, checked, false)
    };
    let old = install(&mut store, &mut f, &bank(3)).unwrap();
    assert_eq!((old.bank().header.generation, store.record.active), (3, Some(0)));
    let slot_a = old.bytes().to_vec();
    let id = old.list(0, 1, None).1[0].id.clone();
    // Generation 5 into slot B; the reader of generation 3 goes on.
    let new = install(&mut store, &mut f, &bank(5)).unwrap();
    assert_eq!((new.bank().header.generation, store.record.active), (5, Some(1)));
    assert_eq!(old.bytes().to_vec(), slot_a);
    assert!(old.get(&id).is_some(), "{id} from generation 3");
    // Generation 7 would go into slot A: refused while it is read, nothing
    // written.
    let e = write(&mut store, &mut f, &bank(7)).err().unwrap();
    assert!(e.starts_with("ResourceBusy"), "{e}");
    assert!(*f.view(map.bank_a.offset, slot_a.len() as u32) == slot_a[..]);
    assert_eq!(old.bank().header.generation, 3);
    // Once nobody reads it, the slot takes the next generation.
    drop(old);
    let newest = install(&mut store, &mut f, &bank(7)).unwrap();
    assert_eq!((newest.bank().header.generation, store.record.active), (7, Some(0)));
    assert!(newest.get(&id).is_some() && new.get(&id).is_some());
}

/// An upload into an area a reader still holds answers `busy` and writes
/// nothing; once the reader is gone the same upload goes through. (The
/// store never reads the scratch area across uploads: the test holds it.)
#[test]
fn an_upload_into_a_held_area_is_busy() {
    let file = frozen_release();
    let size = hub_core::layout::HUBDATA_4MB;
    let map = hub_core::layout::HubdataMap::for_size(size).unwrap();
    let store = Store::open(Box::new(MemFlash::new(32, 4096)) as Box<dyn hub_ncp::store::Flash>).unwrap();
    let r = rig(store);
    let flash: SharedFlash = Arc::new(Mutex::new(Box::new(MemData::new(size)) as Box<dyn DataFlash>));
    let app = start(&r, &flash);
    let (sid, rx) = session(&app);
    let manifest = file("manifest.cose");
    let held = flash.lock().unwrap().view(map.scratch.offset, 64);
    let before = held.to_vec();
    let chunk = json!({"type": "catalog/upload_chunk", "target": "manifest", "offset": 0, "size": manifest.len(),
        "data": base64::engine::general_purpose::STANDARD.encode(&manifest)});
    let busy = call(&app, sid, &rx, 1, chunk);
    assert_eq!(busy["error"]["code"], "busy", "{busy}");
    assert_eq!(*held, before[..]);
    drop(held);
    let mut id = 1;
    let m = upload(&app, sid, &rx, &mut id, "manifest", &manifest, 0, json!({}));
    assert_eq!(m["result"]["catalog_serial"], 3, "{m}");
    crate::tests::stop(&app);
    r.ncp.shutdown();
    r.sim.stop();
}

/// The Linux hub's settings: automatic updates off for good, the platform
/// asked for room before an upload is written, the previous bank's slot
/// erased once a new bank is active.
#[cfg(all(feature = "catalog-full", feature = "host-storage"))]
#[test]
fn automatic_off_room_and_the_previous_bank_pruned() {
    use std::sync::atomic::{AtomicU64, Ordering};
    struct Room(AtomicU64);
    impl crate::Platform for Room {
        fn random(&self, buf: &mut [u8]) {
            buf.fill(5);
        }
        fn storage_room(&self, what: &str, bytes: u64) -> Result<(), String> {
            let have = self.0.load(Ordering::Relaxed);
            if bytes > have { Err(format!("{what}: {bytes} B needed, {have} B available")) } else { Ok(()) }
        }
    }
    let room = Arc::new(Room(AtomicU64::new(3000)));
    let r = rig(Store::open(Box::new(MemFlash::new(32, 4096)) as Box<dyn hub_ncp::store::Flash>).unwrap());
    let flash: SharedFlash = Arc::new(Mutex::new(Box::new(MemData::new(1 << 20)) as Box<dyn DataFlash>));
    let setup = CatalogSetup { extra_keys: vec![key().public()], automatic: false, prune: true, ..CatalogSetup::new(flash.clone()) };
    let platform: Arc<dyn crate::Platform> = room.clone();
    let app = App::start_with(
        r.ncp.clone(),
        crate::AppConfig { builtin_catalog: false, platform: Some(platform), ..cfg() },
        Some(setup),
    );
    assert!(app.wait(T, |s| s.endpoint_registered));
    let (sid, rx) = session(&app);
    let st = call(&app, sid, &rx, 1, json!({"type": "catalog/status"}));
    assert_eq!(st["result"]["automatic_off"], true, "{st}");
    assert_eq!((st["result"]["config"]["auto_update"].clone(), st["result"]["config"]["auto_fetch"].clone()), (json!(false), json!(false)));
    let on = call(&app, sid, &rx, 2, json!({"type": "catalog/config", "auto_update": true}));
    assert_eq!(on["error"]["code"], "invalid_value", "{on}");
    assert_eq!(call(&app, sid, &rx, 3, json!({"type": "catalog/config", "auto_fetch": false}))["success"], true);

    let mut id = 10;
    let gen3 = release_files(3);
    let m = upload(&app, sid, &rx, &mut id, "manifest", &gen3["manifest.cose"][..], 0, json!({}));
    assert_eq!(m["success"], true, "{m}");
    // The bank does not fit: refused at its first chunk, nothing written.
    let first = &gen3["bank-4m.zdb"][..1024];
    let no = call(&app, sid, &rx, 100, json!({"type": "catalog/upload_chunk", "target": "bank", "offset": 0,
        "size": gen3["bank-4m.zdb"].len(), "data": base64::engine::general_purpose::STANDARD.encode(first)}));
    assert_eq!(no["error"]["code"], "insufficient_space", "{no}");
    let st = call(&app, sid, &rx, 101, json!({"type": "catalog/status"}));
    assert!(st["result"]["upload"].is_null(), "{st}");

    room.0.store(u64::MAX, Ordering::Relaxed);
    let b = upload(&app, sid, &rx, &mut id, "bank", &gen3["bank-4m.zdb"][..], 0, json!({}));
    assert_eq!(b["result"]["generation"], 3, "{b}");
    let first_slot = st_slot(&app, sid, &rx, 102);
    let gen4 = release_files(4);
    upload(&app, sid, &rx, &mut id, "manifest", &gen4["manifest.cose"][..], 0, json!({}));
    let b = upload(&app, sid, &rx, &mut id, "bank", &gen4["bank-4m.zdb"][..], 0, json!({}));
    assert_eq!(b["result"]["generation"], 4, "{b}");
    assert_ne!(st_slot(&app, sid, &rx, 103), first_slot);
    // Generation 3's slot is erased.
    let map = hub_core::layout::HubdataMap::for_size(1 << 20).unwrap();
    let old = map.bank(first_slot);
    assert!(flash.lock().unwrap().view(old.offset, old.size).iter().all(|b| *b == 0xFF), "the previous bank stays");
    app.shutdown();
}

#[cfg(all(feature = "catalog-full", feature = "host-storage"))]
fn st_slot(app: &App, sid: u64, rx: &Rx, id: u64) -> u8 {
    let st = call(app, sid, rx, id, json!({"type": "catalog/status"}));
    match st["result"]["active_slot"].as_str() {
        Some("a") => 0,
        Some("b") => 1,
        _ => panic!("{st}"),
    }
}

/// A mixed-case `zigbeeModel` in on-demand mode (catalog-2026.12.19,
/// unchanged): EFEKTA_eAir_Monitor's record is in shard 0x1e under its exact
/// key and in 0x03 under its lowercase key (#332). `missing` names both
/// for the device, and either shard alone gives it the definition, which
/// stays after a restart; a model ID in another case finds it in 0x03.
#[test]
fn published_catalog_mixed_case_model_on_demand() {
    let dir = format!("{}/../hub-devices/tests/fixtures/catalog-2026.12.19", env!("CARGO_MANIFEST_DIR"));
    let file = |n: &str| std::fs::read(format!("{dir}/{n}")).unwrap();
    for (model, shard) in [("EFEKTA_eAir_Monitor", 0x1e), ("EFEKTA_eAir_Monitor", 0x03), ("efekta_eair_monitor", 0x03)] {
        let store = Store::open(Box::new(MemFlash::new(32, 4096)) as Box<dyn hub_ncp::store::Flash>).unwrap();
        let r = rig(store);
        let snap = tuya_device(0xa4c1380000000001, "EfektaLab_for_you", model, 0, 1);
        r.ncp.with_store(|s| s.kv_put(&format!("dev/{PLUG}"), &crate::registry::encode(&snap))).unwrap();
        let flash: SharedFlash = Arc::new(Mutex::new(Box::new(MemData::new(1 << 20)) as Box<dyn DataFlash>));
        let app = start(&r, &flash);
        let (sid, rx) = session(&app);
        let mut id = 0;
        assert_eq!(call(&app, sid, &rx, 1, json!({"type": "catalog/mode/set", "mode": "on_demand"}))["success"], true);
        let m = upload(&app, sid, &rx, &mut id, "manifest", &file("manifest.cose"), 0, json!({}));
        assert_eq!(m["result"]["catalog_date"], 20261219, "{m}");
        let st = call(&app, sid, &rx, 2, json!({"type": "catalog/status"}));
        let shards = st["result"]["missing"][0]["shards"].clone();
        assert!(shards.as_array().unwrap().contains(&json!(shard)), "{model}: {st}");
        if model == "EFEKTA_eAir_Monitor" {
            assert!(shards.as_array().unwrap().contains(&json!(0x03)) && shards.as_array().unwrap().contains(&json!(0x1e)), "{st}");
        }
        let c = upload(&app, sid, &rx, &mut id, "shard", &file(&format!("shard-{shard:02x}.cbor")), 0, json!({"shard": shard}));
        assert_eq!(c["result"]["definitions"], json!(["efekta/efekta_eair_monitor"]), "{model} {shard:02x}: {c}");
        let d = call(&app, sid, &rx, 3, json!({"type": "devices/get", "device": PLUG}))["result"].clone();
        let l = d["resolution"]["layers"].as_array().unwrap().last().unwrap().clone();
        assert_eq!((l["id"].as_str(), l["source"].as_str()), (Some("efekta/efekta_eair_monitor"), Some("fetched")), "{model} {shard:02x}: {d}");
        crate::tests::stop(&app);
        let app = start(&r, &flash);
        let (sid, rx) = session(&app);
        let d = call(&app, sid, &rx, 4, json!({"type": "devices/get", "device": PLUG}))["result"].clone();
        let l = d["resolution"]["layers"].as_array().unwrap().last().unwrap().clone();
        assert_eq!((l["id"].as_str(), l["source"].as_str()), (Some("efekta/efekta_eair_monitor"), Some("fetched")), "after a restart: {d}");
        crate::tests::stop(&app);
        r.ncp.shutdown();
        r.sim.stop();
    }
}

/// Catalog fetch targets (`catalog/status` `missing`, `definition_needed`,
/// the hub's own fetch): a device from its configure on — here one whose
/// configure waits for its definition on demand —, not one whose
/// interview has not read its identity yet.
#[test]
fn fetch_targets_start_with_the_configure() {
    use hub_devices::device::InterviewStep;
    use hub_devices::sim_device::{Sim, SimDevice};
    use hub_devices::transport::MockTransport;
    use hub_devices::zcl::{TypedValue, ZclType};
    let dev = |ieee: u64, nwk: u16| {
        SimDevice::new(ieee, nwk, hub_devices::zdo::LogicalType::Router, true, 0x1037)
            .endpoint(1, 0x0104, 0x0302, &[0x0000, 0x0402], &[])
            .basic("EFEKTA", "EFEKTA_eAir_Monitor", 0x01)
            .attr(1, 0x0402, 0x0000, TypedValue::int(ZclType::I16, 2137))
    };
    let mut hub = hub_devices::Hub::new(
        MockTransport::default(),
        hub_devices::HubConfig::default(),
        Box::new(hub_devices::resolve::MemoryCatalog::default()),
    );
    hub.catalog_on_demand = Some(1);
    let mut sim = Sim::default();
    sim.devices.push(dev(0x0000_0000_0000_0a01, 0x0a01));
    // The second never answers the Basic reads of its identity.
    let mut mute = dev(0x0000_0000_0000_0a02, 0x0a02);
    mute.silent_attrs.extend([(0x0000, 0x0005), (0x0000, 0x0004)]);
    sim.devices.push(mute);
    sim.join(&mut hub, 0x0a01, 1_000);
    sim.join(&mut hub, 0x0a02, 1_000);
    let held = hub.device("zb:0000000000000a01").unwrap();
    assert_eq!(held.interview, InterviewStep::Configure, "waits for its definition");
    assert!(super::service::fetch_target(held));
    let reading = hub.device("zb:0000000000000a02").unwrap();
    assert!(!reading.interview.fingerprint_ready(), "{:?}", reading.interview);
    assert!(!super::service::fetch_target(reading));
}
