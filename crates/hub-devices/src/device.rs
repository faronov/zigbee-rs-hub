//! Per-device runtime: attribute knowledge, entity states, records for the
//! API (spec 4.1, 4.2, 4.5) and the HA capability derivation (4.3).

use std::collections::VecDeque;

use crate::json;
use serde_json::{Map, Value as J};

use crate::cold::{Cold, ColdData};
use crate::expr::Value;
use crate::generic::{AttrView, Support};
use crate::gp::types::{GpSinkRecord, GpdId};
use crate::intern::Sym;
#[cfg(feature = "cold-data")]
use crate::know::ColdSource;
use crate::know::{Ident, KMut, KRef, Know, Knowledge};
use crate::model::{Binding, Category, EntityDef, LayerSource, Platform, PowerKind, ValueDef};
use crate::resolve::{Resolution, ResolvedEntity};
use crate::transport::ApsRequest;
use crate::vecmap::VecMap;
use crate::zcl::ZclValue;

/// Milliseconds since the Unix epoch.
pub type Millis = u64;

/// Seconds as the API's float timestamps.
pub fn ts(ms: Millis) -> f64 {
    wall_ms(ms) as f64 / 1000.0
}

/// Engine time → Unix time, ms. The engine's clock stays monotonic (its
/// timers compare it); when the hub learns the real time later (SNTP after
/// boot) the API shows wall-clock times through this offset.
/// (A lock: the S3 has no 64-bit atomics.)
static WALL_OFFSET_MS: std::sync::Mutex<i64> = std::sync::Mutex::new(0);

/// Set the engine → Unix offset (see [`ts`]).
pub fn set_wall_offset(ms: i64) {
    *WALL_OFFSET_MS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = ms;
}

static TIME_SYNCED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The hub knows UTC: [`ts`] values are Unix times.
pub fn set_time_synced(on: bool) {
    TIME_SYNCED.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// See [`set_time_synced`].
pub fn time_synced() -> bool {
    TIME_SYNCED.load(std::sync::atomic::Ordering::Relaxed)
}

/// Engine time as Unix time, ms.
pub fn wall_ms(ms: Millis) -> i64 {
    ms as i64
        + *WALL_OFFSET_MS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// One attribute the hub knows about.
#[derive(Debug, Clone, PartialEq)]
pub struct AttrEntry {
    /// Support.
    pub support: Support,
    /// Last value.
    pub value: Option<ZclValue>,
}

/// An attribute in an [`AttrCache`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AttrRef<'a> {
    /// Support.
    pub support: Support,
    /// Last value.
    pub value: Option<&'a ZclValue>,
}

/// An attribute's key: `(ep, cluster, attr, mfr)`.
pub type AttrKey = (u8, u16, u16, Option<u16>);

/// The key in an [`AttrCache`]: ordered as the tuple, `None` before any
/// manufacturer code.
#[cfg(feature = "cold-data")]
pub(crate) fn pack_key(k: &AttrKey) -> u64 {
    pack(k)
}

fn pack(k: &AttrKey) -> u64 {
    let (ep, c, a, m) = *k;
    u64::from(ep) << 49
        | u64::from(c) << 33
        | u64::from(a) << 17
        | u64::from(m.is_some()) << 16
        | u64::from(m.unwrap_or(0))
}

fn unpack(p: u64) -> AttrKey {
    (
        (p >> 49) as u8,
        (p >> 33) as u16,
        (p >> 17) as u16,
        (p >> 16 & 1 == 1).then_some(p as u16),
    )
}

fn support_bits(s: Support) -> u64 {
    match s {
        Support::Unknown => 0,
        Support::Supported => 1,
        Support::Unsupported => 2,
    }
}

fn support_of(bits: u64) -> Support {
    match bits & 3 {
        1 => Support::Supported,
        2 => Support::Unsupported,
        _ => Support::Unknown,
    }
}

/// Attribute knowledge keyed by `(ep, cluster, attr, mfr)`, in key order:
/// one packed word per attribute (key and support), values only for the
/// attributes that have one. The values of [`cold_value`] attributes are
/// in the device's [`Knowledge`] (the word says that there is one); the
/// device's methods ([`Device::attr_set`], [`Device::attrs_view`]) see
/// both.
///
/// [`cold_value`]: crate::know::cold_value
/// [`Knowledge`]: crate::know::Knowledge
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AttrCache {
    /// `pack(key) << 3 | value in the knowledge << 2 | support`, sorted.
    keys: Vec<u64>,
    /// Values by packed key.
    values: VecMap<u64, ZclValue>,
}

/// The word's bit: the attribute's value is in the device's knowledge
/// (none without `cold-data`).
const COLD: u64 = if cfg!(feature = "cold-data") {
    1 << 2
} else {
    0
};

impl AttrCache {
    fn find(&self, p: u64) -> Result<usize, usize> {
        self.keys.binary_search_by(|x| (x >> 3).cmp(&p))
    }

    /// Whether `k`'s value is in the device's knowledge.
    #[cfg(feature = "cold-data")]
    pub fn cold(&self, k: &AttrKey) -> bool {
        self.find(pack(k)).is_ok_and(|i| self.keys[i] & COLD != 0)
    }

    /// Sets `k`'s support, and whether its value is in the knowledge
    /// (none here); returns the support it had.
    pub(crate) fn set_cold(
        &mut self,
        k: &AttrKey,
        support: Support,
        value: bool,
    ) -> Option<Support> {
        let p = pack(k);
        let word = p << 3 | if value { COLD } else { 0 } | support_bits(support);
        self.values.remove(&p);
        match self.find(p) {
            Ok(i) => Some(support_of(std::mem::replace(&mut self.keys[i], word))),
            Err(i) => {
                self.keys.insert(i, word);
                None
            }
        }
    }

    /// Records a value; returns `(support changed, value changed)`.
    pub fn set(
        &mut self,
        ep: u8,
        cluster: u16,
        attr: u16,
        mfr: Option<u16>,
        v: Option<ZclValue>,
    ) -> (bool, bool) {
        let support = if v.is_some() {
            Support::Supported
        } else {
            Support::Unsupported
        };
        let old = self.insert((ep, cluster, attr, mfr), AttrEntry { support, value: v });
        let new = self.get(&(ep, cluster, attr, mfr)).map(|e| e.value);
        (
            old.as_ref().map(|o| o.support) != Some(support),
            old.as_ref().map(|o| o.value.as_ref()) != new,
        )
    }

    /// The attribute `k`.
    pub fn get(&self, k: &AttrKey) -> Option<AttrRef<'_>> {
        let p = pack(k);
        let i = self.find(p).ok()?;
        Some(AttrRef {
            support: support_of(self.keys[i]),
            value: self.values.get(&p),
        })
    }

    /// Whether `k` is known.
    pub fn contains_key(&self, k: &AttrKey) -> bool {
        self.find(pack(k)).is_ok()
    }

    /// Sets attribute `k` (a value kept here, not a [`cold_value`]
    /// attribute's: [`Device::attr_insert`]); returns what it was.
    ///
    /// [`cold_value`]: crate::know::cold_value
    pub fn insert(&mut self, k: AttrKey, e: AttrEntry) -> Option<AttrEntry> {
        let p = pack(&k);
        let word = p << 3 | support_bits(e.support);
        let value = match e.value {
            Some(v) => self.values.insert(p, v),
            None => self.values.remove(&p),
        };
        match self.find(p) {
            Ok(i) => {
                let old = std::mem::replace(&mut self.keys[i], word);
                Some(AttrEntry {
                    support: support_of(old),
                    value,
                })
            }
            Err(i) => {
                self.keys.insert(i, word);
                None
            }
        }
    }

    /// Forgets attribute `k`.
    pub fn remove(&mut self, k: &AttrKey) -> Option<AttrEntry> {
        let p = pack(k);
        let i = self.find(p).ok()?;
        let word = self.keys.remove(i);
        Some(AttrEntry {
            support: support_of(word),
            value: self.values.remove(&p),
        })
    }

    /// The keys in order.
    pub fn keys(&self) -> impl Iterator<Item = AttrKey> + '_ {
        self.keys.iter().map(|w| unpack(w >> 3))
    }

    /// `(key, attribute, value in the knowledge)` in key order.
    #[cfg(feature = "cold-data")]
    pub fn words(&self) -> impl Iterator<Item = (AttrKey, Support, bool)> + '_ {
        self.keys
            .iter()
            .map(|w| (unpack(w >> 3), support_of(*w), w & COLD != 0))
    }

    /// `(key, attribute)` in key order (the values kept here).
    pub fn iter(&self) -> impl Iterator<Item = (AttrKey, AttrRef<'_>)> + '_ {
        self.keys.iter().map(|w| {
            let p = w >> 3;
            (
                unpack(p),
                AttrRef {
                    support: support_of(*w),
                    value: self.values.get(&p),
                },
            )
        })
    }

    /// Attributes known.
    pub fn len(&self) -> usize {
        self.keys.len()
    }

    /// Releases the room beyond the attributes (a few words each).
    #[cfg(feature = "cold-data")]
    pub fn shrink(&mut self) {
        self.keys.shrink_to_fit();
        self.values.shrink_to_fit();
    }

    /// No attribute known.
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    /// A known numeric attribute without manufacturer code, on any
    /// endpoint: the multipliers and divisors of the generic scaling (5.1).
    pub fn number(&self, cluster: u16, attr: u16) -> Option<f64> {
        self.iter()
            .find(|((_, c, a, m), _)| *c == cluster && *a == attr && m.is_none())
            .and_then(|(_, e)| e.value)
            .and_then(ZclValue::as_f64)
    }
}

impl AttrView for AttrCache {
    fn support(&self, ep: u8, cluster: u16, attr: u16) -> Support {
        self.get(&(ep, cluster, attr, None))
            .map_or(Support::Unknown, |e| e.support)
    }
    fn value(&self, ep: u8, cluster: u16, attr: u16) -> Option<&ZclValue> {
        self.get(&(ep, cluster, attr, None)).and_then(|e| e.value)
    }
    fn reported(&self, ep: u8, cluster: u16) -> bool {
        self.keys.iter().any(|w| {
            let (e, c, _, m) = unpack(w >> 3);
            (e, c, m) == (ep, cluster, None) && support_of(*w) == Support::Supported
        })
    }
}

/// A device's attributes with all their values ([`Device::attrs_view`]):
/// the device's knowledge is read (once) when a value kept there is asked
/// for.
#[cfg(feature = "cold-data")]
pub struct AttrsView<'a> {
    dev: &'a Device,
    k: std::cell::OnceCell<KRef<'a>>,
}

/// A device's attributes with all their values ([`Device::attrs_view`]):
/// its attribute cache (without `cold-data`).
#[cfg(not(feature = "cold-data"))]
pub struct AttrsView<'a>(&'a AttrCache);

#[cfg(not(feature = "cold-data"))]
impl AttrsView<'_> {
    /// The attribute `k`.
    pub fn get(&self, k: &AttrKey) -> Option<AttrRef<'_>> {
        self.0.get(k)
    }

    /// `(key, attribute)` in key order.
    pub fn iter(&self) -> impl Iterator<Item = (AttrKey, AttrRef<'_>)> + '_ {
        self.0.iter()
    }
}

#[cfg(not(feature = "cold-data"))]
impl AttrView for AttrsView<'_> {
    fn support(&self, ep: u8, cluster: u16, attr: u16) -> Support {
        self.0.support(ep, cluster, attr)
    }
    fn value(&self, ep: u8, cluster: u16, attr: u16) -> Option<&ZclValue> {
        self.0.value(ep, cluster, attr)
    }
    fn reported(&self, ep: u8, cluster: u16) -> bool {
        self.0.reported(ep, cluster)
    }
}

