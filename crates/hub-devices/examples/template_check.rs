//! Which definitions with vendor templates (spec 17.4) this firmware runs:
//! the catalog build of faronov/zigbee-rs-definitions puts a template
//! definition into the banks only if the hub runs it (the helpers, their
//! arguments and the exposes, `template.<family>.<item>`), see
//! docs/device-support.md 17.4 "Catalog banks".
//!
//! ```sh
//! cargo run -p hub-devices --example template_check -- FILE_OR_DIR...
//! ```
//!
//! Reads zdef sources (`.yaml`, `.json`; directories recursively) and
//! prints one JSON object: `{"features": [...], "definitions": {id:
//! {"runs": bool, "lacks": [...]}}}` for every definition that uses a
//! template (`runs`: nothing it needs is missing; a partially translated
//! definition can run as well). Sources that do not compile are reported
//! under `errors` (`file: message`).

use std::path::{Path, PathBuf};

use hub_devices::model::LayerSource;
use hub_devices::resolve::{HUB_FEATURES, missing_features};

fn sources(p: &Path, out: &mut Vec<PathBuf>) {
    if p.is_dir() {
        let mut v: Vec<PathBuf> = std::fs::read_dir(p)
            .unwrap_or_else(|e| panic!("{}: {e}", p.display()))
            .flatten()
            .map(|e| e.path())
            .collect();
        v.sort();
        for c in v {
            if c.is_dir() || c.extension().is_some_and(|x| x == "yaml" || x == "json") {
                sources(&c, out);
            }
        }
    } else {
        out.push(p.to_path_buf());
    }
}

fn check(p: &Path) -> Result<Option<(String, Vec<String>)>, String> {
    let src = std::fs::read_to_string(p).map_err(|e| e.to_string())?;
    let fmt = if p.extension().is_some_and(|x| x == "json") {
        zdefc::Format::Json
    } else {
        zdefc::Format::Yaml
    };
    let c = zdefc::compile_str(&src, fmt, &Default::default())
        .map_err(|d| zdefc::format_diags(&p.display().to_string(), &d))?;
    if c.def.templates.is_empty() {
        return Ok(None);
    }
    let zd = zdef::load(&c.cbor, &zdef::HubFeatures(u128::MAX)).map_err(|e| e.to_string())?;
    let d = hub_devices::zdef_adapter::adapt(zd, LayerSource::Catalog, None).map_err(|e| e.0)?;
    Ok(Some((d.id.clone(), missing_features(&d, HUB_FEATURES))))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "-h" || a == "--help") {
        eprintln!("usage: template_check FILE_OR_DIR...");
        std::process::exit(2);
    }
    let mut files = Vec::new();
    for a in &args {
        sources(Path::new(a), &mut files);
    }
    let mut defs = serde_json::Map::new();
    let mut errors = Vec::new();
    for p in &files {
        match check(p) {
            Ok(Some((id, lacks))) => {
                let v = serde_json::json!({"runs": lacks.is_empty(), "lacks": lacks});
                defs.insert(id, v);
            }
            Ok(None) => {}
            Err(e) => errors.push(format!("{}: {}", p.display(), e.trim_end())),
        }
    }
    let out = serde_json::json!({
        "features": HUB_FEATURES,
        "definitions": defs,
        "errors": errors,
    });
    println!("{out}");
}
