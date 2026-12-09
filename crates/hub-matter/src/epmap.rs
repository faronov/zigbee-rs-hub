//! Endpoint IDs of the bridged devices, kept across restarts: a
//! controller knows a bridged device by its endpoint, so a device keeps
//! its endpoints while their shape ([`crate::map::Group::sig`]) holds, and
//! an endpoint ID is never given to another device (IDs only grow; after
//! 0xFFFE they start again at the first free one).
//!
//! Stored as text, one line per endpoint: `<device id>#<index> <sig>
//! <endpoint>`, after a first line `v1 <next>`.

use hub_vecmap::VecMap;

/// The first bridged endpoint (0: the root, 1: the aggregator).
pub const FIRST: u16 = 2;
const LAST: u16 = 0xFFFE;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    sig: String,
    ep: u16,
}

/// The endpoint map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpMap {
    /// By `<device id>#<index>`.
    entries: VecMap<String, Entry>,
    next: u16,
    dirty: bool,
}

impl Default for EpMap {
    fn default() -> Self {
        Self {
            entries: VecMap::new(),
            next: FIRST,
            dirty: false,
        }
    }
}

fn key(device: &str, index: usize) -> String {
    format!("{device}#{index}")
}

impl EpMap {
    /// From its stored text (empty or unreadable: none).
    pub fn parse(text: &str) -> Self {
        let mut m = Self::default();
        let mut lines = text.lines();
        let Some(next) = lines
            .next()
            .and_then(|l| l.strip_prefix("v1 "))
            .and_then(|n| n.trim().parse::<u16>().ok())
        else {
            return m;
        };
        m.next = next.clamp(FIRST, LAST);
        for l in lines {
            let mut it = l.split(' ');
            if let (Some(k), Some(sig), Some(Ok(ep)), None) = (
                it.next(),
                it.next(),
                it.next().map(str::parse::<u16>),
                it.next(),
            ) && (FIRST..=LAST).contains(&ep)
            {
                m.entries.insert(
                    k.to_string(),
                    Entry {
                        sig: sig.to_string(),
                        ep,
                    },
                );
            }
        }
        m
    }

    /// The stored text.
    pub fn to_text(&self) -> String {
        let mut s = format!("v1 {}\n", self.next);
        for (k, e) in self.entries.iter() {
            s.push_str(&format!("{k} {} {}\n", e.sig, e.ep));
        }
        s
    }

    /// Changed since [`Self::saved`].
    pub fn dirty(&self) -> bool {
        self.dirty
    }

    /// Stored.
    pub fn saved(&mut self) {
        self.dirty = false;
    }

    /// The endpoint of `device`'s `index`th group of shape `sig`: the one
    /// it had while the shape is the same, else a new one.
    pub fn assign(&mut self, device: &str, index: usize, sig: &str) -> u16 {
        let k = key(device, index);
        if let Some(e) = self.entries.get(&k)
            && e.sig == sig
        {
            return e.ep;
        }
        let ep = self.alloc();
        self.entries.insert(
            k,
            Entry {
                sig: sig.to_string(),
                ep,
            },
        );
        self.dirty = true;
        ep
    }

    fn alloc(&mut self) -> u16 {
        let used = |m: &Self, ep: u16| m.entries.values().any(|e| e.ep == ep);
        for _ in FIRST..=LAST {
            let ep = self.next;
            self.next = if ep >= LAST { FIRST } else { ep + 1 };
            if !used(self, ep) {
                return ep;
            }
        }
        // 65533 endpoints in use: the bridge has far fewer.
        LAST
    }

    /// Forgets `device`'s groups from `from` on (fewer endpoints now).
    pub fn truncate(&mut self, device: &str, from: usize) {
        let prefix = format!("{device}#");
        let gone: Vec<String> = self
            .entries
            .keys()
            .filter(|k| {
                k.strip_prefix(&prefix)
                    .and_then(|i| i.parse::<usize>().ok())
                    .is_some_and(|i| i >= from)
            })
            .cloned()
            .collect();
        for k in gone {
            self.entries.remove(&k);
            self.dirty = true;
        }
    }

    /// Forgets a removed device.
    pub fn forget(&mut self, device: &str) {
        self.truncate(device, 0);
    }

    /// Forgets the devices `keep` says no to.
    pub fn retain(&mut self, keep: impl Fn(&str) -> bool) {
        let gone: Vec<String> = self
            .entries
            .keys()
            .filter(|k| !keep(k.rsplit_once('#').map_or(k.as_str(), |(d, _)| d)))
            .cloned()
            .collect();
        for k in gone {
            self.entries.remove(&k);
            self.dirty = true;
        }
    }

    /// Endpoints mapped.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// None mapped.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_ids_new_shape_new_id_never_reused() {
        let mut m = EpMap::default();
        assert_eq!(m.assign("zb:a", 0, "T+H"), 2);
        assert_eq!(m.assign("zb:b", 0, "P"), 3);
        assert_eq!(m.assign("zb:b", 1, "P"), 4);
        assert_eq!(m.assign("zb:a", 0, "T+H"), 2);
        // The shape changed: a new endpoint.
        assert_eq!(m.assign("zb:a", 0, "T+H+B"), 5);
        m.forget("zb:b");
        assert_eq!(m.assign("zb:c", 0, "P"), 6);
        let text = m.to_text();
        let back = EpMap::parse(&text);
        assert_eq!(back.entries, m.entries);
        assert_eq!(back.next, 7);
        assert!(EpMap::parse("garbage").is_empty());
    }

    #[test]
    fn wraps_to_the_first_free_id() {
        let mut m = EpMap::parse("v1 65534\nzb:a#0 P 2\n");
        assert_eq!(m.assign("zb:b", 0, "P"), 65534);
        assert_eq!(m.assign("zb:c", 0, "P"), 3);
        m.truncate("zb:a", 0);
        m.retain(|d| d != "zb:c");
        assert_eq!(m.len(), 1);
    }
}