#[cfg(feature = "cold-data")]
impl<'a> AttrsView<'a> {
    fn knowledge(&self) -> &Knowledge {
        self.k.get_or_init(|| self.dev.k())
    }

    /// The attribute `k`.
    pub fn get(&self, k: &AttrKey) -> Option<AttrRef<'_>> {
        let a = &self.dev.attrs;
        let e = a.get(k)?;
        if !a.cold(k) {
            return Some(e);
        }
        Some(AttrRef {
            support: e.support,
            value: self.knowledge().values.get(&pack(k)),
        })
    }

    /// `(key, attribute)` in key order.
    pub fn iter(&self) -> impl Iterator<Item = (AttrKey, AttrRef<'_>)> + '_ {
        self.dev.attrs.words().map(move |(k, support, cold)| {
            let value = if cold {
                self.knowledge().values.get(&pack(&k))
            } else {
                self.dev.attrs.get(&k).and_then(|e| e.value)
            };
            (k, AttrRef { support, value })
        })
    }
}

#[cfg(feature = "cold-data")]
impl AttrView for AttrsView<'_> {
    fn support(&self, ep: u8, cluster: u16, attr: u16) -> Support {
        self.dev.attrs.support(ep, cluster, attr)
    }
    fn value(&self, ep: u8, cluster: u16, attr: u16) -> Option<&ZclValue> {
        self.get(&(ep, cluster, attr, None)).and_then(|e| e.value)
    }
    fn reported(&self, ep: u8, cluster: u16) -> bool {
        self.dev.attrs.reported(ep, cluster)
    }
}

/// Device kind.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum DeviceKind {
    /// A Zigbee node.
    Zigbee {
        /// IEEE.
        ieee: u64,
        /// NWK.
        nwk: u16,
    },
    /// A Green Power device.
    Gp {
        /// GPD ID.
        gpd_id: GpdId,
    },
}

/// Interview progress (3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterviewStep {
    /// Node_Desc_req.
    NodeDesc,
    /// Active_EP_req.
    ActiveEp,
    /// Simple_Desc_req of endpoint index n.
    SimpleDesc(usize),
    /// Basic read batch n.
    Basic(usize),
    /// Device Schema header read.
    SchemaHeader,
    /// Device Schema chunk n.
    SchemaChunk(u16),
    /// Configure.
    Configure,
    /// Done.
    Done,
}

impl InterviewStep {
    /// Whether the fingerprint is complete: the descriptors, Basic and the
    /// self-description are read (the step is `Configure` or later). From
    /// then on the device's catalog definition can be looked up and
    /// fetched; its configure waits for it (5.3, 9.3).
    pub fn fingerprint_ready(self) -> bool {
        matches!(self, InterviewStep::Configure | InterviewStep::Done)
    }
}

/// Per-entity runtime state: 24 B on a 32-bit hub. The own value takes 8
/// bytes ([`EntityState::value`]: a float, an integer of up to 48 bits, a
/// boolean or nothing; any other in [`StateMore`]). The two times and the
/// `restored` flag share 12 bytes, to the millisecond: `last_changed` in 48
/// bits, `last_reported` as an offset from it in 47 (±2,200 years: a value
/// that stays the same for months keeps its times inline).
#[derive(Debug, Clone, Default)]
pub struct EntityState {
    /// Own value (simple platforms), [`Packed`].
    v: Packed,
    /// `last_changed + 1` in bits 0–47 (0: none), the `last_reported` code
    /// in bits 48–94 (0: none, else `last_reported - last_changed + R_MID`,
    /// `last_changed` taken as 0 when there is none), [`RESTORED`] in bit
    /// 95. A field all ones: that time is in [`StateMore`] (not an engine
    /// time: 2^48 ms are 8,900 years).
    t: [u32; 3],
    /// Part values, a time out of range, and [`StateCold`]: allocated when
    /// first written.
    more: Cold<StateMore>,
}

/// An own value in 8 bytes (4-byte aligned): a float's bits as they are
/// (not a NaN), else a NaN of [`Packed::BOX`] with a 2-bit tag and 48 bits:
/// nothing, a boolean, an integer of 48 bits, or [`Packed::MORE`] (the
/// value in [`StateMore`]: text, bytes, a NaN, a larger integer). Stored
/// XOR [`Packed::BOX`]: all zeros is nothing, as `Default` makes it.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Packed([u32; 2]);

impl std::fmt::Debug for Packed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:#018x}", self.bits())
    }
}

impl Packed {
    /// Sign, exponent, quiet bit and the next: never a float stored as such.
    const BOX: u64 = 0xFFFC << 48;
    const PAYLOAD: u64 = (1 << 48) - 1;
    const NULL: u64 = 0;
    const BOOL: u64 = 1;
    const INT: u64 = 2;
    const MORE: u64 = 3;
    const INT_MIN: i64 = -(1 << 47);
    const INT_MAX: i64 = (1 << 47) - 1;

    fn bits(self) -> u64 {
        (u64::from(self.0[0]) | u64::from(self.0[1]) << 32) ^ Self::BOX
    }

    fn of_bits(b: u64) -> Self {
        let b = b ^ Self::BOX;
        Self([b as u32, (b >> 32) as u32])
    }

    fn boxed(tag: u64, payload: u64) -> Self {
        Self::of_bits(Self::BOX | tag << 48 | payload & Self::PAYLOAD)
    }

    /// `v` packed, or `None` when it needs [`StateMore`].
    #[inline(never)]
    fn pack(v: &Value) -> Option<Self> {
        match v {
            Value::Null => Some(Self::boxed(Self::NULL, 0)),
            Value::Bool(b) => Some(Self::boxed(Self::BOOL, u64::from(*b))),
            Value::Int(i) if (Self::INT_MIN..=Self::INT_MAX).contains(i) => {
                Some(Self::boxed(Self::INT, *i as u64))
            }
            Value::Float(f) if !f.is_nan() => Some(Self::of_bits(f.to_bits())),
            _ => None,
        }
    }

    /// The value, or `None`: in [`StateMore`].
    #[inline(never)]
    fn unpack(self) -> Option<Value> {
        let b = self.bits();
        if b & Self::BOX != Self::BOX {
            return Some(Value::Float(f64::from_bits(b)));
        }
        let p = b & Self::PAYLOAD;
        match b >> 48 & 3 {
            Self::NULL => Some(Value::Null),
            Self::BOOL => Some(Value::Bool(p != 0)),
            Self::INT => Some(Value::Int(((p << 16) as i64) >> 16)),
            _ => None,
        }
    }
}

/// [`EntityState::t`]: kept from before a restart, no report since (bit 95).
const RESTORED: u32 = 1 << 31;
/// [`EntityState::t`]: the `last_changed` field; all ones: in [`StateMore`].
const C_MASK: u64 = (1 << 48) - 1;
/// [`EntityState::t`]: the `last_reported` field; all ones: in [`StateMore`].
const R_MASK: u64 = (1 << 47) - 1;
/// [`EntityState::t`]: the code of `last_reported == last_changed`.
const R_MID: i64 = 1 << 46;

impl EntityState {
    fn c_code(&self) -> u64 {
        u64::from(self.t[0]) | u64::from(self.t[1] & 0xFFFF) << 32
    }

    fn r_code(&self) -> u64 {
        u64::from(self.t[1] >> 16) | u64::from(self.t[2] & !RESTORED) << 16
    }

    fn set_codes(&mut self, c: u64, r: u64) {
        self.t[0] = c as u32;
        self.t[1] = (c >> 32) as u32 & 0xFFFF | (r as u32) << 16;
        self.t[2] = (r >> 16) as u32 & !RESTORED | self.t[2] & RESTORED;
    }

    /// The own value.
    #[inline(never)]
    pub fn value(&self) -> Value {
        self.v.unpack().unwrap_or_else(|| self.more.value.clone())
    }

    /// Whether the own value is `v` (without a copy of a text).
    #[inline(never)]
    pub fn value_is(&self, v: &Value) -> bool {
        match self.v.unpack() {
            Some(x) => x == *v,
            None => self.more.value == *v,
        }
    }

    /// Sets the own value.
    #[inline(never)]
    pub fn set_value(&mut self, v: Value) {
        match Packed::pack(&v) {
            Some(p) => {
                self.v = p;
                if let Some(m) = self.more.if_set() {
                    m.value = Value::Null;
                }
                self.more.tidy();
            }
            None => {
                self.v = Packed::boxed(Packed::MORE, 0);
                self.more.value = v;
            }
        }
    }

    /// `last_changed`, ms.
    pub fn last_changed(&self) -> Stamp {
        match self.c_code() {
            0 => Stamp::NONE,
            C_MASK => self.more.changed,
            c => Stamp::at(c - 1),
        }
    }

    /// `last_reported`, ms.
    pub fn last_reported(&self) -> Stamp {
        match self.r_code() {
            0 => Stamp::NONE,
            R_MASK => self.more.reported,
            r => {
                let base = self.last_changed().get().unwrap_or(0);
                Stamp::at(base.wrapping_add((r as i64 - R_MID) as Millis))
            }
        }
    }

    /// Sets `last_changed` (`last_reported` stays).
    pub fn set_changed(&mut self, t: Stamp) {
        let r = self.last_reported();
        let c = match t.get() {
            None => 0,
            Some(x) if x < C_MASK - 1 => x + 1,
            Some(_) => C_MASK,
        };
        if c == C_MASK {
            self.more.changed = t;
        } else if let Some(m) = self.more.if_set() {
            m.changed = Stamp::NONE;
        }
        self.set_codes(c, self.r_code());
        self.set_reported(r);
    }

    /// Sets `last_reported`.
    pub fn set_reported(&mut self, t: Stamp) {
        let base = self.last_changed().get().unwrap_or(0);
        let r = match t.get() {
            None => 0,
            Some(x) => (x.wrapping_sub(base) as i64)
                .checked_add(R_MID)
                .filter(|c| (1..R_MASK as i64).contains(c))
                .map_or(R_MASK, |c| c as u64),
        };
        if r == R_MASK {
            self.more.reported = t;
        } else if let Some(m) = self.more.if_set() {
            m.reported = Stamp::NONE;
        }
        self.set_codes(self.c_code(), r);
    }

    /// Kept from before a restart; no report since (the API marks it).
    pub fn restored(&self) -> bool {
        self.t[2] & RESTORED != 0
    }

    /// Sets [`Self::restored`].
    pub fn set_restored(&mut self, r: bool) {
        if r {
            self.t[2] |= RESTORED;
        } else {
            self.t[2] &= !RESTORED;
        }
    }

    /// Part values (composites).
    pub fn parts(&self) -> &Parts {
        &self.more.parts
    }

    /// Part values, mutable (allocates [`StateMore`]).
    pub fn parts_mut(&mut self) -> &mut Parts {
        &mut self.more.parts
    }

    /// What few entities have at a time (event attributes, a write in
    /// flight, an auto-reset, a held reading, errors).
    pub fn cold(&self) -> &StateCold {
        &self.more.cold
    }

    /// [`Self::cold`], mutable (allocates it).
    pub fn cold_mut(&mut self) -> &mut StateCold {
        &mut self.more.cold
    }

    /// [`Self::cold`] if it is allocated.
    pub fn cold_if_set(&mut self) -> Option<&mut StateCold> {
        self.more.if_set().and_then(|m| m.cold.if_set())
    }

