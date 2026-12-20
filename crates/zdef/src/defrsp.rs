//! `x-no-default-response` (top-level extension key 67): the frames of a
//! device the hub sends no ZCL Default Response to although the sender asked
//! for one (device-support 5.7 "Default Response policy"). Hubs before it
//! skip the key (keys 64–127) and answer as ZCL says.
//!
//! - `true`: no Default Response to any frame of the device (zhc
//!   `skipDefaultResponse()`: eWeLink switches, Aqara FP400);
//! - `[{cluster, cmd?}]`: none to the cluster-specific commands `cmd` of
//!   `cluster` (every command of it without `cmd`), e.g. `[{cluster:
//!   0xEF00}]` for a Tuya model that misbehaves when its datapoint frames
//!   are answered.

use crate::cbor::Reader;
use alloc::vec::Vec;

/// Top-level extension key of `x-no-default-response`.
pub const KEY: u64 = 67;
/// Rules a definition may hold.
pub const MAX_RULES: usize = 16;
/// `cluster` / `cmd` of a rule that matches any.
pub const ANY: u16 = 0xFFFF;

/// The value of `x-no-default-response`: `(cluster, cmd)` pairs, [`ANY`]
/// for either (`true`: one `(ANY, ANY)`); `None` when malformed or `false`.
pub fn decode(value: &[u8]) -> Option<Vec<(u16, u16)>> {
    let mut r = Reader::new(value);
    if r.bool() == Ok(true) {
        r.finish().ok()?;
        return Some(alloc::vec![(ANY, ANY)]);
    }
    let mut r = Reader::new(value);
    let n = r.array().ok()?;
    if n > MAX_RULES {
        return None;
    }
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let (mut cluster, mut cmd) = (None, ANY);
        for _ in 0..r.map().ok()? {
            match r.text().ok()? {
                "cluster" => cluster = u16::try_from(r.uint().ok()?).ok(),
                "cmd" => cmd = u16::from(u8::try_from(r.uint().ok()?).ok()?),
                _ => {
                    r.skip().ok()?;
                }
            }
        }
        out.push((cluster?, cmd));
    }
    r.finish().ok()?;
    Some(out)
}

/// Whether `rules` silence cluster `cluster`'s command `cmd` (`specific`:
/// a cluster-specific command; foundation frames only by `true`).
pub fn silences(rules: &[(u16, u16)], cluster: u16, cmd: u8, specific: bool) -> bool {
    rules.iter().any(|&(c, m)| {
        (c == ANY && m == ANY) || (specific && c == cluster && (m == ANY || m == u16::from(cmd)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cbor::Writer;

    #[test]
    fn rules_decode_and_match() {
        let mut w = Writer::new();
        w.bool(true);
        let all = decode(&w.into_vec()).unwrap();
        assert!(silences(&all, 0x0006, 0x01, true) && silences(&all, 0x0006, 0x0A, false));
        let mut w = Writer::new();
        w.bool(false);
        assert_eq!(decode(&w.into_vec()), None);
        let mut w = Writer::new();
        w.array(2);
        w.map(1);
        w.text("cluster");
        w.uint(0xEF00);
        w.map(2);
        w.text("cmd");
        w.uint(0x0A);
        w.text("cluster");
        w.uint(0x0006);
        let r = decode(&w.into_vec()).unwrap();
        assert_eq!(r, [(0xEF00, ANY), (0x0006, 0x0A)]);
        assert!(silences(&r, 0xEF00, 0x02, true));
        assert!(!silences(&r, 0xEF00, 0x0A, false), "a foundation frame");
        assert!(silences(&r, 0x0006, 0x0A, true) && !silences(&r, 0x0006, 0x01, true));
        let mut w = Writer::new();
        w.array(1);
        w.map(1);
        w.text("cmd");
        w.uint(1);
        assert_eq!(decode(&w.into_vec()), None, "no cluster");
    }
}
