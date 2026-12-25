//! Compact device records: the stored form of a [`DeviceSnapshot`],
//! about 8× smaller than its JSON, lossless (`decode(encode(s)) == s`).
//!
//! ```text
//! record   = 0xB7 format(1) flags(varint) kind [id] [node_desc] fingerprint
//!            [active_eps] attrs [configure_hash] ops [paired] [user_name]
//!            [pinned] [imported] [refused_version refused_checked]
//!            [unreportable] [warnings] [options] [entities] [reporting]
//!            [refused] [gp] [schema]
//! ```
//!
//! - The first byte, `0xB7`, is never `{`: the registry tells a compact
//!   record from a JSON one (0.4.x) by it. A format byte follows; a
//!   reader refuses formats and flag bits it does not know.
//! - Nothing is stored that the record gives otherwise: the device ID when
//!   it is the kind's (`zb:<ieee>`, `gp:<srcid>`), the active endpoints
//!   when they are the fingerprint's, the fingerprint's Basic and node
//!   descriptor fields when they are what the attribute cache and the node
//!   descriptor say (a mask names those stored), the device ID in entity
//!   uids. Absent, empty, false and zero fields take no byte (flags).
//! - Integers are LEB128 varints, the IEEE address and the node descriptor
//!   raw; clusters one byte through a frozen table of common ones (or a
//!   64-bit bitset when shorter); attributes grouped by endpoint and
//!   cluster, their IDs as small deltas in the entry's header byte; ZCL
//!   values with a type tag (an unsigned value below 240 is the tag).
//! - Configure op keys (`bind:1:0006`, `report:1:0402:-:0000/0x29/10/3600/
//!   Some(10.0)`) are parsed into their fields, and kept as text when
//!   formatting them again would not give the same key: the engine and
//!   the API keep their keys, and a decoded record is the same JSON (no
//!   hashes, which could not be turned back into keys for an export).
//!
//! Untrusted bytes (a damaged or foreign value) give an [`Error`], never a
//! panic, and allocate no more than their length justifies.

pub mod last;
pub mod wire;

pub use wire::Error;
use wire::{R, W};

use crate::device::{DeviceKind, Refused};
use crate::fingerprint::{EndpointFp, Fingerprint, GpFingerprint};
use crate::gp::types::{GpSinkRecord, GpdId};
use crate::persist::{
    AttrSnap, DeviceSnapshot, EntitySnap, GpPairing, GpSnap, ReportSnap, SNAPSHOT_VERSION,
    SchemaSnap,
};
use crate::reporting::ReportSetting;
use crate::vecmap::VecMap;
use crate::zcl::ZclValue;
use crate::zdo::{LogicalType, NodeDescriptor};

/// First byte of a compact record.
pub const MAGIC: u8 = 0xB7;
/// Format of the records this build writes (and the newest it reads).
pub const FORMAT: u8 = 1;

const INTERVIEWED: u32 = 1;
const NODE_DESC: u32 = 1 << 1;
const CHASH_RAW: u32 = 1 << 2;
const CHASH_TEXT: u32 = 1 << 3;
const PARTIAL: u32 = 1 << 4;
const ID: u32 = 1 << 5;
const ACTIVE_EPS: u32 = 1 << 6;
const GP_KIND: u32 = 1 << 7;
const DISABLED: u32 = 1 << 8;
const USER_NAME: u32 = 1 << 9;
const PINNED: u32 = 1 << 10;
const PAIRED: u32 = 1 << 11;
const IMPORTED: u32 = 1 << 12;
const REFUSED_V: u32 = 1 << 13;
const RECHECK: u32 = 1 << 14;
const GP: u32 = 1 << 15;
const SCHEMA: u32 = 1 << 16;
const UNREPORTABLE: u32 = 1 << 17;
const WARNINGS: u32 = 1 << 18;
const OPTIONS: u32 = 1 << 19;
const ENTITIES: u32 = 1 << 20;
const REPORTING: u32 = 1 << 21;
const REFUSED: u32 = 1 << 22;
const KNOWN: u32 = (1 << 23) - 1;

/// What the record of a device that left by itself starts with: the magic,
/// the format and one more flag, alone, that no reader of plain records
/// knows ([`decode`] refuses it, also that of a build before: the device
/// does not come up there, a new pairing replaces the record). A sequence
/// number (four bytes), the extended PAN ID of the network it left (eight)
/// and a plain record follow.
const DEPARTED: [u8; 6] = [MAGIC, FORMAT, 0x80, 0x80, 0x80, 0x04];

/// The record of a device that left network `epid` as number `seq`, `s` what
/// is kept.
pub fn encode_departed(seq: u32, epid: [u8; 8], s: &DeviceSnapshot) -> Vec<u8> {
    [&DEPARTED[..], &seq.to_le_bytes(), &epid, &encode(s)].concat()
}

