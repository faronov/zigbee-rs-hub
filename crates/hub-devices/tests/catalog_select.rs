//! Choosing a definition from the candidates' heads (`Catalog::best` of the
//! bank and the fetched definitions) against decoding every candidate
//! (`best_match` over `Catalog::candidates`, how it was done before): the
//! same definition, score, `definition_skipped` messages and resolution,
//! for devices made from the match clauses of published definitions.
//!
//! The whole published catalog instead of the fixtures' shards:
//!
//! ```sh
//! ZDEF_BANK=bank-4m.zdb cargo test --release -p hub-devices \
//!   --test catalog_select -- --ignored --nocapture
//! ```

#![cfg(feature = "bank")]

use std::collections::BTreeSet;
use std::sync::Arc;

use hub_devices::bankcat::{BankCatalog, Fetched, FetchedCatalog, StoreCatalog};
use hub_devices::fingerprint::{EndpointFp, Fingerprint, GpFingerprint};
use hub_devices::gp::types::GpdId;
use hub_devices::held::Held;
use hub_devices::model::{Definition, LayerSource, MatchClause, PowerKind, StrMatch};
use hub_devices::resolve::{
    Catalog, HUB_FEATURES, MemoryCatalog, Resolution, ResolveInput, resolve,
};
use hub_devices::zdef_adapter::load_cbor;

/// A catalog without its own `best`: every candidate decoded.
struct Whole<'a>(&'a dyn Catalog);

impl Catalog for Whole<'_> {
    fn candidates(&self, fp: &Fingerprint) -> Vec<Arc<Definition>> {
        self.0.candidates(fp)
    }
    fn get(&self, id: &str) -> Option<Arc<Definition>> {
        self.0.get(id)
    }
    fn all(&self) -> Vec<Arc<Definition>> {
        self.0.all()
    }
}

fn names(m: &Option<StrMatch>) -> Vec<Option<String>> {
    match m {
        None => vec![None],
        Some(StrMatch::Exact(s)) => vec![Some(s.clone()), Some(format!("{s}\0"))],
        Some(StrMatch::Any(l)) => l.iter().map(|s| Some(s.clone())).collect(),
        Some(StrMatch::Prefix(p)) => vec![Some(format!("{p}zz"))],
    }
}

/// Devices clause `c` matches: each of its names, the lowest version of a
/// range and one below it.
fn devices_of(c: &MatchClause) -> Vec<Fingerprint> {
    if let Some(g) = &c.gp {
        return vec![Fingerprint {
            gp: Some(Box::new(GpFingerprint {
                gpd_id: GpdId::SrcId(g.src_id.map_or(0x0123_4567, |r| r.0)),
                device_id: g.device_id.unwrap_or(2),
                manufacturer_id: g.manufacturer_id,
                model_id: g.model_id.map(|m| m.0),
                commands: g.commands.clone(),
                server_clusters: g.server_clusters.clone(),
                client_clusters: g.client_clusters.clone(),
                switch_info: None,
                security_level: 0,
                rx_on_capability: false,
            })),
            ..Default::default()
        }];
    }
    let (mfrs, models) = (names(&c.manufacturer), names(&c.model));
    let mut out = Vec::new();
    for i in 0..mfrs.len().max(models.len()) {
        let f = Fingerprint {
            manufacturer_name: mfrs[i % mfrs.len()].clone(),
            model_id: models[i % models.len()].clone(),
            mfr_code: c.mfr_code,
            app_version: c.app_version.map(|r| r.0),
            stack_version: c.stack_version.map(|r| r.0),
            hw_version: c.hw_version.map(|r| r.0),
            sw_build_id: names(&c.sw_build).swap_remove(0),
            power_source: c.power.map(|p| if p == PowerKind::Battery { 3 } else { 1 }),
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
        };
        if f.app_version.is_some_and(|v| v > 0) {
            let mut g = f.clone();
            g.app_version = f.app_version.map(|v| v - 1);
            out.push(g);
        }
        out.push(f);
    }
    out
}

fn resolved(catalog: &dyn Catalog, fp: &Fingerprint, features: &[&str]) -> Resolution {
    resolve(&ResolveInput {
        fp,
        generic: &|_| Vec::new(),
        catalog,
        user: &MemoryCatalog::default(),
        self_description: None,
        pinned: None,
        features,
    })
}

#[derive(Debug, Default)]
struct Seen {
    chosen: usize,
    skipped: usize,
    none: usize,
    /// Devices with more than one matching candidate.
    contested: usize,
}

