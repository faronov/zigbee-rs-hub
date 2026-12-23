//! Passive network map: the path each device's frames take to the
//! coordinator, learned from what the coordinator receives anyway, so it
//! costs no airtime (the active map, [`crate::topology`], asks every router
//! over the air):
//!
//! - Route Records ([`CoordEvent::RouteRecord`](hub_coord::CoordEvent::RouteRecord)):
//!   the relays of a device's path, sent before its next frame to the
//!   coordinator after each many-to-one route request (EmberZNet and
//!   Z-Stack run the coordinator as a concentrator);
//! - the last hop of every unicast frame ([`ApsIndication::last_hop`]: the
//!   ZRHP and Z-Stack NCPs report it, EmberZNet does not), with its LQI and
//!   RSSI.
//!
//! One entry per short address, in RAM only (about 40 B; nothing is
//! stored), at most `Resources::passive_paths` of them (the least recently
//! heard goes first); an entry not heard for [`AGE_OUT_S`] is dropped.

use std::time::Instant;

use hub_coord::ApsIndication;
use hub_devices::hub::ApiError;

use crate::jw::Jw;
use crate::topology::Known;

/// Relays a path keeps (a longer one keeps the coordinator's side).
pub const MAX_RELAYS: usize = 6;
/// An entry not heard for this long is dropped (sleepy devices report
/// hourly or less often).
pub const AGE_OUT_S: u32 = 24 * 3600;
const NONE: u16 = 0xFFFF;
const NO_ROUTE: u8 = 0xFF;
const ZDO_DEVICE_ANNCE: u16 = 0x0013;

/// The IEEE a Device_annce announces (the frame's source is its new
/// address).
pub fn announced(i: &ApsIndication) -> Option<u64> {
    let p = i.payload.get(3..11).filter(|_| i.profile == 0 && i.cluster == ZDO_DEVICE_ANNCE)?;
    Some(u64::from_le_bytes(p.try_into().ok()?))
}

/// A device's address (not the coordinator, not a broadcast).
fn device(nwk: u16) -> bool {
    nwk != 0 && nwk < 0xFFF8
}

/// One device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Entry {
    nwk: u16,
    /// MAC source of its last unicast frame ([`NONE`]: not reported).
    hop: u16,
    /// The neighbour of the coordinator `lqi` and `rssi` are of ([`NONE`]:
    /// not known, EmberZNet before a Route Record).
    link: u16,
    /// Relays of its last Route Record, the coordinator's side when cut.
    relays: [u16; MAX_RELAYS],
    /// Relays the Route Record named ([`NO_ROUTE`]: none received).
    n: u8,
    /// `lqi`/`rssi` have a sample.
    sampled: bool,
    /// Averages of the last hop (into the coordinator).
    lqi: u8,
    /// [`ApsIndication::RSSI_UNKNOWN`] when the NCP does not report it.
    rssi: i8,
    records: u16,
    frames: u32,
    /// When it was last heard (a frame or a Route Record), its last hop
    /// reported, its Route Record received: s.
    seen: u32,
    hop_at: u32,
    routed: u32,
}

impl Entry {
    fn new(nwk: u16, now: u32) -> Self {
        Entry {
            nwk,
            hop: NONE,
            link: NONE,
            relays: [0; MAX_RELAYS],
            n: NO_ROUTE,
            sampled: false,
            lqi: 0,
            rssi: ApsIndication::RSSI_UNKNOWN,
            records: 0,
            frames: 0,
            seen: now,
            hop_at: 0,
            routed: 0,
        }
    }

    /// The relays kept of its Route Record.
    fn relays(&self) -> Option<&[u16]> {
        (self.n != NO_ROUTE).then(|| &self.relays[..usize::from(self.n).min(MAX_RELAYS)])
    }

    /// The coordinator's neighbour on its recorded path.
    fn recorded_hop(&self) -> Option<u16> {
        self.relays().map(|r| r.last().copied().unwrap_or(self.nwk))
    }