    /// Releases what no longer holds anything (`shrink`: and the room
    /// beyond the parts).
    pub fn tidy(&mut self, shrink: bool) {
        if let Some(m) = self.more.if_set() {
            m.cold.tidy();
            if shrink {
                m.parts.0.shrink_to_fit();
            }
        }
        self.more.tidy();
    }
}

/// The parts of an [`EntityState`] most entities do not have.
#[derive(Debug, Clone, Default)]
pub struct StateMore {
    /// The own value when it is not [`Packed`] (text, bytes, a NaN, an
    /// integer beyond 48 bits).
    value: Value,
    /// Part values of a composite.
    parts: Parts,
    /// `last_changed` out of [`EntityState::t`]'s range.
    changed: Stamp,
    /// `last_reported` out of [`EntityState::t`]'s range.
    reported: Stamp,
    /// The rarely used part.
    cold: Cold<StateCold>,
}

impl ColdData for StateMore {
    crate::cold_empty!(StateMore);
    fn is_empty(&self) -> bool {
        self.value == Value::Null
            && self.parts.is_empty()
            && self.changed.is_none()
            && self.reported.is_none()
            && !self.cold.is_set()
    }
}

/// Part values of a composite entity ([`EntityState::parts`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Parts(pub VecMap<Sym, Value>);

impl std::ops::Deref for Parts {
    type Target = VecMap<Sym, Value>;
    fn deref(&self) -> &VecMap<Sym, Value> {
        &self.0
    }
}

impl std::ops::DerefMut for Parts {
    fn deref_mut(&mut self) -> &mut VecMap<Sym, Value> {
        &mut self.0
    }
}

/// An engine time or none, in 8 bytes (an `Option<Millis>` takes 16 on a
/// 32-bit hub).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stamp(Option<std::num::NonZeroU64>);

impl Stamp {
    /// None.
    pub const NONE: Self = Self(None);

    /// The time.
    pub fn get(self) -> Option<Millis> {
        self.0.map(|t| t.get() - 1)
    }

    /// Time `t`.
    pub fn at(t: Millis) -> Self {
        Self(std::num::NonZeroU64::new(t.wrapping_add(1)))
    }

    /// Whether there is a time.
    pub fn is_some(self) -> bool {
        self.0.is_some()
    }

    /// Whether there is none.
    pub fn is_none(self) -> bool {
        self.0.is_none()
    }
}

impl From<Option<Millis>> for Stamp {
    fn from(t: Option<Millis>) -> Self {
        t.map_or(Self::NONE, Self::at)
    }
}

/// The rarely used part of an [`EntityState`].
#[derive(Debug, Clone, Default)]
pub struct StateCold {
    /// Extra attributes (events, pending).
    pub attributes: Map<String, J>,
    /// Requested value of a write still in flight / queued.
    pub pending: Option<J>,
    /// Auto-reset deadline.
    pub reset_at: Option<Millis>,
    /// A zero reading held back until then (template
    /// `tuya_metering_zero_debounce`).
    pub held: Option<(Millis, Value)>,
    /// Previous event type.
    pub last_event: Option<String>,
    /// A trigger muted the entity's next event (`x-mute`): when its frame
    /// was received.
    pub mute: Stamp,
    /// That trigger's index in
    /// [`EntityDef::mutes`](crate::model::EntityDef::mutes).
    pub muted_by: u16,
    /// Expression errors and map misses.
    pub errors: u32,
}

impl ColdData for StateCold {
    crate::cold_empty!(StateCold);
    fn is_empty(&self) -> bool {
        self.attributes.is_empty()
            && self.pending.is_none()
            && self.reset_at.is_none()
            && self.held.is_none()
            && self.last_event.is_none()
            && self.mute.is_none()
            && self.errors == 0
    }
}

/// Live entity: resolved definition + state.
#[derive(Debug, Clone)]
pub struct Entity {
    /// Resolved definition.
    pub r: ResolvedEntity,
    /// State.
    pub state: EntityState,
    /// Orphaned (3.4).
    pub orphaned: bool,
    /// Its state is still to be read this session; not stored.
    pub(crate) read: crate::hub::startup::ReadDue,
    /// The user's overrides (few entities have any).
    pub cold: Cold<EntityUser>,
}

/// The user's overrides of an entity ([`Entity::cold`]).
#[derive(Debug, Clone, Default)]
pub struct EntityUser {
    /// User name override.
    pub user_name: Option<String>,
    /// User enable override.
    pub user_enabled: Option<bool>,
}

impl ColdData for EntityUser {
    crate::cold_empty!(EntityUser);
    fn is_empty(&self) -> bool {
        self.user_name.is_none() && self.user_enabled.is_none()
    }
}

/// Frames a device's diagnostics keep by default
/// ([`HubConfig::diag_frames`](crate::hub::HubConfig)).
pub const DIAG_FRAMES: usize = 50;

/// Per-device diagnostics (14.2 `devices/diagnostics`).
#[derive(Debug, Clone, Default)]
pub struct Diagnostics {
    /// The last frames ([`DIAG_FRAMES`] by default; fewer under the hub's
    /// frame budget, [`HubConfig::diag_frames_bytes`]).
    ///
    /// [`HubConfig::diag_frames_bytes`]: crate::hub::HubConfig::diag_frames_bytes
    pub frames: FrameLog,
    /// Configure results by op key.
    pub configure: VecMap<Sym, Sym>,
    /// Dropped / counted events.
    pub counters: VecMap<Sym, u32>,
    /// What most devices never have (allocated once one is seen).
    pub more: Cold<DiagMore>,
}

/// The diagnostics most devices never have ([`Diagnostics::more`]).
#[derive(Debug, Clone, Default)]
pub struct DiagMore {
    /// Attributes seen without an entity.
    pub unknown_attrs: VecMap<(u8, u16, u16), String>,
    /// Tuya DPs seen without an entity: dp → (type, hex, ms).
    pub tuya_dps: VecMap<u8, (u8, String, Millis)>,
    /// GP data without an entity (manufacturer reports, 0xB0–0xBF).
    pub gp_data: VecMap<u8, String>,
}

impl ColdData for DiagMore {
    crate::cold_empty!(DiagMore);
    fn is_empty(&self) -> bool {
        self.unknown_attrs.is_empty() && self.tuya_dps.is_empty() && self.gp_data.is_empty()
    }
}

/// A catalog definition a device matches that this hub cannot run: it
/// requires features (vendor templates, codecs) the firmware lacks, so it
/// is neither stored nor resolved (3.3), and without this record the device
/// would just stay generic.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Refused {
    /// Definition ID.
    pub id: String,
    /// Vendor.
    pub vendor: String,
    /// Model.
    pub model: String,
    /// The features this hub lacks.
    pub requires: Vec<String>,
    /// Its match score for the device.
    pub score: u32,
    /// Its priority (3.3 ties).
    pub priority: i32,
    /// The shard it was found in (a shard check replaces that shard's).
    #[serde(default)]
    pub shard: u8,
    /// The family templates' [`crate::templates::REVISION`] that refused
    /// it (0: a build before them): another build checks its
    /// `template.<family>.…` names again.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub templates: u32,
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

impl Refused {
    /// `id (vendor model) requires features`.
    pub fn message(&self) -> String {
        format!(
            "{} ({} {}) requires {}",
            self.id,
            self.vendor,
            self.model,
            self.requires.join(", ")
        )
    }
}

impl Diagnostics {
    /// Increments a counter.
    pub fn count(&mut self, k: &str) {
        match self.counters.get_mut(k) {
            Some(n) => *n = n.saturating_add(1),
            None => {
                self.counters.insert(Sym::new(k), 1);
            }
        }
    }
    /// Remembers a frame; the oldest go beyond `keep`.
    /// `shown`: how much of the payload is kept.
    pub fn frame(&mut self, now: Millis, cluster: u16, payload: &[u8], shown: usize, keep: usize) {
        self.frames.push(now, cluster, payload, shown, keep);
    }
}

/// A device's last frames, oldest first, as records in one buffer: payload
/// length (u16), cluster (u16), time (u64), payload (little endian; the
/// API shows the payload as hex, made when asked). A length with
/// [`WITHHELD`]: the payload's first bytes, then how long it was (u16).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FrameLog {
    buf: Vec<u8>,
    n: usize,
}

const FRAME_HEAD: usize = 12;
const WITHHELD: u16 = 0x8000;

/// The bytes after the head `h`, and whether part of the payload was
/// withheld.
fn frame_len(h: &[u8]) -> (usize, bool) {
    let n = u16::from_le_bytes([h[0], h[1]]);
    (usize::from(n & !WITHHELD), n & WITHHELD != 0)
}

impl FrameLog {
    /// Adds a frame with `shown` bytes of its payload; the oldest go beyond
    /// `keep`.
    pub fn push(&mut self, now: Millis, cluster: u16, payload: &[u8], shown: usize, keep: usize) {
        let max = usize::from(WITHHELD) - 3;
        let whole = shown.min(max) >= payload.len();
        let body = &payload[..payload.len().min(shown).min(max)];
        let total = (payload.len() as u16).to_le_bytes();
        let tail = if whole { &[][..] } else { &total[..] };
        let len = body.len() + tail.len();
        while self.n >= keep.max(1) {
            let first = FRAME_HEAD + frame_len(&self.buf).0;
            self.buf.drain(..first);
            self.n -= 1;
        }
        // Grows to what the frames need, no more.
        self.buf.reserve_exact(FRAME_HEAD + len);
        let mark = if whole { 0 } else { WITHHELD };
        self.buf
            .extend_from_slice(&(len as u16 | mark).to_le_bytes());
        self.buf.extend_from_slice(&cluster.to_le_bytes());
        self.buf.extend_from_slice(&now.to_le_bytes());
        self.buf.extend_from_slice(body);
        self.buf.extend_from_slice(tail);
        self.n += 1;
    }

    /// `(time, cluster, payload, its length if not all of it is there)`,
    /// oldest first.
    pub fn iter(&self) -> impl Iterator<Item = (Millis, u16, &[u8], Option<u16>)> + '_ {
        let mut at = 0;
        std::iter::from_fn(move || {
            let h = self.buf.get(at..at + FRAME_HEAD)?;
            let (len, withheld) = frame_len(h);
            let cluster = u16::from_le_bytes([h[2], h[3]]);
            let time = u64::from_le_bytes(h[4..12].try_into().ok()?);
            let body = self.buf.get(at + FRAME_HEAD..at + FRAME_HEAD + len)?;
            at += FRAME_HEAD + len;
            let Some((payload, total)) = body.split_last_chunk::<2>().filter(|_| withheld) else {
                return Some((time, cluster, body, None));
            };
            Some((time, cluster, payload, Some(u16::from_le_bytes(*total))))
        })
    }

    /// Frames kept.
    pub fn len(&self) -> usize {
        self.n
    }

    /// Bytes the kept frames take.
    pub fn bytes(&self) -> usize {
        self.buf.len()
    }

    /// The time of the oldest frame.
    pub fn oldest(&self) -> Option<Millis> {
        self.iter().next().map(|f| f.0)
    }

    /// Drops the oldest frame (and the room beyond the frames left).
    pub fn pop_oldest(&mut self) {
        if let Some(h) = self.buf.get(..2) {
            let first = FRAME_HEAD + frame_len(h).0;
            self.buf.drain(..first.min(self.buf.len()));
            self.n -= 1;
            self.buf.shrink_to_fit();
        }
    }

    /// None kept.
    pub fn is_empty(&self) -> bool {
        self.n == 0
    }
}

