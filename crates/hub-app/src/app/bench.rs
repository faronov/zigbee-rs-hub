//! The retained-heap benchmark's breakdown (feature `mem-bench`, tests
//! only: `tests/lite_retained.rs`, docs/lite-edition.md "Retained RAM per
//! device"). On the app thread, what the app holds is taken apart one kind
//! at a time and the bytes each cut frees are counted with the caller's
//! allocator counter: the app is of no further use afterwards (shut it
//! down).

use std::sync::Arc;

use hub_devices::device::Device;
use hub_devices::hub::Dispatch;
use hub_devices::model::EntityDef;
use hub_devices::resolve::Resolution;
use hub_store::Kv;

use super::Runner;

/// The live heap bytes the caller counts (its global allocator's).
pub type Live = fn() -> isize;

/// How a kind of retained memory grows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Growth {
    /// With every device.
    PerDevice,
    /// A budget or cache the hub fills up to its size, whatever its
    /// devices.
    Budget,
    /// Kept once for the devices of a model.
    Shared,
}

/// What the benchmark asks of the app thread.
pub(super) enum Op {
    Flush,
    Breakdown(Live),
}

/// One kind of retained memory and the bytes its cut freed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub name: &'static str,
    pub bytes: isize,
    pub growth: Growth,
}

/// What [`App::retained_breakdown`](crate::App::retained_breakdown) found.
#[derive(Debug, Clone, Default)]
pub struct Breakdown {
    pub devices: usize,
    pub entities: usize,
    pub endpoints: usize,
    /// Entity definitions the devices share (distinct ones).
    pub definitions: usize,
    /// The host store's keys by prefix (up to the first `/`): count.
    pub keys: Vec<(String, usize)>,
    pub parts: Vec<Part>,
}

/// Bytes of one entry of the host store's key index (its `VecMap` slot).
const INDEX_SLOT: usize = std::mem::size_of::<(hub_store::KvKey, hub_store::KvEntry)>();

