//! Number encoding (spec 8.1) and packed Tuya manufacturer names (spec 8.4).

use crate::cbor::{Writer, float_len};
use crate::enums::TUYA_PREFIXES;
use crate::model::Num;
use alloc::string::String;
use core::fmt::Write;

/// Significant digits of `str(float)` (spec 7.1).
pub const STR_FLOAT_DIGITS: i32 = 15;

/// `str()` of a number (spec 7.1), into `buf`; no `core::fmt`, so the VM
/// does not link the float formatter. Integers print in full. Floats print
/// with at most 15 significant digits (rounded, trailing zeros dropped):
/// plain decimal for 1e-6 <= |x| < 1e21, otherwise `d.ddde+N` / `d.ddde-N`
/// (JavaScript layout); integral values have no fraction (`21`, not `21.0`).
pub fn format_number(n: Num, buf: &mut [u8; 32]) -> &str {
    let mut w = 0usize;
    let mut push = |b: &[u8], w: &mut usize| {
        buf[*w..*w + b.len()].copy_from_slice(b);
        *w += b.len();
    };
    match n {
        Num::Int(i) => {
            if i < 0 {
                push(b"-", &mut w);
            }
            let mut d = [0u8; 20];
            let mut k = 20;
            let mut u = i.unsigned_abs();
            loop {
                k -= 1;
                d[k] = b'0' + (u % 10) as u8;
                u /= 10;
                if u == 0 {
                    break;
                }
            }
            push(&d[k..], &mut w);
        }
        Num::Float(x) => {
            if x.is_nan() || x.is_infinite() {
                push(
                    if x.is_nan() {
                        b"NaN"
                    } else if x > 0.0 {
                        b"Infinity"
                    } else {
                        b"-Infinity"
                    },
                    &mut w,
                );
            } else if x == 0.0 {
                push(b"0", &mut w);
            } else {
                if x < 0.0 {
                    push(b"-", &mut w);
                }
                let (digits, e) = float_digits(libm::fabs(x));
                let mut d = [0u8; STR_FLOAT_DIGITS as usize];
                let mut u = digits;
                for i in (0..d.len()).rev() {
                    d[i] = b'0' + (u % 10) as u8;
                    u /= 10;
                }
                let mut k = d.len();
                while k > 1 && d[k - 1] == b'0' {
                    k -= 1;
                }
                if (-6..21).contains(&e) {
                    if e < 0 {
                        push(b"0.", &mut w);
                        for _ in 0..(-e - 1) {
                            push(b"0", &mut w);
                        }
                        push(&d[..k], &mut w);
                    } else {
                        let int_len = e as usize + 1;
                        for i in 0..int_len {
                            push(if i < k { &d[i..i + 1] } else { b"0" }, &mut w);
                        }
                        if k > int_len {
                            push(b".", &mut w);
                            push(&d[int_len..k], &mut w);
                        }
                    }
                } else {
                    push(&d[..1], &mut w);
                    if k > 1 {
                        push(b".", &mut w);
                        push(&d[1..k], &mut w);
                    }
                    push(if e < 0 { b"e-" } else { b"e+" }, &mut w);
                    let mut ebuf = [0u8; 32];
                    let es = format_number(Num::Int(e.unsigned_abs() as i64), &mut ebuf);
                    push(es.as_bytes(), &mut w);
                }
            }
        }
    }
    // only ASCII was written
    core::str::from_utf8(&buf[..w]).unwrap_or("")
}

/// `x * 10^n` without overflowing the intermediate power.
fn scale10(x: f64, n: i32) -> f64 {
    if n > 300 {
        x * 1e300 * libm::pow(10.0, (n - 300) as f64)
    } else if n < -300 {
        x * 1e-300 * libm::pow(10.0, (n + 300) as f64)
    } else {
        x * libm::pow(10.0, n as f64)
    }
}

