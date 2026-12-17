//! What this firmware makes of a published bank (spec 9.1, 9.4): every
//! definition decodes and adapts (a definition that fails is skipped by a
//! lookup, so one bad record costs only itself), the definitions with
//! vendor templates (17.4) this firmware runs or refuses
//! (`template.<family>.<item>`, `requires`), and whether a device with a
//! template definition's own name finds it in the bank and gets it.
//!
//! ```sh
//! ZDEF_BANK=../zigbee-rs-definitions/out/bank-4m.zdb \
//!   cargo test -p hub-devices --test bank_compat -- --ignored --nocapture
//! ```
//!
//! Also the check that a new catalog does not break an older hub: the file
//! builds on hub-v0.7.1 unchanged (copy it into a worktree of the release
//! tag and run it there against the new bank).

#![cfg(feature = "bank")]

use std::collections::BTreeMap;

use hub_devices::bankcat::BankCatalog;
use hub_devices::fingerprint::{EndpointFp, Fingerprint};
use hub_devices::held::Held;
use hub_devices::model::{Definition, StrMatch};
use hub_devices::resolve::{Catalog, HUB_FEATURES, best_match, missing_features};

fn name(m: &Option<StrMatch>) -> Option<String> {
    match m.as_ref()? {
        StrMatch::Exact(s) => Some(s.clone()),
        StrMatch::Any(l) => l.first().cloned(),
        StrMatch::Prefix(_) => None,
    }
}

/// A device that the first named clause of `d` matches, if one is simple
/// enough to build (names, versions, manufacturer code, endpoints).
fn device_of(d: &Definition) -> Option<Fingerprint> {
    d.matches.iter().find_map(|c| {
        if c.gp.is_some() || c.power.is_some() {
            return None;
        }
        let (mfr, model) = (name(&c.manufacturer), name(&c.model));
        if mfr.is_none() && model.is_none() {
            return None;
        }
        let sw = match &c.sw_build {
            None => None,
            Some(s @ StrMatch::Exact(_) | s @ StrMatch::Any(_)) => name(&Some(s.clone())),
            Some(StrMatch::Prefix(_)) => return None,
        };
        Some(Fingerprint {
            manufacturer_name: mfr,
            model_id: model,
            mfr_code: c.mfr_code,
            app_version: c.app_version.map(|r| r.0),
            stack_version: c.stack_version.map(|r| r.0),
            hw_version: c.hw_version.map(|r| r.0),
            sw_build_id: sw,
            endpoints: c
                .endpoints
                .iter()
                .map(|e| EndpointFp {
                    ep: e.ep,
                    profile: e.profile.unwrap_or(0x0104),
                    device_id: e.device_id.unwrap_or(0),
                    in_clusters: e.in_clusters.clone(),
                    out_clusters: e.out_clusters.clone(),
                })
                .collect(),
            ..Default::default()
        })
    })
}

#[test]
#[ignore = "needs ZDEF_BANK (a published bank)"]
fn published_bank_on_this_firmware() {
    let Ok(path) = std::env::var("ZDEF_BANK") else {
        eprintln!("ZDEF_BANK not set");
        return;
    };
    let bytes = std::fs::read(&path).unwrap();
    let cat = BankCatalog::open(Held::from(bytes), || {
        Box::new(zdef::bank::MinizInflate::new())
    })
    .unwrap();
    let mut locs = Vec::new();
    cat.for_each(|l, _| {
        locs.push(l);
        true
    })
    .unwrap();
    let mut failed = Vec::new();
    // template name -> (runs, refused)
    let mut by_template: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let (mut got, mut other, mut none, mut unbuilt) = (0, Vec::new(), Vec::new(), 0);
    for l in &locs {
        let d = match cat.load_at(*l) {
            Ok(d) => d,
            Err(e) => {
                failed.push(e);
                continue;
            }
        };
        if d.templates.is_empty() {
            continue;
        }
        let miss = missing_features(&d, HUB_FEATURES);
        for t in &d.templates {
            let n = by_template.entry(t.name.clone()).or_default();
            if miss.is_empty() {
                n.0 += 1;
            } else {
                n.1 += 1;
            }
        }
        if !miss.is_empty() && std::env::var("ZDEF_SHOW").is_ok() {
            println!("refused {}: {}", d.id, miss.join(", "));
        }
        let Some(fp) = device_of(&d) else {
            unbuilt += 1;
            continue;
        };
        let mut skipped = Vec::new();
        match best_match(cat.candidates(&fp), &fp, HUB_FEATURES, &mut skipped) {
            Some((b, _)) if b.id == d.id => got += 1,
            Some((b, _)) => other.push(format!("{} -> {}", d.id, b.id)),
            None => none.push(format!("{} ({})", d.id, skipped.join("; "))),
        }
    }
    println!(
        "{path}: {} definitions, {} fail to load",
        locs.len(),
        failed.len()
    );
    for (t, (runs, refused)) in &by_template {
        println!("template {t}: {runs} run, {refused} refused");
    }
    println!(
        "template definitions by their own name: {got} selected, {} another, {} none, {unbuilt} not built",
        other.len(),
        none.len()
    );
    for x in other.iter().chain(&none) {
        println!("  {x}");
    }
    assert!(failed.is_empty(), "{failed:?}");
}