    /// The coordinator's neighbour its frames come from now: the last hop
    /// reported, unless a later Route Record names another.
    fn current_hop(&self) -> Option<u16> {
        match self.recorded_hop() {
            Some(r) if self.hop == NONE || self.routed >= self.hop_at => Some(r),
            _ => (self.hop != NONE).then_some(self.hop),
        }
    }

    /// The path the hub takes for current: `(nodes from the device to the
    /// coordinator, every hop known, when it was learned)`. The Route
    /// Record's, unless a later frame came from another neighbour; then
    /// the device and that neighbour (others may be between them).
    fn path(&self) -> Option<(Vec<u16>, bool, u32)> {
        let (r, exact, at) = self.between()?;
        let mut p = Vec::with_capacity(r.len() + 2);
        p.push(self.nwk);
        p.extend_from_slice(r);
        p.push(0);
        Some((p, exact, at))
    }

    /// [`path`](Self::path) without its ends (the device, the
    /// coordinator): the nodes between them.
    fn between(&self) -> Option<(&[u16], bool, u32)> {
        let hop_newer = self.hop != NONE && (self.n == NO_ROUTE || self.hop_at > self.routed);
        if let Some(r) = self.relays()
            && !(hop_newer && self.recorded_hop() != Some(self.hop))
        {
            let at = if self.hop == self.recorded_hop().unwrap_or(NONE) { self.routed.max(self.hop_at) } else { self.routed };
            return Some((r, usize::from(self.n) <= MAX_RELAYS, at));
        }
        if self.hop == NONE {
            return None;
        }
        if self.hop == self.nwk {
            return Some((&[], true, self.hop_at));
        }
        Some((std::slice::from_ref(&self.hop), false, self.hop_at))
    }
}

/// An average that follows a quarter of each new sample.
fn ewma_u8(avg: u8, x: u8) -> u8 {
    ((u16::from(avg) * 3 + u16::from(x) + 2) / 4) as u8
}

fn ewma_i8(avg: i8, x: i8) -> i8 {
    (i16::from(avg) * 3 + i16::from(x) + 2).div_euclid(4) as i8
}

/// The table (see the module).
#[derive(Debug)]
pub struct Paths {
    /// Sorted by short address.
    entries: Vec<Entry>,
    cap: usize,
    evicted: u32,
    t0: Instant,
}

impl Paths {
    /// A table of at most `cap` devices (`Resources::passive_paths`).
    pub fn new(cap: usize) -> Self {
        Paths { entries: Vec::new(), cap, evicted: 0, t0: Instant::now() }
    }

    /// Seconds on the table's clock.
    pub fn now(&self) -> u32 {
        self.t0.elapsed().as_secs() as u32
    }

    /// A frame the coordinator received.
    pub fn frame(&mut self, i: &ApsIndication) {
        let now = self.now();
        self.frame_at(i, now);
    }

    /// [`frame`](Self::frame) at `now`. Broadcasts and groupcasts count as
    /// heard only: their last hop is whichever neighbour relayed them
    /// first, not the device's route (a Device_annce is a broadcast, also
    /// where the NCP does not say so).
    pub fn frame_at(&mut self, i: &ApsIndication, now: u32) {
        let unicast = !i.broadcast && i.group.is_none() && !(i.profile == 0 && i.cluster == ZDO_DEVICE_ANNCE);
        let Some(e) = self.entry(i.src_nwk, now) else { return };
        e.seen = now;
        e.frames = e.frames.saturating_add(1);
        if !unicast {
            return;
        }
        let reported = i.last_hop.filter(|h| *h == e.nwk || device(*h));
        if let Some(h) = reported {
            e.hop = h;
            e.hop_at = now;
        }
        // A frame that does not say (EmberZNet; Z-Stack's ZDO frames)
        // came the way the others did.
        let link = reported.or_else(|| e.current_hop()).unwrap_or(NONE);
        let rssi = i.rssi();
        if !e.sampled || link != e.link {
            e.lqi = i.lqi;
            e.rssi = rssi.unwrap_or(ApsIndication::RSSI_UNKNOWN);
            e.link = link;
            e.sampled = true;
        } else {
            e.lqi = ewma_u8(e.lqi, i.lqi);
            e.rssi = match (rssi, e.rssi == ApsIndication::RSSI_UNKNOWN) {
                (Some(x), false) => ewma_i8(e.rssi, x),
                (Some(x), true) => x,
                (None, _) => e.rssi,
            };
        }
    }