/// A frame waiting for a sleepy device to wake up.
#[derive(Debug, Clone)]
pub struct Queued {
    /// The request.
    pub req: ApsRequest,
    /// What it is for.
    pub purpose: crate::hub::Purpose,
    /// ZCL/ZDO TSN.
    pub tsn: u8,
    /// Times it was sent already (a request parked after a timeout or a
    /// failed delivery keeps its count: the sleepy retries are bounded).
    pub tries: u8,
}

/// GP specifics of a device.
#[derive(Debug, Clone)]
pub struct GpState {
    /// Sink record from `EVT_GP_COMMISSIONED`, without the GPD's key: the
    /// sink has it, and the hub has no use for it.
    pub sink: Option<GpSinkRecord>,
    /// Last accepted frame counter.
    pub frame_counter: u32,
    /// Security level of the last frame.
    pub security_level: u8,
    /// Contact bitmap of the last 0x69/0x6A (generic per-contact events).
    pub contacts: u8,
    /// Hub-side de-duplication: (frame counter, command) of recent frames.
    pub recent: VecDeque<(Millis, u32, u8)>,
}

/// Configure state (5.3); the op list's hash and the results are the
/// device's [`Knowledge`](crate::know::Knowledge). Allocated while there
/// is any ([`Device::configure`]).
#[derive(Debug, Clone, Default)]
pub struct ConfigureState {
    /// Next retry of failed ops (mains).
    pub retry_at: Stamp,
    /// Current backoff, s.
    pub backoff_s: u64,
    /// Ops queued for execution.
    pub queue: VecDeque<crate::hub::OpRun>,
    /// One op in flight.
    pub in_flight: bool,
    /// Failed reporting configs (polled if primary on mains).
    pub unreportable: Vec<(u8, u16, u16)>,
    /// Last poll (or failure) of an unreportable primary measurement.
    pub poll_at: VecMap<(u8, u16, u16), Millis>,
    /// The user changed reporting settings: the next op rebuild forgets
    /// superseded Configure Reporting results.
    pub reports_changed: bool,
    /// Superseded Configure Reporting ops still in flight (one entry per
    /// key, dropped when the key is current again): their results are not
    /// recorded.
    pub stale: Vec<String>,
    /// The configure of the interview waits for the device's catalog
    /// definition (on demand, 5.3; [`crate::hub::DEFINITION_WAIT_MS`] after
    /// `started` at most): it is fetched first, then the device is
    /// configured by it.
    pub held: bool,
    /// When the configure of the interview started (or its wait for the
    /// definition ended): it finishes the interview by
    /// [`crate::hub::CONFIGURE_DEADLINE_MS`] at the latest.
    pub started: Option<Millis>,
    /// A failed IAS enrollment op was queued again at once since the last
    /// enrollment success or configure start: further retries wait for
    /// their backoff.
    pub ias_retried: bool,
    /// Since when the device, heard meanwhile, leaves the return to its own
    /// reporting default unanswered.
    pub revert_since: Stamp,
    /// Configure ops whose requests were parked for a sleepy zone's wake
    /// and taken back when its enrollment went again, with the times they
    /// were sent: queued again right after the enrollment ops (in this
    /// order), and encoded anew when sent (a fresh TSN, the current
    /// coordinator), their tries kept.
    pub deferred: Vec<(crate::intern::Sym, u8)>,
}

impl ColdData for ConfigureState {
    crate::cold_empty!(ConfigureState);
    fn is_empty(&self) -> bool {
        self.retry_at.is_none()
            && self.backoff_s == 0
            && self.queue.is_empty()
            && !self.in_flight
            && self.unreportable.is_empty()
            && self.poll_at.is_empty()
            && !self.reports_changed
            && self.stale.is_empty()
            && !self.held
            && !self.ias_retried
            && self.revert_since.is_none()
            && self.deferred.is_empty()
            && self.started.is_none()
    }
}

/// What a device has only while the hub waits on it ([`Device::wait`]).
#[derive(Debug, Clone, Default)]
pub struct Waiting {
    /// Active availability check: tries left and next try.
    pub check: Option<(u8, Millis)>,
    /// Sleepy send queue.
    pub queue: VecDeque<Queued>,
    /// Poll Control server endpoint and deadline of the fast poll we requested.
    pub fast_poll: Option<(u8, Millis)>,
}

impl ColdData for Waiting {
    crate::cold_empty!(Waiting);
    fn is_empty(&self) -> bool {
        self.check.is_none() && self.queue.is_empty() && self.fast_poll.is_none()
    }
}

/// The largest blob a device may declare: 256 chunks of 48 bytes (12.2).
pub const SCHEMA_MAX_BLOB: usize = 256 * 48;

/// Self-description progress (12.3).
#[derive(Debug, Clone, Default)]
pub struct SchemaState {
    /// Format byte.
    pub format: Option<u8>,
    /// Hash (8 bytes).
    pub hash: Option<Vec<u8>>,
    /// Blob length.
    pub length: Option<u16>,
    /// Chunk size.
    pub chunk_size: Option<u8>,
    /// The blob read so far, its chunks appended in order
    /// ([`Self::push_chunk`]) into the one buffer reserved for `length`
    /// when the header was accepted; empty (no capacity) otherwise.
    pub blob: Vec<u8>,
    /// Retries per chunk.
    pub retries: u8,
    /// Decoded fragment: the devices holding it own it, the hub's schema
    /// cache only refers to it.
    pub fragment: Option<std::sync::Arc<crate::model::Definition>>,
    /// Reason it was rejected.
    pub error: Option<String>,
}

/// One device.
#[derive(Debug, Clone)]
pub struct Device {
    /// `zb:<ieee>` / `gp:<srcid>`.
    pub id: String,
    /// Kind.
    pub kind: DeviceKind,
    /// The identity in RAM and the knowledge of the stored record
    /// ([`crate::know`]): [`Device::ident`], [`Device::k`],
    /// [`Device::k_mut`].
    pub know: Know,
    /// Interview step.
    pub interview: InterviewStep,
    /// The interview could not complete some step.
    pub interview_partial: bool,
    /// Attribute knowledge.
    pub attrs: AttrCache,
    /// Current resolution (without its entities: [`Device::entities`]),
    /// shared by the devices whose resolutions are equal (devices of a
    /// model).
    pub resolution: std::sync::Arc<Resolution>,
    /// Entities (live and orphaned).
    pub entities: Vec<Entity>,
    /// Last frame, ms; of a restored device not heard yet, its restore: its
    /// timers run from there. The API shows [`Self::seen_ms`].
    pub last_seen: Stamp,
    /// The last frame before the restart as it was kept, in Unix ms.
    pub(crate) seen_kept: Stamp,
    /// When `last_seen` was last published (at most once a minute).
    pub last_seen_published: Stamp,
    /// LQI.
    pub lqi: Option<u8>,
    /// RSSI.
    pub rssi: Option<i8>,
    /// `lqi` and `rssi` are the ones kept before a restart, not measured
    /// since (`link_stale` in the API until the next frame). Not stored.
    pub link_stale: bool,
    /// Availability.
    pub available: bool,
    /// The coordinator reported that the device left the network: it is
    /// unavailable (`unavailable_reason: "left"`) until its next frame or
    /// rejoin. Not stored.
    pub left: bool,
    /// An availability check and the sleepy send queue (allocated while
    /// there is either).
    pub wait: Cold<Waiting>,
    /// Configure (allocated while there is any state).
    pub configure: Cold<ConfigureState>,
    /// Restored at boot, not heard from since: its first frame rebuilds
    /// the configure ops and queues those without a result (queued before
    /// the restart: the queue is not stored).
    pub configure_restored: bool,
    /// Sleepy device considered awake until.
    pub awake_until: Millis,
    /// User name.
    pub user_name: Option<String>,
    /// Disabled by the user.
    pub disabled: bool,
    /// Diagnostics.
    pub diag: Diagnostics,
    /// What most devices never have (refused definitions, warnings,
    /// self-description, reporting readbacks and overrides, hub options, a
    /// pinned definition, Tuya and import bookkeeping): allocated when
    /// first written.
    pub cold: Cold<DeviceCold>,
    /// Which entity values each attribute, DP or GP command feeds.
    pub dispatch: crate::hub::Dispatch,
    /// The catalog version (`date << 16 | serial`) under which
    /// `refused_checked` were checked (0: never).
    pub refused_version: u64,
    /// The device's shards checked under `refused_version`; `refused`
    /// holds what each of them found (until a newer catalog checks it
    /// again, an older catalog's findings stay).
    pub refused_checked: Vec<u8>,
    /// Tuya sequence number.
    pub tuya_seq: u16,
    /// GP specifics.
    pub gp: Option<Box<GpState>>,
    /// Fingerprint hash of the current resolution.
    pub fp_hash: Option<Sym>,
    /// Last read of Basic DateCode and SWBuildID (interview or identity
    /// refresh); not persisted.
    pub identity_read_at: Stamp,
    /// Imported from another coordinator's records and not verified yet
    /// ([`crate::hub::import`]): 0 no, [`IMPORT_VERIFY`] (the same
    /// coordinator IEEE: its binds and reporting still point at the hub),
    /// [`IMPORT_RECONFIGURE`] (another coordinator IEEE: configure again).
    ///
    /// [`IMPORT_VERIFY`]: crate::hub::import::IMPORT_VERIFY
    /// [`IMPORT_RECONFIGURE`]: crate::hub::import::IMPORT_RECONFIGURE
    pub imported: u8,
    /// The IAS zone ID the hub assigned its first zone endpoint, `ep << 8 |
    /// zone ID` (0: none; endpoints are 1–240); a device's further zones
    /// are in [`DeviceCold::zones`] ([`Device::zones`]).
    pub zone: u16,
}

/// The rarely used part of a [`Device`] ([`Device::cold`]).
#[derive(Debug, Clone, Default)]
pub struct DeviceCold {
    /// Partial interviews resumed on a rejoin since the last requested
    /// interview this run (at most `INTERVIEW_RESUMES` in `hub.rs`); not
    /// persisted. Above 0, the interview is such a resumption: it asks
    /// only what the device lacks.
    pub interview_resumes: u8,
    /// The next resumption is not before this time; not persisted.
    pub interview_resume_at: Millis,
    /// Pinned definition.
    pub pinned: Option<String>,
    /// Hub-binding option values (`opt.<key>`).
    pub options: VecMap<String, Value>,
    /// The user's names and flags of entities the device does not have
    /// (yet): each is the entity's once it appears; kept with the device.
    pub later: Vec<crate::persist::EntitySnap>,
    /// Warnings (`gp_unsecured`, configure failures).
    pub warnings: Vec<String>,
    /// Catalog definitions the device matches that this firmware cannot
    /// run (they need features it lacks), recorded when the catalog
    /// service checks a shard for the device; kept with the device.
    pub refused: Vec<Refused>,
    /// Refused definitions this firmware can run now were dropped when the
    /// device was restored (an update gained their features): its shards
    /// are to be checked again, all of them, before this clears.
    pub refused_recheck: bool,
    /// Tuya last time push, ms.
    pub tuya_time_at: Option<Millis>,
    /// The hub's Tuya requests the device may be answering: when they
    /// went out, during which indication (`Hub::rx_n`), and a dataQuery
    /// (`None`: any DP) or the write of a DP; not persisted.
    pub tuya_asked: Vec<(Millis, u32, Option<u8>)>,
    /// Tuya / ZCL event de-duplication memory.
    pub dedup: VecDeque<(Millis, u64)>,
    /// Self-description.
    pub schema: SchemaState,
    /// Next periodic Tuya query.
    pub tuya_query_at: Option<Millis>,
    /// Reporting configurations the device answered (`entities/reporting`
    /// with `read`) by `(ep, cluster, attr)`; not persisted.
    pub reporting: VecMap<(u8, u16, u16), crate::reporting::Applied>,
    /// User reporting overrides by attribute (5.2, layer 5).
    pub report_overrides: VecMap<crate::reporting::AttrKey, crate::reporting::ReportSetting>,
    /// An imported device was heard from this run (its verification
    /// started); not persisted.
    pub import_contacted: bool,
    /// Last probe of an imported mains device not heard from yet; not
    /// persisted.
    pub import_probe_at: Option<Millis>,
    /// Probes sent to it this run (at most `IMPORT_PROBE_TRIES`).
    pub import_probes: u8,
    /// The IAS zone IDs of the zone endpoints after the first
    /// ([`Device::zone`]), `(ep, zone ID)`.
    pub zones: Vec<(u8, u8)>,
}