/// The number, the network and the plain record of an [`encode_departed`]
/// one; `None`: it is another.
pub fn departed(b: &[u8]) -> Option<(u32, [u8; 8], &[u8])> {
    let (seq, rest) = b.strip_prefix(&DEPARTED)?.split_first_chunk()?;
    let (epid, plain) = rest.split_first_chunk()?;
    Some((u32::from_le_bytes(*seq), *epid, plain))
}

/// The device ID a kind gives.
fn kind_id(k: &DeviceKind) -> String {
    match k {
        DeviceKind::Zigbee { ieee, .. } => format!("zb:{ieee:016x}"),
        DeviceKind::Gp { gpd_id } => gpd_id.device_id(),
    }
}

/// A Basic attribute's value (any endpoint, no manufacturer code).
fn basic(attrs: &[AttrSnap], a: u16) -> Option<&ZclValue> {
    attrs
        .iter()
        .find(|x| x.1 == 0 && x.2 == a && x.3.is_none() && x.5.is_some())?
        .5
        .as_ref()
}

fn basic_str(attrs: &[AttrSnap], a: u16) -> Option<String> {
    match basic(attrs, a)? {
        ZclValue::String(s) => Some(s.clone()),
        _ => None,
    }
}

fn basic_u32(attrs: &[AttrSnap], a: u16) -> Option<u32> {
    match basic(attrs, a)? {
        ZclValue::Uint(u) => u32::try_from(*u).ok(),
        _ => None,
    }
}

/// The fingerprint fields the attribute cache and node descriptor give.
#[inline(never)]
fn derived(attrs: &[AttrSnap], nd: Option<&NodeDescriptor>) -> Fingerprint {
    Fingerprint {
        manufacturer_name: basic_str(attrs, 4),
        model_id: basic_str(attrs, 5),
        mfr_code: nd.map(|n| n.manufacturer_code),
        logical_type: nd.map(|n| n.logical_type),
        power_source: basic_u32(attrs, 7).and_then(|v| u8::try_from(v).ok()),
        rx_on_when_idle: nd.map(NodeDescriptor::rx_on_when_idle),
        mac_mains: nd.map(NodeDescriptor::mains_powered),
        app_version: basic_u32(attrs, 1),
        stack_version: basic_u32(attrs, 2),
        hw_version: basic_u32(attrs, 3),
        zcl_version: basic_u32(attrs, 0),
        date_code: basic_str(attrs, 6),
        sw_build_id: basic_str(attrs, 0x4000),
        ..Default::default()
    }
}

fn lt_code(l: LogicalType) -> u8 {
    match l {
        LogicalType::Coordinator => 0,
        LogicalType::Router => 1,
        LogicalType::EndDevice => 2,
        LogicalType::Unknown => 3,
    }
}

fn lt_of(r: &mut R, c: u8) -> LogicalType {
    match c {
        0 => LogicalType::Coordinator,
        1 => LogicalType::Router,
        2 => LogicalType::EndDevice,
        3 => LogicalType::Unknown,
        _ => {
            r.fail("logical type");
            LogicalType::Unknown
        }
    }
}