/// `x > 0` as `(digits, e)`: `x ≈ digits * 10^(e - 14)` with exactly 15
/// digits (`10^14 <= digits < 10^15`), rounded half away from zero.
fn float_digits(x: f64) -> (u64, i32) {
    const LO: f64 = 1e14;
    const HI: f64 = 1e15;
    let mut e = libm::floor(libm::log10(x)) as i32;
    let mut d = libm::round(scale10(x, STR_FLOAT_DIGITS - 1 - e));
    for _ in 0..2 {
        if d >= HI {
            e += 1;
        } else if d < LO {
            e -= 1;
        } else {
            break;
        }
        d = libm::round(scale10(x, STR_FLOAT_DIGITS - 1 - e));
    }
    if d >= HI {
        // rounding carried into a 16th digit (e.g. 9.999999999999999e2)
        d = LO;
        e += 1;
    }
    (d as u64, e)
}

/// Shortest decimal `(mantissa, k)` with `v == mantissa / 10^k`, `1 <= k <= 9`,
/// using the shortest round-trip representation of `v`.
pub fn decimal_fraction(v: f64) -> Option<(i64, u8)> {
    if !v.is_finite() || v == 0.0 {
        return None;
    }
    let d = Digits::of(v);
    let k = d.n as i32 - d.point;
    if !(1..=9).contains(&k) {
        return None;
    }
    let mut m: i64 = 0;
    for &c in &d.d[..d.n] {
        m = m.checked_mul(10)?.checked_add((c - b'0') as i64)?;
    }
    Some((if v < 0.0 { -m } else { m }, k as u8))
}

/// Shortest round-trip digits of a finite, non-zero `v`:
/// `|v| = 0.d[..n] × 10^point`, no leading or trailing zeros.
struct Digits {
    d: [u8; 24],
    n: usize,
    point: i32,
}

impl Digits {
    #[inline(never)]
    fn of(v: f64) -> Digits {
        let mut b = zmij::Buffer::new();
        let s = b.format_finite(v).as_bytes();
        let mut d = Digits {
            d: [0; 24],
            n: 0,
            point: 0,
        };
        let (mut int_len, mut frac, mut lead, mut exp) = (0i32, false, 0i32, 0i32);
        for (i, &c) in s.iter().enumerate() {
            match c {
                b'.' => frac = true,
                b'e' => {
                    let t = &s[i + 1..];
                    let (neg, t) = match t.first() {
                        Some(b'-') => (true, &t[1..]),
                        Some(b'+') => (false, &t[1..]),
                        _ => (false, t),
                    };
                    exp = t.iter().fold(0, |a, &c| a * 10 + (c - b'0') as i32);
                    if neg {
                        exp = -exp;
                    }
                    break;
                }
                b'0'..=b'9' => {
                    int_len += i32::from(!frac);
                    if c == b'0' && d.n == 0 {
                        lead += 1;
                    } else if d.n < d.d.len() {
                        d.d[d.n] = c;
                        d.n += 1;
                    }
                }
                _ => {}
            }
        }
        while d.n > 0 && d.d[d.n - 1] == b'0' {
            d.n -= 1;
        }
        d.point = int_len + exp - lead;
        d
    }

    /// Digit `i` (`0` outside the digits).
    fn at(&self, i: i32) -> u8 {
        if i >= 0 && (i as usize) < self.n {
            self.d[i as usize]
        } else {
            b'0'
        }
    }

    /// `|v|` compared with `0.d[..n] × 10^point` exactly (the shortest
    /// digits only round-trip to `v`).
    fn cmp_exact(&self, v: f64) -> core::cmp::Ordering {
        use core::cmp::Ordering::Equal;
        let bits = v.to_bits() & !(1 << 63);
        let (e, f) = ((bits >> 52) as i32, bits & ((1 << 52) - 1));
        let (mant, e) = if e == 0 {
            (f, -1074)
        } else {
            (f | 1 << 52, e - 1075)
        };
        // |v| = mant·2^e against m / 10^k, k = n - point fraction digits
        let k = self.n as i32 - self.point;
        if e >= 0 || !(0..=19).contains(&k) || -e > 70 || self.n > 17 {
            return Equal;
        }
        let m = self.d[..self.n]
            .iter()
            .fold(0u128, |a, &c| a * 10 + (c - b'0') as u128);
        (u128::from(mant) * 10u128.pow(k as u32)).cmp(&(m << -e))
    }
}

