//! What the catalog service keeps between starts besides its settings
//! (journal key [`KEY`]): when the catalog last changed and was checked,
//! the release each fetched shard came from (to fetch it again when a
//! newer catalog changed it: the update of the devices' definitions on
//! demand), and how far a bank download got (resumed after a restart).

use hub_devices::device::Millis;
use serde_json::Value as J;

/// Journal key.
pub const KEY: &str = "cat/state";

/// Bytes of a shard's SHA-256 kept to tell its releases apart.
pub const SHARD_TAG: usize = 8;
/// The tag of a shard to fetch again whatever the release: no release has
/// it.
pub const STALE: [u8; SHARD_TAG] = [0; SHARD_TAG];

/// A bank download to continue: the file's SHA-256, the slot and the bytes
/// written (whole sectors).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resume {
    /// SHA-256 of the file.
    pub sha256: [u8; 32],
    /// Bank slot.
    pub slot: u8,
    /// Bytes in the slot.
    pub at: u32,
}

/// The state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CatalogState {
    /// Unix seconds of the last change of the installed catalog (manifest,
    /// bank, fetched definitions); 0: never, or only while the hub did not
    /// know the time.
    pub last_update: u64,
    /// Unix seconds of the hub's last successful check of the mirror; 0:
    /// never, or only while the hub did not know the time.
    pub last_check: u64,
    /// Fetched shards: number and the first [`SHARD_TAG`] bytes of the
    /// SHA-256 the manifest listed when it was fetched, ascending.
    pub shards: Vec<(u8, [u8; SHARD_TAG])>,
    /// A bank download to continue.
    pub resume: Option<Resume>,
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex<const N: usize>(s: &str) -> Option<[u8; N]> {
    let v: Option<Vec<u8>> = (0..N).map(|i| u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()).collect();
    v?.try_into().ok()
}

impl CatalogState {
    /// As stored.
    pub fn to_json(&self) -> J {
        let mut shards = serde_json::Map::new();
        for (n, tag) in &self.shards {
            shards.insert(format!("{n:02x}"), hex(tag).into());
        }
        let mut v = obj!({"u": self.last_update, "c": self.last_check, "s": J::Object(shards)});
        if let Some(r) = &self.resume {
            v["r"] = obj!({"sha256": hex(&r.sha256), "slot": r.slot, "at": r.at});
        }
        v
    }

    /// From what [`Self::to_json`] stored (whatever does not parse is left out).
    pub fn from_json(v: &J) -> Self {
        let mut s = CatalogState {
            last_update: v["u"].as_u64().unwrap_or(0),
            last_check: v["c"].as_u64().unwrap_or(0),
            ..Default::default()
        };
        if let Some(m) = v["s"].as_object() {
            for (k, t) in m {
                if let (Ok(n), Some(tag)) = (u8::from_str_radix(k, 16), t.as_str().and_then(unhex::<SHARD_TAG>)) {
                    s.note_shard(n, tag);
                }
            }
        }
        let r = &v["r"];
        if let (Some(sha256), Some(slot), Some(at)) =
            (r["sha256"].as_str().and_then(unhex::<32>), r["slot"].as_u64(), r["at"].as_u64())
        {
            s.resume = Some(Resume { sha256, slot: slot as u8, at: at as u32 });
        }
        s
    }

    /// Shard `n` fetched as `tag`.
    pub fn note_shard(&mut self, n: u8, tag: [u8; SHARD_TAG]) {
        match self.shards.binary_search_by_key(&n, |(k, _)| *k) {
            Ok(i) => self.shards[i].1 = tag,
            Err(i) => self.shards.insert(i, (n, tag)),
        }
    }

    /// Only the shards `keep` holds (the local area no longer has records
    /// of the others) and those [`STALE`] (whose records could not all be
    /// stored: fetched again until they are). Whether anything went.
    pub fn retain_shards(&mut self, keep: &[u8]) -> bool {
        let before = self.shards.len();
        self.shards.retain(|(n, t)| *t == STALE || keep.binary_search(n).is_ok());
        self.shards.len() != before
    }

    /// The tag of shard `n`, if fetched.
    pub fn shard(&self, n: u8) -> Option<[u8; SHARD_TAG]> {
        self.shards.binary_search_by_key(&n, |(k, _)| *k).ok().map(|i| self.shards[i].1)
    }
}

/// Unix seconds at engine time `now`, when the hub knows the time (SNTP,
/// `hub/time`): before, the engine's clock counts from the boot.
pub fn unix(now: Millis) -> Option<u64> {
    hub_devices::device::time_synced().then(|| (hub_devices::device::wall_ms(now).max(0) / 1000) as u64)
}

/// Seconds since an event: from its engine time `at` (this boot), else from
/// its Unix time `unix_at` (0: unknown) while the hub knows the time.
pub fn age(at: Option<Millis>, unix_at: u64, now: Millis) -> Option<u64> {
    at.map(|a| now.saturating_sub(a) / 1000)
        .or_else(|| (unix_at > 0).then(|| unix(now)).flatten().map(|n| n.saturating_sub(unix_at)))
}

/// The tag of a SHA-256.
pub fn tag(sha256: &[u8; 32]) -> [u8; SHARD_TAG] {
    sha256[..SHARD_TAG].try_into().unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let mut s = CatalogState { last_update: 1_800_000_000, last_check: 1_800_000_100, ..Default::default() };
        s.note_shard(0x5a, [1; 8]);
        s.note_shard(0x02, [2; 8]);
        s.note_shard(0x5a, [3; 8]);
        s.resume = Some(Resume { sha256: [7; 32], slot: 1, at: 65536 });
        assert_eq!(s.shards, [(0x02, [2; 8]), (0x5a, [3; 8])]);
        let back = CatalogState::from_json(&serde_json::from_str(&s.to_json().to_string()).unwrap());
        assert_eq!(back, s);
        assert!(s.retain_shards(&[0x5a]));
        assert_eq!(s.shard(0x02), None);
        assert_eq!(CatalogState::from_json(&J::Null), CatalogState::default());
    }
}