    /// A Route Record of `src` (relays in Route Record order).
    pub fn route_record(&mut self, src: u16, relays: &[u16]) {
        let now = self.now();
        self.route_record_at(src, relays, now);
    }

    /// [`route_record`](Self::route_record) at `now`. A record that names
    /// the coordinator, the device itself, a broadcast address or a relay
    /// twice is not a path and is ignored.
    pub fn route_record_at(&mut self, src: u16, relays: &[u16], now: u32) {
        let valid = relays.iter().enumerate().all(|(i, r)| device(*r) && *r != src && !relays[..i].contains(r));
        if !valid || relays.len() >= usize::from(NO_ROUTE) {
            return;
        }
        let Some(e) = self.entry(src, now) else { return };
        let kept = &relays[relays.len().saturating_sub(MAX_RELAYS)..];
        e.relays[..kept.len()].copy_from_slice(kept);
        e.n = relays.len() as u8;
        e.routed = now;
        e.seen = now;
        e.records = e.records.saturating_add(1);
    }

    /// The device left the network: its path goes.
    pub fn forget(&mut self, nwk: u16) {
        self.entries.retain(|e| e.nwk != nwk);
    }

    /// Another network: every path goes (the counters stay).
    pub fn clear(&mut self) {
        self.entries.clear();
        self.entries.shrink_to_fit();
    }

    /// The device joined or rejoined: the path it had is no longer known.
    pub fn rejoined(&mut self, nwk: u16) {
        if let Ok(i) = self.entries.binary_search_by_key(&nwk, |e| e.nwk) {
            let e = &mut self.entries[i];
            (e.hop, e.n, e.sampled, e.link) = (NONE, NO_ROUTE, false, NONE);
        }
    }

    /// What [`crate::health`] needs of `nwk` after a frame or a Route
    /// Record: the hash of its current path
    /// ([`path_hash`](crate::health::path_hash); `None`: not known) and the
    /// neighbour its LQI and RSSI averages are of (`None`: not known).
    pub fn route_of(&self, nwk: u16) -> Option<(Option<u32>, Option<u16>)> {
        let e = &self.entries[self.entries.binary_search_by_key(&nwk, |e| e.nwk).ok()?];
        let hash = e.between().map(|(r, ..)| crate::health::path_hash([e.nwk].iter().chain(r).chain(&[0])));
        let link = if e.sampled { Some(e.link) } else { e.current_hop() };
        Some((hash, link.filter(|l| *l != NONE)))
    }

    /// Devices it holds now.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// It holds none.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The paths at [`now`](Self::now), aged out ones dropped.
    pub fn snapshot(&mut self) -> Snapshot {
        let now = self.now();
        self.snapshot_at(now)
    }

    /// [`snapshot`](Self::snapshot) at `now`.
    pub fn snapshot_at(&mut self, now: u32) -> Snapshot {
        self.prune(now);
        Snapshot { entries: self.entries.clone(), now, capacity: self.cap, evicted: self.evicted }
    }

    fn prune(&mut self, now: u32) {
        self.entries.retain(|e| now.saturating_sub(e.seen) < AGE_OUT_S);
    }

    /// The entry of `nwk`, made when there is none (the least recently
    /// heard makes room when the table is full).
    fn entry(&mut self, nwk: u16, now: u32) -> Option<&mut Entry> {
        if !device(nwk) || self.cap == 0 {
            return None;
        }
        let i = match self.entries.binary_search_by_key(&nwk, |e| e.nwk) {
            Ok(i) => i,
            Err(_) => {
                self.prune(now);
                if self.entries.len() >= self.cap {
                    let (old, _) = self.entries.iter().enumerate().min_by_key(|(_, e)| e.seen)?;
                    self.entries.remove(old);
                    self.evicted = self.evicted.saturating_add(1);
                }
                if self.entries.len() == self.entries.capacity() {
                    // Grows as devices are heard, never past the bound.
                    let more = self.entries.len().max(4).min(self.cap - self.entries.len());
                    self.entries.reserve_exact(more);
                }
                let i = self.entries.binary_search_by_key(&nwk, |e| e.nwk).unwrap_err();
                self.entries.insert(i, Entry::new(nwk, now));
                i
            }
        };
        Some(&mut self.entries[i])
    }
}

