//! The key/value records' index in RAM ([`HostState::kv`](crate::HostState::kv)):
//! [`KvMap`], sorted by key text, with [`KvKey`]s that keep a device's two
//! record keys (`dev/zb:<IEEE>`, `st/zb:<IEEE>`: 23 and 22 bytes of text, an
//! allocation each) as the IEEE itself. Only the index changes: the
//! journal's records, the keys the store's users read and write, and the
//! order of the keys are the text's.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::fmt;

use crate::state::KvEntry;

/// The record key prefixes kept as an IEEE (`<prefix>zb:<16 lowercase hex>`).
const DEVICE_PREFIXES: [&str; 2] = ["dev/zb:", "st/zb:"];
/// The longest such key.
const DEVICE_KEY_MAX: usize = 7 + 16;

/// A key of the index: a device's record key as its IEEE, any other as
/// its text. One key text has one form (a device key is never text), so
/// keys compare equal as their texts do; they are ordered as their texts.
#[derive(Clone, PartialEq, Eq)]
pub struct KvKey(Repr);

#[derive(Clone, PartialEq, Eq)]
enum Repr {
    Text(Box<str>),
    /// [`DEVICE_PREFIXES`] index and the IEEE's halves (4-byte aligned:
    /// the key takes 12 bytes on a 32-bit hub, not 16).
    Device(u8, [u32; 2]),
}

fn hex_digit(c: u8) -> Option<u64> {
    match c {
        b'0'..=b'9' => Some(u64::from(c - b'0')),
        b'a'..=b'f' => Some(u64::from(c - b'a' + 10)),
        _ => None,
    }
}

/// The device key form of `key`: its prefix and IEEE, if it is one
/// (lowercase hex, 16 digits: the form that gives the same text back).
fn device(key: &str) -> Option<(u8, u64)> {
    let (i, rest) = DEVICE_PREFIXES
        .iter()
        .enumerate()
        .find_map(|(i, p)| Some((i as u8, key.strip_prefix(p)?)))?;
    if rest.len() != 16 {
        return None;
    }
    let ieee = rest
        .bytes()
        .try_fold(0u64, |a, c| Some(a << 4 | hex_digit(c)?))?;
    Some((i, ieee))
}

/// The text of a device key, on the stack.
fn device_text(prefix: u8, ieee: u64, buf: &mut [u8; DEVICE_KEY_MAX]) -> &str {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let p = DEVICE_PREFIXES[usize::from(prefix)].as_bytes();
    buf[..p.len()].copy_from_slice(p);
    for (i, b) in buf[p.len()..p.len() + 16].iter_mut().enumerate() {
        *b = HEX[(ieee >> (60 - 4 * i) & 0xF) as usize];
    }
    // ASCII written above.
    std::str::from_utf8(&buf[..p.len() + 16]).unwrap_or_default()
}

impl KvKey {
    /// The key of `text`.
    pub fn new(text: &str) -> Self {
        match device(text) {
            Some((p, ieee)) => Self(Repr::Device(p, [ieee as u32, (ieee >> 32) as u32])),
            None => Self(Repr::Text(text.into())),
        }
    }

    /// Runs `f` with the key's text (a device key's written on the stack).
    pub fn with_str<R>(&self, f: impl FnOnce(&str) -> R) -> R {
        match &self.0 {
            Repr::Text(t) => f(t),
            Repr::Device(p, [lo, hi]) => {
                let mut buf = [0; DEVICE_KEY_MAX];
                f(device_text(
                    *p,
                    u64::from(*lo) | u64::from(*hi) << 32,
                    &mut buf,
                ))
            }
        }
    }

    /// The key's text.
    pub fn as_str(&self) -> Cow<'_, str> {
        match &self.0 {
            Repr::Text(t) => Cow::Borrowed(t),
            Repr::Device(..) => Cow::Owned(self.with_str(str::to_string)),
        }
    }

    /// Length of the text.
    pub fn len(&self) -> usize {
        match &self.0 {
            Repr::Text(t) => t.len(),
            Repr::Device(p, _) => DEVICE_PREFIXES[usize::from(*p)].len() + 16,
        }
    }

    /// Whether the text is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether the text starts with `prefix`.
    pub fn starts_with(&self, prefix: &str) -> bool {
        self.with_str(|t| t.starts_with(prefix))
    }

    /// The order of the key's text and `text`.
    pub fn cmp_str(&self, text: &str) -> Ordering {
        self.with_str(|t| t.cmp(text))
    }
}

impl From<&str> for KvKey {
    fn from(text: &str) -> Self {
        Self::new(text)
    }
}

impl PartialEq<str> for KvKey {
    fn eq(&self, text: &str) -> bool {
        self.cmp_str(text) == Ordering::Equal
    }
}

impl PartialEq<&str> for KvKey {
    fn eq(&self, text: &&str) -> bool {
        self.cmp_str(text) == Ordering::Equal
    }
}

