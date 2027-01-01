//! Resolution (spec 3.3): choose the definitions for a fingerprint, merge
//! the layers generic < catalog < self-description < user < overrides by
//! entity key, apply the generic knobs, and produce one resolved entity
//! set with stable endpoints.

use std::sync::Arc;

use crate::expr::{ExprCtx, ExprEnv, Value};
use crate::fingerprint::Fingerprint;
use crate::intern::Sym;
use crate::model::*;
use crate::vecmap::VecMap;
use crate::zcl::{PROFILE_GP, cluster as cl};

/// Features this engine build implements (8.5 `requires`).
pub const HUB_FEATURES: &[&str] = &[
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
    "match.date_code",
    "trigger.attr",
    "template.tuya_metering_zero_debounce",
    "template.tuya",
    "template.lumi",
];

/// A source of definitions (bank + fetched cache, or user uploads). The
/// production store (`zdef`, section 9) answers from its index; it may
/// return a superset, the resolver re-checks every clause.
pub trait Catalog {
    /// Candidate definitions for a fingerprint.
    fn candidates(&self, fp: &Fingerprint) -> Vec<Arc<Definition>>;
    /// What [`best_match`] picks of [`candidates`](Self::candidates), with
    /// the same `skipped`. A catalog that decodes its definitions chooses
    /// from their match clauses and decodes the chosen one only, to be
    /// resolved and dropped (`zdef_adapter::adapt_to_resolve`).
    fn best(
        &self,
        fp: &Fingerprint,
        features: &[&str],
        skipped: &mut Vec<String>,
    ) -> Option<(Arc<Definition>, u32)> {
        best_match(self.candidates(fp), fp, features, skipped)
    }
    /// A definition by ID (pinning, API).
    fn get(&self, id: &str) -> Option<Arc<Definition>>;
    /// All definitions held decoded or small enough to decode at once
    /// (API listing; a bank returns none, see [`Catalog::list`]).
    fn all(&self) -> Vec<Arc<Definition>>;
    /// The first of [`all`](Self::all) that `is` the one looked for. A
    /// catalog that decodes its definitions holds one at a time.
    fn find(&self, is: &dyn Fn(&Definition) -> bool) -> Option<Arc<Definition>> {
        self.all().into_iter().find(|d| is(d))
    }
    /// A page of identity summaries matching `query` (substring of `id`,
    /// vendor or model, case-insensitive): `(total matches, page)`.
    fn list(&self, offset: usize, limit: usize, query: Option<&str>) -> (usize, Vec<DefSummary>) {
        list_defs(&self.all(), offset, limit, query)
    }
    /// Facts for `catalog/status`.
    fn status(&self) -> serde_json::Value {
        crate::json!({"definitions": self.all().len()})
    }
    /// The concrete catalog, for the owner that installed it.
    fn as_any_mut(&mut self) -> Option<&mut dyn std::any::Any> {
        None
    }
}

/// Identity of a definition for listings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefSummary {
    /// `id`.
    pub id: String,
    /// `revision`.
    pub revision: u32,
    /// `vendor`.
    pub vendor: String,
    /// `model`.
    pub model: String,
    /// Source.
    pub source: LayerSource,
}

/// [`Catalog::list`] over decoded definitions.
pub fn list_defs(
    defs: &[Arc<Definition>],
    offset: usize,
    limit: usize,
    query: Option<&str>,
) -> (usize, Vec<DefSummary>) {
    let q = query.map(str::to_lowercase);
    let hits: Vec<&Arc<Definition>> = defs
        .iter()
        .filter(|d| {
            q.as_deref().is_none_or(|q| {
                [&d.id, &d.vendor, &d.model]
                    .iter()
                    .any(|f| f.to_lowercase().contains(q))
            })
        })
        .collect();
    let page = hits
        .iter()
        .skip(offset)
        .take(limit)
        .map(|d| DefSummary {
            id: d.id.clone(),
            revision: d.revision,
            vendor: d.vendor.clone(),
            model: d.model.clone(),
            source: d.source,
        })
        .collect();
    (hits.len(), page)
}

/// An in-memory catalog.
#[derive(Debug, Default, Clone)]
pub struct MemoryCatalog {
    /// Definitions.
    pub defs: Vec<Arc<Definition>>,
}

/// A definition's model as compared for identity: a model identifies one
/// definition (zigbee-herdsman-converters' `model`); `id` is its alias.
pub fn model_key(model: &str) -> String {
    zdef::matching::trim_name(model).to_lowercase()
}

impl MemoryCatalog {
    /// Adds a definition, replacing one with the same `id` or the same
    /// model; returns the IDs of replaced definitions with another `id`.
    pub fn insert(&mut self, d: Definition) -> Vec<String> {
        let key = model_key(&d.model);
        let mut replaced = Vec::new();
        self.defs.retain(|x| {
            let same_model = !key.is_empty() && model_key(&x.model) == key;
            if same_model && x.id != d.id {
                replaced.push(x.id.clone());
            }
            x.id != d.id && !same_model
        });
        self.defs.push(Arc::new(d));
        replaced
    }
    /// Removes by ID.
    pub fn remove(&mut self, id: &str) -> bool {
        let n = self.defs.len();
        self.defs.retain(|x| x.id != id);
        n != self.defs.len()
    }
}

