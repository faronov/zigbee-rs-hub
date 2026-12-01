//! The primitives of the compact records: little-endian integers, LEB128
//! varints, length-prefixed bytes, cluster IDs, ZCL and JSON values.
//!
//! The reader never panics and allocates no more than the bytes it was
//! given justify: every count is checked against the bytes left, nesting
//! is bounded, and anything out of range is an [`Error`]. Only `core` and
//! `alloc` types are used (and `serde_json`'s value, which has a `no_std`
//! mode).

use core::fmt;

use serde_json::{Map, Number, Value as J};

use crate::zcl::{ZclType, ZclValue};

/// A record that cannot be decoded: what was wrong, and where.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Error {
    /// What was wrong.
    pub what: &'static str,
    /// Offset in the record.
    pub at: usize,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at byte {}", self.what, self.at)
    }
}

/// Nesting allowed in ZCL arrays/structures and JSON values.
const DEPTH: u8 = 8;

/// Common clusters, one byte each (the code is the index). Frozen for
/// format 1. The first 64 are the ones a cluster bitset covers.
pub const CLUSTERS: [u16; 132] = [
    0x0000, 0x0001, 0x0003, 0x0004, 0x0005, 0x0006, 0x0008, 0x000A, 0x0019, 0x0020, 0x0300, 0x0402,
    0x0405, 0x0406, 0x0400, 0x0403, 0x0500, 0x0702, 0x0B04, 0x1000, 0x0201, 0x0204, 0x0B05, 0x0002,
    0x0007, 0x0009, 0x000B, 0x000C, 0x000D, 0x000F, 0x0010, 0x0012, 0x0013, 0x0014, 0x0015, 0x0016,
    0x0021, 0x0100, 0x0101, 0x0102, 0x0202, 0x0203, 0x0301, 0x0401, 0x0404, 0x040C, 0x040D, 0x042A,
    0x0501, 0x0502, 0x0B01, 0x0B03, 0xEF00, 0xE000, 0xE001, 0xE002, 0xFFFF, 0xFCC0, 0xFC00, 0xFC01,
    0xFC03, 0xFC04, 0xFC57, 0xFC7C, 0x0011, 0x001A, 0x001B, 0x0025, 0x0103, 0x0200, 0x0407, 0x0408,
    0x0409, 0x040A, 0x040B, 0x040E, 0x040F, 0x0410, 0x0411, 0x0412, 0x0413, 0x0414, 0x0415, 0x0416,
    0x0417, 0x0418, 0x0419, 0x041A, 0x041B, 0x041C, 0x041D, 0x041E, 0x041F, 0x0420, 0x0421, 0x0422,
    0x0423, 0x0424, 0x0425, 0x0426, 0x0427, 0x0428, 0x0429, 0x0600, 0x0700, 0x0701, 0x0703, 0x0704,
    0x0800, 0x0801, 0x0900, 0x0901, 0x0902, 0x0B00, 0x0B02, 0x1001, 0xFC02, 0xFC0F, 0xFC11, 0xFC21,
    0xFC31, 0xFC40, 0xFC80, 0xFD00, 0xFDFF, 0xFE00, 0xFF00, 0xFF01, 0xFF66, 0xE003, 0xE004, 0xEE00,
];

/// A cluster not in [`CLUSTERS`]: this byte, then the ID.
const CLUSTER_ESCAPE: u8 = 0xFF;

fn cluster_code(c: u16) -> Option<usize> {
    CLUSTERS.iter().position(|&x| x == c)
}

/// Value tags. Unsigned values below 240 are the tag byte itself
/// (`SMALL + v`). JSON values use the same tags (null as `NO_DATA`, an
/// array as `LIST`, an object as `STRUCT`, a negative integer `NEG`):
/// numbers keep their JSON kind.
mod tag {
    pub const NO_DATA: u8 = 0;
    pub const BOOL_NONE: u8 = 1;
    pub const FALSE: u8 = 2;
    pub const TRUE: u8 = 3;
    pub const UINT: u8 = 4;
    pub const INT: u8 = 5;
    pub const F32: u8 = 6;
    pub const F64: u8 = 7;
    pub const OCTETS: u8 = 8;
    pub const STRING: u8 = 9;
    pub const LIST: u8 = 10;
    pub const STRUCT: u8 = 11;
    pub const KEY: u8 = 12;
    /// JSON: a negative integer `-1 - v`.
    pub const NEG: u8 = 13;
    /// A float with up to three decimals: `zigzag(n) << 2 | k`, the
    /// value `n / 10^k` (`k` 1–3).
    pub const DEC: u8 = 14;
    pub const SMALL: u8 = 16;
}

