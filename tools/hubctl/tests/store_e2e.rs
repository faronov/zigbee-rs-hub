//! End to end: `hubctl store export` of a store with a device record in
//! the JSON of a build before 0.5.0 and one compact; `hubctl store import`
//! of that document into a new store file stores both compact, and its
//! export is the same document.

use std::process::Command;

use hub_app::registry;
use hub_devices::persist::DeviceSnapshot;
use hub_ncp::store::{FileFlash, JOURNAL_BYTES, SECTOR, Store};
use serde_json::Value as J;

fn hubctl(args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_hubctl")).args(args).output().unwrap();
    assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn a_store_exports_portable_json_and_imports_compact() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("store_e2e");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (a, b, doc) = (dir.join("a.bin"), dir.join("b.bin"), dir.join("doc.json"));
    let records = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/hub-devices/tests/records");
    let json = std::fs::read(records.join("sim-aqara-th.json")).unwrap();
    let plug = DeviceSnapshot::from_bytes(&std::fs::read(records.join("golden-zb-5a52530000000001.json")).unwrap()).unwrap();
    {
        let f = FileFlash::open(&a, JOURNAL_BYTES / SECTOR, SECTOR).unwrap();
        let mut s = Store::open(Box::new(f)).unwrap();
        let th = DeviceSnapshot::from_bytes(&json).unwrap();
        s.kv_put(&format!("dev/{}", th.id), &json).unwrap();
        s.kv_put(&format!("dev/{}", plug.id), &registry::encode(&plug)).unwrap();
        s.kv_put("cfg/tz", b"UTC0").unwrap();
        s.kv_put("bin", &[0xFF, 0]).unwrap();
        s.kv_put("st/zb:00158d0001a2b3c4", br#"{"e":{"1:temperature":{"v":21.5}},"lqi":90}"#).unwrap();
        let devices: Vec<String> = (0..400)
            .map(|i| format!(r#"{{"ieee_address":"00158d00{i:08x}","nwk_address":"{i:04x}","is_child":true}}"#))
            .collect();
        let file = format!(r#"{{"metadata":{{}},"devices":[{}]}}"#, devices.join(","));
        hub_ncp::store::kv::put_large(&mut s, "bkp/last", &hub_app::ocb::pack(&file)).unwrap();
    }
    let a = a.to_str().unwrap();
    let exported: J = serde_json::from_str(&hubctl(&["store", "export", a])).unwrap();
    let r = &exported["records"];
    assert_eq!(r["dev/zb:00158d0001a2b3c4"]["device"]["fp"]["model_id"], "lumi.weather", "{exported:#}");
    assert_eq!(r[format!("dev/{}", plug.id)]["device"]["fp"]["model_id"], "SIM-PLUG");
    assert_eq!((&r["cfg/tz"]["text"], &r["bin"]["hex"]), (&J::from("UTC0"), &J::from("ff00")));
    assert_eq!(r["st/zb:00158d0001a2b3c4"]["text"], r#"{"e":{"1:temperature":{"v":21.5}},"lqi":90}"#, "JSON as it is");
    let backup: J = serde_json::from_str(r["bkp/last"]["backup"].as_str().unwrap()).unwrap();
    assert_eq!(backup["devices"].as_array().unwrap().len(), 400);
    assert!(!r.as_object().unwrap().keys().any(|k| k.starts_with("bkp/last/")), "parts go with their backup");
    hubctl(&["store", "export", a, "--out", doc.to_str().unwrap()]);
    let b = b.to_str().unwrap();
    hubctl(&["store", "import", b, doc.to_str().unwrap()]);
    let f = FileFlash::open(std::path::Path::new(b), JOURNAL_BYTES / SECTOR, SECTOR).unwrap();
    let s = Store::open(Box::new(f)).unwrap();
    for k in s.kv_keys("dev/") {
        assert_eq!(s.kv_get(&k).unwrap()[0], hub_devices::record::MAGIC, "{k} compact");
    }
    assert!(s.kv_keys("bkp/last/").len() > 1, "in parts");
    drop(s);
    let again: J = serde_json::from_str(&hubctl(&["store", "export", b])).unwrap();
    assert_eq!(again, exported);
}

/// A setting larger than a backup's part stays one value through export
/// and import (the hub reads it whole); a damaged backup is exported as
/// it is stored, its parts too, and imported back so.
#[test]
fn large_settings_stay_whole_and_a_damaged_backup_is_exported() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("store_e2e_whole");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (a, b, doc) = (dir.join("a.bin"), dir.join("b.bin"), dir.join("doc.json"));
    let def: String = (0..5000).map(|i| char::from(b'a' + (i % 26) as u8)).collect();
    {
        let f = FileFlash::open(&a, JOURNAL_BYTES / SECTOR, SECTOR).unwrap();
        let mut s = Store::open(Box::new(f)).unwrap();
        s.kv_put("usrc/acme/x1", def.as_bytes()).unwrap();
        hub_ncp::store::kv::put_large(&mut s, "bkp/last", &[b'x'; 8000]).unwrap();
        s.kv_delete("bkp/last/0/1").unwrap();
    }
    let a = a.to_str().unwrap();
    let exported: J = serde_json::from_str(&hubctl(&["store", "export", a])).unwrap();
    let r = &exported["records"];
    assert_eq!(r["usrc/acme/x1"]["text"], def.as_str());
    assert_eq!(r["bkp/last"]["error"], "a damaged backup", "{exported:#}");
    assert_eq!(r["bkp/last"]["hex"].as_str().unwrap().len(), 24, "its index");
    assert_eq!(r["bkp/last/0/0"]["hex"].as_str().unwrap().len(), 2 * 3584);
    hubctl(&["store", "export", a, "--out", doc.to_str().unwrap()]);
    let b = b.to_str().unwrap();
    hubctl(&["store", "import", b, doc.to_str().unwrap()]);
    let f = FileFlash::open(std::path::Path::new(b), JOURNAL_BYTES / SECTOR, SECTOR).unwrap();
    let s = Store::open(Box::new(f)).unwrap();
    assert_eq!(s.kv_get("usrc/acme/x1").as_deref(), Some(def.as_bytes()), "whole");
    assert_eq!(s.kv_keys("usrc/"), ["usrc/acme/x1"]);
    drop(s);
    let again: J = serde_json::from_str(&hubctl(&["store", "export", b])).unwrap();
    assert_eq!(again, exported);
}