/// `cat`'s choice against every candidate decoded.
fn same(cat: &dyn Catalog, fp: &Fingerprint, features: &[&str], seen: &mut Seen) {
    let (mut new_msgs, mut old_msgs) = (Vec::new(), Vec::new());
    let new = cat.best(fp, features, &mut new_msgs);
    let old = Whole(cat).best(fp, features, &mut old_msgs);
    let id = |r: &Option<(Arc<Definition>, u32)>| {
        r.as_ref().map(|(d, s)| {
            (
                d.id.clone(),
                d.revision,
                d.priority,
                d.source,
                d.content_hash.clone(),
                *s,
            )
        })
    };
    assert_eq!(id(&new), id(&old), "{fp:?}");
    assert_eq!(new_msgs, old_msgs, "{fp:?}");
    seen.chosen += usize::from(new.is_some());
    seen.none += usize::from(new.is_none());
    seen.skipped += new_msgs.len();
    let matching = cat
        .candidates(fp)
        .iter()
        .filter(|d| hub_devices::resolve::score(d, fp).is_some())
        .count();
    seen.contested += usize::from(matching > 1);
    assert_eq!(
        resolved(cat, fp, features),
        resolved(&Whole(cat), fp, features),
        "{fp:?}"
    );
}

/// The definitions of the fixtures' published shards, each with all of its
/// keys (a published record has those of its shard).
fn published() -> Vec<Fetched> {
    let root = format!("{}/tests/fixtures", env!("CARGO_MANIFEST_DIR"));
    let mut items = std::collections::BTreeMap::new();
    for dir in ["catalog-2026.11.24", "catalog-2026.12.19"] {
        for e in std::fs::read_dir(format!("{root}/{dir}")).unwrap() {
            let p = e.unwrap().path();
            if p.extension().is_none_or(|x| x != "cbor") {
                continue;
            }
            for r in zdef::bank::decode_shard(&std::fs::read(p).unwrap()).unwrap() {
                let i = zdefc::bank::Item::new("fixture", r.definition).unwrap();
                items.insert(i.def.id.clone(), i);
            }
        }
    }
    let items: Vec<_> = items.values().collect();
    let mut out: std::collections::BTreeMap<Vec<u8>, Vec<u64>> = Default::default();
    for shard in zdefc::bank::build_shards(&items).unwrap().0.values() {
        for r in zdef::bank::decode_shard(shard).unwrap() {
            out.entry(r.definition).or_default().extend(r.key_hashes);
        }
    }
    out.into_iter()
        .map(|(cbor, keys)| Fetched {
            keys,
            cbor: Held::from(cbor),
        })
        .collect()
}

/// Every device the records' clauses describe.
fn devices(recs: &[Fetched]) -> Vec<Fingerprint> {
    let all = zdef::HubFeatures(u128::MAX);
    let mut ids = BTreeSet::new();
    recs.iter()
        .filter_map(|f| zdef::load(&f.cbor, &all).ok())
        .filter_map(|z| hub_devices::zdef_adapter::adapt(z, LayerSource::Fetched, None).ok())
        .filter(|d| ids.insert(d.id.clone()))
        .flat_map(|d| d.matches.iter().flat_map(devices_of).collect::<Vec<_>>())
        .collect()
}

fn bank_of(recs: &[Fetched]) -> BankCatalog {
    let mut ids = BTreeSet::new();
    let items: Vec<_> = recs
        .iter()
        .map(|f| zdefc::bank::Item::new("fixture", f.cbor.to_vec()).unwrap())
        .filter(|i| ids.insert(i.def.id.clone()))
        .collect();
    let b = zdefc::bank::build_bank(
        &items.iter().collect::<Vec<_>>(),
        &zdefc::bank::BankParams::default(),
    )
    .unwrap();
    open(b.bytes)
}

fn open(bytes: Vec<u8>) -> BankCatalog {
    BankCatalog::open(Held::from(bytes), || {
        Box::new(zdef::bank::MinizInflate::new())
    })
    .unwrap()
}

/// `f`'s definition changed by `edit`, under the same keys.
fn edited(f: &Fetched, edit: impl FnOnce(&mut zdef::Definition)) -> Fetched {
    let mut z = zdef::decode(&f.cbor).unwrap();
    edit(&mut z);
    Fetched {
        keys: f.keys.clone(),
        cbor: Held::from(z.encode().unwrap()),
    }
}