impl SchemaState {
    /// Checks the header's `length` and `chunk_size` (nonzero, at most
    /// [`SCHEMA_MAX_BLOB`] bytes in at most 256 chunks) and reserves the
    /// buffer the blob is read into; no memory for it is an error, not an
    /// abort.
    pub fn begin(&mut self) -> Result<(), String> {
        let len = usize::from(self.length.unwrap_or(0));
        let chunk = usize::from(self.chunk_size.unwrap_or(0));
        if len == 0 || chunk == 0 {
            return Err("empty schema".into());
        }
        if len > SCHEMA_MAX_BLOB || len.div_ceil(chunk) > 256 {
            return Err(format!(
                "schema of {len} bytes in {chunk}-byte chunks: more than 256 chunks or {SCHEMA_MAX_BLOB} bytes"
            ));
        }
        self.blob = Vec::new();
        self.blob
            .try_reserve_exact(len)
            .map_err(|_| format!("no memory for a {len}-byte schema"))
    }

    /// Index of the chunk read next.
    pub fn next_chunk(&self) -> u16 {
        match self.chunk_size {
            Some(c) if c > 0 => (self.blob.len() / usize::from(c)) as u16,
            _ => 0,
        }
    }

    /// Appends chunk `i` if it is the next one and exactly as long as the
    /// header makes it (`ChunkSize` bytes, the last one what remains of
    /// `SchemaLength`), before keeping any of it. `true`: the blob is
    /// complete.
    pub fn push_chunk(&mut self, i: u16, data: &[u8]) -> Result<bool, String> {
        let len = usize::from(self.length.unwrap_or(0));
        let chunk = usize::from(self.chunk_size.unwrap_or(0));
        let next = self.next_chunk();
        // 0: none expected (not begun, or complete).
        let want = if self.blob.capacity() < len {
            0
        } else {
            chunk.min(len - self.blob.len())
        };
        if i != next || want == 0 || data.len() != want {
            return Err(format!(
                "chunk {i} of {} bytes, expected chunk {next} of {want}",
                data.len()
            ));
        }
        self.blob.extend_from_slice(data);
        Ok(self.blob.len() == len)
    }

    /// Drops the blob read so far and its buffer.
    pub fn drop_blob(&mut self) {
        self.blob = Vec::new();
    }

    /// Nothing known (no self-description seen).
    pub fn is_empty(&self) -> bool {
        self.format.is_none()
            && self.hash.is_none()
            && self.length.is_none()
            && self.chunk_size.is_none()
            && self.blob.capacity() == 0
            && self.retries == 0
            && self.fragment.is_none()
            && self.error.is_none()
    }
}

impl ColdData for DeviceCold {
    crate::cold_empty!(DeviceCold);
    fn is_empty(&self) -> bool {
        self.interview_resumes == 0
            && self.interview_resume_at == 0
            && self.pinned.is_none()
            && self.options.is_empty()
            && self.later.is_empty()
            && self.warnings.is_empty()
            && self.refused.is_empty()
            && !self.refused_recheck
            && self.tuya_time_at.is_none()
            && self.tuya_asked.is_empty()
            && self.dedup.is_empty()
            && self.schema.is_empty()
            && self.tuya_query_at.is_none()
            && self.reporting.is_empty()
            && self.report_overrides.is_empty()
            && !self.import_contacted
            && self.import_probe_at.is_none()
            && self.import_probes == 0
            && self.zones.is_empty()
    }
}

