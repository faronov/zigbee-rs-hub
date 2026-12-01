//! Definition data (`zdef`): catalog banks as the hub reads an upload
//! before and after its signature check (layout, header, COSE_Sign1, body
//! hash, string table, index, blocks inflated and their definitions
//! decoded), the catalog manifest, shards, the web tools bundle, and
//! single definitions in canonical CBOR as a user upload is loaded (the
//! bytecode verifier included) and adapted for the engine (`hub-devices`).
//! The first byte picks the reader. Nothing may panic.
#![no_main]

use hub_devices::model::LayerSource;
use libfuzzer_sys::fuzz_target;
use zdef::HubFeatures;
use zdef::bank::{self, BLOCK_MAX, Bank, MinizInflate};

fn bank(bytes: &[u8]) {
    let Ok(b) = Bank::parse(bytes) else {
        return;
    };
    let _ = bank::describe(&b.header);
    let _ = b.verify(&hub_app::catalog::trusted_keys());
    let _ = zdef::sign::parse_cose_sign1(b.signature);
    let mut inf = MinizInflate::default();
    let Ok(strings) = b.strings(&mut inf) else {
        return;
    };
    let mut buf = Box::new([0u8; BLOCK_MAX]);
    for i in 0..b.index_len().min(64) {
        let e = b.entry(i);
        let _ = b.lookup(e.key_hash).count();
        if let Ok(n) = b.inflate_block(&mut inf, e.block, &mut buf) {
            let _ = bank::block_slots(&buf[..n]);
            let _ = bank::block_slot(&buf[..n], e.slot);
        }
        let _ = b.load(&mut inf, &strings, &e, &mut buf);
    }
}

fn definition(bytes: &[u8]) {
    let hub = HubFeatures::v1();
    let _ = zdef::load(bytes, &hub);
    let _ = zdef::load_canonical(bytes, &hub);
    if let Ok(d) = zdef::decode(bytes) {
        let _ = d.encode();
    }
    let _ = hub_devices::zdef_adapter::load_cbor(bytes, LayerSource::User);
}

fuzz_target!(|data: &[u8]| {
    let Some((&sel, rest)) = data.split_first() else {
        return;
    };
    match sel % 5 {
        0 => bank(rest),
        1 => definition(rest),
        2 => {
            let _ = zdef::sign::Manifest::decode(rest);
            let _ = zdef::sign::Manifest::decode_summary(rest);
            let _ = zdef::sign::parse_cose_sign1(rest);
            let _ = hub_app::catalog::verify_manifest(rest);
        }
        3 => {
            if let Ok(recs) = bank::decode_shard(rest) {
                let _ = bank::encode_shard(&recs);
            }
        }
        _ => {
            if let Ok(b) = zdef::webtools::Bundle::parse(rest) {
                let _ = (b.len(), b.digest(), b.find("index.html"));
                for e in b.iter().take(64) {
                    let _ = e;
                }
            }
        }
    }
});