fn is_hex32(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

// --- configure op keys ---------------------------------------------------

/// The words an op key starts with (`{word}:{ep}:{cluster:04x}:{rest}`).
const WORDS: [&str; 6] = ["bind", "read", "report", "write", "cmd", "group"];
const OP_TEXT: u8 = 0;
const OP_BIND: u8 = 1;
const OP_READ: u8 = 2;
const OP_REPORT: u8 = 3;
/// `OP_WORD + i`: `WORDS[i]`, endpoint, cluster and the rest as text.
const OP_WORD: u8 = 4;
const OP_MFR: u8 = 0x40;
const OP_DONE: u8 = 0x80;

/// One reporting configuration in a `report:` key.
struct Rec {
    attr: u16,
    ty: u8,
    min: u16,
    max: u16,
    change: Option<f64>,
}

/// A parsed op key.
enum Op<'a> {
    Bind(u8, u16),
    Read(u8, u16, Option<u16>, Vec<u16>),
    Report(u8, u16, Option<u16>, Vec<Rec>),
    Word(u8, u8, u16, &'a str),
}

/// The key, as the engine writes it.
fn op_key(o: &Op) -> String {
    use core::fmt::Write;
    let (w, ep, c, m) = match o {
        Op::Bind(ep, c) => (0, ep, c, None),
        Op::Read(ep, c, m, _) | Op::Report(ep, c, m, _) => {
            (1 + u8::from(matches!(o, Op::Report(..))), ep, c, Some(m))
        }
        Op::Word(w, ep, c, _) => (*w, ep, c, None),
    };
    let mut k = String::with_capacity(48);
    let _ = write!(k, "{}:{ep}:{c:04x}", WORDS[usize::from(w)]);
    match m {
        Some(None) => k.push_str(":-:"),
        Some(Some(m)) => {
            let _ = write!(k, ":{m:04x}:");
        }
        None => {}
    }
    match o {
        Op::Bind(..) => {}
        Op::Read(.., attrs) => {
            for (i, a) in attrs.iter().enumerate() {
                let _ = write!(k, "{}{a:04x}", if i > 0 { "," } else { "" });
            }
        }
        Op::Report(.., recs) => {
            for (i, r) in recs.iter().enumerate() {
                let sep = if i > 0 { "," } else { "" };
                let _ = write!(
                    k,
                    "{sep}{:04x}/0x{:02X}/{}/{}/{:?}",
                    r.attr,
                    r.ty,
                    r.min,
                    r.max,
                    zdef::num::OptF64(r.change)
                );
            }
        }
        Op::Word(.., rest) => {
            k.push(':');
            k.push_str(rest);
        }
    }
    k
}

fn hex4(s: &str) -> Option<u16> {
    (s.len() == 4).then(|| u16::from_str_radix(s, 16).ok())?
}

fn mfr_of(s: &str) -> Option<Option<u16>> {
    if s == "-" {
        Some(None)
    } else {
        hex4(s).map(Some)
    }
}

#[inline(never)]
fn rec_of(s: &str) -> Option<Rec> {
    let mut f = s.split('/');
    let attr = hex4(f.next()?)?;
    let ty = u8::from_str_radix(f.next()?.strip_prefix("0x")?, 16).ok()?;
    let min = f.next()?.parse().ok()?;
    let max = f.next()?.parse().ok()?;
    let change = match f.next()? {
        "None" => None,
        c => Some(crate::num::parse_f64(
            c.strip_prefix("Some(")?.strip_suffix(')')?,
        )?),
    };
    f.next().is_none().then_some(Rec {
        attr,
        ty,
        min,
        max,
        change,
    })
}

/// The fields of an op key that formats back to itself.
#[inline(never)]
fn op_of(k: &str) -> Option<Op<'_>> {
    let mut p = k.splitn(4, ':');
    let word = p.next()?;
    let w = WORDS.iter().position(|w| *w == word)? as u8;
    let ep: u8 = p.next()?.parse().ok()?;
    let c = hex4(p.next()?)?;
    let rest = p.next();
    let specific = || -> Option<Op> {
        let (m, list) = rest?.split_once(':')?;
        let m = mfr_of(m)?;
        match w {
            1 => Some(Op::Read(
                ep,
                c,
                m,
                list.split(',').map(hex4).collect::<Option<_>>()?,
            )),
            2 => Some(Op::Report(
                ep,
                c,
                m,
                list.split(',').map(rec_of).collect::<Option<_>>()?,
            )),
            _ => None,
        }
    };
    let op = match (w, rest) {
        (0, None) => Op::Bind(ep, c),
        (_, Some(rest)) => specific().unwrap_or(Op::Word(w, ep, c, rest)),
        _ => return None,
    };
    (op_key(&op) == k).then_some(op)
}

#[inline(never)]
fn put_op(w: &mut W, k: &str, done: bool) {
    let d = if done { OP_DONE } else { 0 };
    let head = |w: &mut W, kind: u8, ep: u8, c: u16, m: Option<u16>| {
        w.u8(d | kind | if m.is_some() { OP_MFR } else { 0 });
        w.u8(ep);
        w.cluster(c);
        if let Some(m) = m {
            w.u16(m);
        }
    };
    match op_of(k) {
        Some(Op::Bind(ep, c)) => head(w, OP_BIND, ep, c, None),
        Some(Op::Read(ep, c, m, attrs)) => {
            head(w, OP_READ, ep, c, m);
            w.var(attrs.len() as u64);
            attrs.iter().for_each(|a| w.var((*a).into()));
        }
        Some(Op::Report(ep, c, m, recs)) => {
            head(w, OP_REPORT, ep, c, m);
            w.var(recs.len() as u64);
            for r in recs {
                w.var(r.attr.into());
                w.u8(r.ty);
                w.var(r.min.into());
                w.var(r.max.into());
                w.amount(r.change);
            }
        }
        Some(Op::Word(word, ep, c, rest)) => {
            head(w, OP_WORD + word, ep, c, None);
            w.str(rest);
        }
        None => {
            w.u8(d | OP_TEXT);
            w.str(k);
        }
    }
}

#[inline(never)]
fn get_op(r: &mut R) -> (String, bool) {
    let h = r.u8();
    let (kind, done) = (h & 0x3F, h & OP_DONE != 0);
    if kind == OP_TEXT {
        return (r.str(), done);
    }
    if kind >= OP_WORD + WORDS.len() as u8
        || (h & OP_MFR != 0 && !matches!(kind, OP_READ | OP_REPORT))
    {
        r.fail("op kind");
        return (String::new(), done);
    }
    let (ep, c) = (r.u8(), r.cluster());
    let m = if h & OP_MFR != 0 { Some(r.u16()) } else { None };
    let op = match kind {
        OP_BIND => Op::Bind(ep, c),
        OP_READ => {
            let n = r.count(1);
            Op::Read(ep, c, m, (0..n).map(|_| r.var16()).collect())
        }
        OP_REPORT => {
            let n = r.count(5);
            let recs = (0..n)
                .map(|_| Rec {
                    attr: r.var16(),
                    ty: r.u8(),
                    min: r.var16(),
                    max: r.var16(),
                    change: r.amount(),
                })
                .collect();
            Op::Report(ep, c, m, recs)
        }
        _ => {
            let rest = r.str();
            return (op_key(&Op::Word(kind - OP_WORD, ep, c, &rest)), done);
        }
    };
    (op_key(&op), done)
}