impl Catalog for MemoryCatalog {
    fn candidates(&self, _fp: &Fingerprint) -> Vec<Arc<Definition>> {
        self.defs.clone()
    }
    fn get(&self, id: &str) -> Option<Arc<Definition>> {
        self.defs.iter().find(|d| d.id == id).cloned()
    }
    fn all(&self) -> Vec<Arc<Definition>> {
        self.defs.clone()
    }
}

/// `gpd.*` and `fp.*` for `present_if` (7.3).
pub struct FpEnv<'a>(pub &'a Fingerprint);

impl ExprEnv for FpEnv<'_> {
    fn gpd(&self, f: &str) -> Value {
        gpd_field(self.0.gp.as_deref(), f)
    }
    fn fp(&self, f: &str) -> Value {
        let o = |v: Option<u32>| v.map_or(Value::Null, |v| Value::Int(i64::from(v)));
        match f {
            "app_version" => o(self.0.app_version),
            "hw_version" => o(self.0.hw_version),
            "stack_version" => o(self.0.stack_version),
            "mfr_code" => o(self.0.mfr_code.map(u32::from)),
            "sw_build" => self.0.sw_build_id.clone().map_or(Value::Null, Value::Str),
            "zcl_version" => o(self.0.zcl_version),
            "date_code" => self.0.date_code.clone().map_or(Value::Null, Value::Str),
            "manufacturer" => name_field(self.0.manufacturer_name.as_deref()),
            "model" => name_field(self.0.model_id.as_deref()),
            _ => Value::Null,
        }
    }
}

/// `fp.manufacturer` / `fp.model`: the name as matching trims it.
pub(crate) fn name_field(s: Option<&str>) -> Value {
    s.map_or(Value::Null, |m| {
        Value::Str(zdef::matching::trim_name(m).to_string())
    })
}

/// `gpd.<f>` of a GP identity.
pub(crate) fn gpd_field(g: Option<&crate::fingerprint::GpFingerprint>, f: &str) -> Value {
    let Some(g) = g else {
        return Value::Null;
    };
    match f {
        "device_id" => Value::Int(i64::from(g.device_id)),
        "manufacturer_id" => g
            .manufacturer_id
            .map_or(Value::Null, |v| Value::Int(i64::from(v))),
        "model_id" => g.model_id.map_or(Value::Null, |v| Value::Int(i64::from(v))),
        "src_id" => g
            .gpd_id
            .src_id()
            .map_or(Value::Null, |v| Value::Int(i64::from(v))),
        _ => Value::Null,
    }
}

fn in_range(v: Option<u32>, r: Option<(u32, u32)>) -> bool {
    match r {
        None => true,
        Some((lo, hi)) => v.is_some_and(|v| v >= lo && v <= hi),
    }
}

/// Specificity score of one clause (3.3, 13.3), `None` if it does not
/// match.
pub fn score_clause(c: &MatchClause, fp: &Fingerprint) -> Option<u32> {
    if let Some(g) = &c.gp {
        let gf = fp.gp.as_ref()?;
        if g.device_id.is_some_and(|d| d != gf.device_id) {
            return None;
        }
        if let Some(m) = g.manufacturer_id {
            if gf.manufacturer_id != Some(m) {
                return None;
            }
        }
        if let Some((v, mask)) = g.model_id {
            if gf.model_id.is_none_or(|x| x & mask != v & mask) {
                return None;
            }
        }
        if let Some((lo, hi)) = g.src_id {
            if gf.gpd_id.src_id().is_none_or(|s| s < lo || s > hi) {
                return None;
            }
        }
        if let Some((prefix, n)) = g.ieee_prefix {
            let crate::gp::types::GpdId::Ieee { ieee, .. } = gf.gpd_id else {
                return None;
            };
            let shift = 64 - 8 * u32::from(n.min(8));
            if n > 0 && (ieee >> shift) != (prefix >> shift) {
                return None;
            }
        }
        if !g.commands.iter().all(|x| gf.commands.contains(x))
            || !g
                .server_clusters
                .iter()
                .all(|x| gf.server_clusters.contains(x))
            || !g
                .client_clusters
                .iter()
                .all(|x| gf.client_clusters.contains(x))
        {
            return None;
        }
        let base = if (g.manufacturer_id.is_some() && g.model_id.is_some())
            || (g.src_id.is_some() && g.device_id.is_some())
        {
            600
        } else if g.device_id.is_some() && !g.commands.is_empty() {
            300
        } else {
            200
        };
        return Some(base);
    }
    if fp.gp.is_some() {
        return None;
    }
    let man = fp.manufacturer_name.as_deref();
    let model = fp.model_id.as_deref();
    if let Some(m) = &c.manufacturer {
        if !man.is_some_and(|v| m.matches(v)) {
            return None;
        }
    }
    if let Some(m) = &c.model {
        if !model.is_some_and(|v| m.matches(v)) {
            return None;
        }
    }
    if c.mfr_code.is_some_and(|m| fp.mfr_code != Some(m))
        || !in_range(fp.app_version, c.app_version)
        || !in_range(fp.stack_version, c.stack_version)
        || !in_range(fp.hw_version, c.hw_version)
        || c.sw_build
            .as_ref()
            .is_some_and(|m| !fp.sw_build_id.as_deref().is_some_and(|v| m.matches(v)))
        || c.power.is_some_and(|p| fp.power() != p)
    {
        return None;
    }
    for e in &c.endpoints {
        let ep = fp.endpoint(e.ep)?;
        if e.profile.is_some_and(|p| p != ep.profile)
            || e.device_id.is_some_and(|d| d != ep.device_id)
            || !e.in_clusters.iter().all(|x| ep.in_clusters.contains(x))
            || !e.out_clusters.iter().all(|x| ep.out_clusters.contains(x))
        {
            return None;
        }
    }
    let model_exact = c.model.as_ref().is_some_and(StrMatch::is_exact);
    let man_exact = c.manufacturer.as_ref().is_some_and(StrMatch::is_exact);
    let man_prefix = c.manufacturer.as_ref().is_some_and(|m| !m.is_exact());
    let base = match (model_exact, man_exact, man_prefix) {
        (true, true, _) => 500,
        (true, false, true) => 400,
        (true, false, false) => 300,
        _ => 200,
    };
    let names = c.model.is_some() || c.manufacturer.is_some();
    let extras = [
        c.app_version.is_some(),
        c.stack_version.is_some(),
        c.hw_version.is_some(),
        c.sw_build.is_some(),
        c.power.is_some(),
        names && c.mfr_code.is_some(),
        names && !c.endpoints.is_empty(),
    ]
    .into_iter()
    .filter(|x| *x)
    .count() as u32;
    Some(base + (extras * 10).min(50))
}