/// One hop of the passive map: `from` (the device's side) sends to `to`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edge {
    pub from: u16,
    pub to: u16,
    /// Both ends are neighbours (false: only the device and the
    /// coordinator's neighbour on its path are known, others may be
    /// between them).
    pub exact: bool,
    /// How the coordinator hears `from` (edges into the coordinator only).
    pub lqi: Option<u8>,
    pub rssi: Option<i8>,
    /// Frames and Route Records of the devices whose path takes it.
    pub count: u32,
    /// Devices whose path takes it.
    pub devices: u16,
    /// Since the freshest of those paths was learned, s.
    pub age_s: u32,
}

/// The table at one moment, for an answer.
#[derive(Debug, Clone)]
pub struct Snapshot {
    entries: Vec<Entry>,
    now: u32,
    pub capacity: usize,
    /// Devices dropped to make room, since the start.
    pub evicted: u32,
}

impl Snapshot {
    /// Devices in it.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// No device in it.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The hops of every device's current path, each once.
    pub fn edges(&self) -> Vec<Edge> {
        let mut out: Vec<Edge> = Vec::new();
        for e in &self.entries {
            let Some((p, exact, at)) = e.path() else { continue };
            let age = self.now.saturating_sub(at);
            for (k, w) in p.windows(2).enumerate() {
                let (from, to) = (w[0], w[1]);
                let exact = exact || k > 0;
                let n = e.frames.saturating_add(u32::from(e.records));
                match out.iter_mut().find(|x| x.from == from && x.to == to) {
                    Some(x) => {
                        x.exact |= exact;
                        x.count = x.count.saturating_add(n);
                        x.devices = x.devices.saturating_add(1);
                        x.age_s = x.age_s.min(age);
                    }
                    None => out.push(Edge { from, to, exact, lqi: None, rssi: None, count: n, devices: 1, age_s: age }),
                }
            }
        }
        // The coordinator's measure of a neighbour: its own frames' when it
        // has them, else the most recently heard device's behind it.
        for x in out.iter_mut().filter(|x| x.to == 0) {
            let of = |e: &&Entry| e.sampled && e.link == x.from;
            let best = self.entries.iter().filter(of).max_by_key(|e| (e.nwk == x.from, e.seen));
            if let Some(e) = best {
                x.lqi = Some(e.lqi);
                x.rssi = (e.rssi != ApsIndication::RSSI_UNKNOWN).then_some(e.rssi);
            }
        }
        out
    }

    /// The current path of `nwk` (`[device, …relays, 0]`), whether every
    /// hop is known, and since when, s.
    pub fn path_of(&self, nwk: u16) -> Option<(Vec<u16>, bool, u32)> {
        let e = &self.entries[self.entries.binary_search_by_key(&nwk, |e| e.nwk).ok()?];
        e.path().map(|(p, exact, at)| (p, exact, self.now.saturating_sub(at)))
    }

    /// Every short address on a path, the coordinator first.
    pub fn nodes(&self) -> Vec<u16> {
        let mut out = vec![0u16];
        for e in &self.entries {
            for n in e.path().map(|p| p.0).unwrap_or_else(|| vec![e.nwk]) {
                if !out.contains(&n) {
                    out.push(n);
                }
            }
        }
        out
    }

    /// Short addresses that relay for another device.
    pub fn relays(&self) -> Vec<u16> {
        let mut out = Vec::new();
        for e in &self.entries {
            if let Some((p, ..)) = e.path() {
                for n in &p[1..p.len() - 1] {
                    if !out.contains(n) {
                        out.push(*n);
                    }
                }
            }
        }
        out
    }

