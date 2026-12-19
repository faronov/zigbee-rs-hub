//! Catalog setup: the built-in example definitions, and the catalog
//! store in `hubdata` and its service opened at start.

use super::*;

/// The definition examples of the repository (`definitions/examples`, as
/// compiled by zdefc), until the catalog banks exist. Only in a build with
/// the `examples` feature (the images with PSRAM, the Linux hub): ~5.7 KB
/// of flash, ~90 KB decoded. Always in the crate's own tests.
#[cfg(any(test, feature = "examples"))]
pub fn builtin_catalog() -> MemoryCatalog {
    macro_rules! golden {
        ($($n:literal),*) => {
            [$((($n), &include_bytes!(concat!("../../../zdefc/tests/golden/", $n, ".cbor"))[..])),*]
        };
    }
    let mut cat = MemoryCatalog::default();
    for (name, cbor) in golden!(
        "aqara-rtcgq14lm-motion-p1",
        "efekta-co2-smart-monitor",
        "gp-diyruz-flowerx",
        "gp-efektalab-bgt1",
        "gp-enocean-ptm216z",
        "gp-zigbee-rs-sensor",
        "gp-zigbee-rs-switch",
        "innr-sp120",
        "philips-rwl022-dimmer",
        "philips-sml001-motion",
        "tuya-ts0601-th-sensor",
        "tuya-ts0601-trv-me167"
    ) {
        match hub_devices::zdef_adapter::load_cbor(cbor, hub_devices::model::LayerSource::Catalog) {
            Ok(d) => {
                cat.insert(d);
            }
            Err(e) => warn!("builtin catalog: {name}: {e:?}"),
        }
    }
    cat
}

/// The examples when the configuration asks for them
/// ([`AppConfig::builtin_catalog`]) and the build has them.
pub(super) fn examples(wanted: bool) -> MemoryCatalog {
    #[cfg(any(test, feature = "examples"))]
    if wanted {
        return builtin_catalog();
    }
    #[cfg(not(any(test, feature = "examples")))]
    if wanted {
        warn!("builtin catalog: not in this build (feature examples)");
    }
    MemoryCatalog::default()
}

/// The examples stand in on a store without an active bank; decoded only
/// then, after the store has opened, never next to a bank.
pub(super) fn stand_in(c: &mut StoreCatalog, examples: impl FnOnce() -> MemoryCatalog) {
    #[cfg(feature = "catalog-full")]
    if c.bank.is_some() {
        return;
    }
    c.builtin = examples();
}

/// The definitions catalog in `hubdata` (device-support 9). Clients upload
/// the signed release files; a hub with TLS (`fetch`) downloads them
/// itself as well.
pub struct CatalogSetup {
    /// `hubdata`.
    pub flash: SharedFlash,
    /// Signing keys trusted besides the built-in ones (raw Ed25519 public
    /// keys: private catalogs, tests).
    pub extra_keys: Vec<[u8; 32]>,
    /// The full catalog by default where the bank slots exist (boards with
    /// PSRAM, the Linux hub); otherwise on demand (`catalog::mode`).
    pub full_default: bool,
    /// The hub's own download (images with TLS; needs the feature
    /// `catalog-fetch`).
    pub fetch: Option<crate::catalog::FetchSetup>,
    /// Automatic updates allowed (default; feature `host-storage`): `false` keeps `auto_update` and
    /// `auto_fetch` off whatever the stored settings say, and
    /// `catalog/config` refuses to turn them on (the Linux hub's
    /// `catalog_updates`); updates by hand stay possible.
    #[cfg(feature = "host-storage")]
    pub automatic: bool,
    /// Erase the inactive bank slot once a new bank is active (the Linux
    /// hub: on a file system that compresses, the old bank's bytes would
    /// keep their space; feature `host-storage`).
    #[cfg(feature = "host-storage")]
    pub prune: bool,
    /// Tests: this hub's clock is never set (the process's clock state is
    /// shared with the other tests' hubs, which set it).
    #[cfg(test)]
    pub unsynced: bool,
}