// --- record --------------------------------------------------------------

fn put_gpd(w: &mut W, g: &GpdId) {
    match *g {
        GpdId::SrcId(s) => {
            w.u8(0);
            w.raw(&s.to_le_bytes());
        }
        GpdId::Ieee { ieee, endpoint } => {
            w.u8(1);
            w.raw(&ieee.to_le_bytes());
            w.u8(endpoint);
        }
    }
}

fn get_gpd(r: &mut R) -> GpdId {
    match r.u8() {
        0 => GpdId::SrcId(u32::from_le_bytes(r.array())),
        1 => GpdId::Ieee {
            ieee: u64::from_le_bytes(r.array()),
            endpoint: r.u8(),
        },
        _ => {
            r.fail("GPD ID");
            GpdId::SrcId(0)
        }
    }
}

fn opt_bool(b: Option<bool>) -> Option<u64> {
    b.map(u64::from)
}

/// The compact record of `s`.
#[inline(never)]
pub fn encode(s: &DeviceSnapshot) -> Vec<u8> {
    let mut w = W(Vec::with_capacity(320));
    let id = kind_id(&s.kind);
    let aeps = s
        .active_eps
        .iter()
        .copied()
        .ne(s.fp.endpoints.iter().map(|e| e.ep));
    let hash = s.configure_hash.as_deref();
    // In flag order: INTERVIEWED (bit 0) … REFUSED (bit 22).
    let f = [
        s.interviewed,
        s.node_desc.is_some(),
        hash.is_some_and(is_hex32),
        hash.is_some_and(|h| !is_hex32(h)),
        s.interview_partial,
        s.id != id,
        aeps,
        matches!(s.kind, DeviceKind::Gp { .. }),
        s.disabled,
        s.user_name.is_some(),
        s.pinned.is_some(),
        s.paired != 0,
        s.imported != 0,
        s.refused_version != 0 || !s.refused_checked.is_empty(),
        s.refused_recheck,
        s.gp.is_some(),
        s.schema.is_some(),
        !s.unreportable.is_empty(),
        !s.warnings.is_empty(),
        !s.options.is_empty(),
        !s.entities.is_empty(),
        !s.reporting.is_empty(),
        !s.refused.is_empty(),
    ]
    .iter()
    .rev()
    .fold(0u32, |m, &b| m << 1 | u32::from(b));
    w.u8(MAGIC);
    w.u8(FORMAT);
    w.var(f.into());
    match &s.kind {
        DeviceKind::Zigbee { ieee, nwk } => {
            w.raw(&ieee.to_le_bytes());
            w.u16(*nwk);
        }
        DeviceKind::Gp { gpd_id } => put_gpd(&mut w, gpd_id),
    }
    if f & ID != 0 {
        w.str(&s.id);
    }
    if let Some(n) = &s.node_desc {
        w.u8(lt_code(n.logical_type));
        w.u8(n.mac_capabilities);
        w.u16(n.manufacturer_code);
        w.u8(n.max_buffer_size);
        w.u16(n.max_incoming_transfer);
        w.u16(n.server_mask);
        w.u16(n.max_outgoing_transfer);
    }
    put_fingerprint(&mut w, s);
    if aeps {
        w.bytes(&s.active_eps);
    }
    put_attrs(&mut w, &s.attrs);
    if let Some(h) = hash {
        if f & CHASH_RAW != 0 {
            let b = h.as_bytes();
            let nib = |c: u8| if c <= b'9' { c - b'0' } else { c - b'a' + 10 };
            (0..16).for_each(|i| w.u8(nib(b[2 * i]) << 4 | nib(b[2 * i + 1])));
        } else {
            w.str(h);
        }
    }
    w.var(s.configure_done.len() as u64);
    for (k, v) in s.configure_done.iter() {
        put_op(&mut w, k, *v);
    }
    if s.paired != 0 {
        w.var(s.paired.into());
    }
    for x in [&s.user_name, &s.pinned].into_iter().flatten() {
        w.str(x);
    }
    if s.imported != 0 {
        w.u8(s.imported);
    }
    if f & REFUSED_V != 0 {
        w.var(s.refused_version);
        w.bytes(&s.refused_checked);
    }
    put_extra(&mut w, s, f);
    if let Some(g) = &s.gp {
        if let Some(p) = &g.pairing {
            // 3: the pairing of the hub's own sink. Hubs up to 0.7.5 refuse
            // such a record: they keep it, and leave the device out.
            w.u8(3);
            w.bytes(&p.0);
        }
        match &g.sink {
            None => w.u8(0),
            Some(k) => {
                // 2: with the GPD's key, as hubs up to 0.7.4 wrote it.
                w.u8(1);
                put_gpd(&mut w, &k.gpd_id);
                w.raw(&[k.device_id, k.communication_mode]);
                w.u16(k.group);
                w.u16(k.assigned_alias);
                w.raw(&[k.flags, k.security_level, k.key_type]);
                w.var(k.frame_counter.into());
                w.u8(k.groupcast_radius);
            }
        }
        w.u8(g.security_level);
    }
    if let Some(sc) = &s.schema {
        w.bytes(&sc.hash);
        w.bytes(&sc.cbor);
    }
    w.0
}

