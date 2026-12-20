//! The on-demand catalog path for Tuya TS011F plugs (zigbee-rs-hub 0.3.0
//! kept them generic): the shard index a hub looks a device up in
//! (`fingerprint_keys` → shard → `shard_matches`) must find the definition
//! zigbee-herdsman-converters picks, for manufacturer names zhc lists only
//! as white-label fingerprints and for names it does not know (zhc falls
//! back to the `zigbeeModel` definition), and the selection over what it
//! finds must pick that definition and white label. Unlike the parity
//! test this runs on shards and does not stop at definitions that need
//! features this hub lacks: they are decoded with every feature, so the
//! index and the selection are checked for them as well.

use std::collections::BTreeMap;
use std::sync::Arc;

use hub_devices::bankcat::{Fetched, FetchedCatalog, fingerprint_keys};
use hub_devices::fingerprint::{EndpointFp, Fingerprint};
use hub_devices::model::{Definition, LayerSource};
use hub_devices::resolve::{
    Catalog, HUB_FEATURES, MemoryCatalog, Resolution, ResolveInput, resolve,
};
use hub_devices::zdo::LogicalType;

/// zhc 26.130.0 `findByDevice` for a TS011F plug: (manufacturer,
/// applicationVersion) → (definition model, white-label model).
const ZHC: &[(&str, u32, &str, &str)] = &[
    ("_TZ3000_okaz9tjs", 77, "TS011F_plug_1", "LSPA9"),
    ("_TZ3000_okaz9tjs", 69, "TS011F_plug_3", "JR-ZPM03"),
    ("_TZ3000_gjnozsaz", 77, "TS011F_plug_1", "NAS-WR01B"),
    ("_TZ3000_gjnozsaz", 69, "TS011F_plug_3", "TS011F_plug_3"),
    ("_TZ3210_w0qqde0g", 77, "TS011F_plug_1", "HT-SP-ZB-01"),
    ("_TZ3008_tary5dvv", 69, "TS011F_plug_1", "EIGHTREE Socket"),
    ("_TZ3000_hyfvrar3", 69, "TS011F_plug_2", "TS011F_plug_2"),
    // Unknown to zhc: its zigbeeModel definition, or a version fingerprint.
    ("_TZ3000_zzzzzzzz", 77, "TS011F_plug_1", "TS011F_plug_1"),
    ("_TZ3000_zzzzzzzz", 69, "TS011F_plug_3", "TS011F_plug_3"),
    ("_TZ3000_zzzzzzzz ", 77, "TS011F_plug_1", "TS011F_plug_1"),
];

fn plug(manufacturer: &str, app: u32, model: &str) -> Fingerprint {
    Fingerprint {
        manufacturer_name: Some(manufacturer.into()),
        model_id: Some(model.into()),
        app_version: Some(app),
        stack_version: Some(0),
        hw_version: Some(1),
        zcl_version: Some(3),
        power_source: Some(1),
        logical_type: Some(LogicalType::Router),
        mfr_code: Some(0x1002),
        endpoints: vec![EndpointFp {
            ep: 1,
            profile: 0x0104,
            device_id: 0x0051,
            in_clusters: vec![
                0x0000, 0x0003, 0x0004, 0x0005, 0x0006, 0x0702, 0x0B04, 0xE000, 0xE001,
            ],
            out_clusters: vec![0x000A, 0x0019],
        }],
        ..Default::default()
    }
}

/// The shards of the TS011F fixtures, as `zdefc catalog build` writes them.
fn shards() -> BTreeMap<u8, Vec<u8>> {
    let dir = format!("{}/tests/fixtures/ts011f", env!("CARGO_MANIFEST_DIR"));
    let mut items = Vec::new();
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        let src = std::fs::read_to_string(&p).unwrap();
        let c = zdefc::compile_str(&src, zdefc::Format::Yaml, &zdefc::Options::default()).unwrap();
        items.push(zdefc::bank::Item::new(&p.display().to_string(), c.cbor).unwrap());
    }
    zdefc::bank::build_shards(&items.iter().collect::<Vec<_>>())
        .unwrap()
        .0
}

