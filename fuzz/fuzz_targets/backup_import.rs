//! Backups and migration files (local input: the operator uploads them):
//! - an Open Coordinator Backup (Z2M's `coordinator_backup.json`, ZHA's,
//!   the hub's own `network/backup`) into a restore for each backend
//!   (`hub-app` `ocb`), and the restore data back through the backend's
//!   restore checks (EZSP, ZNP) or record stream reader (ZRHP);
//! - the hub's import document (`hub-app` `migrate`: header, devices,
//!   groups, network facts), each device previewed and imported into an
//!   engine;
//! - the client readers of `hubctl import`: Z2M's `database.db` and YAML
//!   names, zigpy's backup, Home Assistant's device registry.
//!
//! The first byte picks the reader; the rest is the file. Nothing may
//! panic.
#![no_main]

use std::collections::BTreeMap;
use std::path::Path;

use hub_app::{migrate, ocb};
use hub_coord::RestoreEncoder;
use hubctl::import::{z2m, zha, zigpy};
use libfuzzer_sys::fuzz_target;
use serde_json::Value as J;

fn restore(o: &J) {
    let encoders: [(u8, Box<dyn RestoreEncoder>); 3] = [
        (0, Box::<hub_ncp::coord::RecordEncoder>::default()),
        (1, Box::<hub_ezsp::coord::BlobEncoder>::default()),
        (2, Box::<hub_znp::coord::BlobEncoder>::default()),
    ];
    for (backend, enc) in encoders {
        let Ok(mut r) = ocb::to_restore(o, enc, ocb::DevicePolicy::default()) else {
            continue;
        };
        if let Some(d) = o.get("devices")
            && ocb::add_devices(&mut r, d).is_err()
        {
            continue;
        }
        if r.flush_devices().is_err() {
            continue;
        }
        let blob = r.encoder.finish().0;
        match backend {
            0 => hub_fuzz::zrhp::record_stream(&blob),
            1 => {
                let _ = hub_ezsp::coord::fuzz_restore_plan(&blob);
            }
            _ => {
                let _ = hub_znp::coord::fuzz_restore_plan(&blob);
            }
        }
    }
}

fn import_document(doc: &J) {
    let _ = migrate::header(doc);
    let coordinator = doc
        .pointer("/network/coordinator_ieee")
        .and_then(migrate::ieee);
    if let Some(n) = doc.get("network") {
        let _ = migrate::network_facts(n);
        restore(n);
        if let Some(d) = n.get("devices") {
            let _ = migrate::link_keys(d);
            migrate::ocb_addresses(d, &mut Vec::new());
        }
    }
    let _ = migrate::Reconfigure::parse(doc.get("reconfigure"));
    let mut e = hub_fuzz::engine::Engine::empty();
    for d in doc
        .get("devices")
        .and_then(J::as_array)
        .into_iter()
        .flatten()
        .take(16)
    {
        if let migrate::Entry::Device(dev) = migrate::entry(d) {
            let _ = migrate::cost(&dev);
            let p = e.hub.preview_import(&dev);
            let _ = migrate::row(&dev, &p);
            let _ = e.hub.import_device(&dev, 0, e.now);
        }
    }
    for g in doc
        .get("groups")
        .and_then(J::as_array)
        .into_iter()
        .flatten()
    {
        let _ = migrate::group_cost(g);
        let _ = migrate::group(g, coordinator);
    }
}

/// `configuration.yaml` may name other files to read (`devices:
/// devices.yaml`); those are not followed here.
fn names_only(text: &str) -> bool {
    use yaml_rust2::{Yaml, YamlLoader};
    let Ok(docs) = YamlLoader::load_from_str(text) else {
        return true;
    };
    docs.first().is_none_or(|y| {
        ["devices", "groups"]
            .iter()
            .all(|k| !matches!(y[*k], Yaml::String(_) | Yaml::Array(_)))
    })
}

fuzz_target!(|data: &[u8]| {
    let Some((&sel, rest)) = data.split_first() else {
        return;
    };
    let text = String::from_utf8_lossy(rest);
    match sel % 6 {
        0 => {
            if let Ok(o) = serde_json::from_str::<J>(&text) {
                restore(&o);
                let _ = zigpy::to_ocb(&o).map(|o| restore(&o));
            }
        }
        1 => {
            if let Ok(doc) = serde_json::from_str::<J>(&text) {
                import_document(&doc);
            }
        }
        2 => {
            let names = z2m::Names::default();
            let (devices, groups, coordinator, _) = z2m::database(&text, &names);
            let doc = hubctl::import::document("z2m", "fuzz", None, devices, groups);
            let _ = coordinator;
            import_document(&doc);
        }
        3 => {
            let mut names = z2m::Names::default();
            let what =
                ["devices.yaml", "groups.yaml", "configuration.yaml"][usize::from(sel / 6 % 3)];
            if what != "configuration.yaml" || names_only(&text) {
                let _ = z2m::names(&text, what, Path::new("/nonexistent/zrh-fuzz"), &mut names);
            }
        }
        4 => {
            if let Ok(reg) = serde_json::from_str::<J>(&text) {
                let _ = zha::HaNames::from_registry(&reg, &BTreeMap::new());
            }
        }
        _ => {
            if let Ok(o) = serde_json::from_str::<J>(&text) {
                let _ = zigpy::to_ocb(&o);
            }
        }
    }
});