/// The fingerprint fields that differ from the derived ones, in mask order.
#[inline(never)]
fn put_fingerprint(w: &mut W, s: &DeviceSnapshot) {
    let (fp, d) = (&s.fp, derived(&s.attrs, s.node_desc.as_ref()));
    let lt = |l: Option<LogicalType>| l.map(|l| u64::from(lt_code(l)));
    let diff = [
        fp.manufacturer_name != d.manufacturer_name,
        fp.model_id != d.model_id,
        fp.mfr_code != d.mfr_code,
        fp.logical_type != d.logical_type,
        fp.power_source != d.power_source,
        fp.rx_on_when_idle != d.rx_on_when_idle,
        fp.mac_mains != d.mac_mains,
        fp.app_version != d.app_version,
        fp.stack_version != d.stack_version,
        fp.hw_version != d.hw_version,
        fp.zcl_version != d.zcl_version,
        fp.date_code != d.date_code,
        fp.sw_build_id != d.sw_build_id,
        fp.self_description.is_some(),
        fp.gp.is_some(),
    ];
    w.var(diff.iter().rev().fold(0, |m, &x| m << 1 | u64::from(x)));
    let nums = [
        (2, fp.mfr_code.map(u64::from)),
        (3, lt(fp.logical_type)),
        (4, fp.power_source.map(u64::from)),
        (5, opt_bool(fp.rx_on_when_idle)),
        (6, opt_bool(fp.mac_mains)),
        (7, fp.app_version.map(u64::from)),
        (8, fp.stack_version.map(u64::from)),
        (9, fp.hw_version.map(u64::from)),
        (10, fp.zcl_version.map(u64::from)),
    ];
    for (i, x) in [(0, &fp.manufacturer_name), (1, &fp.model_id)] {
        if diff[i] {
            w.opt_str(x.as_deref());
        }
    }
    for (i, x) in nums {
        if diff[i] {
            w.opt_var(x);
        }
    }
    for (i, x) in [(11, &fp.date_code), (12, &fp.sw_build_id)] {
        if diff[i] {
            w.opt_str(x.as_deref());
        }
    }
    w.var(fp.endpoints.len() as u64);
    for e in &fp.endpoints {
        w.u8(e.ep);
        match PROFILES.iter().position(|p| *p == e.profile) {
            Some(i) => w.u8(i as u8),
            None => {
                w.u8(PROFILES.len() as u8);
                w.u16(e.profile);
            }
        }
        w.var(e.device_id.into());
        w.clusters(&e.in_clusters);
        w.clusters(&e.out_clusters);
    }
    if let Some(sd) = &fp.self_description {
        w.str(sd);
    }
    if let Some(g) = &fp.gp {
        put_gpd(w, &g.gpd_id);
        w.u8(g.device_id);
        w.opt_var(g.manufacturer_id.map(u64::from));
        w.opt_var(g.model_id.map(u64::from));
        w.bytes(&g.commands);
        w.clusters(&g.server_clusters);
        w.clusters(&g.client_clusters);
        match g.switch_info {
            None => w.u8(0),
            Some((a, b)) => w.raw(&[1, a, b]),
        }
        w.raw(&[g.security_level, g.rx_on_capability.into()]);
    }
}

/// Home Automation, Green Power, ZLL: one byte each.
const PROFILES: [u16; 3] = [0x0104, 0xA1E0, 0xC05E];

/// Attribute entry header: supported, has a value, has a manufacturer
/// code, starts a new endpoint/cluster group, and (bits 4–7) the
/// attribute ID's delta 1–15 from the previous one in the group (0: the
/// ID follows).
const A_SUPPORTED: u8 = 1;
const A_VALUE: u8 = 2;
const A_MFR: u8 = 4;
const A_GROUP: u8 = 8;

#[inline(never)]
fn put_attrs(w: &mut W, attrs: &[AttrSnap]) {
    w.var(attrs.len() as u64);
    let mut prev: Option<(u8, u16, u16)> = None;
    for (ep, cl, at, mfr, sup, val) in attrs {
        let delta = match prev {
            Some((p, c, a)) if p == *ep && c == *cl => Some(at.wrapping_sub(a)),
            _ => None,
        };
        let small = delta.filter(|d| (1..16).contains(d)).unwrap_or(0) as u8;
        let mut h = small << 4;
        for (c, bit) in [
            (*sup, A_SUPPORTED),
            (val.is_some(), A_VALUE),
            (mfr.is_some(), A_MFR),
            (delta.is_none(), A_GROUP),
        ] {
            if c {
                h |= bit;
            }
        }
        w.u8(h);
        if delta.is_none() {
            w.u8(*ep);
            w.cluster(*cl);
        }
        if small == 0 {
            w.var((*at).into());
        }
        if let Some(m) = mfr {
            w.u16(*m);
        }
        if let Some(v) = val {
            w.value(v);
        }
        prev = Some((*ep, *cl, *at));
    }
}