/// Best score of a definition (OR over clauses).
pub fn score(d: &Definition, fp: &Fingerprint) -> Option<u32> {
    if let Some(z) = &d.zdef {
        return crate::zdef_adapter::zdef_score(z, fp);
    }
    d.matches.iter().filter_map(|c| score_clause(c, fp)).max()
}

/// Index of the clause of `d` that scores best for `fp`.
pub fn best_clause(d: &Definition, fp: &Fingerprint) -> Option<u16> {
    let scores: Vec<Option<u32>> = match &d.zdef {
        Some(z) => {
            let zf;
            let zg;
            let id = match &fp.gp {
                Some(g) => {
                    zg = crate::zdef_adapter::zdef_gp_fingerprint(g);
                    zdef::Identity::Gp(&zg)
                }
                None => {
                    zf = crate::zdef_adapter::zdef_fingerprint(fp);
                    zdef::Identity::Zigbee(&zf)
                }
            };
            z.match_
                .iter()
                .map(|c| zdef::matching::score_clause(c, id).map(u32::from))
                .collect()
        }
        None => d.matches.iter().map(|c| score_clause(c, fp)).collect(),
    };
    let mut best: Option<(u16, u32)> = None;
    for (i, s) in scores.iter().enumerate() {
        if let Some(s) = s
            && best.is_none_or(|b| *s > b.1)
        {
            best = Some((i as u16, *s));
        }
    }
    best.map(|b| b.0)
}

/// The features of `d` this hub lacks.
pub fn missing_features(d: &Definition, features: &[&str]) -> Vec<String> {
    d.used_features()
        .into_iter()
        .filter(|f| !features.contains(&f.as_str()))
        .collect()
}

/// Whether this hub lacks a feature of `d`, reported in `skipped` then.
pub(crate) fn skip_unsupported(
    d: &Definition,
    features: &[&str],
    skipped: &mut Vec<String>,
) -> bool {
    let missing = missing_features(d, features);
    if missing.is_empty() {
        return false;
    }
    skipped.push(format!(
        "definition_skipped: {} requires {}",
        d.id,
        missing.join(", ")
    ));
    true
}

/// Picks the best definition among candidates (3.3 ties: priority, user
/// over catalog, fetched over bank, newer revision). Skipped definitions
/// are reported in `skipped`.
pub fn best_match(
    cands: impl IntoIterator<Item = Arc<Definition>>,
    fp: &Fingerprint,
    features: &[&str],
    skipped: &mut Vec<String>,
) -> Option<(Arc<Definition>, u32)> {
    let mut best: Option<(Arc<Definition>, u32)> = None;
    for d in cands {
        let Some(s) = score(&d, fp) else { continue };
        if skip_unsupported(&d, features, skipped) {
            continue;
        }
        let better = match &best {
            None => true,
            Some((b, bs)) => {
                (s, d.priority, d.source, d.revision) > (*bs, b.priority, b.source, b.revision)
            }
        };
        if better {
            best = Some((d, s));
        }
    }
    best
}

/// One resolved entity.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedEntity {
    /// The definition with `ep` filled in; shared by every device whose
    /// entity has an equal one (the engine interns them).
    pub def: Arc<EntityDef>,
    /// Endpoint.
    pub ep: u8,
    /// Layer that produced it.
    pub source: LayerSource,
}

/// A referenced layer (resolution record, 3.4).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LayerRef {
    /// Source.
    pub source: LayerSource,
    /// Definition ID (shared by the devices of the definition).
    pub id: Sym,
    /// Revision.
    pub revision: u32,
    /// Content hash.
    pub content_hash: Option<Sym>,
    /// Match score.
    pub score: Option<u32>,
    /// Index of the match clause that scored (`match[n]` of the definition).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clause: Option<u16>,
    /// A partially translated catalog definition ([`Definition::partial`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
    /// The definition's priority (3.3 ties).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub priority: i32,
}

fn is_zero(p: &i32) -> bool {
    *p == 0
}