/// An `f64` written like core's `{}`, `{:.N}` and `{:?}` (width and sign
/// flags are ignored) without linking core's float formatter (`flt2dec`:
/// 12 KB of the `zrh-gw03` image): the shortest digits come from `zmij`,
/// which serde_json links for JSON numbers anyway. Where the limits of
/// [`write_f64`] matter, the text differs from core's.
#[derive(Clone, Copy, PartialEq)]
pub struct F64(pub f64);

impl core::fmt::Display for F64 {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let p = f.precision();
        write_f64(f, self.0, false, p)
    }
}

impl core::fmt::Debug for F64 {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write_f64(f, self.0, true, None)
    }
}

/// An `Option<f64>` written like core's `{:?}` (`None`, `Some(1.5)`).
pub struct OptF64(pub Option<f64>);

impl core::fmt::Debug for OptF64 {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self.0 {
            None => f.write_str("None"),
            Some(v) => {
                f.write_str("Some(")?;
                write_f64(f, v, true, None)?;
                f.write_str(")")
            }
        }
    }
}

/// `v` as core writes it: `{}` (`debug` false, `prec` `None`): plain
/// decimal, integral values without a fraction; `{:.N}` (`prec`
/// `Some(N)`): `N` fraction digits; `{:?}` (`debug`): integral values with
/// `.0`, `d.ddde-N` / `deN` below 1e-4 and from 1e16.
///
/// Limits (core writes the exact binary value; this writes its shortest
/// round-trip digits):
/// - `{}` and `{:?}`: where two shortest forms are equally near, zmij takes
///   the even last digit and core may take the other one (both read back
///   as `v`). Such a value's exact expansion has 18 significant digits
///   ending in 5; it can have any magnitude (`1 + 2^-17`:
///   `1.0000076293945312`, core `…313`) and is common only among large
///   values with few fraction bits (`1.2711142757967263e14`,
///   `2.3311589051479613e14`: core `….63` and `….13`, here `….62` and
///   `….12`).
/// - `{:.N}`: the shortest digits rounded at `N` fraction digits (a 5 just
///   past them that ends the digits: compared with the exact value, half
///   to even when equal) and padded with zeros. Core's for `|v| < 1e12`
///   and `N <= 3` (the hub writes `{:.1}`); beyond that the padding may
///   stand where core writes the exact value's further digits (a debug
///   assertion).
#[inline(never)]
pub fn write_f64(w: &mut dyn Write, v: f64, debug: bool, prec: Option<usize>) -> core::fmt::Result {
    if v.is_nan() {
        return w.write_str("NaN");
    }
    if v.is_sign_negative() {
        w.write_str("-")?;
    }
    if v.is_infinite() {
        return w.write_str("inf");
    }
    let zeros = |w: &mut dyn Write, n: i32| (0..n).try_for_each(|_| w.write_str("0"));
    let digit = |w: &mut dyn Write, c: u8| w.write_char(c as char);
    if v == 0.0 {
        w.write_str("0")?;
        return match prec {
            Some(p) if p > 0 => {
                w.write_str(".")?;
                zeros(w, p as i32)
            }
            Some(_) => Ok(()),
            None if debug => w.write_str(".0"),
            None => Ok(()),
        };
    }
    let mut d = Digits::of(v);
    if let Some(p) = prec {
        debug_assert!(
            p <= 3 && libm::fabs(v) < 1e12,
            "{{:.{p}}} of {v:?}: past write_f64's exact range"
        );
        // keep `point + p` digits, rounding the rest away
        let cut = d.point + p as i32;
        if cut < d.n as i32 {
            let r = d.at(cut);
            let up = r > b'5'
                || r == b'5'
                    && (cut + 1 < d.n as i32
                        || match d.cmp_exact(v) {
                            core::cmp::Ordering::Equal => (d.at(cut - 1) - b'0') % 2 == 1,
                            o => o == core::cmp::Ordering::Greater,
                        });
            d.n = cut.max(0) as usize;
            if up {
                let mut i = d.n;
                loop {
                    if i == 0 {
                        d.d.copy_within(0..d.n, 1);
                        d.d[0] = b'1';
                        d.n += 1;
                        d.point += 1;
                        break;
                    }
                    i -= 1;
                    if d.d[i] == b'9' {
                        d.d[i] = b'0';
                    } else {
                        d.d[i] += 1;
                        break;
                    }
                }
            }
        }
        let int_len = d.point.max(0);
        if int_len == 0 {
            w.write_str("0")?;
        }
        for i in 0..int_len {
            digit(w, d.at(i))?;
        }
        if p > 0 {
            w.write_str(".")?;
            for j in 0..p as i32 {
                digit(w, d.at(d.point + j))?;
            }
        }
        return Ok(());
    }
    let n = d.n as i32;
    let exp = d.point - 1;
    if debug && !(-4..16).contains(&exp) {
        digit(w, d.d[0])?;
        if n > 1 {
            w.write_str(".")?;
            (1..n).try_for_each(|i| digit(w, d.at(i)))?;
        }
        w.write_str(if exp < 0 { "e-" } else { "e" })?;
        // |exp| <= 324; not format_number: it recurses (the stack check)
        let e = exp.unsigned_abs();
        let b = [
            b'0' + (e / 100) as u8,
            b'0' + (e / 10 % 10) as u8,
            b'0' + (e % 10) as u8,
        ];
        let k = if e >= 100 {
            0
        } else if e >= 10 {
            1
        } else {
            2
        };
        return w.write_str(core::str::from_utf8(&b[k..]).unwrap_or(""));
    }
    if d.point <= 0 {
        w.write_str("0.")?;
        zeros(w, -d.point)?;
        (0..n).try_for_each(|i| digit(w, d.at(i)))
    } else {
        (0..d.point.max(n)).try_for_each(|i| {
            if i == d.point {
                w.write_str(".")?;
            }
            digit(w, d.at(i))
        })?;
        if debug && n <= d.point {
            w.write_str(".0")
        } else {
            Ok(())
        }
    }
}