#[inline(never)]
fn put_extra(w: &mut W, s: &DeviceSnapshot, f: u32) {
    if f & UNREPORTABLE != 0 {
        w.var(s.unreportable.len() as u64);
        for (ep, c, a) in &s.unreportable {
            w.u8(*ep);
            w.cluster(*c);
            w.var((*a).into());
        }
    }
    if f & WARNINGS != 0 {
        w.var(s.warnings.len() as u64);
        s.warnings.iter().for_each(|x| w.str(x));
    }
    if f & OPTIONS != 0 {
        w.var(s.options.len() as u64);
        for (k, v) in s.options.iter() {
            w.str(k);
            w.json(v);
        }
    }
    if f & ENTITIES != 0 {
        w.var(s.entities.len() as u64);
        for e in &s.entities {
            let short = e
                .uid
                .strip_prefix(s.id.as_str())
                .and_then(|u| u.strip_prefix(':'));
            let h = u8::from(short.is_some())
                | u8::from(e.name.is_some()) << 1
                | e.enabled.map_or(0, |b| 4 | u8::from(b) << 3);
            w.u8(h);
            w.str(short.unwrap_or(&e.uid));
            if let Some(n) = &e.name {
                w.str(n);
            }
        }
    }
    if f & REPORTING != 0 {
        w.var(s.reporting.len() as u64);
        for r in &s.reporting {
            w.u8(r.ep);
            w.cluster(r.cluster);
            w.var(r.attr.into());
            w.opt_var(r.mfr.map(u64::from));
            match r.report {
                ReportSetting::Off => w.u8(0),
                ReportSetting::Revert => w.u8(1),
                ReportSetting::Config { min, max, change } => {
                    w.u8(2);
                    w.var(min.into());
                    w.var(max.into());
                    w.amount(change);
                }
            }
        }
    }
    if f & REFUSED != 0 {
        w.var(s.refused.len() as u64);
        for r in &s.refused {
            [&r.id, &r.vendor, &r.model]
                .into_iter()
                .for_each(|x| w.str(x));
            w.var(r.requires.len() as u64);
            r.requires.iter().for_each(|x| w.str(x));
            w.var(r.score.into());
            w.zig(r.priority.into());
            w.u8(r.shard);
            w.var(r.templates.into());
        }
    }
}

/// The snapshot of a compact record.
pub fn decode(b: &[u8]) -> Result<DeviceSnapshot, Error> {
    // Filled in place: an error drops nothing but `s`.
    let mut s = DeviceSnapshot {
        v: SNAPSHOT_VERSION,
        id: String::new(),
        kind: DeviceKind::Zigbee { ieee: 0, nwk: 0 },
        fp: Fingerprint::default(),
        node_desc: None,
        active_eps: Vec::new(),
        interviewed: false,
        interview_partial: false,
        attrs: Vec::new(),
        user_name: None,
        disabled: false,
        pinned: None,
        options: VecMap::new(),
        configure_hash: None,
        configure_done: VecMap::new(),
        paired: 0,
        unreportable: Vec::new(),
        warnings: Vec::new(),
        gp: None,
        schema: None,
        entities: Vec::new(),
        reporting: Vec::new(),
        imported: 0,
        refused: Vec::new(),
        refused_version: 0,
        refused_checked: Vec::new(),
        refused_recheck: false,
    };
    let r = &mut R::new(b);
    get_record(r, &mut s);
    r.finish().map(|()| s)
}

