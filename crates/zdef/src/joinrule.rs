//! Join workarounds: the manufacturer code a coordinator answers a joining
//! device's `Node_Desc_req` with (device-support 8.3 "Named optional
//! extensions", `docs/coordinator-boundary.md` §2.8).
//!
//! Two top-level extensions carry them in the catalog; hubs before them
//! skip both (keys 64–127):
//! - `x-join-mfr-code` (key 65): the code a device of this definition
//!   wants while it joins again (a rejoin or a new interview: the model is
//!   known only after the first one).
//! - `x-join-workarounds` (key 66): `[{match, code}]`, IEEE prefixes
//!   (an OUI or a longer prefix, or a whole address) and their codes, in the
//!   catalog's record [`WORKAROUNDS_ID`] (matched as
//!   [`WORKAROUNDS_MANUFACTURER`] / [`WORKAROUNDS_MODEL`]): rules a catalog
//!   update adds without a firmware update.

use crate::cbor::Reader;
use alloc::string::String;
use alloc::vec::Vec;

/// Top-level extension key of `x-join-mfr-code`.
pub const KEY_JOIN_MFR_CODE: u64 = 65;
/// Top-level extension key of `x-join-workarounds`.
pub const KEY_JOIN_WORKAROUNDS: u64 = 66;
/// Rules a catalog record may hold.
pub const MAX_RULES: usize = 32;
/// The catalog record of the rules.
pub const WORKAROUNDS_ID: &str = "hub/join-workarounds";
/// Its match clause's manufacturer name (no device's).
pub const WORKAROUNDS_MANUFACTURER: &str = "zigbee-rs-hub";
/// Its match clause's model.
pub const WORKAROUNDS_MODEL: &str = "join-workarounds";

/// The first `len` bytes (3–8) of an IEEE address, most significant first
/// (as the API writes EUI-64s).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct IeeePrefix {
    /// The prefix in the address's top bytes, the rest zero.
    pub value: u64,
    /// Bytes, 3–8 (8: one address).
    pub len: u8,
}

impl IeeePrefix {
    /// `54:EF:44`, `54-ef-44`, `54ef44`, `0x54ef44…`, `zb:54ef44…`: 3–8 bytes
    /// of hex digits, separators `:`, `-`, `.` or spaces between bytes.
    pub fn parse(s: &str) -> Option<IeeePrefix> {
        let s = s.trim();
        let s = s
            .strip_prefix("zb:")
            .or_else(|| s.strip_prefix("0x"))
            .or_else(|| s.strip_prefix("0X"))
            .unwrap_or(s);
        let (mut value, mut digits) = (0u64, 0u32);
        for c in s.bytes() {
            let d = match c {
                b':' | b'-' | b'.' | b' ' if digits % 2 == 0 => continue,
                b'0'..=b'9' => c - b'0',
                b'a'..=b'f' => c - b'a' + 10,
                b'A'..=b'F' => c - b'A' + 10,
                _ => return None,
            };
            value = (value << 4) | u64::from(d);
            digits += 1;
            if digits > 16 {
                return None;
            }
        }
        if digits % 2 != 0 || !(6..=16).contains(&digits) {
            return None;
        }
        Some(IeeePrefix {
            value: value << (64 - digits * 4),
            len: (digits / 2) as u8,
        })
    }

    /// The prefix of a whole address.
    pub fn address(ieee: u64) -> IeeePrefix {
        IeeePrefix {
            value: ieee,
            len: 8,
        }
    }

    /// Whether `ieee` starts with it.
    pub fn matches(&self, ieee: u64) -> bool {
        let shift = 64 - u32::from(self.len) * 8;
        (ieee ^ self.value).checked_shr(shift).unwrap_or(0) == 0
    }

    /// `54:ef:44`.
    pub fn text(&self) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut s = String::with_capacity(usize::from(self.len) * 3);
        for i in 0..self.len {
            let b = (self.value >> (56 - u32::from(i) * 8)) as u8;
            if i > 0 {
                s.push(':');
            }
            s.push(HEX[usize::from(b >> 4)] as char);
            s.push(HEX[usize::from(b & 15)] as char);
        }
        s
    }
}

/// One rule of `x-join-workarounds`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JoinRule {
    pub prefix: IeeePrefix,
    pub code: u16,
}

/// The value of `x-join-mfr-code` (a CBOR unsigned integer ≤ 0xFFFF).
pub fn decode_code(value: &[u8]) -> Option<u16> {
    let mut r = Reader::new(value);
    let v = r.uint().ok()?;
    r.finish().ok()?;
    u16::try_from(v).ok()
}

/// The value of `x-join-workarounds`: `[{match: text, code: uint}]` (text
/// keys, any order; other keys skipped). `None` when malformed; at most
/// [`MAX_RULES`] rules.
pub fn decode_rules(value: &[u8]) -> Option<Vec<JoinRule>> {
    let mut r = Reader::new(value);
    let n = r.array().ok()?;
    if n > MAX_RULES {
        return None;
    }
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let (mut prefix, mut code) = (None, None);
        for _ in 0..r.map().ok()? {
            match r.text().ok()? {
                "match" => prefix = IeeePrefix::parse(r.text().ok()?),
                "code" => code = u16::try_from(r.uint().ok()?).ok(),
                _ => {
                    r.skip().ok()?;
                }
            }
        }
        out.push(JoinRule {
            prefix: prefix?,
            code: code?,
        });
    }
    r.finish().ok()?;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cbor::Writer;

    #[test]
    fn prefixes_parse_match_and_print() {
        let p = IeeePrefix::parse("54:EF:44").unwrap();
        assert_eq!((p.value, p.len), (0x54EF_4400_0000_0000, 3));
        assert!(p.matches(0x54EF_4410_0001_0203) && !p.matches(0x54EF_4510_0001_0203));
        assert_eq!(p.text(), "54:ef:44");
        assert_eq!(
            IeeePrefix::parse("0x54ef4410"),
            IeeePrefix::parse("54-ef-44-10")
        );
        let a = IeeePrefix::parse("zb:54ef441000010203").unwrap();
        assert_eq!(a, IeeePrefix::address(0x54EF_4410_0001_0203));
        assert!(a.matches(0x54EF_4410_0001_0203) && !a.matches(0x54EF_4410_0001_0204));
        for bad in [
            "54:ef",
            "54:ef:4",
            "54:ef:44:10:00:01:02:03:04",
            "zz:ef:44",
            "",
            "5:4ef:44",
        ] {
            assert_eq!(IeeePrefix::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn rules_decode() {
        let mut w = Writer::new();
        w.array(2);
        w.map(2);
        w.text("code");
        w.uint(0x115F);
        w.text("match");
        w.text("54:ef:44");
        w.map(3);
        w.text("match");
        w.text("04cf8c");
        w.text("note");
        w.text("Xiaomi");
        w.text("code");
        w.uint(0x115F);
        let rules = decode_rules(&w.into_vec()).unwrap();
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[1].prefix.text(), "04:cf:8c");
        let mut w = Writer::new();
        w.uint(0x1_0000);
        assert_eq!(decode_code(&w.into_vec()), None);
        let mut w = Writer::new();
        w.uint(0x115F);
        assert_eq!(decode_code(&w.into_vec()), Some(0x115F));
    }
}