const POW10: [f64; 3] = [10.0, 100.0, 1000.0];

/// `f` as `n / 10^k` with `k` 1–3, the smallest that gives `f` exactly:
/// `zigzag(n) << 2 | k`.
fn decimal(f: f64) -> Option<u64> {
    (1..=3).find_map(|k| {
        let n = (f * POW10[k - 1]).round();
        let i = n as i64;
        (n.abs() < 1e15 && (i as f64 / POW10[k - 1]).to_bits() == f.to_bits())
            .then_some((((i << 1) ^ (i >> 63)) as u64) << 2 | k as u64)
    })
}

/// Bytes of a varint.
fn var_len(v: u64) -> usize {
    (64 - v.leading_zeros() as usize).max(1).div_ceil(7)
}

/// Writes a record.
#[derive(Default)]
pub struct W(pub Vec<u8>);

impl W {
    /// One byte.
    #[inline(never)]
    pub fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    /// Little-endian.
    #[inline(never)]
    pub fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    /// Raw bytes.
    #[inline(never)]
    pub fn raw(&mut self, b: &[u8]) {
        self.0.extend_from_slice(b);
    }
    /// LEB128.
    #[inline(never)]
    pub fn var(&mut self, mut v: u64) {
        while v >= 0x80 {
            self.0.push(v as u8 | 0x80);
            v >>= 7;
        }
        self.0.push(v as u8);
    }
    /// Zigzag LEB128.
    #[inline(never)]
    pub fn zig(&mut self, v: i64) {
        self.var(((v << 1) ^ (v >> 63)) as u64);
    }
    /// Length, bytes.
    #[inline(never)]
    pub fn bytes(&mut self, b: &[u8]) {
        self.var(b.len() as u64);
        self.raw(b);
    }
    /// Length, UTF-8.
    #[inline(never)]
    pub fn str(&mut self, s: &str) {
        self.bytes(s.as_bytes());
    }
    /// `None` as 0, else `v + 1`.
    #[inline(never)]
    pub fn opt_var(&mut self, v: Option<u64>) {
        self.var(v.map_or(0, |v| v + 1));
    }
    /// `None` as 0, else the length + 1 and the bytes.
    #[inline(never)]
    pub fn opt_str(&mut self, s: Option<&str>) {
        match s {
            None => self.u8(0),
            Some(s) => {
                self.var(s.len() as u64 + 1);
                self.raw(s.as_bytes());
            }
        }
    }
    /// A float, the shortest of: tag [`tag::DEC`] (decimals, e.g. 21.37 in
    /// 3 bytes), [`tag::F32`] and 4 bytes when that is exact, [`tag::F64`]
    /// and 8.
    #[inline(never)]
    pub fn f64(&mut self, f: f64) {
        let s = f as f32;
        let f32_exact = f64::from(s).to_bits() == f.to_bits();
        match decimal(f) {
            Some(d) if !f32_exact || var_len(d) < 4 => {
                self.u8(tag::DEC);
                self.var(d);
            }
            _ if f32_exact => {
                self.u8(tag::F32);
                self.raw(&s.to_le_bytes());
            }
            _ => {
                self.u8(tag::F64);
                self.raw(&f.to_le_bytes());
            }
        }
    }
    /// An optional amount: 0 for none, an integer below 240 as `SMALL +
    /// v` (one byte), else a float ([`W::f64`]).
    #[inline(never)]
    pub fn amount(&mut self, f: Option<f64>) {
        match f {
            None => self.u8(0),
            Some(f) if f64::from(f as u8).to_bits() == f.to_bits() && f < 240.0 => {
                self.u8(tag::SMALL + f as u8)
            }
            Some(f) => self.f64(f),
        }
    }
    /// A cluster ID: its code, else the escape and the ID.
    #[inline(never)]
    pub fn cluster(&mut self, c: u16) {
        match cluster_code(c) {
            Some(i) => self.u8(i as u8),
            None => {
                self.u8(CLUSTER_ESCAPE);
                self.u16(c);
            }
        }
    }
    /// A cluster list: `2n` and n clusters; or, when shorter, `2e + 1`, a
    /// bitset of the first 64 table clusters (the list starts with them in
    /// table order) and the e others.
    pub fn clusters(&mut self, cs: &[u16]) {
        let code = |c: &u16| cluster_code(*c).unwrap_or(usize::MAX);
        let n64 = cs.iter().take_while(|c| code(c) < 64).count();
        let ordered = cs[..n64].windows(2).all(|w| code(&w[0]) < code(&w[1]));
        let rest = &cs[n64..];
        let size = |c: &u16| if code(c) == usize::MAX { 3 } else { 1 };
        if ordered
            && !rest.iter().any(|c| code(c) < 64)
            && 8 + rest.iter().map(size).sum::<usize>() < cs.iter().map(size).sum()
        {
            self.var(2 * rest.len() as u64 + 1);
            let m = cs[..n64].iter().fold(0u64, |m, c| m | 1 << code(c));
            self.raw(&m.to_le_bytes());
            rest.iter().for_each(|&c| self.cluster(c));
        } else {
            self.var(2 * cs.len() as u64);
            cs.iter().for_each(|&c| self.cluster(c));
        }
    }
    /// A ZCL value.
    pub fn value(&mut self, v: &ZclValue) {
        match v {
            ZclValue::Uint(u) if *u < u64::from(u8::MAX - tag::SMALL) + 1 => {
                self.u8(tag::SMALL + *u as u8)
            }
            ZclValue::NoData => self.u8(tag::NO_DATA),
            ZclValue::Bool(None) => self.u8(tag::BOOL_NONE),
            ZclValue::Bool(Some(b)) => self.u8(if *b { tag::TRUE } else { tag::FALSE }),
            ZclValue::Uint(u) => {
                self.u8(tag::UINT);
                self.var(*u);
            }
            ZclValue::Int(i) => {
                self.u8(tag::INT);
                self.zig(*i);
            }
            ZclValue::Float(f) => self.f64(*f),
            ZclValue::Octets(b) => {
                self.u8(tag::OCTETS);
                self.bytes(b);
            }
            ZclValue::String(s) => {
                self.u8(tag::STRING);
                self.str(s);
            }
            ZclValue::List(t, l) => {
                self.u8(tag::LIST);
                self.u8(t.0);
                self.var(l.len() as u64);
                l.iter().for_each(|x| self.value(x));
            }
            ZclValue::Struct(l) => {
                self.u8(tag::STRUCT);
                self.var(l.len() as u64);
                for (t, x) in l {
                    self.u8(t.0);
                    self.value(x);
                }
            }
            ZclValue::Key(k) => {
                self.u8(tag::KEY);
                self.raw(&k[..]);
            }
        }
    }
    /// A JSON value.
    pub fn json(&mut self, v: &J) {
        match v {
            J::Null => self.u8(tag::NO_DATA),
            J::Bool(b) => self.u8(if *b { tag::TRUE } else { tag::FALSE }),
            J::Number(n) => match (n.as_u64(), n.as_i64()) {
                (Some(u), _) if u < u64::from(u8::MAX - tag::SMALL) + 1 => {
                    self.u8(tag::SMALL + u as u8)
                }
                (Some(u), _) => {
                    self.u8(tag::UINT);
                    self.var(u);
                }
                (None, Some(i)) => {
                    self.u8(tag::NEG);
                    self.var(!(i as u64));
                }
                _ => self.f64(n.as_f64().unwrap_or_default()),
            },
            J::String(s) => {
                self.u8(tag::STRING);
                self.str(s);
            }
            J::Array(a) => {
                self.u8(tag::LIST);
                self.var(a.len() as u64);
                a.iter().for_each(|x| self.json(x));
            }
            J::Object(o) => {
                self.u8(tag::STRUCT);
                self.var(o.len() as u64);
                for (k, x) in o {
                    self.str(k);
                    self.json(x);
                }
            }
        }
    }
}