#[inline(never)]
fn get_record(r: &mut R, s: &mut DeviceSnapshot) {
    if r.array() != [MAGIC, FORMAT] {
        return r.fail("not a compact record of format 1");
    }
    let f = r.var32();
    if f & !KNOWN != 0 {
        return r.fail("record flags");
    }
    s.interviewed = f & INTERVIEWED != 0;
    s.interview_partial = f & PARTIAL != 0;
    s.disabled = f & DISABLED != 0;
    s.refused_recheck = f & RECHECK != 0;
    s.kind = if f & GP_KIND != 0 {
        DeviceKind::Gp { gpd_id: get_gpd(r) }
    } else {
        DeviceKind::Zigbee {
            ieee: u64::from_le_bytes(r.array()),
            nwk: r.u16(),
        }
    };
    s.id = if f & ID != 0 {
        r.str()
    } else {
        kind_id(&s.kind)
    };
    if f & NODE_DESC != 0 {
        let c = r.u8();
        s.node_desc = Some(NodeDescriptor {
            logical_type: lt_of(r, c),
            mac_capabilities: r.u8(),
            manufacturer_code: r.u16(),
            max_buffer_size: r.u8(),
            max_incoming_transfer: r.u16(),
            server_mask: r.u16(),
            max_outgoing_transfer: r.u16(),
        });
    }
    let mask = get_fingerprint(r, &mut s.fp);
    s.active_eps = if f & ACTIVE_EPS != 0 {
        r.bytes().to_vec()
    } else {
        s.fp.endpoints.iter().map(|e| e.ep).collect()
    };
    get_attrs(r, &mut s.attrs);
    fill_derived(&mut s.fp, mask, &s.attrs, s.node_desc.as_ref());
    if f & CHASH_RAW != 0 {
        s.configure_hash = Some(crate::expr::hex(r.take(16)));
    } else if f & CHASH_TEXT != 0 {
        s.configure_hash = Some(r.str());
    }
    for _ in 0..r.count(2) {
        let (k, v) = get_op(r);
        s.configure_done.insert(k, v);
    }
    if f & PAIRED != 0 {
        s.paired = r.var32();
    }
    if f & USER_NAME != 0 {
        s.user_name = Some(r.str());
    }
    if f & PINNED != 0 {
        s.pinned = Some(r.str());
    }
    if f & IMPORTED != 0 {
        s.imported = r.u8();
    }
    if f & REFUSED_V != 0 {
        s.refused_version = r.var();
        s.refused_checked = r.bytes().to_vec();
    }
    get_extra(r, s, f);
    if f & GP != 0 {
        let mut k = r.u8();
        let pairing = (k == 3).then(|| {
            let p = GpPairing(r.bytes().to_vec());
            k = r.u8();
            p
        });
        let sink = (k > 0).then(|| {
            let gpd_id = get_gpd(r);
            let [device_id, communication_mode] = r.array();
            let (group, assigned_alias) = (r.u16(), r.u16());
            let [flags, security_level, key_type] = r.array();
            GpSinkRecord {
                gpd_id,
                device_id,
                communication_mode,
                group,
                assigned_alias,
                flags,
                security_level,
                key_type,
                key: (k == 2).then(|| r.array()),
                frame_counter: r.var32(),
                groupcast_radius: r.u8(),
            }
        });
        if k > 2 {
            r.fail("GP sink");
        }
        s.gp = Some(GpSnap {
            sink,
            security_level: r.u8(),
            pairing,
        });
    }
    if f & SCHEMA != 0 {
        let (hash, cbor) = (r.bytes(), r.bytes());
        s.schema = Some(SchemaSnap {
            hash: hash.to_vec(),
            cbor: cbor.to_vec(),
        });
    }
}

/// The fingerprint fields `mask` does not name, from the attribute cache
/// and the node descriptor.
#[inline(never)]
fn fill_derived(fp: &mut Fingerprint, mask: u64, attrs: &[AttrSnap], nd: Option<&NodeDescriptor>) {
    let d = derived(attrs, nd);
    let has = |i: u32| mask & 1 << i != 0;
    macro_rules! fill {
        ($($i:literal $field:ident),*) => {$(if !has($i) { fp.$field = d.$field; })*};
    }
    fill!(0 manufacturer_name, 1 model_id, 2 mfr_code, 3 logical_type, 4 power_source, 5 rx_on_when_idle,
        6 mac_mains, 7 app_version, 8 stack_version, 9 hw_version, 10 zcl_version, 11 date_code, 12 sw_build_id);
}

#[inline(never)]
fn get_fingerprint(r: &mut R, fp: &mut Fingerprint) -> u64 {
    let mask = r.var_max((1 << 15) - 1);
    let has = |i: u32| mask & 1 << i != 0;
    for (i, x) in [(0, &mut fp.manufacturer_name), (1, &mut fp.model_id)] {
        if has(i) {
            *x = r.opt_str();
        }
    }
    if has(2) {
        fp.mfr_code = r.opt_var(u16::MAX.into()).map(|v| v as u16);
    }
    if has(3) {
        fp.logical_type = r.opt_var(3).map(|c| lt_of(r, c as u8));
    }
    if has(4) {
        fp.power_source = r.opt_var(u8::MAX.into()).map(|v| v as u8);
    }
    for (i, x) in [(5, &mut fp.rx_on_when_idle), (6, &mut fp.mac_mains)] {
        if has(i) {
            *x = r.opt_var(1).map(|v| v == 1);
        }
    }
    for (i, x) in [
        (7, &mut fp.app_version),
        (8, &mut fp.stack_version),
        (9, &mut fp.hw_version),
        (10, &mut fp.zcl_version),
    ] {
        if has(i) {
            *x = r.opt_var(u32::MAX.into()).map(|v| v as u32);
        }
    }
    for (i, x) in [(11, &mut fp.date_code), (12, &mut fp.sw_build_id)] {
        if has(i) {
            *x = r.opt_str();
        }
    }
    for _ in 0..r.count(5) {
        let ep = r.u8();
        let p = usize::from(r.u8());
        let profile = match PROFILES.get(p) {
            Some(x) => *x,
            None if p == PROFILES.len() => r.u16(),
            None => {
                r.fail("profile");
                0
            }
        };
        let device_id = r.var16();
        let e = pushed(
            &mut fp.endpoints,
            EndpointFp {
                ep,
                profile,
                device_id,
                in_clusters: Vec::new(),
                out_clusters: Vec::new(),
            },
        );
        r.clusters(&mut e.in_clusters);
        r.clusters(&mut e.out_clusters);
    }
    if has(13) {
        fp.self_description = Some(r.str());
    }
    if has(14) {
        let gpd_id = get_gpd(r);
        let device_id = r.u8();
        let manufacturer_id = r.opt_var(u16::MAX.into()).map(|v| v as u16);
        let model_id = r.opt_var(u16::MAX.into()).map(|v| v as u16);
        let commands = r.bytes().to_vec();
        let g = fp.gp.insert(Box::new(GpFingerprint {
            gpd_id,
            device_id,
            manufacturer_id,
            model_id,
            commands,
            server_clusters: Vec::new(),
            client_clusters: Vec::new(),
            switch_info: None,
            security_level: 0,
            rx_on_capability: false,
        }));
        r.clusters(&mut g.server_clusters);
        r.clusters(&mut g.client_clusters);
        g.switch_info = match r.u8() {
            0 => None,
            1 => Some((r.u8(), r.u8())),
            _ => {
                r.fail("switch info");
                None
            }
        };
        let [security_level, rx_on] = r.array();
        g.security_level = security_level;
        g.rx_on_capability = rx_on != 0;
    }
    mask
}