    /// `paths`: one object per device.
    /// `paths`: one object per device; fields without a value are left
    /// out.
    fn write_paths(&self, w: &mut Jw) {
        let age = |t: u32| self.now.saturating_sub(t);
        w.key("paths").arr();
        for e in &self.entries {
            w.obj().key("nwk").num(e.nwk);
            if let Some((p, exact, at)) = e.path() {
                w.key("path").arr();
                for n in p {
                    w.num(n);
                }
                w.end_arr().key("exact").num(exact).key("path_age_s").num(age(at));
            }
            if let Some(r) = e.relays() {
                w.key("relays").arr();
                for n in r {
                    w.num(n);
                }
                w.end_arr();
                if usize::from(e.n) > MAX_RELAYS {
                    w.key("relays_cut").num(usize::from(e.n) - MAX_RELAYS);
                }
                w.key("route_age_s").num(age(e.routed));
            }
            if e.hop != NONE {
                w.key("last_hop").num(e.hop);
            }
            if e.sampled {
                w.key("lqi").num(e.lqi);
                if e.rssi != ApsIndication::RSSI_UNKNOWN {
                    w.key("rssi").num(e.rssi);
                }
            }
            w.key("frames").num(e.frames).key("records").num(e.records).key("age_s").num(age(e.seen));
            w.end_obj();
        }
        w.end_arr();
    }

    /// The fields of a passive link besides `source`, `target` (which name
    /// `to` and `from`: the receiver reports the sender, as the active
    /// map's links read), `origin` and `lqi`; `rssi` only when known.
    pub fn write_link_fields(w: &mut Jw, x: &Edge) {
        w.key("exact").num(x.exact).key("count").num(x.count).key("devices").num(x.devices).key("age_s").num(x.age_s);
        if let Some(r) = x.rssi {
            w.key("rssi").num(r);
        }
    }

    /// The `network/paths` result: the passive map in the shape of the
    /// active one (`nodes`, `links`, `notes`) with `paths`; fields without
    /// a value are left out. `omitted`: devices left out (the reply limit).
    pub fn write_map(&self, w: &mut Jw, known: &[Known], coord_ieee: Option<[u8; 8]>, time: f64, notes: &[&str], omitted: usize) {
        let relays = self.relays();
        w.obj().key("time").num(zdef::num::F64(time)).key("capacity").num(self.capacity).key("evicted").num(self.evicted).key("age_out_s").num(AGE_OUT_S);
        w.key("omitted").num(omitted);
        w.key("nodes").arr();
        for n in self.nodes() {
            let k = known.iter().find(|k| k.nwk == Some(n) && n != 0);
            let ieee = if n == 0 { coord_ieee.map(|i| be(&i)) } else { k.map(|k| format!("{:016x}", k.ieee)) };
            let ty = match (n, k) {
                (0, _) => "coordinator",
                (_, Some(k)) if k.router => "router",
                _ if relays.contains(&n) => "router",
                (_, Some(k)) if k.end_device => "end_device",
                _ => "unknown",
            };
            w.obj().key("nwk").num(n).key("type").str(ty);
            if let Some(i) = &ieee {
                w.key("ieee").str(i);
            }
            if let Some(k) = k {
                w.key("device").str(&k.id);
                if let Some(name) = &k.name {
                    w.key("name").str(name);
                }
            }
            w.end_obj();
        }
        w.end_arr().key("links").arr();
        for x in self.edges() {
            w.obj().key("source").num(x.to).key("target").num(x.from).key("origin").str("passive");
            if let Some(q) = x.lqi {
                w.key("lqi").num(q);
            }
            Self::write_link_fields(w, &x);
            w.end_obj();
        }
        w.end_arr();
        self.write_paths(w);
        w.key("notes").arr();
        for n in notes {
            w.str(n);
        }
        if omitted > 0 {
            w.str("the devices heard longest ago are left out: the reply is kept within the client's send budget");
        }
        w.end_arr().end_obj();
    }