/// The merged result for one device.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Resolution {
    /// Layers used, bottom to top.
    pub layers: Vec<LayerRef>,
    /// Entities in a stable order.
    pub entities: Vec<ResolvedEntity>,
    /// Effective device fields.
    pub device: DeviceFields,
    /// Effective power.
    pub power: Option<PowerKind>,
    /// Configure ops of the definitions, in layer order.
    pub configure: Vec<ConfigureOp>,
    /// Tuya flags (boxed: most devices have none).
    pub tuya: Option<Box<TuyaFlags>>,
    /// GP flags (boxed: most devices have none).
    pub gp: Option<Box<GpFlags>>,
    /// Ignore rules.
    pub ignore: Vec<IgnoreRule>,
    /// Display vendor.
    pub vendor: Option<Sym>,
    /// Display model.
    pub model: Option<Sym>,
    /// Model of the definition that gave [`Self::model`] (differs for a
    /// white label): the web UI's second choice for a device picture.
    pub def_model: Option<Sym>,
    /// Diagnostics (`definition_skipped: …`).
    pub diagnostics: Vec<String>,
    /// Template `tuya_metering_zero_debounce` ([`crate::templates`]).
    pub metering_zero_debounce: bool,
    /// Template `lumi` ([`crate::templates::Expansion::lumi`]).
    pub lumi: u8,
    /// zhc `electricityMeasurementPoll` (template `tuya`,
    /// [`crate::templates::Expansion::poll`]).
    pub electrical_poll: u8,
    /// The coordinator manufacturer code the device wants while it joins
    /// again (`x-join-mfr-code` of the topmost layer that has one).
    pub join_mfr_code: Option<u16>,
    /// The frames the device gets no Default Response to
    /// (`x-no-default-response` of the topmost layer that has one,
    /// `zdef::defrsp`).
    pub no_default_rsp: Box<[(u16, u16)]>,
    /// What the generic tier does not expose of a device without a
    /// definition ([`crate::coverage`]; none with one).
    pub gaps: Box<[crate::coverage::Gap]>,
    /// A definition's `x-configure` (5.3): the ZCL attributes
    /// (`cluster/attribute`, hex) or clusters whose generic reporting and
    /// binds it asks for, each followed by `,`; the generic entities get no
    /// other. `None`: every generic entity is configured.
    pub generic_configure: Option<Sym>,
}

impl Resolution {
    /// The empty resolution of a device not resolved yet (one shared copy).
    pub fn none() -> Arc<Self> {
        static NONE: std::sync::OnceLock<Arc<Resolution>> = std::sync::OnceLock::new();
        NONE.get_or_init(|| Arc::new(Self::default())).clone()
    }

    /// Entity by `(ep, key)`.
    pub fn entity(&self, ep: u8, key: &str) -> Option<&ResolvedEntity> {
        self.entities
            .iter()
            .find(|e| e.ep == ep && e.def.key == key)
    }
}

/// Everything resolution needs.
pub struct ResolveInput<'a> {
    /// The fingerprint.
    pub fp: &'a Fingerprint,
    /// Generic layer producer given the effective power.
    pub generic: &'a dyn Fn(PowerKind) -> Vec<EntityDef>,
    /// Catalog (bank + fetched).
    pub catalog: &'a dyn Catalog,
    /// User definitions.
    pub user: &'a dyn Catalog,
    /// Self-description fragment.
    pub self_description: Option<&'a Definition>,
    /// Pinned definition ID (layer 5).
    pub pinned: Option<&'a str>,
    /// Hub features.
    pub features: &'a [&'a str],
}

/// The cluster an entity is bound to and whether it must be a server
/// cluster (attributes) or may be either (commands).
fn bound_cluster(e: &EntityDef) -> Option<(u16, bool)> {
    let of = |b: &Binding| match b {
        Binding::Zcl(z) => Some((z.cluster, true)),
        Binding::Struct { cluster, .. } => Some((*cluster, true)),
        Binding::Tuya { .. } => Some((cl::TUYA, true)),
        Binding::IasWarning => Some((cl::IAS_WD, true)),
        _ => None,
    };
    if let Some(c) = e.values().find_map(|(_, v)| of(&v.binding)) {
        return Some(c);
    }
    if let Some(p) = e.press.as_deref() {
        return match p {
            Press::Cmd { cluster, .. } => Some((*cluster, false)),
            Press::Write { cluster, .. } => Some((*cluster, true)),
            Press::Tuya { .. } => Some((cl::TUYA, true)),
        };
    }
    e.triggers.iter().find_map(|t| match t.source {
        TriggerSource::Cmd { cluster, .. } => Some((cluster, false)),
        TriggerSource::Attr { cluster, .. } => Some((cluster, true)),
        TriggerSource::Tuya { .. } => Some((cl::TUYA, false)),
        TriggerSource::GpCmd(_) => None,
    })
}

fn is_gp_entity(e: &EntityDef) -> bool {
    e.values().any(|(_, v)| matches!(v.binding, Binding::Gp(_)))
        || e.triggers
            .iter()
            .any(|t| matches!(t.source, TriggerSource::GpCmd(_)))
}