impl CatalogSetup {
    /// `hubdata` in `flash`, the built-in keys, the full catalog by default
    /// where it fits, no download of its own.
    pub fn new(flash: SharedFlash) -> Self {
        Self {
            flash,
            extra_keys: Vec::new(),
            full_default: true,
            fetch: None,
            #[cfg(feature = "host-storage")]
            automatic: true,
            #[cfg(feature = "host-storage")]
            prune: false,
            #[cfg(test)]
            unsynced: false,
        }
    }
}

/// Opens the catalog store in `hubdata` and its service; else why not.
#[inline(never)]
pub(super) fn open_catalog(kv: &dyn KvStore, setup: CatalogSetup, web: SharedWeb) -> Result<(StoreCatalog, CatalogService), String> {
    let size = setup.flash.lock().unwrap().size();
    let Some(map) = hub_core::layout::HubdataMap::for_size(size) else {
        return Err(format!("hubdata of {size} B has no catalog areas"));
    };
    let opened = {
        let mut f = setup.flash.lock().unwrap();
        let mut keys = crate::catalog::trusted_keys();
        keys.extend(setup.extra_keys.iter().map(|k| zdef::sign::TrustedKey::new(*k)));
        CatalogStore::open(&mut **f, map, keys)
    };
    let (store, bank) = opened.map_err(|e| format!("store: {e}"))?;
    for w in &store.warnings {
        warn!("catalog: {w}");
    }
    #[cfg(feature = "catalog-full")]
    if let Some(c) = &store.active {
        info!("catalog: bank generation {} ({} definitions, key {})", c.generation, c.definitions, c.kid);
    }
    info!(
        "catalog: store open ({} KiB of hubdata, bank slots {} KiB, {} fetched definitions)",
        size / 1024,
        store.map.bank_a.size / 1024,
        store.local.defs().len()
    );
    let cfg = load_config(kv::get(kv, CONFIG_KEY));
    let state = load_state(kv::get(kv, crate::catalog::state::KEY));
    let profile = crate::catalog::mode::Profile { slot_size: map.bank_a.size, full_default: setup.full_default, self_fetch: false };
    #[cfg(feature = "catalog-full")]
    let cat = StoreCatalog { bank, fetched: store.local.catalog(), ..Default::default() };
    #[cfg(not(feature = "catalog-full"))]
    let cat = {
        if let Some(b) = bank {
            match b {}
        }
        StoreCatalog { fetched: store.local.catalog(), ..Default::default() }
    };
    #[cfg(test)]
    let unsynced = setup.unsynced;
    #[cfg(feature = "host-storage")]
    let (automatic, prune) = (setup.automatic, setup.prune);
    #[allow(unused_mut)]
    let mut svc = CatalogService::new(setup.flash, store, cfg, web, profile, state, setup.fetch);
    #[cfg(feature = "host-storage")]
    {
        if !automatic {
            info!("catalog: automatic updates off (the hub's configuration)");
            svc.turn_off_automatic();
        }
        svc.prune = prune;
    }
    #[cfg(test)]
    {
        svc.unsynced = unsynced;
    }
    Ok((cat, svc))
}

#[cfg(all(test, feature = "catalog-full"))]
mod stand_in_tests {
    use hub_devices::bankcat::BankCatalog;
    use hub_devices::held::Held;

    use super::*;

    fn bank() -> BankCatalog {
        let cbor = include_bytes!("../../../zdefc/tests/golden/innr-sp120.cbor").to_vec();
        let item = zdefc::bank::Item::new("innr-sp120", cbor).unwrap();
        let b = zdefc::bank::build_bank(&[&item], &zdefc::bank::BankParams::default()).unwrap();
        BankCatalog::open(Held::from(b.bytes), || Box::new(zdef::bank::MinizInflate::new())).unwrap()
    }

    #[test]
    fn the_examples_are_decoded_only_without_a_bank() {
        let mut with_bank = StoreCatalog { bank: Some(bank()), ..Default::default() };
        stand_in(&mut with_bank, || panic!("examples decoded next to a bank"));
        assert!(with_bank.builtin.all().is_empty());

        let mut without = StoreCatalog::default();
        stand_in(&mut without, builtin_catalog);
        assert_eq!(without.builtin.all().len(), 12);
    }
}