/// The catalogs of the test: fetched, bank, both with built-in ones, and
/// records that are superseded, tie, are refused or are corrupt.
fn catalogs(recs: &[Fetched]) -> Vec<(&'static str, Box<dyn Catalog>)> {
    let fetched = FetchedCatalog {
        defs: recs.to_vec(),
    };
    // Every definition again as another one: a tie by score, decided by
    // the priority, then the revision, then the order.
    let mut ties = recs.to_vec();
    for (i, f) in recs.iter().enumerate() {
        ties.push(edited(f, |z| {
            z.id = z.id.take().map(|s| format!("{s}-b"));
            match i % 3 {
                0 => z.revision = Some(z.revision.unwrap_or(1) + 1),
                1 => z.priority = Some(z.priority.unwrap_or(0) + i64::from(i % 2 == 0) * 2 - 1),
                _ => {}
            }
        }));
    }
    // A newer record of the same definition supersedes; one that needs a
    // feature no hub has, or a template's helper, is refused.
    let mut refused = recs.to_vec();
    for (i, f) in recs.iter().enumerate() {
        refused.push(match i % 3 {
            0 => edited(f, |z| z.revision = Some(99)),
            1 => edited(f, |z| {
                z.id = z.id.take().map(|s| format!("{s}-wasm"));
                z.priority = Some(9);
                z.requires.push(4000);
            }),
            _ => edited(f, |z| {
                z.id = z.id.take().map(|s| format!("{s}-tpl"));
                z.priority = Some(9);
                let lumi = zdef::enums::TemplateName::Lumi;
                z.templates = vec![zdef::model::Template {
                    name: lumi,
                    // {"features": {"lumiNotThere": {}}}
                    params: Some([&b"\xa1\x68features\xa1\x6clumiNotThere\xa0"[..]].concat()),
                }];
                z.requires = zdef::validate::compute_requires(z);
            }),
        });
    }
    // The best one corrupt, cut off or past its head (the next best is
    // chosen), or the newer record of a definition (it supersedes).
    let mut corrupt = recs.to_vec();
    for (i, f) in recs.iter().enumerate() {
        let good = edited(f, |z| {
            z.priority = Some(9);
            if i % 8 != 0 {
                z.id = z.id.take().map(|s| format!("{s}-bad"));
            }
        });
        let mut b = good.cbor.to_vec();
        let n = b.len();
        match i % 3 {
            0 => b.truncate(n - 1),
            1 => {
                let z = zdef::decode(&b).unwrap();
                let mut bad = z.clone();
                for e in &mut bad.entities {
                    e.key = None;
                }
                b = bad.encode().unwrap();
            }
            _ => b[n / 2] ^= 0x55,
        }
        corrupt.push(Fetched {
            keys: f.keys.clone(),
            cbor: Held::from(b),
        });
    }
    let builtin = MemoryCatalog {
        defs: recs
            .iter()
            .step_by(4)
            .filter_map(|f| load_cbor(&f.cbor, LayerSource::Catalog).ok())
            .map(Arc::new)
            .collect(),
    };
    let store = StoreCatalog {
        bank: Some(bank_of(recs)),
        fetched: FetchedCatalog {
            defs: ties[recs.len()..].to_vec(),
        },
        builtin,
    };
    vec![
        ("fetched", Box::new(fetched)),
        ("ties", Box::new(FetchedCatalog { defs: ties })),
        ("refused", Box::new(FetchedCatalog { defs: refused })),
        ("corrupt", Box::new(FetchedCatalog { defs: corrupt })),
        ("bank", Box::new(bank_of(recs))),
        ("store", Box::new(store)),
    ]
}

#[test]
fn the_choice_from_heads_is_the_choice_from_whole_definitions() {
    let recs = published();
    let fps = devices(&recs);
    assert!(
        recs.len() > 50 && fps.len() > 300,
        "{} {}",
        recs.len(),
        fps.len()
    );
    for (name, cat) in catalogs(&recs) {
        let mut seen = Seen::default();
        // A hub that lacks a feature definitions use, declared or not.
        let few: Vec<&str> = HUB_FEATURES
            .iter()
            .copied()
            .filter(|f| !["expr-v1", "template.tuya"].contains(f))
            .collect();
        let no_tpl: Vec<&str> = HUB_FEATURES
            .iter()
            .copied()
            .filter(|f| *f != "template.tuya")
            .collect();
        for fp in &fps {
            same(&*cat, fp, HUB_FEATURES, &mut seen);
        }
        println!("{name}: {} devices, {seen:?}", fps.len());
        assert!(seen.chosen > fps.len() / 2, "{name}: {seen:?}");
        if name == "refused" {
            assert!(seen.skipped > 50, "{seen:?}");
        }
        if ["ties", "refused", "store"].contains(&name) {
            assert!(seen.contested > 50, "{name}: {seen:?}");
        }
        for fp in fps.iter().step_by(7) {
            same(&*cat, fp, &few, &mut seen);
            same(&*cat, fp, &no_tpl, &mut seen);
        }
    }
}

/// A pinned definition is decoded as before, whatever matches.
#[test]
fn a_pinned_definition_does_not_go_through_the_choice() {
    let recs = published();
    let cat = FetchedCatalog { defs: recs };
    let fp = Fingerprint::default();
    let id = cat.all()[0].id.clone();
    let r = resolve(&ResolveInput {
        fp: &fp,
        generic: &|_| Vec::new(),
        catalog: &cat,
        user: &MemoryCatalog::default(),
        self_description: None,
        pinned: Some(&id),
        features: HUB_FEATURES,
    });
    assert_eq!(&*r.layers[1].id, id.as_str());
    assert_eq!(r.layers[1].score, None);
}

#[test]
#[ignore = "needs ZDEF_BANK (a published bank)"]
fn the_same_choice_over_a_published_bank() {
    let path = std::env::var("ZDEF_BANK").expect("ZDEF_BANK");
    let cat = open(std::fs::read(&path).unwrap());
    let mut locs = Vec::new();
    cat.for_each(|l, _| {
        locs.push(l);
        true
    })
    .unwrap();
    let mut seen = Seen::default();
    let mut n = 0;
    for l in &locs {
        let d = cat.load_at(*l).unwrap();
        for fp in d.matches.iter().flat_map(devices_of) {
            same(&cat, &fp, HUB_FEATURES, &mut seen);
            n += 1;
        }
    }
    println!("{path}: {} definitions, {n} devices, {seen:?}", locs.len());
}