/// What the shards hold under a device's keys, decoded whatever features
/// it needs.
#[derive(Default)]
struct Found(Vec<Arc<Definition>>);

impl Catalog for Found {
    fn candidates(&self, fp: &Fingerprint) -> Vec<Arc<Definition>> {
        self.0
            .iter()
            .filter(|d| hub_devices::resolve::score(d, fp).is_some())
            .cloned()
            .collect()
    }
    fn get(&self, _: &str) -> Option<Arc<Definition>> {
        None
    }
    fn all(&self) -> Vec<Arc<Definition>> {
        self.0.clone()
    }
}

fn lookup(shards: &BTreeMap<u8, Vec<u8>>, fp: &Fingerprint) -> Found {
    let keys = fingerprint_keys(fp);
    let mut nums: Vec<u8> = keys.iter().map(|k| zdef::bank::shard_of(*k)).collect();
    nums.sort();
    nums.dedup();
    let mut found = Found::default();
    for n in nums {
        let Some(s) = shards.get(&n) else { continue };
        for (_, _, cbor) in zdef::bank::shard_matches(s, &keys).unwrap() {
            let zd = zdef::load(cbor, &zdef::HubFeatures(u128::MAX)).unwrap();
            let d = hub_devices::zdef_adapter::adapt(zd, LayerSource::Fetched, None).unwrap();
            if !found.0.iter().any(|x| x.id == d.id) {
                found.0.push(Arc::new(d));
            }
        }
    }
    found
}

#[test]
fn ts011f_shard_lookup_finds_and_picks_what_zhc_picks() {
    let shards = shards();
    let every: Vec<&str> = (0..128u64)
        .filter_map(zdef::enums::Feature::from_code)
        .map(|f| f.as_str())
        .collect();
    let generic = |_| Vec::new();
    for &(mfr, app, want, want_label) in ZHC {
        // Model IDs as some firmwares send them find the same records (index
        // keys are normalized names, 6.2); zhc's fingerprints compare the
        // raw model ID, so the selection is checked for the plain one.
        for model in ["TS011F\0\0", " TS011F ", "TS011F"] {
            let fp = plug(mfr, app, model);
            let found = lookup(&shards, &fp);
            let ids: Vec<&str> = found.0.iter().map(|d| d.model.as_str()).collect();
            assert!(
                ids.contains(&want),
                "{mfr:?}/{model:?}: the index finds {ids:?}, not {want}"
            );
            if model != "TS011F" {
                continue;
            }
            let res = resolve(&ResolveInput {
                fp: &fp,
                generic: &generic,
                catalog: &found,
                user: &MemoryCatalog::default(),
                self_description: None,
                pinned: None,
                features: &every,
            });
            assert_eq!(
                (res.def_model.as_deref(), res.model.as_deref()),
                (Some(want), Some(want_label)),
                "{mfr:?} app {app} {model:?}"
            );
        }
    }
}

fn resolve_with(cat: &dyn Catalog, fp: &Fingerprint, features: &[&str]) -> Resolution {
    resolve(&ResolveInput {
        fp,
        generic: &|_| Vec::new(),
        catalog: cat,
        user: &MemoryCatalog::default(),
        self_description: None,
        pinned: None,
        features,
    })
}

fn picked(r: &Resolution) -> (Option<&str>, Option<&str>) {
    (r.def_model.as_deref(), r.model.as_deref())
}

/// The shards `nums` of the published catalog-2026.11.24 the fixture has.
fn published_shards(nums: &[u8]) -> BTreeMap<u8, Vec<u8>> {
    let dir = format!(
        "{}/tests/fixtures/catalog-2026.11.24",
        env!("CARGO_MANIFEST_DIR")
    );
    nums.iter()
        .filter_map(|n| Some((*n, std::fs::read(format!("{dir}/shard-{n:02x}.cbor")).ok()?)))
        .collect()
}

