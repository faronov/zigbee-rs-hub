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
    }
    let a = a.to_str().unwrap();
    let exported: J = serde_json::from_str(&hubctl(&["store", "export", a])).unwrap();
    let r = &exported["records"];
    assert_eq!(r["dev/zb:00158d0001a2b3c4"]["device"]["fp"]["model_id"], "lumi.weather", "{exported:#}");
    assert_eq!(r[format!("dev/{}", plug.id)]["device"]["fp"]["model_id"], "SIM-PLUG");
    assert_eq!((&r["cfg/tz"]["text"], &r["bin"]["hex"]), (&J::from("UTC0"), &J::from("ff00")));
    hubctl(&["store", "export", a, "--out", doc.to_str().unwrap()]);
    let b = b.to_str().unwrap();
    hubctl(&["store", "import", b, doc.to_str().unwrap()]);
    let f = FileFlash::open(std::path::Path::new(b), JOURNAL_BYTES / SECTOR, SECTOR).unwrap();
    let s = Store::open(Box::new(f)).unwrap();
    for k in s.kv_keys("dev/") {
        assert_eq!(s.kv_get(&k).unwrap()[0], hub_devices::record::MAGIC, "{k} compact");
    }
    drop(s);
    let again: J = serde_json::from_str(&hubctl(&["store", "export", b])).unwrap();
    assert_eq!(again, exported);
}