/// Default endpoint of a definition entity (6.3).
pub fn default_endpoint(e: &EntityDef, fp: &Fingerprint) -> u8 {
    if let Some(ep) = e.ep {
        return ep;
    }
    if fp.gp.is_some() || is_gp_entity(e) {
        return crate::gp::GP_ENDPOINT;
    }
    if let Some(ep) = e.press.as_deref().and_then(|p| match p {
        Press::Cmd { ep, .. } => *ep,
        _ => None,
    }) {
        return ep;
    }
    if let Some(ep) = e.triggers.iter().find_map(|t| match t.source {
        TriggerSource::Cmd { ep, .. } | TriggerSource::Attr { ep, .. } => ep,
        _ => None,
    }) {
        return ep;
    }
    let app: Vec<_> = fp
        .endpoints
        .iter()
        .filter(|x| x.profile != PROFILE_GP)
        .collect();
    if let Some((c, server)) = bound_cluster(e) {
        if let Some(x) = app
            .iter()
            .filter(|x| x.in_clusters.contains(&c) || (!server && x.out_clusters.contains(&c)))
            .map(|x| x.ep)
            .min()
        {
            return x;
        }
    }
    app.iter().map(|x| x.ep).min().unwrap_or(1)
}

fn apply_patch(e: &mut EntityDef, p: &EntityPatch) {
    let apply_value = |v: &mut ValueDef| {
        if let Some(r) = p.report {
            v.report = Some(r);
        }
        if p.mul.is_some() || p.div.is_some() {
            v.transforms.attr_scale = None;
        }
        if p.mul.is_some() {
            v.transforms.mul = p.mul;
        }
        if p.div.is_some() {
            v.transforms.div = p.div;
        }
        if p.offset.is_some() {
            v.transforms.offset = p.offset;
        }
        if p.precision.is_some() {
            v.transforms.precision = p.precision;
        }
        if p.invalid.is_some() {
            v.transforms.invalid = p.invalid;
        }
        if p.min.is_some() {
            v.limits.min = p.min;
        }
        if p.max.is_some() {
            v.limits.max = p.max;
        }
        if p.step.is_some() {
            v.limits.step = p.step;
        }
    };
    if e.parts.is_empty() {
        apply_value(&mut e.value);
    } else {
        e.parts.iter_mut().for_each(|(_, v)| apply_value(v));
    }
    if let Some(n) = &p.name {
        e.name = Some(n.clone());
    }
    if let Some(en) = p.enabled {
        e.enabled = en;
    }
    if p.category.is_some() {
        e.category = p.category;
    }
    if let Some(dc) = &p.device_class {
        e.device_class = Some(dc.clone());
    }
    if let Some(u) = &p.unit {
        e.unit = Some(u.clone());
    }
    if let Some(i) = p.invert {
        e.invert = i;
    }
}

/// The merged entities by endpoint and key.
type Merged = VecMap<(u8, String), Box<ResolvedEntity>>;

/// Adds an entity, or replaces the one of its endpoint and key; `order`:
/// the keys as first added.
fn put(merged: &mut Merged, order: &mut Vec<(u8, String)>, r: ResolvedEntity) {
    let k = (r.ep, r.def.key.clone());
    if !merged.contains_key(&k) {
        order.push(k.clone());
    }
    merged.insert(k, Box::new(r));
}

/// A definition layer's entities on their way into the merge.
struct Layer<'a> {
    fp: &'a Fingerprint,
    source: LayerSource,
    merged: &'a mut Merged,
    order: &'a mut Vec<(u8, String)>,
    /// The generic `action` entity whose remote events go to the first
    /// `action` of the layer ([`crate::templates::with_remote`]).
    remote: Option<EntityDef>,
}

impl Layer<'_> {
    /// The templates' entities, then the definition's: `own` moved, `kept`
    /// copied. Out of line: under [`resolve`]'s frame the definition is
    /// decoded.
    #[inline(never)]
    fn add_all(&mut self, templates: Vec<EntityDef>, own: Vec<EntityDef>, kept: &[EntityDef]) {
        // Copied one at a time: built piece by piece, they hold more room
        // than they need, and the device keeps them.
        for e in templates {
            self.add(e.clone(), true);
        }
        for e in own {
            self.add(e, false);
        }
        for e in kept {
            self.add(e.clone(), false);
        }
    }

    #[inline(never)]
    fn add(&mut self, mut def: EntityDef, template: bool) {
        // The catalog's one-shot fallback is for older hubs without the switch.
        if matches!(self.source, LayerSource::Catalog | LayerSource::Fetched)
            && def.platform == Platform::Button
            && def.key == "spray"
            && self.fp.model_id.as_deref() == Some(crate::generic::AIR_FRESHENER)
            && self.merged.contains_key(&(1, "switch".to_string()))
        {
            return;
        }
        if let Some(p) = &def.present_if {
            let v = p.eval(&ExprCtx::with_x(Value::Null, &FpEnv(self.fp)));
            if v.truthy() != Some(true) {
                return;
            }
        }
        let ep = default_endpoint(&def, self.fp);
        def.ep = Some(ep);
        if def.key == "action" && def.platform == Platform::Event {
            if let Some(g) = self.remote.take() {
                crate::templates::with_remote(&mut def, g, template);
            }
        }
        let r = ResolvedEntity {
            def: Arc::new(def),
            ep,
            source: self.source,
        };
        put(self.merged, self.order, r);
    }
}