/// The plug of the hub 0.3.0 report, `_TZ3000_gjnozsaz` / `TS011F`, against
/// the published catalog-2026.11.24 (the shards it asks for, unchanged):
/// the in-memory matcher (every record of those shards, the parity test's
/// view) and the hub's index path (keys → shard numbers → `shard_matches`)
/// find the same and pick zhc's definition and white label, with every
/// feature and with this firmware's (hub 0.3.0 without the templates:
/// generic only; 0.4 with `tuya_metering_zero_debounce` only: plug_1).
#[test]
fn published_catalog_gjnozsaz_ts011f() {
    let every: Vec<&str> = (0..128u64)
        .filter_map(zdef::enums::Feature::from_code)
        .map(|f| f.as_str())
        .collect();
    for (app, want) in [
        (77, ("TS011F_plug_1", "NAS-WR01B")),
        (69, ("TS011F_plug_3", "TS011F_plug_3")),
    ] {
        let fp = plug("_TZ3000_gjnozsaz", app, "TS011F");
        let mut nums: Vec<u8> = fingerprint_keys(&fp)
            .iter()
            .map(|k| zdef::bank::shard_of(*k))
            .collect();
        nums.sort();
        nums.dedup();
        // Hub 0.3.0's keys, and 0x01: the lowercase model key (6.2), which
        // this catalog has no record under.
        assert_eq!(
            nums,
            [0x01, 0x08, 0x7d, 0xb0, 0xc6, 0xd9],
            "the shards catalog/status names"
        );
        let shards = published_shards(&nums);
        // The index path, decoded whatever features they need.
        let found = lookup(&shards, &fp);
        let mut ids: Vec<&str> = found.0.iter().map(|d| d.id.as_str()).collect();
        ids.sort();
        assert_eq!(
            ids,
            ["tuya/ts011f_plug_1", "tuya/ts011f_plug_3"],
            "app {app}"
        );
        // The in-memory matcher over every record of those shards.
        let mut mem = FetchedCatalog::default();
        for s in shards.values() {
            for r in zdef::bank::decode_shard(s).unwrap() {
                mem.defs.push(Fetched {
                    keys: r.key_hashes,
                    cbor: r.definition.into(),
                });
            }
        }
        // With every feature both pick zhc's choice.
        assert_eq!(
            picked(&resolve_with(&found, &fp, &every)),
            (Some(want.0), Some(want.1)),
            "app {app}"
        );
        // With this firmware's features both agree as well, on zhc's
        // choice: TS011F_plug_1 (template tuya_metering_zero_debounce) and
        // TS011F_plug_3 (template tuya; hub 0.4 skipped it as if it did not
        // match, 3.3, and ran TS011F_plug_1).
        let on_hub = resolve_with(&mem, &fp, HUB_FEATURES);
        assert_eq!(
            picked(&resolve_with(&found, &fp, HUB_FEATURES)),
            picked(&on_hub),
            "app {app}"
        );
        assert_eq!(picked(&on_hub), (Some(want.0), Some(want.1)), "app {app}");
    }
}

/// A model ID in another case against a catalog built before case-folded
/// index keys (the published catalog-2026.11.24): the all-uppercase
/// `zigbeeModel` key is found by the device's uppercase model ID, and only
/// the model-only clause (zhc `zigbeeModel`) takes it. zhc 26.143.0 gives
/// `ts011f` the `zigbeeModel` definition TS011F_plug_1 whatever the
/// application version (its fingerprints compare `modelID` as it is: not
/// TS011F_plug_3 for 69), with the white label of `_TZ3000_gjnozsaz`
/// (`tuya.whitelabel`: a manufacturer-name fingerprint).
#[test]
fn published_catalog_model_id_in_another_case() {
    let every: Vec<&str> = (0..128u64)
        .filter_map(zdef::enums::Feature::from_code)
        .map(|f| f.as_str())
        .collect();
    for model in ["ts011f", "Ts011F\0\0"] {
        for app in [77, 69] {
            let fp = plug("_TZ3000_gjnozsaz", app, model);
            let mut nums: Vec<u8> = fingerprint_keys(&fp)
                .iter()
                .map(|k| zdef::bank::shard_of(*k))
                .collect();
            nums.sort();
            nums.dedup();
            let found = lookup(&published_shards(&nums), &fp);
            assert!(
                found.0.iter().any(|d| d.id == "tuya/ts011f_plug_1"),
                "{model:?} app {app}"
            );
            assert_eq!(
                picked(&resolve_with(&found, &fp, &every)),
                (Some("TS011F_plug_1"), Some("NAS-WR01B")),
                "{model:?} app {app}"
            );
        }
    }
}