    /// Keeps the `n` most recently heard devices. Insertion sorts (a few
    /// hundred entries at most): core's quicksort recurses on the app
    /// thread's stack.
    fn keep_freshest(&mut self, n: usize) {
        zdef::small_sort::sort_by_key(&mut self.entries, |e| std::cmp::Reverse(e.seen));
        self.entries.truncate(n);
        zdef::small_sort::sort_by_key(&mut self.entries, |e| e.nwk);
    }

    /// The `network/paths` result frame for request `id`, at most `limit`
    /// bytes (`Resources::paths_reply_bytes`: three quarters of a client's
    /// send budget, the rest for frames already queued to it): the devices
    /// heard longest ago are left out until it fits (a full table with
    /// PSRAM takes up to ~135 KB).
    pub fn reply(mut self, id: u64, known: &[Known], coord_ieee: Option<[u8; 8]>, time: f64, notes: &[&str], limit: usize) -> Result<String, ApiError> {
        let heard = self.entries.len();
        loop {
            let mut w = Jw::result(id, self.json_size().min(limit))?;
            self.write_map(&mut w, known, coord_ieee, time, notes, heard - self.entries.len());
            let text = w.finish()?;
            if text.len() <= limit || self.entries.is_empty() {
                return Ok(text);
            }
            let keep = (self.entries.len() * limit / text.len()).min(self.entries.len() - 1);
            self.keep_freshest(keep);
        }
    }

    /// Bytes [`write_map`](Self::write_map) takes, about (520 B a device
    /// with a long name, behind two relays).
    pub fn json_size(&self) -> usize {
        256 + 500 * self.entries.len()
    }
}