/// Resolves one device.
pub fn resolve(input: &ResolveInput<'_>) -> Resolution {
    let fp = input.fp;
    let mut res = Resolution::default();
    let mut skipped = Vec::new();

    // Layers 2 and 4: catalog and user, or the pinned definition.
    let pinned = input
        .pinned
        .and_then(|id| input.user.get(id).or_else(|| input.catalog.get(id)));
    let (catalog, user) = match pinned {
        Some(p) if p.source == LayerSource::User => (None, Some((p, None))),
        Some(p) => (Some((p, None)), None),
        None => (
            input
                .catalog
                .best(fp, input.features, &mut skipped)
                .map(|(d, s)| (d, Some(s))),
            input
                .user
                .best(fp, input.features, &mut skipped)
                .map(|(d, s)| (d, Some(s))),
        ),
    };
    // A user definition replaces the catalog definition (3.3).
    let mut chosen = user.or(catalog);
    // The entities of a definition decoded for this resolution move into
    // it; those of one the catalog keeps are copied.
    let mut own: Vec<EntityDef> = chosen
        .as_mut()
        .and_then(|(d, _)| Arc::get_mut(d))
        .map(|d| std::mem::take(&mut d.entities))
        .unwrap_or_default();
    let selfdesc_mode = chosen
        .as_ref()
        .map_or(SelfDescMode::Over, |(d, _)| d.self_description);
    let selfdesc = input
        .self_description
        .filter(|_| selfdesc_mode != SelfDescMode::Ignore);

    // Layer order, bottom to top (excluding generic).
    let mut layers: Vec<(&Definition, Option<u32>)> = Vec::new();
    let catalog_over_selfdesc = matches!(&chosen, Some((d, _)) if d.source == LayerSource::User)
        || selfdesc_mode == SelfDescMode::Under;
    if let Some(sd) = selfdesc.filter(|_| catalog_over_selfdesc) {
        layers.push((sd, None));
    }
    if let Some((d, s)) = &chosen {
        layers.push((d, *s));
    }
    if let Some(sd) = selfdesc.filter(|_| !catalog_over_selfdesc) {
        layers.push((sd, None));
    }

    // Device fields.
    let mut device = DeviceFields {
        power: Some(fp.power()),
        sleepy: Some(fp.sleepy()),
        ..Default::default()
    };
    for (d, _) in &layers {
        device.overlay(&d.device);
    }
    let power = device.power.unwrap_or(PowerKind::Mains);

    // Layer 1 with the knobs of the higher layers.
    res.layers.push(LayerRef {
        source: LayerSource::Generic,
        id: "generic".into(),
        revision: 1,
        content_hash: None,
        score: None,
        clause: None,
        partial: false,
        priority: 0,
    });
    let disable = layers.iter().any(|(d, _)| d.generic.disable);
    // The topmost layer's `x-configure`: the generic configure asked for.
    res.generic_configure = layers.iter().rev().find_map(|(d, _)| d.generic_configure());
    // Boxed values: inserts and removals move the entries after them.
    let mut merged: Merged = VecMap::new();
    let mut order: Vec<(u8, String)> = Vec::new();
    for mut e in (input.generic)(power) {
        let device_level = matches!(e.value.binding, Binding::DeviceField(_));
        let ep = e.ep.unwrap_or(0);
        if disable && !device_level {
            continue;
        }
        if layers
            .iter()
            .any(|(d, _)| d.generic.exclude.contains(&e.key))
        {
            continue;
        }
        if !device_level {
            if let Some(only) = layers
                .iter()
                .rev()
                .find_map(|(d, _)| d.generic.only_endpoints.as_ref())
            {
                if !only.contains(&ep) {
                    continue;
                }
            }
        }
        for (d, _) in &layers {
            for (k, p) in &d.generic.patch {
                if *k == e.key {
                    apply_patch(&mut e, p);
                }
            }
        }
        e.ep = Some(ep);
        put(
            &mut merged,
            &mut order,
            ResolvedEntity {
                def: Arc::new(e),
                ep,
                source: LayerSource::Generic,
            },
        );
    }

    // Definition layers: replace by key, add new keys.
    for (d, s) in &layers {
        res.layers.push(LayerRef {
            source: d.source,
            id: Sym::new(&d.id),
            revision: d.revision,
            content_hash: d.content_hash.as_deref().map(Sym::new),
            score: *s,
            clause: s.and_then(|_| best_clause(d, fp)),
            partial: d.partial(),
            priority: d.priority,
        });
        // Family templates (17.4): their entities first, so that the
        // definition's own replace them; generic entities they stand for go.
        let mut x = crate::templates::expand(d);
        let remote = crate::templates::drop_generic(&mut merged, &x);
        let moved = if chosen.as_ref().is_some_and(|(c, _)| std::ptr::eq(&**c, *d)) {
            std::mem::take(&mut own)
        } else {
            Vec::new()
        };
        let mut layer = Layer {
            fp,
            source: d.source,
            merged: &mut merged,
            order: &mut order,
            remote,
        };
        layer.add_all(std::mem::take(&mut x.entities), moved, &d.entities);
        res.configure.extend(d.configure.iter().cloned());
        res.configure.append(&mut x.configure);
        res.lumi |= x.lumi;
        res.electrical_poll |= x.poll;
        if let Some(c) = d.join_mfr_code() {
            res.join_mfr_code = Some(c);
        }
        if let Some(r) = d.no_default_response() {
            res.no_default_rsp = r.into();
        }
        res.ignore.extend(d.ignore.iter().copied());
        if let Some(t) = &d.tuya {
            res.tuya = Some(Box::new(t.clone()));
        }
        if let Some(g) = &d.gp {
            res.gp = Some(Box::new(g.clone()));
        }
        res.metering_zero_debounce |= d
            .templates
            .iter()
            .any(|t| t.name == crate::templates::METERING_ZERO_DEBOUNCE);
        if !d.vendor.is_empty() {
            res.vendor = Some(Sym::new(&d.vendor));
            res.model = Some(Sym::new(&d.model));
            res.def_model = res.model.clone();
            let zfp =
                (!d.white_label.is_empty()).then(|| crate::zdef_adapter::zdef_fingerprint(fp));
            if let Some(wl) = zfp
                .as_ref()
                .and_then(|zfp| d.white_label.iter().find(|w| w.selects(zfp)))
            {
                res.vendor = Some(Sym::new(&wl.vendor));
                res.model = Some(Sym::new(&wl.model));
            }
        }
    }
    // A definition's entity of an IAS zone's ZoneStatus (its occupancy,
    // contact, alarm …; not tamper or battery low) is the zone's alarm:
    // the generic one the ZoneType names (`motion` …) would show it twice.
    let zone_status = |r: &ResolvedEntity| {
        matches!(&r.def.value.binding, Binding::Zcl(z) if z.cluster == 0x0500 && z.attr == 0x0002)
            && r.def.key != "tamper"
            && r.def.key != "battery_low"
    };
    let mut zone_alarms: Vec<u8> = Vec::new();
    for k in &order {
        if let Some(r) = merged.get(k)
            && r.source != LayerSource::Generic
            && zone_status(r)
        {
            zone_alarms.push(r.ep);
        }
    }
    if !zone_alarms.is_empty() {
        for k in &order {
            if zone_alarms.contains(&k.0)
                && merged
                    .get(k)
                    .is_some_and(|r| r.source == LayerSource::Generic && zone_status(r))
            {
                merged.remove(k);
            }
        }
    }
    let ep_names: VecMap<u8, String> = layers
        .iter()
        .flat_map(|(d, _)| d.endpoints.clone())
        .collect();
    let mut entities: Vec<ResolvedEntity> = order
        .into_iter()
        .filter_map(|k| merged.remove(&k).map(|b| *b))
        .collect();
    // One generic Identify button per device (the lowest endpoint that has
    // the cluster), not one per endpoint; a definition that declares its
    // own per-endpoint identify keeps them.
    if let Some(first) = entities
        .iter()
        .filter(|r| r.source == LayerSource::Generic && r.def.key == "identify")
        .map(|r| r.ep)
        .min()
    {
        entities.retain(|r| {
            !(r.source == LayerSource::Generic && r.def.key == "identify" && r.ep != first)
        });
    }
    // An endpoint name disambiguates a key that the device has on several
    // endpoints; a key on one endpoint keeps its plain name (herdsman's
    // endpoint maps name every endpoint, even single-use ones).
    for i in 0..entities.len() {
        let (ep, key) = (entities[i].ep, entities[i].def.key.clone());
        let shared = ep != 0
            && entities
                .iter()
                .any(|o| o.ep != ep && o.ep != 0 && o.def.key == key);
        if shared {
            Arc::make_mut(&mut entities[i].def).ep_name = Some(
                ep_names
                    .get(&ep)
                    .map_or_else(|| Sym::new(&ep.to_string()), |n| Sym::new(n)),
            );
        }
    }
    res.entities = entities;
    res.device = device;
    res.power = Some(power);
    res.diagnostics = skipped;
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fingerprint::EndpointFp;

    fn fp(man: &str, model: &str) -> Fingerprint {
        Fingerprint {
            manufacturer_name: Some(man.into()),
            model_id: Some(model.into()),
            endpoints: vec![EndpointFp {
                ep: 1,
                profile: 0x0104,
                device_id: 0x51,
                in_clusters: vec![0, 6],
                out_clusters: vec![],
            }],
            ..Default::default()
        }
    }

    fn def(id: &str, clause: MatchClause, src: LayerSource) -> Definition {
        let mut d = Definition::new(id, src);
        d.vendor = "V".into();
        d.model = id.into();
        d.matches.push(clause);
        d
    }

    #[test]
    fn a_model_identifies_one_definition() {
        let mut c = MemoryCatalog::default();
        let mut a = Definition::new("acme/plug-v1", LayerSource::User);
        a.model = "PLUG-1 ".into();
        assert!(c.insert(a).is_empty());
        let mut b = Definition::new("acme/plug", LayerSource::User);
        b.model = "plug-1".into();
        assert_eq!(c.insert(b), ["acme/plug-v1"]);
        assert_eq!(c.defs.len(), 1);
        assert_eq!(c.defs[0].id, "acme/plug");
        // Same ID, other model: replaced, nothing reported.
        let mut d = Definition::new("acme/plug", LayerSource::User);
        d.model = "PLUG-2".into();
        assert!(c.insert(d).is_empty());
        assert_eq!(c.defs.len(), 1);
    }

    #[test]
    fn scoring_and_ties() {
        let f = fp("_TZE200_abc", "TS0601");
        let exact = MatchClause {
            model: Some(StrMatch::Exact("TS0601".into())),
            manufacturer: Some(StrMatch::Any(vec!["_TZE200_abc".into()])),
            ..Default::default()
        };
        let prefix = MatchClause {
            model: Some(StrMatch::Exact("TS0601".into())),
            manufacturer: Some(StrMatch::Prefix("_TZE2".into())),
            ..Default::default()
        };
        let model_only = MatchClause {
            model: Some(StrMatch::Exact("TS0601".into())),
            ..Default::default()
        };
        assert_eq!(score_clause(&exact, &f), Some(500));
        assert_eq!(score_clause(&prefix, &f), Some(400));
        assert_eq!(score_clause(&model_only, &f), Some(300));
        let mut versioned = model_only.clone();
        versioned.app_version = Some((0, 10));
        assert_eq!(score_clause(&versioned, &f), None);
        let mut f2 = f.clone();
        f2.app_version = Some(5);
        assert_eq!(score_clause(&versioned, &f2), Some(310));
        let mut skipped = Vec::new();
        let a = Arc::new(def("a", model_only.clone(), LayerSource::Catalog));
        let mut bd = def("b", model_only.clone(), LayerSource::Catalog);
        bd.priority = 1;
        let b = Arc::new(bd);
        let mut wd = def("w", model_only, LayerSource::Catalog);
        wd.requires = vec!["wasm".into()];
        let (best, _) = best_match([a, b, Arc::new(wd)], &f, HUB_FEATURES, &mut skipped).unwrap();
        assert_eq!(best.id, "b");
        assert_eq!(skipped, ["definition_skipped: w requires wasm"]);
    }

    #[test]
    fn resolution_takes_every_feature_loading_takes() {
        for code in 0..128u16 {
            if let Some(f) = zdef::enums::Feature::from_code(u64::from(code)) {
                assert_eq!(
                    crate::zdef_adapter::hub_features().has(code),
                    HUB_FEATURES.contains(&f.as_str()),
                    "{}",
                    f.as_str()
                );
            }
        }
    }

    #[test]
    fn white_label_by_software_build() {
        let mut d = def(
            "paulmann/291.46",
            MatchClause {
                model: Some(StrMatch::Exact("RGBWW".into())),
                ..Default::default()
            },
            LayerSource::Catalog,
        );
        d.model = "291.46".into();
        for (model, sw) in [("291.52", "PIIC5800"), ("291.50", "PIIC51104")] {
            d.white_label.push(WhiteLabel {
                vendor: "Paulmann".into(),
                model: model.into(),
                select: zdef::model::WhiteLabel {
                    manufacturer: vec!["Paulmann Licht GmbH".into()],
                    model_id: vec!["RGBWW".into()],
                    sw_build: vec![sw.into()],
                    ..Default::default()
                },
            });
        }
        let mut cat = MemoryCatalog::default();
        cat.insert(d);
        let user = MemoryCatalog::default();
        let generic = |_p: PowerKind| Vec::new();
        let shown = |sw: Option<&str>| {
            let mut f = fp("Paulmann Licht GmbH", "RGBWW");
            f.sw_build_id = sw.map(Into::into);
            let r = resolve(&ResolveInput {
                fp: &f,
                generic: &generic,
                catalog: &cat,
                user: &user,
                self_description: None,
                pinned: None,
                features: HUB_FEATURES,
            });
            (r.model.unwrap(), r.def_model.unwrap())
        };
        assert_eq!(shown(Some("PIIC51104")), ("291.50".into(), "291.46".into()));
        assert_eq!(shown(Some("PIIC5800")), ("291.52".into(), "291.46".into()));
        assert_eq!(shown(Some("PIIC5809")), ("291.46".into(), "291.46".into()));
        assert_eq!(shown(None), ("291.46".into(), "291.46".into()));
    }

    #[test]
    fn merge_by_key_with_knobs() {
        let f = fp("Innr", "SP 120");
        let generic = |_p: PowerKind| {
            let mut s = EntityDef::new("switch", Platform::Switch);
            s.ep = Some(1);
            let mut pob = EntityDef::new("power_on_behavior", Platform::Select);
            pob.ep = Some(1);
            let mut cur = EntityDef::new("current", Platform::Sensor);
            cur.ep = Some(1);
            cur.value.transforms.attr_scale = Some(AttrScale {
                cluster: 0x0B04,
                mul_attr: Some(1),
                div_attr: Some(2),
                factor: 1.0,
            });
            vec![s, pob, cur]
        };
        let mut d = def(
            "innr",
            MatchClause {
                model: Some(StrMatch::Exact("SP 120".into())),
                ..Default::default()
            },
            LayerSource::Catalog,
        );
        d.generic.exclude = vec!["power_on_behavior".into()];
        d.generic.patch = vec![(
            "current".into(),
            EntityPatch {
                div: Some(1000.0),
                ..Default::default()
            },
        )];
        let mut extra = EntityDef::new("switch", Platform::Switch);
        extra.name = Some("replaced".into());
        d.entities.push(extra);
        let mut cat = MemoryCatalog::default();
        cat.insert(d);
        let user = MemoryCatalog::default();
        let r = resolve(&ResolveInput {
            fp: &f,
            generic: &generic,
            catalog: &cat,
            user: &user,
            self_description: None,
            pinned: None,
            features: HUB_FEATURES,
        });
        let keys: Vec<_> = r
            .entities
            .iter()
            .map(|e| (e.ep, e.def.key.as_str(), e.source))
            .collect();
        assert_eq!(
            keys,
            [
                (1, "switch", LayerSource::Catalog),
                (1, "current", LayerSource::Generic)
            ]
        );
        assert_eq!(r.entities[0].def.name.as_deref(), Some("replaced"));
        let cur = &r.entities[1].def.value.transforms;
        assert_eq!(cur.div, Some(1000.0));
        assert!(cur.attr_scale.is_none());
        assert_eq!(r.vendor.as_deref(), Some("V"));
        assert_eq!(r.layers.len(), 2);
    }
}