/// A catalog built with case-folded keys (6.2, 9.1): a model ID in
/// another case, padded or not, finds and picks the `zigbeeModel`
/// definition through the shard index, as zhc 26.143.0 does (it looks
/// model IDs up lowercased and compares `zigbeeModel` case-insensitively);
/// fingerprint clauses (Tuya names, a model ID alone marked
/// `x-fingerprint`) and manufacturer names stay exact.
#[test]
fn model_id_case_is_folded_for_zigbee_model_clauses() {
    let defs = [
        "zdef: 1\nid: ikea/e1746\nrevision: 1\nvendor: IKEA\nmodel: E1746\n\
         match: [{model: TRADFRI signal repeater}]\n",
        "zdef: 1\nid: smartthings/button\nrevision: 1\nvendor: SmartThings\nmodel: IM6001-BTP01\n\
         match: [{model: button}]\n",
        "zdef: 1\nid: tuya/ts0601_test\nrevision: 1\nvendor: Tuya\nmodel: TS0601_test\n\
         match: [{model: TS0601, manufacturer: _TZE200_abcdefgh}]\n",
        // zhc fingerprint {modelID: 'C-RFZB-SM1'}: compared as it is.
        "zdef: 1\nid: candeo/c-rfzb-sm1\nrevision: 1\nvendor: Candeo\nmodel: C-RFZB-SM1\n\
         match: [{model: C-RFZB-SM1, x-fingerprint: true}]\n",
    ];
    let items: Vec<zdefc::bank::Item> = defs
        .iter()
        .enumerate()
        .map(|(i, src)| {
            let c = zdefc::compile_str(src, zdefc::Format::Yaml, &zdefc::Options::default())
                .unwrap_or_else(|e| panic!("{e:?}"));
            zdefc::bank::Item::new(&format!("def{i}"), c.cbor).unwrap()
        })
        .collect();
    let shards = zdefc::bank::build_shards(&items.iter().collect::<Vec<_>>())
        .unwrap()
        .0;
    let device = |mfr: &str, model: &str| Fingerprint {
        manufacturer_name: Some(mfr.into()),
        model_id: Some(model.into()),
        ..Default::default()
    };
    let pick = |fp: &Fingerprint| {
        resolve_with(&lookup(&shards, fp), fp, HUB_FEATURES)
            .def_model
            .map(|m| m.to_string())
    };
    for model in [
        "TRADFRI signal repeater",
        "TRADFRI Signal Repeater",
        "tradfri signal repeater",
        "TRADFRI SIGNAL REPEATER\0\0",
        " TRADFRI Signal Repeater ",
    ] {
        assert_eq!(
            pick(&device("IKEA of Sweden", model)).as_deref(),
            Some("E1746"),
            "{model:?}"
        );
    }
    for model in ["button", "Button", "BUTTON "] {
        assert_eq!(
            pick(&device("SmartThings", model)).as_deref(),
            Some("IM6001-BTP01"),
            "{model:?}"
        );
    }
    assert_eq!(
        pick(&device("_TZE200_abcdefgh", "TS0601")).as_deref(),
        Some("TS0601_test")
    );
    assert_eq!(pick(&device("_TZE200_abcdefgh", "ts0601")), None);
    assert_eq!(pick(&device("_tze200_abcdefgh", "TS0601")), None);
    assert_eq!(
        pick(&device("Candeo", "C-RFZB-SM1")).as_deref(),
        Some("C-RFZB-SM1")
    );
    assert_eq!(pick(&device("Candeo", "c-rfzb-sm1")), None);
}

