//! Catalog over a signed bank read in place (spec 9.1; feature `bank`): the
//! hub memory-maps the active bank from `hubdata` and looks definitions up
//! by the index keys of a fingerprint; only the block buffer, the inflater
//! and the chosen definition decoded take heap (format 2 banks keep their
//! string table in flash as well): a resolution ranks the candidates from
//! their heads, one at a time ([`Catalog::best`]). The bank and the fetched
//! definitions are [`Held`] bytes: they stay as they are while read.
//!
//! Fetched definitions (9.2, 9.3) are a [`FetchedCatalog`]: standalone CBOR
//! with their index keys, decoded when a fingerprint asks for them.
//! [`StoreCatalog`] combines both; resolution sees one catalog (9.5: "catalog
//! bank = fetched cache").

#[cfg(feature = "bank")]
use std::collections::BTreeSet;
use std::sync::Arc;

use serde_json::Value as J;
#[cfg(feature = "bank")]
use zdef::bank::{BLOCK_MAX, Bank, BankError, IndexEntry, Inflate, Strings};
use zdef::codec::{DecodeOptions, decode_head, peek_summary};
use zdef::matching::{Identity, lookup_hashes};

use crate::fingerprint::Fingerprint;
use crate::held::Held;
use crate::model::{Definition, LayerSource};
use crate::resolve::{Catalog, DefSummary, best_match, missing_features, skip_unsupported};
#[cfg(feature = "bank")]
use crate::zdef_adapter::adapt;
use crate::zdef_adapter::{
    adapt_to_resolve, load_to_resolve, zdef_fingerprint, zdef_gp_fingerprint, zdef_score,
};

/// A JSON object from `{"key": expression, …}` through `Value::from`:
/// much less code than `crate::json!`, which serializes every value
/// through serde (kilobytes of flash on the S3).
macro_rules! obj {
    ({ $($k:literal : $v:expr),* $(,)? }) => {{
        #[allow(unused_mut)]
        let mut m = serde_json::Map::new();
        $( m.insert(String::from($k), serde_json::Value::from($v)); )*
        serde_json::Value::Object(m)
    }};
}

/// Index-key hashes of a device (spec 9.1 "Lookup").
pub fn fingerprint_keys(fp: &Fingerprint) -> Vec<u64> {
    match &fp.gp {
        Some(g) => lookup_hashes(Identity::Gp(&zdef_gp_fingerprint(g))),
        None => lookup_hashes(Identity::Zigbee(&zdef_fingerprint(fp))),
    }
}

/// The features [`Definition::used_features`] finds in the entities and the
/// sections [`decode_head`] skips.
const UNREAD_FEATURES: &[&str] = &[
    "expr-v1",
    "tuya",
    "gp",
    "struct.zcl_tagged",
    "codec.tuya_schedule_day",
    "codec.tuya_schedule_week",
    "codec.bcd_time",
    "codec.hhmm",
    "codec.ascii",
    "codec.utf16be_hex",
    "codec.bitmap_flags",
];

/// Where a matching definition is read from.
enum At {
    /// Held decoded (built in).
    Held(Arc<Definition>),
    #[cfg(feature = "bank")]
    Bank(BankLocation),
    /// Index in [`FetchedCatalog::defs`].
    Fetched(usize),
}

/// The order of matching definitions (3.3): score, priority, source,
/// revision.
type Rank = (u32, i32, LayerSource, u32);

/// A matching definition, known from its head ([`decode_head`]).
struct Match {
    rank: Rank,
    at: At,
    /// Needs a feature this hub lacks, or may (its head does not tell).
    lacks: bool,
}

/// The [`Match`] of the definition `item`, `None` when it does not match
/// `fp` or cannot be decoded.
#[inline(never)]
fn rank(
    item: &[u8],
    opts: &DecodeOptions<'_>,
    source: LayerSource,
    at: At,
    fp: &Fingerprint,
    features: &[&str],
) -> Option<Match> {
    let head = decode_head(item, opts).ok()?;
    let score = zdef_score(&head, fp)?;
    let d = adapt_to_resolve(head, source, None).ok()?;
    Some(Match {
        rank: (score, d.priority, source, d.revision),
        at,
        lacks: !heads_suffice(features) || !missing_features(&d, features).is_empty(),
    })
}