/// IEEE (wire order) as big-endian hex.
fn be(ieee: &[u8; 8]) -> String {
    ieee.iter().rev().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use serde_json::Value as J;

    use super::*;

    fn ind(src: u16, last_hop: Option<u16>, lqi: u8, rssi: i8) -> ApsIndication {
        ApsIndication {
            src_nwk: src,
            src_ieee: None,
            src_ep: 1,
            dst_ep: 1,
            group: None,
            profile: 0x0104,
            cluster: 0x0006,
            payload: vec![0x18, 1, 0x0B],
            lqi,
            rssi,
            last_hop,
            broadcast: false,
        }
    }

    fn path(s: &Snapshot, nwk: u16) -> Option<(Vec<u16>, bool, u32)> {
        s.entries.iter().find(|e| e.nwk == nwk)?.path()
    }

    #[test]
    fn route_records_and_last_hops_make_paths() {
        let mut t = Paths::new(8);
        // A router beside the coordinator, an end device behind it
        // (Z-Stack and ZRHP name the last hop), and one behind two routers
        // that only a Route Record describes (EmberZNet).
        t.frame_at(&ind(0x1111, Some(0x1111), 200, -50), 10);
        t.frame_at(&ind(0x2222, Some(0x1111), 160, -70), 11);
        t.route_record_at(0x3333, &[0x4444, 0x1111], 12);
        t.frame_at(&ind(0x3333, None, 150, -72), 12);
        let s = t.snapshot_at(20);
        assert_eq!(path(&s, 0x1111), Some((vec![0x1111, 0], true, 10)));
        assert_eq!(path(&s, 0x2222), Some((vec![0x2222, 0x1111, 0], false, 11)), "others may be between it and its last hop");
        assert_eq!(path(&s, 0x3333), Some((vec![0x3333, 0x4444, 0x1111, 0], true, 12)));
        let edges = s.edges();
        let e = |from, to| edges.iter().find(|x| x.from == from && x.to == to).unwrap();
        // Three paths through the router; the coordinator's measure of it
        // is its own frames'.
        assert_eq!((e(0x1111, 0).devices, e(0x1111, 0).lqi, e(0x1111, 0).rssi, e(0x1111, 0).age_s), (3, Some(200), Some(-50), 8));
        assert!(!e(0x2222, 0x1111).exact && e(0x3333, 0x4444).exact && e(0x4444, 0x1111).exact);
        assert_eq!(e(0x3333, 0x4444).lqi, None, "only the coordinator's side is measured");
        assert_eq!(s.relays(), [0x1111, 0x4444]);
        assert_eq!(s.nodes(), [0, 0x1111, 0x2222, 0x3333, 0x4444]);
    }

    #[test]
    fn a_later_last_hop_overrides_an_older_route_record() {
        let mut t = Paths::new(8);
        t.route_record_at(0x3333, &[0x4444], 5);
        t.frame_at(&ind(0x3333, Some(0x4444), 100, -80), 6);
        assert_eq!(path(&t.snapshot_at(6), 0x3333), Some((vec![0x3333, 0x4444, 0], true, 6)));
        // It moved next to the coordinator: its frames come straight.
        t.frame_at(&ind(0x3333, Some(0x3333), 220, -40), 9);
        let s = t.snapshot_at(9);
        assert_eq!(path(&s, 0x3333), Some((vec![0x3333, 0], true, 9)));
        let e = &s.entries[0];
        assert_eq!((e.lqi, e.rssi), (220, -40), "a new neighbour starts a new average");
        // A new Route Record names a path again.
        t.route_record_at(0x3333, &[0x5555], 12);
        assert_eq!(path(&t.snapshot_at(12), 0x3333), Some((vec![0x3333, 0x5555, 0], true, 12)));
    }

    #[test]
    fn last_hop_quality_is_averaged_per_neighbour() {
        let mut t = Paths::new(8);
        for (q, r) in [(200, -50), (100, -70), (100, -70)] {
            t.frame_at(&ind(0x1111, Some(0x1111), q, r), 1);
        }
        let e = t.snapshot_at(1).entries[0];
        assert_eq!((e.lqi, e.rssi, e.frames), (156, -59, 3));
        // A frame that names no last hop (Z-Stack's ZDO frames) came the
        // same way: the average goes on.
        t.frame_at(&ind(0x1111, None, 156, -59), 1);
        assert_eq!((t.entries[0].lqi, t.entries[0].frames), (156, 4));
        // EmberZNet: no last hop, the Route Record's neighbour.
        t.route_record_at(0x2222, &[], 2);
        t.frame_at(&ind(0x2222, None, 90, -75), 2);
        assert_eq!(t.snapshot_at(2).edges().iter().find(|x| x.from == 0x2222).unwrap().lqi, Some(90));
        // A groupcast or an announcement relayed by any neighbour does not
        // move the average; it counts as heard.
        let mut g = ind(0x1111, None, 10, -99);
        g.group = Some(0x0B84);
        t.frame_at(&g, 3);
        let mut b = ind(0x1111, None, 10, -99);
        b.broadcast = true;
        t.frame_at(&b, 3);
        let mut a = ind(0x1111, Some(0x4444), 10, -99);
        (a.profile, a.cluster) = (0, ZDO_DEVICE_ANNCE);
        t.frame_at(&a, 4);
        let e = t.snapshot_at(4).entries[0];
        assert_eq!((e.lqi, e.hop, e.frames, e.seen), (156, 0x1111, 7, 4));
        // Z-Stack reports no RSSI.
        t.frame_at(&ind(0x5555, Some(0x5555), 120, ApsIndication::RSSI_UNKNOWN), 5);
        assert_eq!(t.snapshot_at(5).edges().iter().find(|x| x.from == 0x5555).unwrap().rssi, None);
    }

    #[test]
    fn the_table_is_bounded_and_ages_out() {
        let mut t = Paths::new(3);
        for (i, n) in [0x0101u16, 0x0202, 0x0303].into_iter().enumerate() {
            t.frame_at(&ind(n, Some(n), 100, -60), i as u32);
        }
        // The least recently heard makes room.
        t.frame_at(&ind(0x0101, Some(0x0101), 100, -60), 3);
        t.route_record_at(0x0404, &[0x0101], 4);
        let s = t.snapshot_at(4);
        assert_eq!(s.entries.iter().map(|e| e.nwk).collect::<Vec<_>>(), [0x0101, 0x0303, 0x0404]);
        assert_eq!((s.evicted, s.capacity), (1, 3));
        assert!(t.entries.capacity() <= 3, "never allocated past the bound");
        // Not heard for a day: gone.
        assert_eq!(t.snapshot_at(2 + AGE_OUT_S).len(), 2);
        assert_eq!(t.snapshot_at(4 + AGE_OUT_S).len(), 0);
        // A table without room keeps nothing.
        let mut none = Paths::new(0);
        none.frame_at(&ind(0x0101, Some(0x0101), 100, -60), 0);
        assert!(none.is_empty());
    }

    #[test]
    fn records_that_are_not_paths_and_long_paths() {
        let mut t = Paths::new(8);
        for bad in [&[0x0000u16][..], &[0x1111], &[0x2222, 0x2222], &[0xFFFD]] {
            t.route_record_at(0x1111, bad, 1);
        }
        t.route_record_at(0x0000, &[], 1);
        assert!(t.is_empty());
        let long: Vec<u16> = (1..=9).map(|i| 0x0100 + i).collect();
        t.route_record_at(0x1111, &long, 2);
        let s = t.snapshot_at(2);
        let (p, exact, _) = path(&s, 0x1111).unwrap();
        assert_eq!(p, [0x1111, 0x0104, 0x0105, 0x0106, 0x0107, 0x0108, 0x0109, 0]);
        assert!(!exact, "the relays nearest the device were cut");
        // Left: gone; rejoined: its path is not known any more.
        t.frame_at(&ind(0x2222, Some(0x2222), 1, 1), 3);
        t.forget(0x2222);
        t.rejoined(0x1111);
        let s = t.snapshot_at(3);
        assert_eq!((s.len(), path(&s, 0x1111)), (1, None));
    }

    /// A full table of devices behind two routers each, with long names:
    /// the reply stays within the limit (with PSRAM: 96 KiB, below the
    /// client's 128 KiB send budget), the devices heard longest ago are
    /// the ones left out, and it says so.
    #[test]
    fn a_full_table_replies_within_the_limit() {
        let limit = hub_core::resources::Resources::for_psram(1).paths_reply_bytes();
        let mut t = Paths::new(256);
        let mut known = Vec::new();
        for n in 0..256u16 {
            let nwk = 0x1000 + n;
            let (r1, r2) = (0x1000 + (n + 1) % 256, 0x1000 + (n + 2) % 256);
            t.route_record_at(nwk, &[r1, r2], u32::from(n));
            t.frame_at(&ind(nwk, Some(r2), 150, -70), u32::from(n));
            let ieee = 0x00158d0001000000 | u64::from(n);
            known.push(Known { ieee, nwk: Some(nwk), id: format!("zb:{ieee:016x}"), name: Some(format!("Living room radiator thermostat {n}")), router: true, end_device: false, rx_on: Some(true), entities: 0 });
        }
        let reply = |s: Snapshot, limit| -> J { serde_json::from_str(&s.reply(7, &known, Some([1; 8]), 1.0, &["note"], limit).unwrap()).unwrap() };
        let full = t.snapshot_at(300);
        let r = reply(full.clone(), limit);
        let text = full.clone().reply(7, &known, Some([1; 8]), 1.0, &[], limit).unwrap();
        assert!(text.len() <= limit, "{} B", text.len());
        let paths = r["result"]["paths"].as_array().unwrap();
        let omitted = r["result"]["omitted"].as_u64().unwrap() as usize;
        assert_eq!(paths.len() + omitted, 256);
        // The freshest stay (heard at n s).
        let oldest_kept = paths.iter().map(|p| 300 - p["age_s"].as_u64().unwrap()).min().unwrap();
        assert_eq!(oldest_kept as usize, omitted, "{omitted} left out");
        assert!(r["result"]["notes"].as_array().unwrap().len() == 2);
        // Within a generous limit, nothing is left out.
        let r = reply(full, 1 << 20);
        assert_eq!((r["result"]["paths"].as_array().unwrap().len(), &r["result"]["omitted"]), (256, &J::from(0)));
    }

    #[test]
    fn an_entry_is_small() {
        assert!(size_of::<Entry>() <= 40, "{} B", size_of::<Entry>());
    }
}