impl Device {
    /// The IAS zone IDs the hub assigned the device's zone endpoints, `(ep,
    /// zone ID)`: unique among the hub's zones, kept with the device
    /// ([`crate::persist::ZONE_KEY`]).
    pub fn zones(&self) -> impl Iterator<Item = (u8, u8)> + '_ {
        let first = (self.zone != 0).then_some(((self.zone >> 8) as u8, self.zone as u8));
        first.into_iter().chain(self.cold.zones.iter().copied())
    }

    /// Replaces the device's zone IDs ([`Self::zones`]): the first in
    /// [`Self::zone`], the rest (a device with several zones) cold.
    pub fn set_zones(&mut self, zones: &[(u8, u8)]) {
        self.zone = zones
            .first()
            .map_or(0, |&(ep, z)| u16::from(ep) << 8 | u16::from(z));
        let rest = zones.get(1..).unwrap_or_default();
        if !rest.is_empty() || !self.cold.zones.is_empty() {
            self.cold.zones = rest.to_vec();
        }
    }

    /// A new device.
    pub fn new(id: String, kind: DeviceKind, now: Millis) -> Self {
        Self {
            id,
            kind,
            know: Know::default(),
            interview: InterviewStep::NodeDesc,
            interview_partial: false,
            attrs: AttrCache::default(),
            resolution: Resolution::none(),
            entities: Vec::new(),
            last_seen: Stamp::at(now),
            seen_kept: Stamp::NONE,
            last_seen_published: Stamp::NONE,
            lqi: None,
            rssi: None,
            link_stale: false,
            available: true,
            left: false,
            wait: Cold::default(),
            configure: Cold::default(),
            configure_restored: false,
            awake_until: now,
            user_name: None,
            disabled: false,
            diag: Diagnostics::default(),
            cold: Cold::default(),
            dispatch: Default::default(),
            refused_version: 0,
            refused_checked: Vec::new(),
            tuya_seq: 0,
            gp: None,
            fp_hash: None,
            identity_read_at: Stamp::NONE,
            imported: 0,
            zone: 0,
        }
    }

    /// IEEE of a Zigbee device.
    pub fn ieee(&self) -> Option<u64> {
        match self.kind {
            DeviceKind::Zigbee { ieee, .. } => Some(ieee),
            DeviceKind::Gp { .. } => None,
        }
    }

    /// NWK of a Zigbee device; `None`: not known in this network
    /// ([`crate::hub::Hub::set_address`]).
    pub fn nwk(&self) -> Option<u16> {
        match self.kind {
            DeviceKind::Zigbee { nwk, .. } if nwk < 0xFFF8 => Some(nwk),
            _ => None,
        }
    }

    /// The identity ([`Ident`]), in RAM.
    pub fn ident(&self) -> &Ident {
        self.know.ident()
    }

    /// The knowledge ([`crate::know`]), read from the stored record (for
    /// this use) when it is not in RAM.
    pub fn k(&self) -> KRef<'_> {
        self.know.get(&self.id)
    }

    /// The knowledge for a change, read from the stored record into RAM
    /// when it is not there; the identity follows the fingerprint.
    pub fn k_mut(&mut self) -> KMut<'_> {
        self.know.get_mut(&self.id)
    }

    /// Records attribute `(ep, cluster, attr, mfr)`'s value (`None`:
    /// unsupported) where it is kept ([`crate::know::cold_value`]);
    /// returns `(support changed, value changed)`.
    pub fn attr_set(
        &mut self,
        ep: u8,
        cluster: u16,
        attr: u16,
        mfr: Option<u16>,
        v: Option<ZclValue>,
    ) -> (bool, bool) {
        #[cfg(not(feature = "cold-data"))]
        return self.attrs.set(ep, cluster, attr, mfr, v);
        #[cfg(feature = "cold-data")]
        self.attr_set_cold(ep, cluster, attr, mfr, v)
    }

    #[cfg(feature = "cold-data")]
    fn attr_set_cold(
        &mut self,
        ep: u8,
        cluster: u16,
        attr: u16,
        mfr: Option<u16>,
        v: Option<ZclValue>,
    ) -> (bool, bool) {
        if !crate::know::cold_value(cluster, attr) {
            return self.attrs.set(ep, cluster, attr, mfr, v);
        }
        let k = (ep, cluster, attr, mfr);
        let support = if v.is_some() {
            Support::Supported
        } else {
            Support::Unsupported
        };
        let had = self.attrs.cold(&k);
        let old = self.attrs.set_cold(&k, support, v.is_some());
        let changed = if had || v.is_some() {
            let p = pack(&k);
            let mut kn = self.k_mut();
            match v {
                Some(v) => kn.values.insert(p, v.clone()).filter(|o| *o == v).is_none(),
                None => kn.values.remove(&p).is_some(),
            }
        } else {
            false
        };
        (old != Some(support), changed)
    }

    /// Sets attribute `k` where it is kept ([`Self::attr_set`]).
    pub fn attr_insert(&mut self, k: AttrKey, e: AttrEntry) {
        #[cfg(not(feature = "cold-data"))]
        self.attrs.insert(k, e);
        #[cfg(feature = "cold-data")]
        self.attr_insert_cold(k, e);
    }

    #[cfg(feature = "cold-data")]
    fn attr_insert_cold(&mut self, k: AttrKey, e: AttrEntry) {
        if !crate::know::cold_value(k.1, k.2) || e.support == Support::Unknown {
            self.attrs.insert(k, e);
            return;
        }
        let had = self.attrs.cold(&k);
        self.attrs.set_cold(&k, e.support, e.value.is_some());
        if had || e.value.is_some() {
            let p = pack(&k);
            let mut kn = self.k_mut();
            match e.value {
                Some(v) => {
                    kn.values.insert(p, v);
                }
                None => {
                    kn.values.remove(&p);
                }
            }
        }
    }

    /// Forgets attribute `k`.
    pub fn attr_remove(&mut self, k: &AttrKey) {
        #[cfg(feature = "cold-data")]
        if self.attrs.cold(k) {
            self.k_mut().values.remove(&pack(k));
        }
        self.attrs.remove(k);
    }

    /// The attributes with all their values (those of the knowledge read
    /// when one is asked for).
    pub fn attrs_view(&self) -> AttrsView<'_> {
        #[cfg(not(feature = "cold-data"))]
        return AttrsView(&self.attrs);
        #[cfg(feature = "cold-data")]
        AttrsView {
            dev: self,
            k: std::cell::OnceCell::new(),
        }
    }

    /// The attributes with all their values, those of the knowledge from
    /// `k`.
    pub fn attrs_with<'a>(&'a self, _k: &'a Knowledge) -> AttrsView<'a> {
        #[cfg(not(feature = "cold-data"))]
        return AttrsView(&self.attrs);
        #[cfg(feature = "cold-data")]
        AttrsView {
            dev: self,
            k: std::cell::OnceCell::from(KRef::Here(_k)),
        }
    }

    /// Effective power.
    pub fn power(&self) -> PowerKind {
        self.resolution
            .power
            .unwrap_or_else(|| self.ident().power())
    }

    /// The refused catalog definitions (best first) that would be chosen
    /// over the device's own definition if the hub had their features: all
    /// of them while it resolves to generic only, those that outrank its
    /// catalog definition (score, then priority) otherwise, none while a
    /// definition is pinned.
    pub fn refused_better(&self) -> Vec<&Refused> {
        if self.cold.refused.is_empty() {
            return Vec::new();
        }
        let chosen = self.resolution.layers.iter().rev().find(|l| {
            matches!(
                l.source,
                LayerSource::Catalog | LayerSource::Fetched | LayerSource::User
            )
        });
        let bar = match chosen {
            None => None,
            Some(l) if self.cold.pinned.is_some() || l.score.is_none() => return Vec::new(),
            Some(l) => Some((l.score.unwrap_or(0), l.priority)),
        };
        let mut v: Vec<&Refused> = self
            .cold
            .refused
            .iter()
            .filter(|r| bar.is_none_or(|b| (r.score, r.priority) > b))
            .collect();
        hub_vecmap::sort::sort_by_key(&mut v, |r| std::cmp::Reverse((r.score, r.priority)));
        // Once per definition (found in several shards).
        let mut seen: Vec<&str> = Vec::new();
        v.retain(|r| {
            let new = !seen.contains(&r.id.as_str());
            seen.push(&r.id);
            new
        });
        v
    }

    /// The definition the device would use if this firmware had its
    /// features, while it runs a lower-scoring catalog definition instead
    /// (`definition_approximate`): the best refused one that outranks its
    /// catalog or fetched definition. None for a device that is generic
    /// only (Find definition names those), pinned or on a user definition.
    pub fn approximate(&self) -> Option<&Refused> {
        let top = self.resolution.layers.iter().rev().find(|l| {
            matches!(
                l.source,
                LayerSource::Catalog | LayerSource::Fetched | LayerSource::User
            )
        })?;
        if top.source == LayerSource::User {
            return None;
        }
        self.refused_better().into_iter().next()
    }

    /// [`Self::approximate`] as the API shows it (device record,
    /// diagnostics).
    pub fn approximate_json(&self) -> Option<J> {
        self.approximate().map(|r| {
            json!({"better": format!("{} ({} {})", r.id, r.vendor, r.model), "needs": r.requires})
        })
    }

    /// Sleepy (RxOnWhenIdle = 0 or `device.sleepy`).
    pub fn sleepy(&self) -> bool {
        self.resolution
            .device
            .sleepy
            .unwrap_or_else(|| self.ident().sleepy())
    }

    /// Live entity by `(ep, key)`.
    pub fn entity(&self, ep: u8, key: &str) -> Option<&Entity> {
        self.entities
            .iter()
            .find(|e| !e.orphaned && e.r.ep == ep && e.r.def.key == key)
    }

    /// Entity index by uid.
    pub fn entity_index(&self, uid: &str) -> Option<usize> {
        self.entities.iter().position(|e| e.is(&self.id, uid))
    }

    /// The uid of entity `i`.
    pub fn uid(&self, i: usize) -> String {
        self.entities[i].uid(&self.id)
    }

    /// The state of entity `key` as an expression value (`state.<key>`).
    pub fn state_value(&self, key: &str) -> Value {
        self.entities
            .iter()
            .find(|e| !e.orphaned && e.r.def.key == key)
            .map_or(Value::Null, |e| e.state.value())
    }

    /// Display manufacturer.
    pub fn manufacturer(&self) -> Option<String> {
        self.resolution
            .vendor
            .as_deref()
            .map(str::to_string)
            .or_else(|| self.ident().manufacturer_name().map(String::from))
            .or_else(|| {
                self.ident()
                    .gp()
                    .and_then(|g| g.manufacturer_id)
                    .map(|m| format!("0x{m:04X}"))
            })
    }

    /// Display model.
    pub fn model(&self) -> Option<String> {
        self.resolution
            .model
            .as_deref()
            .map(str::to_string)
            .or_else(|| self.ident().model_id().map(String::from))
            .or_else(|| {
                self.ident()
                    .gp()
                    .map(|g| format!("GPD 0x{:02X}", g.device_id))
            })
    }

    /// Keep the original illuminance reading available to the UI without
    /// storing a second copy or reversing the rounded lux value.
    pub(crate) fn entity_state(&self, e: &Entity) -> J {
        let mut msg = e.state_msg(&self.id, self.available);
        if e.r.def.device_class.as_deref() == Some("illuminance")
            && e.r.def.unit.as_deref() == Some("lx")
            && !e.state.restored()
            && let Binding::Zcl(z) = &e.r.def.value.binding
            && z.cluster == crate::zcl::cluster::ILLUMINANCE
            && z.attr == 0
            && let Some(raw) = self
                .attrs
                .get(&(e.r.ep, z.cluster, z.attr, z.mfr))
                .and_then(|a| a.value)
                .and_then(ZclValue::as_i64)
        {
            msg["attributes"]["raw"] = raw.into();
        }
        msg
    }

    /// Device record (4.1).
    pub fn record(&self) -> J {
        let (ieee, src_id) = match &self.kind {
            DeviceKind::Zigbee { ieee, .. } => (Some(format!("{ieee:016x}")), None),
            DeviceKind::Gp { gpd_id } => (None, Some(gpd_id.device_id()[3..].to_string())),
        };
        let ident = self.ident();
        let model_id = match ident.gp() {
            Some(g) => match (g.manufacturer_id, g.model_id) {
                (Some(m), Some(md)) => Some(format!("0x{m:04X}/0x{md:04X}")),
                _ => None,
            },
            None => ident.model_id().map(String::from),
        };
        let mut v = json!({
            "id": self.id,
            "ieee": ieee,
            "nwk": self.nwk(),
            "src_id": src_id,
            "manufacturer": self.manufacturer(),
            "model": self.model(),
            "model_id": model_id,
            // Herdsman model of the resolved definition (device pictures).
            "definition_model": self.resolution.def_model,
            "sw_version": ident.sw_build_id(),
            "hw_version": ident.hw_version(),
            "name": self.user_name.clone().or_else(|| self.model()),
            "via": "hub",
            "power": self.power(),
            "available": self.available,
            "last_seen": self.seen_ms().map(|ms| ms as f64 / 1000.0),
            "lqi": self.lqi,
            "rssi": self.rssi,
            "warnings": self.cold.warnings,
            "interview": match (self.interview, self.interview_partial) {
                // Imported records not verified by the device yet.
                _ if self.imported != 0 => "imported",
                (InterviewStep::Done, false) => "complete",
                (InterviewStep::Done, true) => "partial",
                _ => "in_progress",
            },
            "disabled": self.disabled,
            "definition": self.resolution.layers.iter().map(|l| {
                let mut j = json!({"source": l.source, "id": l.id, "revision": l.revision, "content_hash": l.content_hash});
                if l.partial {
                    j["partial"] = true.into();
                }
                j
            }).collect::<Vec<_>>(),
        });
        // Only while it applies: device records of available devices keep
        // their fields.
        if self.left {
            v["unavailable_reason"] = "left".into();
        }
        if self.link_stale {
            v["link_stale"] = true.into();
        }
        // Sleepy: requests wait until it is next heard from (the web UI's
        // "press a button" hint).
        if self.sleepy() {
            v["sleepy"] = true.into();
        }
        // The Node descriptor's logical type and receiver (API 1.4).
        if let Some(t) = ident.logical_type() {
            v["logical_type"] = serde_json::to_value(t).unwrap_or_default();
        }
        if let Some(rx) = ident.rx_on_when_idle() {
            v["rx_on_when_idle"] = rx.into();
        }
        // Network events this run (absent: none).
        for k in ["rejoins", "announces", "leaves"] {
            if let Some(n) = self.diag.counters.get(k) {
                v[k] = (*n).into();
            }
        }
        if let Some(a) = self.approximate_json() {
            v["definition_approximate"] = a;
        }
        // How much of the device the hub exposes (API 1.13).
        let (support, gaps) = crate::coverage::support(
            self.resolution
                .layers
                .iter()
                .any(|l| l.source != LayerSource::Generic),
            v["interview"] != "complete",
            &self.resolution.gaps,
            &self.configure.unreportable,
        );
        v["support"] = support.into();
        if !gaps.is_empty() {
            v["support_gaps"] = gaps.into();
        }
        v
    }
}

fn platform_name_key(e: &EntityDef) -> Option<String> {
    e.translation_key.clone().or_else(|| {
        if e.name.is_none() && e.device_class.is_none() {
            Some(e.key.clone())
        } else {
            None
        }
    })
}

fn map_labels(v: &ValueDef) -> Vec<J> {
    v.transforms
        .map
        .iter()
        .map(|(_, l)| J::String(l.clone()))
        .collect()
}

fn part<'a>(e: &'a EntityDef, n: &str) -> Option<&'a ValueDef> {
    e.parts.iter().find(|(k, _)| k == n).map(|(_, v)| v)
}

/// HA capabilities of an entity (4.3).
pub fn capabilities(e: &EntityDef) -> Map<String, J> {
    let mut c = Map::new();
    let v = &e.value;
    match e.platform {
        Platform::Sensor => {
            if !v.transforms.map.is_empty() {
                c.insert("options".into(), J::Array(map_labels(v)));
            }
            if let Some(p) = v.transforms.precision {
                c.insert("suggested_display_precision".into(), p.into());
            } else if let Some(d) = v
                .transforms
                .div
                .filter(|d| *d >= 10.0 && (d.log10().fract() == 0.0))
            {
                c.insert(
                    "suggested_display_precision".into(),
                    (d.log10() as u32).into(),
                );
            }
        }
        Platform::Number => {
            c.insert(
                "native_min_value".into(),
                json!(v.limits.min.unwrap_or(0.0)),
            );
            c.insert(
                "native_max_value".into(),
                json!(v.limits.max.unwrap_or(100.0)),
            );
            c.insert(
                "native_step".into(),
                json!(
                    v.limits
                        .step
                        .unwrap_or_else(|| v.transforms.div.map_or(1.0, |d| 1.0 / d))
                ),
            );
            c.insert(
                "mode".into(),
                json!(v.limits.mode.clone().unwrap_or_else(|| "auto".into())),
            );
        }
        Platform::Select => {
            c.insert("options".into(), J::Array(map_labels(v)));
        }
        Platform::Text => {
            c.insert(
                "native_min".into(),
                json!(v.limits.min.unwrap_or(0.0) as u64),
            );
            c.insert(
                "native_max".into(),
                json!(v.limits.max.unwrap_or(255.0) as u64),
            );
            c.insert(
                "mode".into(),
                json!(v.limits.mode.clone().unwrap_or_else(|| "text".into())),
            );
            if let Some(crate::model::Codec::TuyaScheduleDay {
                transitions,
                variant: crate::model::ScheduleVariant::MultiDp,
                ..
            }) = &v.transforms.codec
            {
                let one = r"\d{2}:\d{2}/\d+(\.\d)?";
                c.insert(
                    "pattern".into(),
                    json!(format!(
                        "^{one}( {one}){{{}}}$",
                        transitions.saturating_sub(1)
                    )),
                );
            }
        }
        Platform::Event => {
            c.insert("event_types".into(), json!(e.event_types));
        }
        Platform::Light => {
            let mut modes = Vec::new();
            if part(e, "color_temp").is_some() {
                modes.push("color_temp");
            }
            if part(e, "color_x").is_some() {
                modes.push("xy");
            }
            if part(e, "hue").is_some() {
                modes.push("hs");
            }
            if modes.is_empty() {
                modes.push(if part(e, "brightness").is_some() {
                    "brightness"
                } else {
                    "onoff"
                });
            }
            c.insert("supported_color_modes".into(), json!(modes));
            c.insert("supported_features".into(), json!(["transition"]));
        }
        Platform::Cover => {
            let mut f = vec!["open", "close", "stop"];
            if part(e, "position").is_some() {
                f.push("set_position");
            }
            if part(e, "tilt").is_some() {
                f.push("set_tilt_position");
            }
            c.insert("supported_features".into(), json!(f));
        }
        Platform::Climate => {
            let mut f = Vec::new();
            if let Some(m) = part(e, "hvac_mode") {
                c.insert("hvac_modes".into(), J::Array(map_labels(m)));
                if m.transforms.map.iter().any(|(_, l)| l == "off") {
                    f.push("turn_off");
                    f.push("turn_on");
                }
            }
            if let Some(t) = part(e, "target_temperature") {
                f.push("target_temperature");
                c.insert("min_temp".into(), json!(t.limits.min.unwrap_or(7.0)));
                c.insert("max_temp".into(), json!(t.limits.max.unwrap_or(35.0)));
                c.insert(
                    "target_temperature_step".into(),
                    json!(t.limits.step.unwrap_or(0.5)),
                );
            }
            if let Some(p) = part(e, "preset") {
                f.push("preset_mode");
                c.insert("preset_modes".into(), J::Array(map_labels(p)));
            }
            if let Some(p) = part(e, "fan_mode") {
                f.push("fan_mode");
                c.insert("fan_modes".into(), J::Array(map_labels(p)));
            }
            c.insert("supported_features".into(), json!(f));
            c.insert("temperature_unit".into(), json!("°C"));
        }
        Platform::Lock => {
            c.insert("supported_features".into(), json!([]));
        }
        Platform::Fan => {
            c.insert("speed_count".into(), json!(3));
            c.insert("preset_modes".into(), json!([]));
            c.insert(
                "supported_features".into(),
                json!(["set_speed", "preset_mode", "turn_on", "turn_off"]),
            );
        }
        Platform::Valve => {
            c.insert(
                "reports_position".into(),
                json!(part(e, "position").is_some()),
            );
            let mut f = vec!["open", "close"];
            if part(e, "position").is_some() {
                f.push("set_position");
            }
            c.insert("supported_features".into(), json!(f));
        }
        Platform::Siren => {
            c.insert("supported_features".into(), json!(["turn_on", "turn_off"]));
        }
        _ => {}
    }
    for (k, v) in e.capabilities.iter() {
        c.insert(k.into(), v.to_json());
    }
    c
}