/// The catalogs of a choice.
struct Sources<'a> {
    #[cfg(feature = "bank")]
    bank: Option<&'a BankCatalog>,
    fetched: Option<&'a FetchedCatalog>,
}

impl Sources<'_> {
    /// The definition at `at` decoded to be resolved.
    #[inline(never)]
    fn load(&self, at: &At) -> Option<Arc<Definition>> {
        let d = match at {
            At::Held(d) => return Some(d.clone()),
            #[cfg(feature = "bank")]
            At::Bank(loc) => self.bank?.load_with(*loc, false).ok()?,
            At::Fetched(i) => {
                load_to_resolve(&self.fetched?.defs.get(*i)?.cbor, LayerSource::Fetched).ok()?
            }
        };
        Some(Arc::new(d))
    }
}

/// [`best_match`] over a bank's and the fetched definitions and `held`
/// ones, decoding whole only the one chosen (the next best when it is
/// corrupt) and those refused for a missing feature, one at a time.
#[inline(never)]
fn choose(
    held: Vec<Arc<Definition>>,
    sources: Sources<'_>,
    fp: &Fingerprint,
    features: &[&str],
    skipped: &mut Vec<String>,
) -> Option<(Arc<Definition>, u32)> {
    let mut found: Vec<Match> = Vec::new();
    if let Some((d, score)) = best_match(held, fp, features, skipped) {
        found.push(Match {
            rank: (score, d.priority, d.source, d.revision),
            at: At::Held(d),
            lacks: false,
        });
    }
    #[cfg(feature = "bank")]
    if let Some(b) = sources.bank {
        b.matches(fp, features, &mut found);
    }
    if let Some(f) = sources.fetched {
        f.matches(fp, features, &mut found);
    }
    // Named in the candidates' order, and only when it does decode.
    found.retain(|m| {
        !m.lacks
            || sources
                .load(&m.at)
                .is_some_and(|d| !skip_unsupported(&d, features, skipped))
    });
    while !found.is_empty() {
        // The first of equals.
        let mut best = 0;
        for i in 1..found.len() {
            if found[i].rank > found[best].rank {
                best = i;
            }
        }
        let m = found.remove(best);
        if let Some(d) = sources.load(&m.at) {
            return Some((d, m.rank.0));
        }
    }
    None
}

/// Whether the heads tell all that `features` decides: no feature they do
/// not show is missing.
fn heads_suffice(features: &[&str]) -> bool {
    UNREAD_FEATURES.iter().all(|f| features.contains(f))
}

#[cfg(feature = "bank")]
/// Where a catalog definition comes from (API: which bank, which slot).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BankLocation {
    /// Block number.
    pub block: u16,
    /// Slot in the block.
    pub slot: u8,
}

#[cfg(feature = "bank")]
/// Makes an inflater (ROM `tinfl` on the S3, `miniz_oxide` elsewhere).
pub type InflaterFactory = fn() -> Box<dyn Inflate + Send>;

#[cfg(feature = "bank")]
/// The working set of one lookup: inflater state and block buffer, ~15 KB
/// that exist only while a lookup runs (no PSRAM on the dev board).
struct Work {
    inflate: Box<dyn Inflate + Send>,
    buf: Box<[u8; BLOCK_MAX]>,
}

#[cfg(feature = "bank")]
/// A catalog over a bank in memory-mapped flash (or any held bytes).
pub struct BankCatalog {
    // Borrow from `bytes` (declared before it: dropped first). Their
    // `'static` never leaves this struct: [`Self::bank`] hands out
    // `&self`'s lifetime.
    bank: Bank<'static>,
    strings: Strings<'static>,
    inflater: InflaterFactory,
    bytes: Held,
}

#[cfg(feature = "bank")]
fn bank_err(e: BankError) -> String {
    format!("{e:?}")
}

#[cfg(feature = "bank")]
impl BankCatalog {
    /// Opens a bank (layout checks; the signature is the store's job, done
    /// once when the bank is installed and at boot).
    pub fn open(bytes: Held, inflater: InflaterFactory) -> Result<Self, String> {
        // SAFETY: `bytes` keeps its memory readable and unchanged while it
        // lives (`Held`), and the memory does not move with it; it is kept
        // in `self` after the bank and the strings that borrow it, which
        // are only handed out for `&self`'s lifetime.
        let b: &'static [u8] = unsafe { &*(&*bytes as *const [u8]) };
        let bank = Bank::parse(b).map_err(bank_err)?;
        let strings = bank.strings(inflater().as_mut()).map_err(bank_err)?;
        Ok(Self {
            bank,
            strings,
            inflater,
            bytes,
        })
    }