impl Ord for KvKey {
    fn cmp(&self, other: &Self) -> Ordering {
        match (&self.0, &other.0) {
            (Repr::Device(a, x), Repr::Device(b, y)) if a == b => {
                let v = |[lo, hi]: [u32; 2]| u64::from(lo) | u64::from(hi) << 32;
                v(*x).cmp(&v(*y))
            }
            _ => self.with_str(|a| other.cmp_str(a).reverse()),
        }
    }
}

impl PartialOrd for KvKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for KvKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.with_str(|t| f.write_str(t))
    }
}

impl fmt::Debug for KvKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.with_str(|t| fmt::Debug::fmt(t, f))
    }
}

/// The index: entries sorted by key text, looked up by text without an
/// allocation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KvMap {
    e: Vec<(KvKey, KvEntry)>,
}

impl KvMap {
    fn find(&self, key: &str) -> Result<usize, usize> {
        self.e.binary_search_by(|(k, _)| k.cmp_str(key))
    }

    /// Entries.
    pub fn len(&self) -> usize {
        self.e.len()
    }

    /// No entries.
    pub fn is_empty(&self) -> bool {
        self.e.is_empty()
    }

    /// The entry of `key`.
    pub fn get(&self, key: &str) -> Option<&KvEntry> {
        self.find(key).ok().map(|i| &self.e[i].1)
    }

    /// Whether `key` has an entry.
    pub fn contains_key(&self, key: &str) -> bool {
        self.find(key).is_ok()
    }

    /// Sets the entry of `key`; the one it had.
    pub fn insert(&mut self, key: &str, v: KvEntry) -> Option<KvEntry> {
        match self.find(key) {
            Ok(i) => Some(std::mem::replace(&mut self.e[i].1, v)),
            Err(i) => {
                self.e.insert(i, (KvKey::new(key), v));
                None
            }
        }
    }

    /// Removes the entry of `key`.
    pub fn remove(&mut self, key: &str) -> Option<KvEntry> {
        self.find(key).ok().map(|i| self.e.remove(i).1)
    }

    /// Entries in key order.
    pub fn iter(&self) -> impl Iterator<Item = (&KvKey, &KvEntry)> + '_ {
        self.e.iter().map(|(k, v)| (k, v))
    }

    /// Entries' values in key order.
    pub fn values(&self) -> impl Iterator<Item = &KvEntry> + '_ {
        self.e.iter().map(|(_, v)| v)
    }

    /// Keys in order.
    pub fn keys(&self) -> impl Iterator<Item = &KvKey> + '_ {
        self.e.iter().map(|(k, _)| k)
    }
}

impl std::ops::Index<&str> for KvMap {
    type Output = KvEntry;
    fn index(&self, key: &str) -> &KvEntry {
        self.get(key).unwrap_or_else(|| panic!("no key {key}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::KvData;

    fn entry(n: u32) -> KvEntry {
        KvEntry {
            len: n,
            hash: u64::from(n),
            data: KvData::Inline(Box::new([])),
        }
    }

    #[test]
    fn device_keys_are_their_ieee_and_keep_the_text_and_its_order() {
        let keys = [
            "cat/state",
            "dev/zb:00158d0001020304",
            "dev/zb:00158D0001020304",
            "dev/zb:00158d000102030",
            "dev/zb:ffffffffffffffff",
            "dev/gp:01020304",
            "st/zb:0000000000000000",
            "st/zb:a4c1380005000004",
            "dev/zb:00158d0001020304x",
            "udef/x",
            "",
        ];
        let mut m = KvMap::default();
        for (i, k) in keys.iter().enumerate() {
            assert!(m.insert(k, entry(i as u32)).is_none());
            let key = KvKey::new(k);
            assert_eq!(key.to_string(), *k);
            assert_eq!(key.len(), k.len());
            assert_eq!(
                matches!(key.0, Repr::Device(..)),
                [1, 4, 6, 7].contains(&i),
                "{k}"
            );
        }
        let mut sorted: Vec<&str> = keys.to_vec();
        sorted.sort();
        assert_eq!(m.keys().map(|k| k.to_string()).collect::<Vec<_>>(), sorted);
        for (i, k) in keys.iter().enumerate() {
            assert_eq!(m[*k].len, i as u32);
            assert!(m.keys().any(|x| x == k));
        }
        assert!(m.keys().filter(|k| k.starts_with("dev/zb:")).count() == 5);
        assert_eq!(
            m.insert("dev/zb:00158d0001020304", entry(9)).map(|e| e.len),
            Some(1)
        );
        assert_eq!(m.remove("st/zb:a4c1380005000004").map(|e| e.len), Some(7));
        assert!(!m.contains_key("st/zb:a4c1380005000004"));
        assert_eq!(m.len(), keys.len() - 1);
    }
}