/// `x`, pushed onto `v`.
fn pushed<T>(v: &mut Vec<T>, x: T) -> &mut T {
    v.push(x);
    let i = v.len() - 1;
    &mut v[i]
}

#[inline(never)]
fn get_attrs(r: &mut R, attrs: &mut Vec<AttrSnap>) {
    let n = r.count(1);
    attrs.reserve(n);
    let mut prev: Option<(u8, u16, u16)> = None;
    for _ in 0..n {
        let h = r.u8();
        let small = u16::from(h >> 4);
        let (ep, cl, at) = match prev {
            Some((ep, cl, a)) if h & A_GROUP == 0 => (ep, cl, a.wrapping_add(small)),
            Some(_) | None if h & A_GROUP != 0 && small == 0 => (r.u8(), r.cluster(), 0),
            _ => {
                r.fail("attribute entry");
                return;
            }
        };
        let at = if small == 0 { r.var16() } else { at };
        let mfr = if h & A_MFR != 0 { Some(r.u16()) } else { None };
        let val = if h & A_VALUE != 0 {
            Some(r.value())
        } else {
            None
        };
        attrs.push((ep, cl, at, mfr, h & A_SUPPORTED != 0, val));
        prev = Some((ep, cl, at));
    }
}

#[inline(never)]
fn get_extra(r: &mut R, s: &mut DeviceSnapshot, f: u32) {
    if f & UNREPORTABLE != 0 {
        for _ in 0..r.count(3) {
            s.unreportable.push((r.u8(), r.cluster(), r.var16()));
        }
    }
    if f & WARNINGS != 0 {
        for _ in 0..r.count(1) {
            s.warnings.push(r.str());
        }
    }
    if f & OPTIONS != 0 {
        for _ in 0..r.count(2) {
            let k = r.str();
            s.options.insert(k, r.json());
        }
    }
    if f & ENTITIES != 0 {
        for _ in 0..r.count(2) {
            let h = r.u8();
            if h & !0x0F != 0 {
                return r.fail("entity");
            }
            let u = r.str();
            let uid = if h & 1 != 0 {
                format!("{}:{u}", s.id)
            } else {
                u
            };
            let name = (h & 2 != 0).then(|| r.str());
            s.entities.push(EntitySnap {
                uid,
                name,
                enabled: (h & 4 != 0).then_some(h & 8 != 0),
            });
        }
    }
    if f & REPORTING != 0 {
        for _ in 0..r.count(5) {
            let (ep, cluster, attr) = (r.u8(), r.cluster(), r.var16());
            let mfr = r.opt_var(u16::MAX.into()).map(|v| v as u16);
            let report = match r.u8() {
                0 => ReportSetting::Off,
                1 => ReportSetting::Revert,
                2 => ReportSetting::Config {
                    min: r.var16(),
                    max: r.var16(),
                    change: r.amount(),
                },
                _ => {
                    r.fail("report setting");
                    ReportSetting::Off
                }
            };
            s.reporting.push(ReportSnap {
                ep,
                cluster,
                attr,
                mfr,
                report,
            });
        }
    }
    if f & REFUSED != 0 {
        for _ in 0..r.count(8) {
            let (id, vendor, model) = (r.str(), r.str(), r.str());
            let n = r.count(1);
            let requires = (0..n).map(|_| r.str()).collect();
            let score = r.var32();
            let priority = r.zig();
            let priority = i32::try_from(priority).unwrap_or_else(|_| {
                r.fail("priority");
                0
            });
            s.refused.push(Refused {
                id,
                vendor,
                model,
                requires,
                score,
                priority,
                shard: r.u8(),
                templates: r.var32(),
            });
        }
    }
}
