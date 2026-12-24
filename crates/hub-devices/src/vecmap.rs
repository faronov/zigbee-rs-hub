//! Maps that cost less firmware code: [`VecMap`] and [`VecSet`] (crate
//! `hub-vecmap`), kept as vectors sorted by key with the `BTreeMap` and
//! `BTreeSet` API, in a fraction of the code of a B-tree instantiation.

pub use hub_vecmap::{VecMap, VecSet};