fn int_len(v: i64) -> usize {
    let u = if v < 0 { (-1 - v) as u64 } else { v as u64 };
    if u < 24 {
        1
    } else if u <= 0xff {
        2
    } else if u <= 0xffff {
        3
    } else if u <= 0xffff_ffff {
        5
    } else {
        9
    }
}

/// Writes a non-integral float as the shorter of the shortest exact IEEE
/// float and a tag-4 decimal fraction (tie: the float).
pub fn write_float(w: &mut Writer, v: f64) {
    if let Some((m, k)) = decimal_fraction(v) {
        let frac_len = 2 + int_len(-(k as i64)) + int_len(m);
        if frac_len < float_len(v) {
            w.tag(4);
            w.array(2);
            w.int(-(k as i64));
            w.int(m);
            return;
        }
    }
    w.float(v);
}

/// Writes a number field: integral values as integers (spec 8.1).
pub fn write_num(w: &mut Writer, n: Num) {
    match n.normalized() {
        Num::Int(i) => w.int(i),
        Num::Float(f) => write_float(w, f),
    }
}

/// Value of a tag-4 decimal fraction.
pub fn decimal_value(exp: i64, mant: i64) -> Option<f64> {
    if !(-18..=0).contains(&exp) {
        return None;
    }
    // 10^k is exact in f64 up to k = 22.
    let mut p = 1.0f64;
    for _ in 0..-exp {
        p *= 10.0;
    }
    Some(mant as f64 / p)
}

const BASE36: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";

