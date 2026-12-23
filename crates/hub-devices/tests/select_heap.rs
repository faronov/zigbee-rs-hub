//! The heap a device's resolution takes to choose its definition and merge
//! it: the candidates are ranked from their heads one at a time and only
//! the chosen one is decoded, taken apart as it is converted
//! (`Catalog::best`), against every candidate decoded whole and copied
//! (`best_match` over `Catalog::candidates`).
//!
//! Counted with this binary's own allocator on the test's thread (64-bit:
//! pointers and `usize` take twice the classic ESP32's bytes).

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;

use hub_devices::bankcat::{Fetched, FetchedCatalog};
use hub_devices::fingerprint::{EndpointFp, Fingerprint};
use hub_devices::held::Held;
use hub_devices::model::{Definition, LayerSource};
use hub_devices::resolve::{Catalog, HUB_FEATURES, MemoryCatalog, ResolveInput, resolve};
use hub_devices::zdef_adapter::load_to_resolve;

struct Counting;

thread_local! {
    static LIVE: Cell<isize> = const { Cell::new(0) };
    static PEAK: Cell<isize> = const { Cell::new(0) };
}

fn count(n: isize) {
    let _ = LIVE.try_with(|l| {
        l.set(l.get() + n);
        let _ = PEAK.try_with(|p| p.set(p.get().max(l.get())));
    });
}

// SAFETY: the system allocator's, counted.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        count(l.size() as isize);
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        count(-(l.size() as isize));
        unsafe { System.dealloc(p, l) }
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

/// The most heap `f` held above what was live before it, and what it left.
fn heap<R>(f: impl FnOnce() -> R) -> (isize, isize) {
    let start = LIVE.with(Cell::get);
    PEAK.with(|p| p.set(start));
    let r = f();
    let (peak, left) = (PEAK.with(Cell::get) - start, LIVE.with(Cell::get) - start);
    drop(r);
    (peak, left)
}

/// A catalog without its own `best`: every candidate decoded.
struct Whole<'a>(&'a FetchedCatalog);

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

/// `files` compiled and stored with all their keys.
fn catalog(files: &[&str]) -> FetchedCatalog {
    let root = env!("CARGO_MANIFEST_DIR");
    let items: Vec<_> = files
        .iter()
        .map(|f| {
            let src = std::fs::read_to_string(format!("{root}/{f}")).unwrap();
            let c =
                zdefc::compile_str(&src, zdefc::Format::Yaml, &zdefc::Options::default()).unwrap();
            zdefc::bank::Item::new(f, c.cbor).unwrap()
        })
        .collect();
    let mut defs: std::collections::BTreeMap<Vec<u8>, Vec<u64>> = Default::default();
    let shards = zdefc::bank::build_shards(&items.iter().collect::<Vec<_>>()).unwrap();
    for s in shards.0.values() {
        for r in zdef::bank::decode_shard(s).unwrap() {
            defs.entry(r.definition).or_default().extend(r.key_hashes);
        }
    }
    FetchedCatalog {
        defs: defs
            .into_iter()
            .map(|(cbor, keys)| Fetched {
                keys,
                cbor: Held::from(cbor),
            })
            .collect(),
    }
}

fn device(manufacturer: &str, model: &str, app: u32, clusters: &[u16]) -> Fingerprint {
    Fingerprint {
        manufacturer_name: Some(manufacturer.into()),
        model_id: Some(model.into()),
        app_version: Some(app),
        endpoints: vec![EndpointFp {
            ep: 1,
            profile: 0x0104,
            device_id: 0x51,
            in_clusters: clusters.to_vec(),
            out_clusters: vec![],
        }],
        ..Default::default()
    }
}

/// Peak and rest of a resolution over `cat`.
fn resolution(cat: &dyn Catalog, fp: &Fingerprint) -> (isize, isize) {
    let user = MemoryCatalog::default();
    heap(|| {
        let r = resolve(&ResolveInput {
            fp,
            generic: &|_| Vec::new(),
            catalog: cat,
            user: &user,
            self_description: None,
            pinned: None,
            features: HUB_FEATURES,
        });
        assert!(r.layers.len() > 1, "no definition: {:?}", r.diagnostics);
        r
    })
}

