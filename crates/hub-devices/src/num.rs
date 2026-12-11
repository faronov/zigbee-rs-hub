//! Decimal text to `f64` without core's `f64::from_str`.
//!
//! The firmware already parses JSON numbers with serde_json (its own
//! float reader); `str::parse::<f64>` would add core's correctly rounded
//! one (Eisel-Lemire with a 10 KB table of powers of five and the slow
//! path's big decimal: 17 KB of the `zrh-gw03` image) for a few texts
//! (a thermostat schedule's temperatures, a stored reportable change, an
//! automation's number given as text). [`parse_f64`]
//! takes the same text and hands serde_json the number in JSON's form.

/// `s.parse::<f64>().ok()` through serde_json's float reader: the same
/// syntax (an optional sign, `inf`, `infinity` or `nan` in any case, or
/// digits with an optional `.` and fraction and an optional exponent),
/// `±inf` beyond `f64`'s range. The value is exact where an `f64` holds
/// the digits and the power of ten (up to 15 significant digits, exponents
/// up to ±22: temperatures, thresholds, reportable changes); beyond that
/// it may be one unit in the last place off core's.
pub fn parse_f64(s: &str) -> Option<f64> {
    let (neg, t) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    let v = if t.eq_ignore_ascii_case("inf") || t.eq_ignore_ascii_case("infinity") {
        f64::INFINITY
    } else if t.eq_ignore_ascii_case("nan") {
        f64::NAN
    } else {
        unsigned(t)?
    };
    Some(if neg { -v } else { v })
}

/// Digits, an optional `.` and fraction (one of the two not empty), an
/// optional exponent: written as JSON (no leading zeros, no empty
/// fraction) for serde_json.
fn unsigned(t: &str) -> Option<f64> {
    let b = t.as_bytes();
    let digits = |from: usize| from + b[from..].iter().take_while(|c| c.is_ascii_digit()).count();
    let int_end = digits(0);
    let (frac, mut end) = match b.get(int_end) {
        Some(b'.') => {
            let e = digits(int_end + 1);
            (&t[int_end + 1..e], e)
        }
        _ => ("", int_end),
    };
    if int_end == 0 && frac.is_empty() {
        return None;
    }
    let mut exp = "";
    if let Some(b'e' | b'E') = b.get(end) {
        let sign = usize::from(matches!(b.get(end + 1), Some(b'+' | b'-')));
        let e = digits(end + 1 + sign);
        if e == end + 1 + sign {
            return None;
        }
        exp = &t[end + 1..e];
        end = e;
    }
    if end != b.len() {
        return None;
    }
    let int = t[..int_end].trim_start_matches('0');
    let mut j = String::with_capacity(t.len() + 3);
    j.push_str(if int.is_empty() { "0" } else { int });
    if !frac.is_empty() {
        j.push('.');
        j.push_str(frac);
    }
    if !exp.is_empty() {
        j.push('e');
        j.push_str(exp);
    }
    // Valid JSON: serde_json fails only beyond f64's range.
    Some(serde_json::from_slice::<f64>(j.as_bytes()).unwrap_or(f64::INFINITY))
}

#[cfg(test)]
mod tests {
    use super::parse_f64;

    #[test]
    fn as_core_parses() {
        let ok = "0 -0 +0 21.5 -3.25 007.50 1. .5 -.5 1e3 1E-3 2.5e+2 0.1 0.30000000000000004 \
                  123456789012345 65535 1e22 1e-22 0e999999 1e-400 1e400 -1e400 inf -Infinity +INF 1e00002";
        for s in ok.split_whitespace() {
            let want: f64 = s.parse().unwrap();
            let got = parse_f64(s).unwrap_or_else(|| panic!("{s}"));
            assert_eq!(got.to_bits(), want.to_bits(), "{s}: {got} != {want}");
        }
        assert!(parse_f64("NaN").unwrap().is_nan());
        assert!(parse_f64("-nan").unwrap().is_nan());
    }

    #[test]
    fn rejects_what_core_rejects() {
        let bad = ["", " 1", "1 "];
        let words = "- + . -. e5 1e 1e+ 1.5.2 1f 0x10 infinit 1_000 ++1 1e5.0";
        for s in bad.into_iter().chain(words.split_whitespace()) {
            assert!(s.parse::<f64>().is_err(), "{s}");
            assert_eq!(parse_f64(s), None, "{s}");
        }
    }
}