/// Packs a Tuya manufacturer name `_TZxxxx_` + 8 × `[0-9a-z]` into 7 bytes
/// (prefix index, 48-bit big-endian base-36 suffix); `None` if not packable.
pub fn pack_tuya_name(s: &str) -> Option<[u8; 7]> {
    let b = s.as_bytes();
    if b.len() != 16 {
        return None;
    }
    let p = TUYA_PREFIXES.iter().position(|p| p.as_bytes() == &b[..8])?;
    let mut n: u64 = 0;
    for &c in &b[8..] {
        let d = BASE36.iter().position(|&x| x == c)? as u64;
        n = n * 36 + d;
    }
    let mut out = [0u8; 7];
    out[0] = p as u8;
    out[1..].copy_from_slice(&n.to_be_bytes()[2..]);
    Some(out)
}

pub fn unpack_tuya_name(b: &[u8]) -> Option<String> {
    if b.len() != 7 {
        return None;
    }
    let prefix = TUYA_PREFIXES.get(b[0] as usize)?;
    let mut n = b[1..].iter().fold(0u64, |a, &x| (a << 8) | x as u64);
    if n >= 36u64.pow(8) {
        return None;
    }
    let mut suffix = [0u8; 8];
    for i in (0..8).rev() {
        suffix[i] = BASE36[(n % 36) as usize];
        n /= 36;
    }
    let mut s = String::with_capacity(16);
    s.push_str(prefix);
    s.push_str(core::str::from_utf8(&suffix).ok()?);
    Some(s)
}

/// Small stack buffer implementing `fmt::Write`.
pub struct Buf<const N: usize> {
    b: [u8; N],
    n: usize,
}

impl<const N: usize> Buf<N> {
    pub fn new() -> Self {
        Buf { b: [0; N], n: 0 }
    }
    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.b[..self.n]).unwrap_or("")
    }
}