/// On demand, a mixed-case model-only definition lives in two shards (the
/// shard of its exact key and that of its lowercase key, #332): the keys of
/// a device with the exact model ID reach each of them, those of another
/// case the lowercase key's, and each shard reached alone resolves it (a
/// hub may have fetched either).
#[test]
fn mixed_case_model_records_resolve_from_each_of_their_shards() {
    let names = [
        "EFEKTA_eAir_Monitor",
        "TRADFRI signal repeater",
        "lumi.sensor_magnet.aq2",
        "SNZB-02D",
        "Motion Sensor-A",
        "ZG-102ZM",
        "eTRV0100",
        "TS0601",
        "button",
        "3AFE07010402100D",
    ];
    let items: Vec<zdefc::bank::Item> = names
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let src = format!(
                "zdef: 1\nid: test/m{i}\nrevision: 1\nvendor: Test\nmodel: M{i}\nmatch: [{{model: \"{n}\"}}]\n"
            );
            let c = zdefc::compile_str(&src, zdefc::Format::Yaml, &zdefc::Options::default())
                .unwrap_or_else(|e| panic!("{e:?}"));
            zdefc::bank::Item::new(&format!("m{i}"), c.cbor).unwrap()
        })
        .collect();
    let shards = zdefc::bank::build_shards(&items.iter().collect::<Vec<_>>())
        .unwrap()
        .0;
    let swap = |s: &str| -> String {
        s.chars()
            .map(|c| {
                if c.is_ascii_lowercase() {
                    c.to_ascii_uppercase()
                } else {
                    c.to_ascii_lowercase()
                }
            })
            .collect()
    };
    for (i, n) in names.iter().enumerate() {
        let id = format!("test/m{i}");
        let holding: Vec<u8> = shards
            .iter()
            .filter(|(_, b)| {
                zdef::bank::decode_shard(b).unwrap().iter().any(|r| {
                    zdef::codec::peek_summary(&r.definition, &Default::default())
                        .unwrap()
                        .id
                        .as_deref()
                        == Some(id.as_str())
                })
            })
            .map(|(n, _)| *n)
            .collect();
        let mixed =
            n.bytes().any(|b| b.is_ascii_uppercase()) && n.bytes().any(|b| b.is_ascii_lowercase());
        assert_eq!(
            holding.len() > 1,
            mixed && {
                let lower = n.to_ascii_lowercase();
                zdef::bank::shard_of(zdef::matching::IndexKey::Model(n).hash())
                    != zdef::bank::shard_of(zdef::matching::IndexKey::Model(&lower).hash())
            },
            "{n}: {holding:x?}"
        );
        for model in [
            n.to_string(),
            n.to_ascii_lowercase(),
            n.to_ascii_uppercase(),
            swap(n),
            format!("{n}\0\0"),
        ] {
            let fp = Fingerprint {
                manufacturer_name: Some("Test".into()),
                model_id: Some(model.clone()),
                ..Default::default()
            };
            let keys = fingerprint_keys(&fp);
            // The exact model ID reaches every shard of the record; another
            // case at least the shard of the lowercase key.
            let exact = zdef::matching::trim_name(&model) == *n;
            let reached: Vec<u8> = holding
                .iter()
                .copied()
                .filter(|s| keys.iter().any(|k| zdef::bank::shard_of(*k) == *s))
                .collect();
            assert!(
                if exact {
                    reached == holding
                } else {
                    !reached.is_empty()
                },
                "{model:?}: its keys name {reached:x?} of {holding:x?}"
            );
            for s in &reached {
                let one: BTreeMap<u8, Vec<u8>> = [(*s, shards[s].clone())].into();
                let r = resolve_with(&lookup(&one, &fp), &fp, HUB_FEATURES);
                assert_eq!(
                    r.def_model.as_deref(),
                    Some(format!("M{i}").as_str()),
                    "{model:?} from shard {s:02x} alone"
                );
            }
        }
    }
}