#[test]
fn a_resolution_holds_one_definition_once() {
    let plugs = catalog(&[
        "tests/fixtures/ts011f/ts011f_plug_1.yaml",
        "tests/fixtures/ts011f/ts011f_plug_2.yaml",
        "tests/fixtures/ts011f/ts011f_plug_3.yaml",
        "tests/fixtures/ts011f/ts011f_3_gang.yaml",
    ]);
    let switch = catalog(&["../hub-app/tests/lite_retained/aqara-wxkg11lm.yaml"]);
    let valve = catalog(&["../hub-app/tests/lite_retained/tuya-ts0601-thermostat-3.yaml"]);
    let cases = [
        (
            "a plug, 2 candidates",
            &plugs,
            device(
                "_TZ3000_gjnozsaz",
                "TS011F",
                69,
                &[0, 3, 4, 5, 6, 0x0702, 0x0B04],
            ),
            2,
            // Percent of the old peaks at most: the choice, the resolution.
            (55, 70),
        ),
        (
            "a radiator valve, 1 candidate",
            &valve,
            device("_TZE200_bvu2wnxz", "TS0601", 77, &[0, 4, 5, 0xEF00]),
            1,
            (90, 90),
        ),
        (
            "a switch, 1 candidate",
            &switch,
            device("LUMI", "lumi.remote.b1acn01", 77, &[0, 3, 0x12, 6]),
            1,
            (100, 100),
        ),
    ];
    for (name, cat, fp, candidates, (of_choice, of_all)) in cases {
        assert_eq!(cat.candidates(&fp).len(), candidates, "{name}");
        // Once before: what is made once per process is not counted.
        resolution(cat, &fp);
        resolution(&Whole(cat), &fp);
        let (choice, _) = heap(|| cat.best(&fp, HUB_FEATURES, &mut Vec::new()));
        let (all, _) = heap(|| Whole(cat).best(&fp, HUB_FEATURES, &mut Vec::new()));
        let (new, left) = resolution(cat, &fp);
        let (old, old_left) = resolution(&Whole(cat), &fp);
        println!(
            "{name}: choosing {choice} B at its peak (every candidate decoded: {all} B); the resolution {new} B ({old} B), {left} B of it kept ({old_left} B)"
        );
        assert!(
            choice * 100 <= all * of_choice,
            "{name}: {choice} of {all} B"
        );
        assert!(new * 100 <= old * of_all, "{name}: {new} of {old} B");
        assert!(
            left <= old_left,
            "{name}: {left} B kept, {old_left} B before"
        );
    }
}

/// The devices keep the entities moved out of a decoded definition: no
/// more heap than a copy of them takes.
#[test]
fn entities_decoded_to_be_resolved_hold_no_spare_room() {
    let root = env!("CARGO_MANIFEST_DIR");
    let mut n = 0;
    for dir in ["../../definitions/examples", "tests/fixtures/ts011f"] {
        for e in std::fs::read_dir(format!("{root}/{dir}")).unwrap() {
            let p = e.unwrap().path();
            let src = std::fs::read_to_string(&p).unwrap();
            let c =
                zdefc::compile_str(&src, zdefc::Format::Yaml, &zdefc::Options::default()).unwrap();
            let Ok(mut d) = load_to_resolve(&c.cbor, LayerSource::Fetched) else {
                continue;
            };
            let moved = std::mem::take(&mut d.entities);
            let (_, copy) = heap(|| moved.clone());
            let before = LIVE.with(Cell::get);
            // Shared with the definition's other expressions: not freed.
            let keep = moved.clone();
            drop(moved);
            let held = before - (LIVE.with(Cell::get) - copy);
            assert!(held <= copy, "{}: {held} B, a copy {copy} B", p.display());
            n += keep.len();
        }
    }
    assert!(n > 50, "{n} entities");
}

/// The stored definitions are listed (the web page's search) and looked up
/// without all of them decoded at once: a hub without PSRAM ran out of
/// memory listing the six of its 24 devices.
#[test]
fn stored_definitions_are_listed_without_decoding_them() {
    use hub_devices::bankcat::StoreCatalog;
    use hub_devices::resolve::list_defs;
    let cat = StoreCatalog {
        fetched: catalog(&[
            "tests/fixtures/ts011f/ts011f_plug_1.yaml",
            "tests/fixtures/ts011f/ts011f_plug_2.yaml",
            "tests/fixtures/ts011f/ts011f_plug_3.yaml",
            "tests/fixtures/ts011f/ts011f_3_gang.yaml",
            "../hub-app/tests/lite_retained/aqara-wxkg11lm.yaml",
            "../hub-app/tests/lite_retained/tuya-ts0601-thermostat-3.yaml",
        ]),
        ..Default::default()
    };
    let all = cat.all();
    let (whole, _) = heap(|| cat.all());
    let find = all[4].content_hash.clone();
    for (offset, limit, query) in [
        (0, 200, None),
        (0, 2, None),
        (3, 2, None),
        (0, 30, Some("ts011F")),
        (1, 1, Some("ts011F")),
        (0, 30, Some("nothing")),
        (9, 30, None),
    ] {
        let want = list_defs(&all, offset, limit, query);
        assert_eq!(
            cat.list(offset, limit, query),
            want,
            "{offset} {limit} {query:?}"
        );
        let (peak, _) = heap(|| cat.list(offset, limit, query));
        assert!(peak < 4096, "{offset} {limit} {query:?}: {peak} B");
    }
    let (one, _) = heap(|| {
        let d = cat.find(&|d| d.content_hash == find).unwrap();
        assert_eq!(d.id, all[4].id);
    });
    println!("6 definitions: all decoded {whole} B, one looked up {one} B");
    assert!(one * 2 < whole, "{one} of {whole}");
}