/// Whether `uid` names the entity `(ep, key)` of device `dev`
/// (`<dev>:<ep>:<key>`, the endpoint in decimal).
pub fn uid_names(uid: &str, dev: &str, ep: u8, key: &str) -> bool {
    let Some((e, k)) = uid
        .strip_prefix(dev)
        .and_then(|r| r.strip_prefix(':'))
        .and_then(|r| r.split_once(':'))
    else {
        return false;
    };
    k == key && e.parse::<u8>().ok() == Some(ep) && (e == "0" || !e.starts_with(['0', '+']))
}

impl Entity {
    /// The uid of this entity of device `device_id`: `<device id>:<ep>:<key>`
    /// (made when asked, not kept).
    pub fn uid(&self, device_id: &str) -> String {
        format!("{device_id}:{}:{}", self.r.ep, self.r.def.key)
    }

    /// Whether this entity of device `device_id` is `uid`.
    pub fn is(&self, device_id: &str, uid: &str) -> bool {
        uid_names(uid, device_id, self.r.ep, &self.r.def.key)
    }

    /// Entity record (4.2).
    pub fn record(&self, device_id: &str) -> J {
        let e = &self.r.def;
        let name = self
            .cold
            .user_name
            .clone()
            .or_else(|| e.name.clone())
            .or_else(|| {
                // Disambiguate keys on several endpoints by name, not key (4.2).
                e.ep_name
                    .as_ref()
                    .map(|n| format!("{} {n}", e.key.replace('_', " ")))
            });
        json!({
            "uid": self.uid(device_id),
            "device": device_id,
            "endpoint": self.r.ep,
            "key": e.key,
            "platform": e.platform,
            "device_class": e.device_class,
            "unit": e.unit,
            "state_class": e.state_class,
            "category": e.category,
            "enabled_default": self.cold.user_enabled.unwrap_or(e.enabled),
            "name": name,
            "translation_key": platform_name_key(e),
            "precision": e.value.transforms.precision,
            "capabilities": capabilities(e),
            "source": self.r.source,
            "orphaned": self.orphaned,
        })
    }

    /// HA state + attributes (4.5).
    pub fn ha_state(&self) -> (J, Map<String, J>) {
        let e = &self.r.def;
        let s = &self.state;
        let mut attrs = s.cold().attributes.clone();
        let pv = |n: &str| s.parts().get(n).cloned().unwrap_or_default();
        let onoff = |b: Value| match b.truthy() {
            Some(true) => J::from("on"),
            Some(false) => J::from("off"),
            None => J::Null,
        };
        let state = match e.platform {
            Platform::Light => {
                let mut put = |k: &str, v: J| {
                    if !v.is_null() {
                        attrs.insert(k.into(), v);
                    }
                };
                put("brightness", pv("brightness").to_json());
                put("color_temp_kelvin", pv("color_temp").to_json());
                if let (Some(x), Some(y)) = (pv("color_x").as_f64(), pv("color_y").as_f64()) {
                    put("xy_color", json!([x, y]));
                }
                if let (Some(h), Some(sa)) = (pv("hue").as_f64(), pv("saturation").as_f64()) {
                    put("hs_color", json!([h, sa]));
                }
                put("color_mode", pv("color_mode").to_json());
                for (k, v) in s.parts().iter() {
                    if !matches!(
                        k.as_str(),
                        "on_off"
                            | "brightness"
                            | "color_temp"
                            | "color_x"
                            | "color_y"
                            | "hue"
                            | "saturation"
                            | "color_mode"
                    ) {
                        put(k, v.to_json());
                    }
                }
                onoff(pv("on_off"))
            }
            Platform::Fan => {
                let mode = pv("fan_mode");
                let pct = match mode.as_str() {
                    Some("off") => Some(0),
                    Some("low") => Some(33),
                    Some("medium") => Some(66),
                    Some("high" | "on") => Some(100),
                    _ => None,
                };
                if let Some(p) = pct {
                    attrs.insert("percentage".into(), p.into());
                }
                if let Some(m @ ("auto" | "smart")) = mode.as_str() {
                    attrs.insert("preset_mode".into(), m.into());
                }
                match mode.as_str() {
                    Some("off") => J::from("off"),
                    Some(_) => J::from("on"),
                    None => onoff(pv("on_off")),
                }
            }
            Platform::Cover | Platform::Valve => {
                for (k, v) in s.parts().iter() {
                    if k != "state" {
                        let name = match k.as_str() {
                            "position" => "current_position",
                            "tilt" => "current_tilt_position",
                            o => o,
                        };
                        attrs.insert(name.into(), v.to_json());
                    }
                }
                match (s.parts().get("state"), pv("position").as_f64()) {
                    (Some(st), _) if !st.is_null() => st.to_json(),
                    (_, Some(p)) => J::from(if p > 0.0 { "open" } else { "closed" }),
                    _ => J::Null,
                }
            }
            Platform::Climate | Platform::Lock | Platform::Siren => {
                let primary = match e.platform {
                    Platform::Climate => "hvac_mode",
                    Platform::Lock => "state",
                    _ => "on_off",
                };
                for (k, v) in s.parts().iter() {
                    if k != primary {
                        attrs.insert(k.to_string(), v.to_json());
                    }
                }
                match e.platform {
                    Platform::Siren => onoff(if e.parts.is_empty() {
                        s.value()
                    } else {
                        pv(primary)
                    }),
                    _ => pv(primary).to_json(),
                }
            }
            Platform::Event => s.last_reported().get().map_or(J::Null, |t| json!(ts(t))),
            Platform::Sensor if e.device_class.as_deref() == Some("timestamp") => {
                s.value().as_f64().map_or(J::Null, |t| json!(t))
            }
            _ => s.value().to_json(),
        };
        if let Some(p) = &s.cold().pending {
            attrs.insert("pending".into(), p.clone());
        }
        (state, attrs)
    }

    /// State message (4.5).
    pub fn state_msg(&self, device_id: &str, available: bool) -> J {
        let (state, mut attrs) = self.ha_state();
        if self.state.restored() {
            attrs.insert("restored".into(), true.into());
        }
        json!({
            "uid": self.uid(device_id),
            "state": state,
            "attributes": attrs,
            "available": available && !self.orphaned,
            "last_changed": self.state.last_changed().get().map(ts),
            "last_reported": self.state.last_reported().get().map(ts),
        })
    }
}

/// `true` for value definitions the hub reads at configure.
pub fn readable(e: &EntityDef, v: &ValueDef) -> bool {
    e.access_of(v).read && matches!(v.binding, Binding::Zcl(_))
}

/// Category check helper.
pub fn is_config(e: &EntityDef) -> bool {
    e.category == Some(Category::Config)
}

/// Source label for diagnostics.
pub fn source_name(s: LayerSource) -> &'static str {
    match s {
        LayerSource::Generic => "generic",
        LayerSource::Catalog => "catalog",
        LayerSource::Fetched => "fetched",
        LayerSource::SelfDescription => "self_description",
        LayerSource::User => "user",
    }
}

/// The engine's devices in ID order, each in an allocation of its own,
/// found by binary search on [`Device::id`]: one pointer per device (no
/// second copy of the ID as a key, no B-tree nodes).
// Boxed: no block of every device's worth of contiguous RAM, and adding or
// removing one moves pointers only.
#[allow(clippy::vec_box)]
#[derive(Debug, Default)]
pub struct DeviceMap(
    Vec<Box<Device>>,
    #[cfg(feature = "cold-data")] Option<std::sync::Arc<ColdSource>>,
);