impl<const N: usize> Default for Buf<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> Write for Buf<N> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        if self.n + s.len() > N {
            return Err(core::fmt::Error);
        }
        self.b[self.n..self.n + s.len()].copy_from_slice(s.as_bytes());
        self.n += s.len();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    #[test]
    fn f64_formats_like_core() {
        let mut vals = alloc::vec![
            0.0,
            -0.0,
            1.0,
            -1.0,
            0.1,
            0.5,
            1.5,
            2.5,
            0.25,
            0.35,
            0.05,
            0.15,
            0.95,
            9.95,
            99.95,
            0.0001,
            0.00009999,
            1e-5,
            2.5e-5,
            1e-7,
            123.456,
            1e15,
            9999999999999998.0,
            1e16,
            1e21,
            1e22,
            1e23,
            5e-324,
            f64::MAX,
            f64::MIN_POSITIVE,
            12345678.0,
            21.0,
            0.3,
            f64::NAN,
            f64::INFINITY,
            -f64::INFINITY,
            1.005,
            2.675,
            0.045,
            1.25,
            1.35,
        ];
        let mut x = 0x2545_f491_4f6c_dd1du64;
        for i in 0..20000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            vals.push(match i % 3 {
                0 => f64::from_bits(x),
                1 => {
                    (x % 100_000) as f64
                        / [2.0, 4.0, 10.0, 100.0, 1000.0, 3.0][(x >> 40) as usize % 6]
                }
                _ => (x % 2000) as f64 / 20.0 - 50.0,
            });
        }
        for v in vals {
            // two equally near shortest forms: zmij takes the even one,
            // core may take the other
            let same = |a: alloc::string::String, b: alloc::string::String| {
                a == b
                    || a.len() == b.len() && a.parse::<f64>() == Ok(v) && b.parse::<f64>() == Ok(v)
            };
            assert!(same(format!("{}", F64(v)), format!("{}", v)), "{{}} {v:?}");
            assert!(
                same(format!("{:?}", F64(v)), format!("{:?}", v)),
                "{{:?}} {v:?}"
            );
            if v.is_finite() && v.abs() < 1e12 && v.abs() > 1e-15 || v == 0.0 {
                for p in 0..4 {
                    assert_eq!(
                        format!("{:.*}", p, F64(v)),
                        format!("{:.*}", p, v),
                        "{p} {v:?}"
                    );
                }
            }
        }
        // Equally near: zmij's even last digit, core's other one.
        for (v, here, core) in [
            (
                1.0 + 1.0 / 131_072.0,
                "1.0000076293945312",
                "1.0000076293945313",
            ),
            (
                1.2711142757967263e14,
                "127111427579672.62",
                "127111427579672.63",
            ),
            (
                2.3311589051479613e14,
                "233115890514796.12",
                "233115890514796.13",
            ),
        ] {
            assert_eq!(
                (format!("{}", F64(v)), format!("{}", v)),
                (here.into(), core.into())
            );
            assert_eq!(here.parse::<f64>(), Ok(v));
        }
        assert_eq!(format!("{:?}", OptF64(Some(1.0))), "Some(1.0)");
        assert_eq!(format!("{:?}", OptF64(None)), "None");
    }

    /// `{:.N}` past its exact range (`|v| < 1e12`, `N <= 3`): the debug
    /// assertion.
    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "past write_f64's exact range")]
    fn fixed_precision_past_its_range_asserts() {
        let _ = format!("{:.1}", F64(1e12));
    }

    #[test]
    fn decimals() {
        assert_eq!(decimal_fraction(0.1), Some((1, 1)));
        assert_eq!(decimal_fraction(0.000001), Some((1, 6)));
        assert_eq!(decimal_fraction(-1.5), Some((-15, 1)));
        assert_eq!(decimal_fraction(2.0), None);
        assert_eq!(decimal_fraction(0.30000000000000004), None);
        let mut w = Writer::new();
        write_float(&mut w, 0.1);
        assert_eq!(w.buf, [0xc4, 0x82, 0x20, 0x01]);
        let mut w = Writer::new();
        write_float(&mut w, 0.5);
        assert_eq!(w.buf, [0xf9, 0x38, 0x00]);
        let mut w = Writer::new();
        write_float(&mut w, 1e-6);
        assert_eq!(w.buf, [0xc4, 0x82, 0x25, 0x01]);
    }

    #[test]
    fn tuya_names() {
        let p = pack_tuya_name("_TZE200_bvu2wnxz").unwrap();
        assert_eq!(unpack_tuya_name(&p).unwrap(), "_TZE200_bvu2wnxz");
        assert!(pack_tuya_name("_TZE200_4utwoz2").is_none());
        assert!(pack_tuya_name("_TZE200_BVU2WNXZ").is_none());
    }
}

#[cfg(test)]
mod str_tests {
    use super::*;

    fn f(n: Num) -> alloc::string::String {
        let mut b = [0u8; 32];
        format_number(n, &mut b).into()
    }

    #[test]
    fn number_strings() {
        for (x, s) in [
            (21.0, "21"),
            (21.5, "21.5"),
            (-0.25, "-0.25"),
            (0.1 + 0.2, "0.3"),
            (1.0 / 3.0, "0.333333333333333"),
            (2.0 / 3.0, "0.666666666666667"),
            (123456.789, "123456.789"),
            (1e20, "100000000000000000000"),
            (1e21, "1e+21"),
            (1.5e-7, "1.5e-7"),
            (1e-6, "0.000001"),
            (0.000123, "0.000123"),
            (999.9999999999999, "1000"),
            (-1.7976931348623157e308, "-1.79769313486232e+308"),
            (5e-324, "4.94065645841247e-324"),
            (2.71, "2.71"),
        ] {
            assert_eq!(f(Num::Float(x)), s, "{x:e}");
        }
        assert_eq!(f(Num::Int(0)), "0");
        assert_eq!(f(Num::Int(-42)), "-42");
        assert_eq!(f(Num::Int(i64::MIN)), "-9223372036854775808");
    }
}
