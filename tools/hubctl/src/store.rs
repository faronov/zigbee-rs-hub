//! `hubctl store export|import`: the host store's key/value records (device
//! registry, last values, settings, user definitions, backups) as a
//! portable JSON document. A device record is exported as its JSON
//! snapshot (`{"device": …}`, whatever format the store holds it in) and
//! stored compact on import; other values as `{"text": …}` (UTF-8) or
//! `{"hex": …}`. The journal's typed records (network, frame counters, the
//! NCP's tables) are not in it.

use std::path::Path;

use hub_app::registry::{self, DEV};
use hub_devices::persist::DeviceSnapshot;
use hub_ncp::store::{FileFlash, JOURNAL_BYTES, SECTOR, Store};
use serde_json::{Map, Value as J, json};

/// `format` of the document.
pub const FORMAT: &str = "zigbee_rs_hub/store";

/// A store file (`--store`): its journal, extended if the file is larger.
fn open(path: &str) -> Result<Store, String> {
    let len = std::fs::metadata(path).map_or(0, |m| m.len());
    let base = JOURNAL_BYTES / SECTOR;
    let sectors = u32::try_from(len / u64::from(SECTOR)).unwrap_or(base).max(base);
    FileFlash::open(Path::new(path), sectors, SECTOR)
        .and_then(|f| Store::open_with_base(Box::new(f), base))
        .map_err(|e| format!("{path}: {e}"))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// A value's portable form.
pub fn export_value(key: &str, v: &[u8]) -> J {
    if key.starts_with(DEV) {
        return match registry::decode(v) {
            Ok(s) => json!({"device": serde_json::to_value(&s).expect("a snapshot serializes")}),
            Err(e) => json!({"hex": hex(v), "error": e}),
        };
    }
    match std::str::from_utf8(v) {
        Ok(t) => json!({"text": t}),
        Err(_) => json!({"hex": hex(v)}),
    }
}

/// The stored value of a portable one.
pub fn import_value(v: &J) -> Result<Vec<u8>, String> {
    if let Some(d) = v.get("device") {
        let s = DeviceSnapshot::from_bytes(&serde_json::to_vec(d).map_err(|e| e.to_string())?)?;
        return Ok(registry::encode(&s));
    }
    if let Some(t) = v.get("text").and_then(J::as_str) {
        return Ok(t.as_bytes().to_vec());
    }
    let h = v.get("hex").and_then(J::as_str).ok_or("a value needs device, text or hex")?;
    (0..h.len() / 2)
        .map(|i| h.get(2 * i..2 * i + 2).and_then(|x| u8::from_str_radix(x, 16).ok()))
        .collect::<Option<Vec<u8>>>()
        .filter(|_| h.len() % 2 == 0)
        .ok_or_else(|| format!("hex: {h}"))
}

/// The document of the store file `path`.
pub fn export(path: &str) -> Result<J, String> {
    let store = open(path)?;
    let mut records = Map::new();
    for key in store.kv_keys("") {
        let v = store.kv_read(&key).map_err(|e| format!("{key}: {e}"))?.unwrap_or_default();
        records.insert(key.clone(), export_value(&key, &v));
    }
    Ok(json!({"format": FORMAT, "version": 1, "records": records}))
}

/// Writes the document's records into the store file `path` (made if
/// missing); how many.
pub fn import(path: &str, doc: &J) -> Result<usize, String> {
    if doc["format"] != FORMAT {
        return Err(format!("not a {FORMAT} document"));
    }
    let records = doc["records"].as_object().ok_or("records missing")?;
    let mut store = open(path)?;
    for (key, v) in records {
        let bytes = import_value(v).map_err(|e| format!("{key}: {e}"))?;
        store.kv_put(key, &bytes).map_err(|e| format!("{key}: {e}"))?;
    }
    Ok(records.len())
}

/// `store export STORE [--out FILE]`, `store import STORE FILE`.
pub fn main(args: Vec<String>) -> Result<(), String> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["export", store] => {
            println!("{:#}", export(store)?);
            Ok(())
        }
        ["export", store, "--out", out] => {
            std::fs::write(out, format!("{:#}\n", export(store)?)).map_err(|e| format!("{out}: {e}"))
        }
        ["import", store, file] => {
            let text = std::fs::read(file).map_err(|e| format!("{file}: {e}"))?;
            let doc: J = serde_json::from_slice(&text).map_err(|e| format!("{file}: {e}"))?;
            let n = import(store, &doc)?;
            eprintln!("{n} records stored in {store}");
            Ok(())
        }
        _ => Err("usage: hubctl store export STORE [--out FILE] | hubctl store import STORE FILE".into()),
    }
}