impl DeviceMap {
    fn find(&self, id: &str) -> Result<usize, usize> {
        self.0.binary_search_by(|d| d.id.as_str().cmp(id))
    }
    /// A device.
    pub fn get(&self, id: &str) -> Option<&Device> {
        self.find(id).ok().map(|i| &*self.0[i])
    }
    /// A device, mutable.
    pub fn get_mut(&mut self, id: &str) -> Option<&mut Device> {
        let i = self.find(id).ok()?;
        Some(&mut *self.0[i])
    }
    /// Whether `id` is a device.
    pub fn contains_key(&self, id: &str) -> bool {
        self.find(id).is_ok()
    }
    /// Adds or replaces a device (`id` is its [`Device::id`]).
    pub fn insert(&mut self, id: String, mut d: Device) {
        debug_assert_eq!(id, d.id);
        self.adopt(&mut d);
        match self.find(&d.id) {
            Ok(i) => *self.0[i] = d,
            Err(i) => self.0.insert(i, Box::new(d)),
        }
    }
    /// Device `id`, made by `make` if there is none.
    pub fn get_or_insert_with(&mut self, id: String, make: impl FnOnce() -> Device) -> &mut Device {
        let i = match self.find(&id) {
            Ok(i) => i,
            Err(i) => {
                let mut d = make();
                debug_assert_eq!(id, d.id);
                self.adopt(&mut d);
                self.0.insert(i, Box::new(d));
                i
            }
        };
        &mut self.0[i]
    }
    /// A device joining the map.
    #[cfg(feature = "cold-data")]
    fn adopt(&self, d: &mut Device) {
        d.know.src.clone_from(&self.1);
        d.know.added();
    }
    /// A device joining the map.
    #[cfg(not(feature = "cold-data"))]
    fn adopt(&self, _: &mut Device) {}
    /// Where the devices' knowledge is read from ([`crate::know`]).
    #[cfg(feature = "cold-data")]
    pub fn source(&self) -> Option<&std::sync::Arc<ColdSource>> {
        self.1.as_ref()
    }
    /// Sets where the devices' knowledge is read from.
    #[cfg(feature = "cold-data")]
    pub fn set_source(&mut self, src: Option<std::sync::Arc<ColdSource>>) {
        for d in &mut self.0 {
            d.know.src.clone_from(&src);
            d.know.added();
        }
        self.1 = src;
    }
    /// Drops a device.
    pub fn remove(&mut self, id: &str) -> Option<Box<Device>> {
        let i = self.find(id).ok()?;
        let d = self.0.remove(i);
        if self.0.len() < self.0.capacity() / 2 {
            self.0.shrink_to_fit();
        }
        Some(d)
    }
    /// The devices in ID order.
    pub fn values(&self) -> impl Iterator<Item = &Device> {
        self.0.iter().map(|d| &**d)
    }
    /// The devices in ID order, mutable.
    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut Device> {
        self.0.iter_mut().map(|d| &mut **d)
    }
    /// The IDs in order.
    pub fn keys(&self) -> impl Iterator<Item = &String> {
        self.0.iter().map(|d| &d.id)
    }
    /// `(ID, device)` in order.
    pub fn iter(&self) -> impl Iterator<Item = (&String, &Device)> {
        self.0.iter().map(|d| (&d.id, &**d))
    }
    /// Number of devices.
    pub fn len(&self) -> usize {
        self.0.len()
    }
    /// No devices.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl<K: std::borrow::Borrow<str> + ?Sized> std::ops::Index<&K> for DeviceMap {
    type Output = Device;
    fn index(&self, id: &K) -> &Device {
        self.get(id.borrow()).expect("no such device")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The own value comes back as it was set: floats (any but a NaN),
    /// integers of 48 bits, booleans and nothing inline, the rest (text,
    /// bytes, a NaN, a larger integer) in `StateMore`, which a packed value
    /// set afterwards frees; the times stay.
    #[test]
    fn entity_state_values_survive_their_packed_form() {
        let inline = [
            Value::Null,
            Value::Bool(false),
            Value::Bool(true),
            Value::Int(0),
            Value::Int(-1),
            Value::Int(Packed::INT_MIN),
            Value::Int(Packed::INT_MAX),
            Value::Float(0.0),
            Value::Float(-0.0),
            Value::Float(21.5),
            Value::Float(f64::INFINITY),
            Value::Float(f64::NEG_INFINITY),
            Value::Float(f64::MIN_POSITIVE / 2.0),
            Value::Float(-f64::MAX),
        ];
        let more = [
            Value::Int(Packed::INT_MAX + 1),
            Value::Int(Packed::INT_MIN - 1),
            Value::Int(i64::MIN),
            Value::Float(f64::NAN),
            Value::Float(f64::from_bits(0xFFFC_0000_0000_0001)),
            Value::Str("schedule".into()),
            Value::Bytes(vec![1, 2, 3]),
        ];
        let mut s = EntityState::default();
        assert_eq!(s.value(), Value::Null);
        s.set_changed(Stamp::at(1_700_000_000_123));
        for v in inline.iter().chain(&more) {
            s.set_value(v.clone());
            let back = s.value();
            match (v, &back) {
                (Value::Float(a), Value::Float(b)) => assert_eq!(a.to_bits(), b.to_bits(), "{v:?}"),
                _ => assert_eq!(back, *v),
            }
            assert!(
                !v.as_f64().is_some_and(f64::is_nan) || !s.value_is(v),
                "NaN equals nothing"
            );
            assert!(
                v.as_f64().is_some_and(f64::is_nan) || s.value_is(v),
                "{v:?}"
            );
            assert_eq!(
                s.more.is_set(),
                more.contains(v) || v.as_f64().is_some_and(f64::is_nan),
                "{v:?}"
            );
            s.set_value(Value::Int(7));
            assert!(!s.more.is_set(), "{v:?}");
        }
        assert_eq!(s.last_changed(), Stamp::at(1_700_000_000_123));
        assert_eq!(std::mem::size_of::<Packed>(), 8);
    }

    /// Both times come back to the millisecond, inline for any engine time
    /// (a value unchanged for years, a report without a change known),
    /// `set_changed` keeps `last_reported`, and `restored` is apart.
    #[test]
    fn entity_state_times_survive_their_compact_form() {
        const DAY: u64 = 86_400_000;
        let t0 = 1_700_000_000_123;
        let mut s = EntityState::default();
        assert_eq!(
            (s.last_changed(), s.last_reported(), s.restored()),
            (Stamp::NONE, Stamp::NONE, false)
        );
        // Reported without a change known.
        s.set_reported(Stamp::at(t0));
        assert_eq!(s.last_reported(), Stamp::at(t0));
        s.set_changed(Stamp::at(t0 - 5));
        assert_eq!(
            (s.last_changed(), s.last_reported()),
            (Stamp::at(t0 - 5), Stamp::at(t0))
        );
        assert!(!s.more.is_set());
        for r in [
            t0,
            t0 + 1,
            t0 - 1,
            t0 + 13 * DAY,
            t0 - 13 * DAY,
            t0 + 30 * DAY,
            t0 + 400 * DAY,
            t0 + 100 * 365 * DAY,
            0,
        ] {
            for restored in [false, true] {
                s.set_restored(restored);
                s.set_reported(Stamp::at(r));
                assert_eq!(
                    (s.last_reported(), s.last_changed(), s.restored()),
                    (Stamp::at(r), Stamp::at(t0 - 5), restored)
                );
                s.tidy(true);
                assert!(!s.more.is_set(), "{r}");
            }
        }
        // A change keeps the report time.
        s.set_reported(Stamp::at(t0));
        s.set_changed(Stamp::at(t0 - 20 * DAY));
        assert_eq!(s.last_reported(), Stamp::at(t0));
        s.set_changed(Stamp::NONE);
        assert_eq!(
            (s.last_changed(), s.last_reported()),
            (Stamp::NONE, Stamp::at(t0))
        );
        // Not engine times (beyond 2^48 ms): kept apart, still exact.
        let far = u64::MAX - 10;
        s.set_changed(Stamp::at(far));
        assert_eq!(
            (s.last_changed(), s.last_reported()),
            (Stamp::at(far), Stamp::at(t0))
        );
        assert!(s.more.is_set());
        s.set_reported(Stamp::at(far - 3));
        assert_eq!(s.last_reported(), Stamp::at(far - 3));
        s.set_changed(Stamp::at(t0));
        assert_eq!(
            (s.last_changed(), s.last_reported()),
            (Stamp::at(t0), Stamp::at(far - 3))
        );
        s.set_reported(Stamp::NONE);
        s.tidy(true);
        assert_eq!(s.last_reported(), Stamp::NONE);
        assert!(!s.more.is_set());
        // Parts and the cold part share the one allocation.
        s.parts_mut().insert(Sym::new("x"), Value::Int(1));
        s.cold_mut().errors = 1;
        assert_eq!(s.parts().get("x"), Some(&Value::Int(1)));
        s.cold_mut().errors = 0;
        s.tidy(true);
        assert!(s.more.is_set() && s.cold_if_set().is_none());
        s.parts_mut().clear();
        s.tidy(true);
        assert!(!s.more.is_set());
    }

    #[test]
    fn the_frame_log_keeps_the_last_frames_in_order() {
        let mut f = FrameLog::default();
        for i in 0..5u8 {
            f.push(
                1000 + u64::from(i),
                0x0400 + u16::from(i),
                &vec![i; usize::from(i)],
                usize::from(i),
                3,
            );
        }
        let got: Vec<(Millis, u16, Vec<u8>)> =
            f.iter().map(|(t, c, p, _)| (t, c, p.to_vec())).collect();
        assert_eq!(
            got,
            [
                (1002, 0x0402, vec![2, 2]),
                (1003, 0x0403, vec![3, 3, 3]),
                (1004, 0x0404, vec![4, 4, 4, 4]),
            ]
        );
        assert_eq!(f.len(), 3);
        // A smaller limit drops the oldest.
        f.push(2000, 6, &[], 0, 1);
        assert_eq!(f.iter().map(|x| x.0).collect::<Vec<_>>(), [2000]);
        // Of some only the first bytes are kept, and how long they were.
        f.push(2001, 0x0021, &[9; 300], 3, 3);
        f.push(2002, 6, &[1, 2], 2, 3);
        let got: Vec<_> = f.iter().skip(1).collect();
        let expected: [(_, _, &[u8], _); 2] =
            [(2001, 0x0021, &[9; 3], Some(300)), (2002, 6, &[1, 2], None)];
        assert_eq!(got, expected);
        f.pop_oldest();
        f.pop_oldest();
        assert_eq!(f.iter().map(|x| x.0).collect::<Vec<_>>(), [2002]);
    }

    #[test]
    fn the_attribute_cache_is_in_key_order() {
        let mut a = AttrCache::default();
        let keys = [
            (2, 0x0000, 0x0005, None),
            (1, 0x0402, 0x0000, Some(0x115F)),
            (1, 0x0402, 0x0000, None),
            (1, 0x0000, 0xFFFF, None),
            (1, 0xFCC0, 0x00F7, Some(0)),
        ];
        for (n, k) in keys.iter().enumerate() {
            let v = (n % 2 == 0).then_some(ZclValue::Uint(n as u64));
            a.insert(
                *k,
                AttrEntry {
                    support: if v.is_some() {
                        Support::Supported
                    } else {
                        Support::Unsupported
                    },
                    value: v,
                },
            );
        }
        let mut want = keys.to_vec();
        want.sort();
        assert_eq!(a.keys().collect::<Vec<_>>(), want);
        assert_eq!(
            a.get(&(2, 0, 5, None)).unwrap().value,
            Some(&ZclValue::Uint(0))
        );
        assert_eq!(
            a.get(&(1, 0x0402, 0, Some(0x115F))).unwrap().support,
            Support::Unsupported
        );
        assert!(a.get(&(1, 0x0402, 0, Some(0x115E))).is_none());
        // A value replaced by none, then the entry removed.
        assert_eq!(a.set(2, 0, 5, None, None), (true, true));
        assert_eq!(a.get(&(2, 0, 5, None)).unwrap().value, None);
        assert!(a.remove(&(2, 0, 5, None)).is_some());
        assert_eq!(a.len(), 4);
    }

    #[test]
    fn uids_name_endpoint_and_key() {
        assert!(uid_names(
            "zb:00124b0001020304:1:temperature",
            "zb:00124b0001020304",
            1,
            "temperature"
        ));
        assert!(uid_names("gp:0001:242:action", "gp:0001", 242, "action"));
        assert!(!uid_names(
            "zb:00124b0001020304:01:temperature",
            "zb:00124b0001020304",
            1,
            "temperature"
        ));
        assert!(!uid_names(
            "zb:00124b0001020304:1:temperature",
            "zb:00124b000102030",
            1,
            "temperature"
        ));
        assert!(!uid_names(
            "zb:00124b0001020304:2:temperature",
            "zb:00124b0001020304",
            1,
            "temperature"
        ));
    }
}