    fn work(&self) -> Work {
        Work {
            inflate: (self.inflater)(),
            buf: Box::new([0; BLOCK_MAX]),
        }
    }

    /// The bank.
    pub fn bank(&self) -> &Bank<'_> {
        &self.bank
    }

    /// The bank's bytes.
    pub fn bytes(&self) -> &Held {
        &self.bytes
    }

    /// Heap the open catalog holds between lookups (the string table of a
    /// format 1 bank; format 2: none).
    pub fn ram_bytes(&self) -> usize {
        self.strings.ram_bytes()
    }

    /// Decodes the definition in `(block, slot)`.
    pub fn load_at(&self, loc: BankLocation) -> Result<Definition, String> {
        self.load_with(loc, true)
    }

    /// [`Self::load_at`]; without `keep` only to be resolved
    /// ([`adapt_to_resolve`]).
    fn load_with(&self, loc: BankLocation, keep: bool) -> Result<Definition, String> {
        let e = IndexEntry {
            key_hash: 0,
            block: loc.block,
            slot: loc.slot,
            flags: 0,
        };
        let zd = {
            let Work {
                mut inflate,
                mut buf,
            } = self.work();
            self.bank
                .load(inflate.as_mut(), &self.strings, &e, &mut buf)
                .map_err(bank_err)?
        };
        let hash = zd
            .encode()
            .ok()
            .map(|b| zdef::ContentHash::of(&b).to_string());
        let adapt = if keep { adapt } else { adapt_to_resolve };
        let mut d = adapt(zd, LayerSource::Catalog, hash).map_err(|e| e.0)?;
        d.source = LayerSource::Catalog;
        Ok(d)
    }

    /// Calls `f(location, item bytes)` for every definition, block by block.
    pub fn for_each(&self, mut f: impl FnMut(BankLocation, &[u8]) -> bool) -> Result<(), String> {
        let Work {
            mut inflate,
            mut buf,
        } = self.work();
        for b in 0..self.bank.header.blocks {
            let n = self
                .bank
                .inflate_block(inflate.as_mut(), b, &mut buf)
                .map_err(bank_err)?;
            let slots = zdef::bank::block_slots(&buf[..n]).map_err(bank_err)?;
            for s in 0..slots {
                let item = zdef::bank::block_slot(&buf[..n], s as u8).map_err(bank_err)?;
                if !f(
                    BankLocation {
                        block: b,
                        slot: s as u8,
                    },
                    item,
                ) {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    /// Location of a definition by `id` (a scan of every block, reading only
    /// the identity fields).
    pub fn locate(&self, id: &str) -> Option<BankLocation> {
        let mut found = None;
        let opts = DecodeOptions {
            strings: Some(&self.strings),
        };
        let _ = self.for_each(|loc, item| {
            if peek_summary(item, &opts).is_ok_and(|s| s.id.as_deref() == Some(id)) {
                found = Some(loc);
                return false;
            }
            true
        });
        found
    }

    /// Index entries of a fingerprint, unique by location.
    pub fn locations(&self, fp: &Fingerprint) -> Vec<BankLocation> {
        let mut seen = BTreeSet::new();
        for h in fingerprint_keys(fp) {
            for e in self.bank.lookup(h) {
                seen.insert((e.block, e.slot));
            }
        }
        seen.into_iter()
            .map(|(block, slot)| BankLocation { block, slot })
            .collect()
    }

    /// The definitions that match `fp`, in the order of
    /// [`Catalog::candidates`]; each block is inflated once.
    fn matches(&self, fp: &Fingerprint, features: &[&str], out: &mut Vec<Match>) {
        let locs = self.locations(fp);
        if locs.is_empty() {
            return;
        }
        let opts = DecodeOptions {
            strings: Some(&self.strings),
        };
        let Work {
            mut inflate,
            mut buf,
        } = self.work();
        let mut block = None;
        for loc in locs {
            if block.map(|(b, _)| b) != Some(loc.block) {
                let n = self
                    .bank
                    .inflate_block(inflate.as_mut(), loc.block, &mut buf)
                    .unwrap_or(0);
                block = Some((loc.block, n));
            }
            let n = block.map_or(0, |(_, n)| n);
            if let Ok(item) = zdef::bank::block_slot(&buf[..n], loc.slot) {
                out.extend(rank(
                    item,
                    &opts,
                    LayerSource::Catalog,
                    At::Bank(loc),
                    fp,
                    features,
                ));
            }
        }
    }

    /// Definition `id` as a device of `fp` finds it: its standalone CBOR
    /// and the index keys of `fp` that lead to it (what a fetched
    /// definition is stored with, spec 9.2), for keeping it when the bank
    /// goes (the catalog on demand).
    pub fn export(&self, fp: &Fingerprint, id: &str) -> Option<(Vec<u64>, Vec<u8>)> {
        // Locations looked at: whether they hold `id`.
        let mut seen: Vec<(BankLocation, bool)> = Vec::new();
        let mut cbor = None;
        let mut keys = Vec::new();
        for h in fingerprint_keys(fp) {
            for e in self.bank.lookup(h) {
                let loc = BankLocation {
                    block: e.block,
                    slot: e.slot,
                };
                let hit = match seen.iter().find(|(l, _)| *l == loc) {
                    Some((_, hit)) => *hit,
                    None => {
                        let Work {
                            mut inflate,
                            mut buf,
                        } = self.work();
                        let zd = self
                            .bank
                            .load(inflate.as_mut(), &self.strings, &e, &mut buf)
                            .ok()
                            .filter(|zd| zd.id.as_deref() == Some(id));
                        if cbor.is_none() {
                            cbor = zd.as_ref().and_then(|zd| zd.encode().ok());
                        }
                        seen.push((loc, zd.is_some()));
                        zd.is_some()
                    }
                };
                if hit && !keys.contains(&h) {
                    keys.push(h);
                }
            }
        }
        // An insertion sort (a definition's keys: a few dozen): core's
        // quicksort recurses on the app thread's stack.
        zdef::small_sort::sort_by_key(&mut keys, |k| *k);
        Some((keys, cbor?))
    }

    /// Bank facts for `catalog/status`.
    pub fn status(&self) -> J {
        let h = &self.bank.header;
        obj!({
            "format": h.format,
            "definitions": h.definitions,
            "index_keys": h.keys,
            "ram_bytes": self.ram_bytes(),
        })
    }
}

#[cfg(feature = "bank")]
impl Catalog for BankCatalog {
    fn candidates(&self, fp: &Fingerprint) -> Vec<Arc<Definition>> {
        self.locations(fp)
            .into_iter()
            .filter_map(|loc| self.load_at(loc).ok())
            .map(Arc::new)
            .collect()
    }

    fn best(
        &self,
        fp: &Fingerprint,
        features: &[&str],
        skipped: &mut Vec<String>,
    ) -> Option<(Arc<Definition>, u32)> {
        let sources = Sources {
            bank: Some(self),
            fetched: None,
        };
        choose(Vec::new(), sources, fp, features, skipped)
    }

    fn get(&self, id: &str) -> Option<Arc<Definition>> {
        self.load_at(self.locate(id)?).ok().map(Arc::new)
    }

    fn all(&self) -> Vec<Arc<Definition>> {
        // Thousands of definitions: never decoded all at once (see `list`).
        Vec::new()
    }

    fn list(&self, offset: usize, limit: usize, query: Option<&str>) -> (usize, Vec<DefSummary>) {
        let opts = DecodeOptions {
            strings: Some(&self.strings),
        };
        let mut page = Page::new(offset, limit, query, LayerSource::Catalog);
        let _ = self.for_each(|_, item| {
            page.see(item, &opts);
            true
        });
        (page.total, page.out)
    }

    fn status(&self) -> J {
        BankCatalog::status(self)
    }
}

/// One fetched definition: standalone CBOR (as published in the shard) and
/// the index-key hashes it was stored under.
#[derive(Debug, Clone)]
pub struct Fetched {
    /// Index-key hashes (from the shard record).
    pub keys: Vec<u64>,
    /// Standalone CBOR (in place in the local area of `hubdata`).
    pub cbor: Held,
}

/// A page of [`Catalog::list`], from the definitions' first fields: none is
/// decoded.
struct Page {
    offset: usize,
    limit: usize,
    query: Option<String>,
    source: LayerSource,
    total: usize,
    out: Vec<DefSummary>,
}

impl Page {
    fn new(offset: usize, limit: usize, query: Option<&str>, source: LayerSource) -> Self {
        Self {
            offset,
            limit,
            query: query.map(str::to_lowercase),
            source,
            total: 0,
            out: Vec::new(),
        }
    }

    fn see(&mut self, cbor: &[u8], opts: &DecodeOptions) {
        let Ok(s) = peek_summary(cbor, opts) else {
            return;
        };
        let hit = self.query.as_deref().is_none_or(|q| {
            [&s.id, &s.vendor, &s.model]
                .iter()
                .any(|f| f.as_deref().is_some_and(|x| x.to_lowercase().contains(q)))
        });
        if !hit {
            return;
        }
        if self.total >= self.offset && self.out.len() < self.limit {
            self.out.push(DefSummary {
                id: s.id.unwrap_or_default(),
                revision: s.revision.unwrap_or(1) as u32,
                vendor: s.vendor.unwrap_or_default(),
                model: s.model.unwrap_or_default(),
                source: self.source,
            });
        }
        self.total += 1;
    }
}

/// Fetched definitions (9.2, 9.3), decoded on demand.
#[derive(Debug, Clone, Default)]
pub struct FetchedCatalog {
    /// Records, newest last.
    pub defs: Vec<Fetched>,
}

impl FetchedCatalog {
    /// `recs` (in log order) without those a later record of the same
    /// definition supersedes: it has all their keys (a definition stored
    /// again under more keys, 9.3). Records of one definition from
    /// different shards (disjoint keys) all stay.
    fn current(recs: Vec<&Fetched>) -> Vec<&Fetched> {
        let ids: Vec<Option<String>> = recs
            .iter()
            .map(|f| {
                peek_summary(&f.cbor, &DecodeOptions::default())
                    .ok()
                    .and_then(|s| s.id)
            })
            .collect();
        let gone = |i: usize| {
            ids[i].is_some()
                && (i + 1..recs.len()).any(|j| {
                    ids[j] == ids[i] && recs[i].keys.iter().all(|k| recs[j].keys.contains(k))
                })
        };
        (0..recs.len())
            .filter(|&i| !gone(i))
            .map(|i| recs[i])
            .collect()
    }

    /// Whether each record is superseded ([`Self::current`]), for
    /// compaction.
    pub fn superseded(defs: &[Fetched]) -> Vec<bool> {
        let kept = Self::current(defs.iter().collect());
        defs.iter()
            .map(|f| !kept.iter().any(|k| std::ptr::eq(*k, f)))
            .collect()
    }

    /// The records a device of `fp` finds.
    fn hits(&self, fp: &Fingerprint) -> Vec<&Fetched> {
        let keys = fingerprint_keys(fp);
        // Matching first: a superseding record has the keys of the one it
        // supersedes, so it matches as well.
        let hits = self
            .defs
            .iter()
            .filter(|f| f.keys.iter().any(|k| keys.contains(k)))
            .collect();
        Self::current(hits)
    }

    /// The definitions that match `fp`, in the order of
    /// [`Catalog::candidates`].
    fn matches(&self, fp: &Fingerprint, features: &[&str], out: &mut Vec<Match>) {
        for f in self.hits(fp) {
            let Some(i) = self.defs.iter().position(|x| std::ptr::eq(x, f)) else {
                continue;
            };
            out.extend(rank(
                &f.cbor,
                &DecodeOptions::default(),
                LayerSource::Fetched,
                At::Fetched(i),
                fp,
                features,
            ));
        }
    }

    fn load(f: &Fetched) -> Option<Definition> {
        let mut d = crate::zdef_adapter::load_cbor(&f.cbor, LayerSource::Fetched).ok()?;
        d.source = LayerSource::Fetched;
        Some(d)
    }

    /// Bytes held.
    pub fn bytes(&self) -> usize {
        self.defs
            .iter()
            .map(|f| f.cbor.len() + f.keys.len() * 8)
            .sum()
    }
}

impl Catalog for FetchedCatalog {
    fn candidates(&self, fp: &Fingerprint) -> Vec<Arc<Definition>> {
        self.hits(fp)
            .into_iter()
            .filter_map(Self::load)
            .map(Arc::new)
            .collect()
    }

    fn best(
        &self,
        fp: &Fingerprint,
        features: &[&str],
        skipped: &mut Vec<String>,
    ) -> Option<(Arc<Definition>, u32)> {
        let sources = Sources {
            #[cfg(feature = "bank")]
            bank: None,
            fetched: Some(self),
        };
        choose(Vec::new(), sources, fp, features, skipped)
    }

    fn get(&self, id: &str) -> Option<Arc<Definition>> {
        self.defs.iter().rev().find_map(|f| {
            let s = zdef::codec::peek_summary(&f.cbor, &DecodeOptions::default()).ok()?;
            (s.id.as_deref() == Some(id))
                .then(|| Self::load(f))
                .flatten()
                .map(Arc::new)
        })
    }

    fn all(&self) -> Vec<Arc<Definition>> {
        Self::current(self.defs.iter().collect())
            .into_iter()
            .filter_map(Self::load)
            .map(Arc::new)
            .collect()
    }

    fn find(&self, is: &dyn Fn(&Definition) -> bool) -> Option<Arc<Definition>> {
        Self::current(self.defs.iter().collect())
            .into_iter()
            .filter_map(Self::load)
            .find(|d| is(d))
            .map(Arc::new)
    }

    fn list(&self, offset: usize, limit: usize, query: Option<&str>) -> (usize, Vec<DefSummary>) {
        let mut page = Page::new(offset, limit, query, LayerSource::Fetched);
        for f in Self::current(self.defs.iter().collect()) {
            page.see(&f.cbor, &DecodeOptions::default());
        }
        (page.total, page.out)
    }
}

/// The catalog the engine resolves against: the active bank (if any), the
/// fetched definitions, and the built-in examples (hosts without a bank).
#[derive(Default)]
pub struct StoreCatalog {
    /// Active bank.
    #[cfg(feature = "bank")]
    pub bank: Option<BankCatalog>,
    /// Fetched definitions.
    pub fetched: FetchedCatalog,
    /// Built-in definitions (examples).
    pub builtin: crate::resolve::MemoryCatalog,
}

impl Catalog for StoreCatalog {
    fn candidates(&self, fp: &Fingerprint) -> Vec<Arc<Definition>> {
        let mut v = self.builtin.candidates(fp);
        #[cfg(feature = "bank")]
        if let Some(b) = &self.bank {
            v.extend(b.candidates(fp));
        }
        v.extend(self.fetched.candidates(fp));
        v
    }

    fn best(
        &self,
        fp: &Fingerprint,
        features: &[&str],
        skipped: &mut Vec<String>,
    ) -> Option<(Arc<Definition>, u32)> {
        let sources = Sources {
            #[cfg(feature = "bank")]
            bank: self.bank.as_ref(),
            fetched: Some(&self.fetched),
        };
        choose(self.builtin.candidates(fp), sources, fp, features, skipped)
    }

    fn get(&self, id: &str) -> Option<Arc<Definition>> {
        let found = self.fetched.get(id);
        #[cfg(feature = "bank")]
        let found = found.or_else(|| self.bank.as_ref().and_then(|b| b.get(id)));
        found.or_else(|| self.builtin.get(id))
    }

    fn all(&self) -> Vec<Arc<Definition>> {
        let mut v = self.builtin.all();
        v.extend(self.fetched.all());
        v
    }

    fn find(&self, is: &dyn Fn(&Definition) -> bool) -> Option<Arc<Definition>> {
        self.builtin.find(is).or_else(|| self.fetched.find(is))
    }

    fn list(&self, offset: usize, limit: usize, query: Option<&str>) -> (usize, Vec<DefSummary>) {
        let (mut total, mut out) = self.builtin.list(offset, limit, query);
        let mut more = |c: &dyn Catalog| {
            let skip = offset.saturating_sub(total);
            let (n, page) = c.list(skip, limit.saturating_sub(out.len()), query);
            total += n;
            out.extend(page);
        };
        more(&self.fetched);
        #[cfg(feature = "bank")]
        if let Some(b) = &self.bank {
            more(b);
        }
        (total, out)
    }

    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(self)
    }

    fn status(&self) -> J {
        #[cfg(feature = "bank")]
        let bank = self.bank.as_ref().map(|b| b.status());
        #[cfg(not(feature = "bank"))]
        let bank = J::Null;
        obj!({
            "bank": bank,
            "fetched": obj!({"definitions": self.fetched.defs.len(), "bytes": self.fetched.bytes()}),
            "builtin": self.builtin.defs.len(),
        })
    }
}