pub(super) fn breakdown(r: &mut Runner, live: Live) -> Breakdown {
    let ids: Vec<String> = r.engine.devices().map(|d| d.id.clone()).collect();
    let mut out = Breakdown { devices: ids.len(), ..Breakdown::default() };
    // The definitions and resolutions the devices share, held here until
    // the devices are gone: their bytes are counted once, at the end.
    let mut defs: Vec<Arc<EntityDef>> = Vec::new();
    let mut resolutions: Vec<(Arc<Resolution>, Dispatch)> = Vec::new();
    for d in r.engine.devices() {
        out.entities += d.entities.len();
        out.endpoints += d.ident().eps().count();
        defs.extend(d.entities.iter().map(|e| e.r.def.clone()));
        resolutions.push((d.resolution.clone(), d.dispatch.clone()));
    }
    let mut distinct: Vec<&Arc<EntityDef>> = Vec::new();
    for d in &defs {
        if !distinct.iter().any(|x| Arc::ptr_eq(x, d)) {
            distinct.push(d);
        }
    }
    out.definitions = distinct.len();
    drop(distinct);
    // The holders' own vectors, freed with what they hold.
    let defs_holder = (defs.capacity() * std::mem::size_of::<Arc<EntityDef>>()) as isize;
    let resolutions_holder = (resolutions.capacity() * std::mem::size_of::<(Arc<Resolution>, Dispatch)>()) as isize;
    let (mut defs, mut resolutions) = (Some(defs), Some(resolutions));

    let parts = &mut out.parts;
    let mut cut = |name: &'static str, growth: Growth, r: &mut Runner, f: &mut dyn FnMut(&mut Runner)| {
        let before = live();
        f(r);
        parts.push(Part { name, bytes: before - live(), growth });
    };
    let each = |r: &mut Runner, f: &dyn Fn(&mut Device)| {
        for id in &ids {
            if let Some(d) = r.engine.device_mut(id) {
                f(d);
            }
        }
    };

    #[cfg(feature = "cold-data")]
    cut("interview knowledge cache", Growth::Budget, r, &mut |r| {
        r.engine.cfg.cold_cache = Some(0);
        r.engine.trim_cold();
    });
    cut("diagnostic frames", Growth::Budget, r, &mut |r| each(r, &|d| d.diag.frames = Default::default()));
    cut("configure results", Growth::PerDevice, r, &mut |r| {
        each(r, &|d| {
            d.diag.configure = Default::default();
            d.configure = Default::default();
        })
    });
    cut("diagnostic counters", Growth::PerDevice, r, &mut |r| each(r, &|d| d.diag = Default::default()));
    cut("attribute cache", Growth::PerDevice, r, &mut |r| each(r, &|d| d.attrs = Default::default()));
    cut("entity states", Growth::PerDevice, r, &mut |r| {
        each(r, &|d| {
            for e in &mut d.entities {
                e.state = Default::default();
            }
        })
    });
    cut("entities", Growth::PerDevice, r, &mut |r| each(r, &|d| d.entities = Vec::new()));
    cut("resolution, dispatch", Growth::PerDevice, r, &mut |r| {
        each(r, &|d| {
            d.dispatch = Default::default();
            d.resolution = Resolution::none();
        })
    });
    cut("device cold data", Growth::PerDevice, r, &mut |r| each(r, &|d| d.cold = Default::default()));
    cut("queues", Growth::PerDevice, r, &mut |r| each(r, &|d| d.wait = Default::default()));
    // A default `Know` (cold-data) holds an empty knowledge box: not the
    // device's, added back below.
    cut("identity, endpoints", Growth::PerDevice, r, &mut |r| each(r, &|d| d.know = Default::default()));
    #[cfg(feature = "cold-data")]
    let empty_know = (ids.len() * std::mem::size_of::<hub_devices::know::Knowledge>()) as isize;
    #[cfg(not(feature = "cold-data"))]
    let empty_know = 0;
    cut("other device fields", Growth::PerDevice, r, &mut |r| {
        each(r, &|d| {
            d.user_name = None;
            d.refused_checked = Vec::new();
            d.gp = None;
            d.fp_hash = None;
        })
    });
    cut("health history", Growth::PerDevice, r, &mut |r| r.admin.health.lock().unwrap().clear());
    cut("passive routes", Growth::PerDevice, r, &mut |r| r.admin.paths.lock().unwrap().clear());
    cut("registry, last values", Growth::PerDevice, r, &mut |r| {
        r.registry = Default::default();
        r.last = Default::default();
    });
    // The index entries of the devices' records (`dev/`, `st/`): the
    // keys' and values' heap freed by deleting them, and their slots in
    // the index (not freed: its vector keeps its capacity).
    let mut keys: Vec<(String, usize)> = Vec::new();
    let mut removed = 0usize;
    cut("journal index", Growth::PerDevice, r, &mut |r| {
        r.records.with_kv(&mut |kv: &mut dyn Kv| {
            for k in kv.keys("") {
                let p = k.split_once('/').map_or(k.as_str(), |(p, _)| p);
                match keys.iter_mut().find(|(q, _)| q == p) {
                    Some((_, n)) => *n += 1,
                    None => keys.push((p.to_string(), 1)),
                }
            }
            for p in ["dev/", "st/"] {
                for k in kv.keys(p) {
                    if kv.delete(&k).is_ok() {
                        removed += 1;
                    }
                }
            }
        })
    });
    let index_slots = (removed * INDEX_SLOT) as isize;
    cut("device shell", Growth::PerDevice, r, &mut |r| {
        for id in &ids {
            r.engine.forget_device(id);
        }
        drop(r.engine.drain_events());
    });
    // The resolutions (with the decoded definitions their layers hold) and
    // dispatch tables, then the interned entity definitions.
    cut("shared resolutions", Growth::Shared, r, &mut |_| drop(resolutions.take()));
    cut("shared entity definitions", Growth::Shared, r, &mut |r| {
        drop(defs.take());
        // The interned definitions no entity uses any more go.
        r.engine.forget_device("");
        drop(r.engine.drain_events());
    });
    for p in out.parts.iter_mut() {
        match p.name {
            "journal index" => p.bytes += index_slots,
            "identity, endpoints" => p.bytes += empty_know,
            "shared resolutions" => p.bytes -= resolutions_holder,
            "shared entity definitions" => p.bytes -= defs_holder,
            _ => {}
        }
    }
    out.keys = keys;
    out
}