/// Reads a record. Reads never fail on their own: the first error is
/// kept ([`R::finish`]), the rest of the record counts as read, and reads
/// after it give zeros and empty values (so a decoder is straight-line
/// code, and nothing it builds from them is ever used).
pub struct R<'a> {
    b: &'a [u8],
    at: usize,
    err: Option<Error>,
}

impl<'a> R<'a> {
    /// Reads `b` from its start.
    pub fn new(b: &'a [u8]) -> Self {
        Self {
            b,
            at: 0,
            err: None,
        }
    }
    /// Notes the error `what` (the first one counts); nothing is left to
    /// read.
    #[cold]
    #[inline(never)]
    pub fn fail(&mut self, what: &'static str) {
        if self.err.is_none() {
            self.err = Some(Error { what, at: self.at });
        }
        self.at = self.b.len();
    }
    /// Whether an error was noted.
    #[cfg(test)]
    pub fn failed(&self) -> bool {
        self.err.is_some()
    }
    /// The first error, else one unless every byte was read.
    pub fn finish(&mut self) -> Result<(), Error> {
        if self.left() > 0 {
            self.fail("trailing bytes");
        }
        self.err.map_or(Ok(()), Err)
    }
    /// Bytes not read yet.
    pub fn left(&self) -> usize {
        self.b.len() - self.at
    }
    /// `n` bytes (none after an error).
    #[inline(never)]
    pub fn take(&mut self, n: usize) -> &'a [u8] {
        if n > self.left() {
            self.fail("truncated");
            return &[];
        }
        self.at += n;
        &self.b[self.at - n..self.at]
    }
    /// `N` bytes (zeros after an error).
    #[inline(always)]
    pub fn array<const N: usize>(&mut self) -> [u8; N] {
        let mut a = [0u8; N];
        self.fill(&mut a);
        a
    }
    /// `a.len()` bytes into `a` (left as they are after an error).
    #[inline(never)]
    pub fn fill(&mut self, a: &mut [u8]) {
        let s = self.take(a.len());
        if s.len() == a.len() {
            a.copy_from_slice(s);
        }
    }
    /// One byte.
    #[inline(never)]
    pub fn u8(&mut self) -> u8 {
        self.take(1).first().copied().unwrap_or(0)
    }
    /// Little-endian.
    #[inline(never)]
    pub fn u16(&mut self) -> u16 {
        u16::from_le_bytes(self.array())
    }
    /// LEB128 (at most 64 bits).
    #[inline(never)]
    pub fn var(&mut self) -> u64 {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let b = self.u8();
            let low = u64::from(b & 0x7F);
            if shift == 63 && low > 1 {
                break;
            }
            v |= low << shift;
            if b & 0x80 == 0 {
                return v;
            }
        }
        self.fail("varint overflow");
        0
    }
    /// A varint of at most `max`.
    #[inline(never)]
    pub fn var_max(&mut self, max: u64) -> u64 {
        let v = self.var();
        if v > max {
            self.fail("value out of range");
            return 0;
        }
        v
    }
    /// A varint that fits a `u16`.
    pub fn var16(&mut self) -> u16 {
        self.var_max(u16::MAX.into()) as u16
    }
    /// A varint that fits a `u32`.
    pub fn var32(&mut self) -> u32 {
        self.var_max(u32::MAX.into()) as u32
    }
    /// A count of items of at least `min` bytes each: a count larger than
    /// the bytes left is refused before anything is allocated.
    pub fn count(&mut self, min: usize) -> usize {
        let max = self.left() / min;
        self.var_max(max as u64) as usize
    }
    /// Zigzag LEB128.
    #[inline(never)]
    pub fn zig(&mut self) -> i64 {
        let u = self.var();
        (u >> 1) as i64 ^ -((u & 1) as i64)
    }
    /// Length, bytes.
    #[inline(never)]
    pub fn bytes(&mut self) -> &'a [u8] {
        let n = self.count(1);
        self.take(n)
    }
    /// Length, UTF-8.
    #[inline(never)]
    pub fn str(&mut self) -> String {
        let b = self.bytes();
        self.utf8(b)
    }
    /// `b` as text (empty if it is not UTF-8).
    #[inline(never)]
    pub fn utf8(&mut self, b: &[u8]) -> String {
        match core::str::from_utf8(b) {
            Ok(s) => s.into(),
            Err(_) => {
                self.fail("not UTF-8");
                String::new()
            }
        }
    }
    /// See [`W::opt_var`].
    #[inline(never)]
    pub fn opt_var(&mut self, max: u64) -> Option<u64> {
        self.var_max(max.saturating_add(1)).checked_sub(1)
    }
    /// See [`W::opt_str`].
    #[inline(never)]
    pub fn opt_str(&mut self) -> Option<String> {
        let n = self.opt_var(self.left() as u64)?;
        let b = self.take(n as usize);
        Some(self.utf8(b))
    }
    /// The float after tag `t`.
    #[inline(never)]
    pub fn float(&mut self, t: u8) -> f64 {
        match t {
            tag::DEC => {
                let d = self.var();
                let k = (d & 3) as usize;
                if k == 0 {
                    self.fail("decimal");
                    return 0.0;
                }
                let z = d >> 2;
                ((z >> 1) as i64 ^ -((z & 1) as i64)) as f64 / POW10[k - 1]
            }
            tag::F32 => f32::from_le_bytes(self.array()).into(),
            tag::F64 => f64::from_le_bytes(self.array()),
            _ => {
                self.fail("float tag");
                0.0
            }
        }
    }
    /// See [`W::amount`].
    pub fn amount(&mut self) -> Option<f64> {
        match self.u8() {
            0 => None,
            t if t >= tag::SMALL => Some(f64::from(t - tag::SMALL)),
            t => Some(self.float(t)),
        }
    }
    /// See [`W::cluster`].
    #[inline(never)]
    pub fn cluster(&mut self) -> u16 {
        match self.u8() {
            CLUSTER_ESCAPE => self.u16(),
            i => match CLUSTERS.get(usize::from(i)) {
                Some(c) => *c,
                None => {
                    self.fail("cluster code");
                    0
                }
            },
        }
    }
    /// See [`W::clusters`]: appended to `v`.
    pub fn clusters(&mut self, v: &mut Vec<u16>) {
        let h = self.var_max(2 * self.left() as u64 + 1);
        if h & 1 == 1 {
            let m = u64::from_le_bytes(self.array());
            v.extend(
                CLUSTERS[..64]
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| m >> i & 1 == 1)
                    .map(|(_, c)| *c),
            );
        }
        for _ in 0..h / 2 {
            v.push(self.cluster());
        }
    }
    /// A ZCL value.
    pub fn value(&mut self) -> ZclValue {
        self.value_in(DEPTH)
    }
    fn value_in(&mut self, depth: u8) -> ZclValue {
        let t = self.u8();
        match t {
            t if t >= tag::SMALL => ZclValue::Uint(u64::from(t - tag::SMALL)),
            tag::NO_DATA => ZclValue::NoData,
            tag::BOOL_NONE => ZclValue::Bool(None),
            tag::FALSE => ZclValue::Bool(Some(false)),
            tag::TRUE => ZclValue::Bool(Some(true)),
            tag::UINT => ZclValue::Uint(self.var()),
            tag::INT => ZclValue::Int(self.zig()),
            tag::F32 | tag::F64 | tag::DEC => ZclValue::Float(self.float(t)),
            tag::OCTETS => ZclValue::Octets(self.bytes().to_vec()),
            tag::STRING => ZclValue::String(self.str()),
            tag::LIST | tag::STRUCT if depth == 0 => {
                self.fail("nested too deep");
                ZclValue::NoData
            }
            tag::LIST => {
                let ty = ZclType(self.u8());
                let n = self.count(1);
                ZclValue::List(ty, (0..n).map(|_| self.value_in(depth - 1)).collect())
            }
            tag::STRUCT => {
                let n = self.count(2);
                ZclValue::Struct(
                    (0..n)
                        .map(|_| (ZclType(self.u8()), self.value_in(depth - 1)))
                        .collect(),
                )
            }
            tag::KEY => ZclValue::Key(Box::new(self.array())),
            _ => {
                self.fail("value tag");
                ZclValue::NoData
            }
        }
    }
    /// A JSON value.
    pub fn json(&mut self) -> J {
        self.json_in(DEPTH)
    }
    fn json_in(&mut self, depth: u8) -> J {
        let t = self.u8();
        match t {
            t if t >= tag::SMALL => J::from(t - tag::SMALL),
            tag::NO_DATA => J::Null,
            tag::FALSE => J::Bool(false),
            tag::TRUE => J::Bool(true),
            tag::UINT => J::from(self.var()),
            tag::NEG => J::from(!(self.var_max(i64::MAX as u64) as i64)),
            tag::F32 | tag::F64 | tag::DEC => {
                let f = self.float(t);
                match Number::from_f64(f) {
                    Some(n) => J::Number(n),
                    None => {
                        self.fail("not a JSON number");
                        J::Null
                    }
                }
            }
            tag::STRING => J::String(self.str()),
            tag::LIST | tag::STRUCT if depth == 0 => {
                self.fail("nested too deep");
                J::Null
            }
            tag::LIST => {
                let n = self.count(1);
                J::Array((0..n).map(|_| self.json_in(depth - 1)).collect())
            }
            tag::STRUCT => {
                let n = self.count(2);
                let mut o = Map::new();
                for _ in 0..n {
                    let k = self.str();
                    o.insert(k, self.json_in(depth - 1));
                }
                J::Object(o)
            }
            _ => {
                self.fail("JSON tag");
                J::Null
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn the_cluster_table_has_each_cluster_once() {
        for (i, c) in CLUSTERS.iter().enumerate() {
            assert_eq!(cluster_code(*c), Some(i), "0x{c:04x}");
        }
    }

    #[test]
    fn values_round_trip() {
        let values = [
            ZclValue::Uint(0),
            ZclValue::Uint(239),
            ZclValue::Uint(240),
            ZclValue::Uint(u64::MAX),
            ZclValue::Int(i64::MIN),
            ZclValue::Int(-1),
            ZclValue::Float(21.5),
            ZclValue::Float(0.1),
            ZclValue::Float(21.37),
            ZclValue::Float(-1795829871.268),
            ZclValue::Float(52.0),
            ZclValue::Float(1e300),
            ZclValue::Float(-0.0),
            ZclValue::Float(f64::INFINITY),
            ZclValue::String("lumi.weather".into()),
            ZclValue::List(ZclType(0x20), vec![ZclValue::Uint(1), ZclValue::NoData]),
            ZclValue::Struct(vec![
                (ZclType(0x21), ZclValue::Uint(300)),
                (ZclType(0x42), ZclValue::String(String::new())),
            ]),
            ZclValue::Key(Box::new([7; 16])),
            ZclValue::Octets(vec![0, 255]),
            ZclValue::Bool(None),
        ];
        for v in values {
            let mut w = W::default();
            w.value(&v);
            let mut r = R::new(&w.0);
            assert_eq!(r.value(), v);
            r.finish().unwrap();
        }
        for j in [
            json!(null),
            json!(-5),
            json!(i64::MIN),
            json!(u64::MAX),
            json!(0.5),
            json!(239),
            json!(29.04),
            json!(-3.0),
            json!(0.1),
            json!({"a": [1, "x", true]}),
        ] {
            let mut w = W::default();
            w.json(&j);
            let mut r = R::new(&w.0);
            assert_eq!(r.json(), j);
            r.finish().unwrap();
        }
        for cs in [
            &[][..],
            &[0x0000, 0x0003, 0x0006, 0x0008, 0x0300, 0x1000, 0xFC7C],
            &[0x0006, 0x0000],
            &[0x0000, 0xABCD, 0x0001],
        ] {
            let mut w = W::default();
            w.clusters(cs);
            let (mut v, mut r) = (Vec::new(), R::new(&w.0));
            r.clusters(&mut v);
            r.finish().unwrap();
            assert_eq!(v, cs);
        }
    }

    #[test]
    fn out_of_range_is_refused() {
        let fails = |b: &[u8], f: &dyn Fn(&mut R)| {
            let mut r = R::new(b);
            f(&mut r);
            r.failed()
        };
        assert!(fails(&[0xFF; 11], &|r| {
            r.var();
        }));
        let max = [0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x01];
        assert!(fails(&[&max[..9], &[0x02]].concat(), &|r| {
            r.var();
        }));
        assert_eq!(R::new(&max).var(), u64::MAX);
        assert!(fails(&[0x80, 0x80, 0x04], &|r| {
            r.var16();
        }));
        // A count beyond the bytes left allocates nothing.
        assert!(fails(
            &[tag::LIST, 0x20, 0xFF, 0xFF, 0xFF, 0x0F],
            &|r| drop(r.value())
        ));
        assert!(fails(&[0xFF, 0xFF, 0xFF, 0x0F], &|r| r.clusters(&mut Vec::new())));
        let mut deep = [tag::LIST, 0x48, 1].repeat(9);
        deep.push(tag::NO_DATA);
        assert!(fails(&deep, &|r| drop(r.value())), "nested too deep");
        // After an error: zeros, nothing left.
        let mut r = R::new(&[1, 2, 3]);
        assert_eq!((r.take(4), r.u8(), r.left()), (&[][..], 0, 0));
        assert_eq!(r.finish().unwrap_err().what, "truncated");
    }
}
