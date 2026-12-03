//! Network health (API 1.11, `docs/network-health.md`): what the traffic
//! the coordinator receives anyway says about each device's link, and the
//! network's state as one score with its reasons. No airtime, RAM only.
//!
//! - **Per device** (at most `Resources::health_devices`, the least
//!   recently heard goes first): a ring of `Resources::health_hours`
//!   hourly buckets (24 with PSRAM, 6 without; 16 B each) of the LQI and
//!   RSSI the coordinator measured on its unicast frames' last hop
//!   (minimum, average, maximum), route changes (its path in the passive
//!   map, [`crate::paths`]), rejoins and the confirmed outcomes of the
//!   hub's acknowledged unicasts to it; its rejoins this run with the last
//!   one's kind and likely cause; a **weak link** flag with its reasons.
//! - **Network**: the NCP's counters (sampled about hourly on the light
//!   job lane; deltas over the ring's hours), the coordinator's tables
//!   (neighbours, children and routes against their capacities), energy
//!   scans (the operator's, and an optional light scan, off by default)
//!   and a score from 100 down with the reasons.
//!
//! The app thread feeds it (frames, Route Records, joins, leaves,
//! deliveries), evaluates it once a minute (event `health` when a device's
//! flag or the network's grade changes) and answers `network/health` and
//! `devices/health` from it at once.

use std::time::Instant;

use hub_coord::{Capabilities, Diagnostics, TablesRead};
use hub_devices::hub::ApiError;

use crate::jw::Jw;
use crate::paths::Snapshot;

/// One bucket's length, s.
pub const HOUR_S: u32 = 3600;
/// A link is weak from an average LQI below this (the map's red)…
pub const WEAK_LQI: u8 = 80;
/// …until its average is back to this.
pub const CLEAR_LQI: u8 = 90;
/// A link is weak from an average RSSI below this (dBm)…
pub const WEAK_RSSI: i8 = -85;
/// …until its average is back to this.
pub const CLEAR_RSSI: i8 = -82;
/// Frames in the ring before its link is judged.
pub const MIN_FRAMES: u32 = 3;
/// Route changes a day that make a link weak (at least [`FLAP_MIN`] in
/// the ring's hours).
pub const FLAP_PER_DAY: u32 = 12;
/// See [`FLAP_PER_DAY`].
pub const FLAP_MIN: u32 = 3;
/// Delivery failures that make a link weak: this share (%) of at least
/// [`FAIL_MIN`] acknowledged unicasts in the ring's hours.
pub const FAIL_PCT: u32 = 20;
/// See [`FAIL_PCT`].
pub const FAIL_MIN: u32 = 5;
/// Rejoins in the ring's hours that make a link weak.
pub const REJOINS_MIN: u32 = 3;
/// A rejoin this soon after a leave or an NCP reset is taken for its
/// consequence, s.
pub const CAUSE_S: u32 = 600;
/// A rejoin this soon after the coordinator dropped the child (aged out)
/// is taken for its consequence, s.
pub const AGED_S: u32 = 3600;
/// The NCP's counters are sampled this often, s…
pub const SAMPLE_S: u32 = HOUR_S;
/// …the first this long after the start (the NCP's session settled).
pub const FIRST_SAMPLE_S: u32 = 300;

const LOW_LQI: u8 = 1;
const LOW_RSSI: u8 = 1 << 1;
const ROUTES: u8 = 1 << 2;
const DELIVERY: u8 = 1 << 3;
const REJOINS: u8 = 1 << 4;
/// What makes a link weak, as the API names it.
pub const REASONS: [(u8, &str); 5] =
    [(LOW_LQI, "low_lqi"), (LOW_RSSI, "low_rssi"), (ROUTES, "route_changes"), (DELIVERY, "delivery_failures"), (REJOINS, "rejoins")];

/// The network's counters, each from the NCP counters of any backend
/// named here (a backend has only its own names; several are summed:
/// EmberZNet's unicast and broadcast), then two of the hub's own (every
/// backend: the confirms of its acknowledged unicasts, `hub/system`
/// `app.aps`).
pub const COUNTERS: [(&str, &[&str]); 16] = [
    ("mac_tx", &["mac_tx", "mac_tx_unicast_success", "mac_tx_unicast_failed", "mac_tx_broadcast"]),
    ("mac_tx_failures", &["mac_tx_no_ack", "mac_tx_unicast_failed"]),
    ("mac_retries", &["mac_tx_unicast_retry"]),
    ("mac_rx_retransmissions", &["mac_rx_retransmissions"]),
    ("cca_failures", &["phy_cca_fail_count", "mac_tx_errors"]),
    ("coex_denied", &["coex_denied", "pta_lo_pri_denied", "pta_hi_pri_denied"]),
    ("rx", &["nwk_secured_rx", "mac_rx_unicast", "mac_rx_broadcast"]),
    ("nwk_decrypt_failures", &["nwk_decrypt_failures", "nwk_decryption_failure"]),
    ("replay_drops", &["nwk_replay_rejects", "nwk_frame_counter_failure"]),
    ("aps_tx", &["aps_tx", "aps_data_tx_unicast_success", "aps_data_tx_unicast_failed"]),
    ("aps_tx_failed", &["aps_tx_failed", "aps_data_tx_unicast_failed"]),
    ("aps_retries", &["aps_data_tx_unicast_retry"]),
    ("route_discoveries", &["route_discovery_initiated", "route_discoveries"]),
    ("indications_dropped", &["indications_dropped", "dropped_callbacks"]),
    ("hub_delivered", &[]),
    ("hub_not_delivered", &[]),
];
const NK: usize = COUNTERS.len();
const K_MAC_TX: usize = 0;
const K_MAC_FAIL: usize = 1;
const K_RX_RETX: usize = 3;
const K_CCA: usize = 4;
const K_RX: usize = 6;
const K_DECRYPT: usize = 7;
const K_REPLAY: usize = 8;
const K_HUB_OK: usize = 14;
const K_HUB_FAIL: usize = 15;
/// A counter the NCP does not report.
const ABSENT: u32 = u32::MAX;

/// A short address not known.
const NONE: u16 = 0xFFFF;

/// One hour of a device's link. Averages are kept ×256 and follow every
/// sample (each weighs 1/n, at least 1/255).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Hour {
    /// Unicast frames (each an LQI sample).
    frames: u16,
    lqi: u16,
    rssi: i16,
    /// Acknowledged unicasts with a confirm.
    sent: u16,
    lqi_min: u8,
    lqi_max: u8,
    rssi_min: i8,
    rssi_max: i8,
    /// RSSI samples (saturating).
    rn: u8,
    routes: u8,
    rejoins: u8,
    /// Of `sent`, not delivered (saturating).
    failed: u8,
}

fn mean(avg: i32, x: i32, n: u32) -> i32 {
    avg + (x * 256 - avg) / n.min(255) as i32
}

impl Hour {
    fn add(&mut self, lqi: u8, rssi: Option<i8>) {
        if self.frames == 0 {
            (self.lqi_min, self.lqi_max, self.lqi) = (lqi, lqi, u16::from(lqi) << 8);
        } else {
            self.lqi_min = self.lqi_min.min(lqi);
            self.lqi_max = self.lqi_max.max(lqi);
            self.lqi = mean(i32::from(self.lqi), i32::from(lqi), u32::from(self.frames) + 1) as u16;
        }
        self.frames = self.frames.saturating_add(1);
        let Some(r) = rssi else { return };
        if self.rn == 0 {
            (self.rssi_min, self.rssi_max, self.rssi) = (r, r, i16::from(r) * 256);
        } else {
            self.rssi_min = self.rssi_min.min(r);
            self.rssi_max = self.rssi_max.max(r);
            self.rssi = mean(i32::from(self.rssi), i32::from(r), u32::from(self.rn) + 1) as i16;
        }
        self.rn = self.rn.saturating_add(1);
    }

    fn lqi_avg(&self) -> Option<u8> {
        (self.frames > 0).then(|| ((u32::from(self.lqi) + 128) >> 8) as u8)
    }

    fn rssi_avg(&self) -> Option<i8> {
        (self.rn > 0).then(|| (i32::from(self.rssi) + 128).div_euclid(256) as i8)
    }

    fn is_empty(&self) -> bool {
        *self == Hour::default()
    }
}

/// How a device rejoined: `HOW[i]`.
const HOW: [&str; 2] = ["secured", "tc"];
/// Why, as far as the hub can tell: `CAUSE[i]`.
const CAUSE: [&str; 5] = ["unknown", "leave_rejoin", "aged_out", "left", "ncp_reset"];
const LEFT_NONE: u8 = 0;
const LEFT: u8 = 1;
const LEFT_REJOIN: u8 = 2;
const LEFT_AGED: u8 = 3;

/// One device (about 56 B besides its ring).
#[derive(Debug, Clone)]
struct Dev {
    ieee: u64,
    nwk: u16,
    /// Its ring: `ring[slot × hours ..]`.
    slot: u16,
    /// The neighbour its LQI and RSSI are of ([`NONE`]: not known, the
    /// device itself when it is a neighbour of the coordinator).
    link: u16,
    /// Hour (table clock) of the ring's newest bucket.
    hour: u32,
    /// Last heard of (a frame, a join, a delivery), s.
    seen: u32,
    /// Hash of its current path (0: none known yet) and since when.
    route: u32,
    route_at: u32,
    routes: u16,
    rejoins: u16,
    rejoin_at: u32,
    /// The last rejoin: `HOW` index << 4 | `CAUSE` index.
    rejoin: u8,
    /// The last leave (`LEFT_*`) and when.
    left: u8,
    left_at: u32,
    sent: u32,
    failed: u32,
    /// Why it is a weak link now (`REASONS` bits; 0: it is not).
    flags: u8,
}

/// A device's ring summed over its hours.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Sum {
    frames: u32,
    lqi: u64,
    lqi_min: u8,
    lqi_max: u8,
    rn: u32,
    rssi: i64,
    rssi_min: i8,
    rssi_max: i8,
    routes: u32,
    rejoins: u32,
    sent: u32,
    failed: u32,
}

impl Sum {
    fn lqi(&self) -> Option<u8> {
        (self.frames > 0).then(|| ((self.lqi + u64::from(self.frames) / 2) / u64::from(self.frames)) as u8)
    }

    fn rssi(&self) -> Option<i8> {
        (self.rn > 0).then(|| (self.rssi as f64 / f64::from(self.rn)).round() as i8)
    }
}

/// One sample of the NCP's counters ([`COUNTERS`], [`ABSENT`] when not
/// reported).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Sample {
    at: u32,
    v: [u32; NK],
}

/// The coordinator's tables at one sample.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tables {
    /// Neighbours, of them routers.
    pub neighbors: Option<u16>,
    pub routers: Option<u16>,
    /// Children.
    pub children: Option<u16>,
    /// Route table entries in use (not inactive).
    pub routes: Option<u16>,
    /// Capacities the NCP reports.
    pub neighbors_max: Option<u16>,
    pub children_max: Option<u16>,
    pub routes_max: Option<u16>,
}

/// What a sample job read: the NCP's counters, the hub's own delivery
/// counters and the coordinator's tables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sampled {
    v: [u32; NK],
    pub tables: Tables,
}

impl Sampled {
    /// From the NCP's diagnostics, its tables and capacities, and the
    /// hub's `(delivered, not_delivered)` (`hub/system` `app.aps`).
    pub fn new(d: &Diagnostics, t: &TablesRead, caps: Option<&Capabilities>, hub: (u64, u64)) -> Self {
        let mut v = [ABSENT; NK];
        for (k, (_, names)) in COUNTERS.iter().enumerate() {
            for c in d.counters.iter().chain(&d.host_link) {
                if c.name.is_some_and(|n| names.contains(&n)) {
                    v[k] = if v[k] == ABSENT { c.value } else { v[k].wrapping_add(c.value) };
                }
            }
        }
        v[K_HUB_OK] = hub.0 as u32;
        v[K_HUB_FAIL] = hub.1 as u32;
        let len = |n: usize| u16::try_from(n).unwrap_or(u16::MAX);
        let tc = caps.map(|c| c.tables);
        let tables = Tables {
            neighbors: t.neighbors.as_ref().ok().map(|n| len(n.len())),
            routers: t.neighbors.as_ref().ok().map(|n| len(n.iter().filter(|n| n.device_type == 1).count())),
            children: t.children.as_ref().ok().map(|c| len(c.len())),
            // Mgmt_Rtg status 3: inactive.
            routes: t.routes.as_ref().and_then(|r| r.as_ref().ok()).map(|r| len(r.iter().filter(|r| r.status != 3).count())),
            neighbors_max: tc.and_then(|t| t.neighbors),
            children_max: tc.and_then(|t| t.children),
            routes_max: tc.and_then(|t| t.routes),
        };
        Sampled { v, tables }
    }
}

/// One energy scan: average and peak energy per channel 11–26.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Scan {
    at: u32,
    /// The periodic light scan (else the operator's).
    light: bool,
    mask: u32,
    avg: [u8; 16],
    max: [u8; 16],
}

/// A device the engine knows, as `network/health` shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Member {
    pub ieee: u64,
    /// `zb:<ieee>`.
    pub id: String,
    pub name: Option<String>,
    pub nwk: Option<u16>,
    /// `router`, `end_device` or `unknown` (no node descriptor yet).
    pub role: &'static str,
    pub sleepy: bool,
    pub available: bool,
    /// When it was last heard (the device record's), Unix s.
    pub last_seen: Option<f64>,
}

/// One reason of the score.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reason {
    pub code: &'static str,
    pub penalty: u8,
    /// What it measured (devices, %, a count, an energy).
    pub value: u32,
}

/// The network's score now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Score {
    pub score: u8,
    pub reasons: Vec<Reason>,
}

impl Score {
    /// `good` from 80, `fair` from 50, else `poor`.
    pub fn grade(&self) -> &'static str {
        match self.score {
            80.. => "good",
            50.. => "fair",
            _ => "poor",
        }
    }
}

/// The table (see the module).
#[derive(Debug)]
pub struct Health {
    /// Sorted by IEEE.
    devs: Vec<Dev>,
    ring: Vec<Hour>,
    free: Vec<u16>,
    cap: usize,
    hours: usize,
    evicted: u32,
    t0: Instant,
    ncp_resets: Vec<u32>,
    /// Oldest first, about an hour apart (the newest the latest).
    samples: Vec<Sample>,
    tables: Option<(u32, Tables)>,
    /// Oldest first.
    scans: Vec<Scan>,
    /// The periodic light scan's interval, h (0: off).
    pub light_scan_h: u8,
    light_at: Option<u32>,
    sample_at: Option<u32>,
    /// The score last announced.
    announced: Option<(u8, &'static str)>,
}

/// A path's hash for [`Health::frame`] (never 0).
pub fn path_hash(path: &[u16]) -> u32 {
    let mut h: u32 = 0x811C_9DC5;
    for n in path {
        for b in n.to_le_bytes() {
            h = (h ^ u32::from(b)).wrapping_mul(0x0100_0193);
        }
    }
    h.max(1)
}

fn pct(part: u32, of: u32) -> u32 {
    (u64::from(part) * 100 / u64::from(of.max(1))) as u32
}

impl Health {
    /// At most `cap` devices with `hours` hours each
    /// (`Resources::health_devices`, `health_hours`).
    pub fn new(cap: usize, hours: usize) -> Self {
        Health {
            devs: Vec::new(),
            ring: Vec::new(),
            free: Vec::new(),
            cap: cap.min(usize::from(u16::MAX)),
            hours: hours.clamp(1, 24 * 7),
            evicted: 0,
            t0: Instant::now(),
            ncp_resets: Vec::new(),
            samples: Vec::new(),
            tables: None,
            scans: Vec::new(),
            light_scan_h: 0,
            light_at: None,
            sample_at: None,
            announced: None,
        }
    }

    /// Seconds on the table's clock.
    pub fn now(&self) -> u32 {
        self.t0.elapsed().as_secs() as u32
    }

    /// Hours each device keeps.
    pub fn hours(&self) -> usize {
        self.hours
    }

    /// Devices it holds now.
    pub fn len(&self) -> usize {
        self.devs.len()
    }

    /// It holds none.
    pub fn is_empty(&self) -> bool {
        self.devs.is_empty()
    }

    /// Bytes it holds (the API's `ram_bytes`).
    pub fn ram_bytes(&self) -> usize {
        self.devs.capacity() * size_of::<Dev>()
            + self.ring.capacity() * size_of::<Hour>()
            + self.free.capacity() * 2
            + self.samples.capacity() * size_of::<Sample>()
            + self.scans.capacity() * size_of::<Scan>()
            + self.ncp_resets.capacity() * 4
    }

    fn find(&self, ieee: u64) -> Option<usize> {
        self.devs.binary_search_by_key(&ieee, |d| d.ieee).ok()
    }

    /// The entry of `ieee`, made when there is none (the least recently
    /// heard makes room when the table is full).
    fn entry(&mut self, ieee: u64, nwk: u16, now: u32) -> Option<usize> {
        if let Some(i) = self.find(ieee) {
            let d = &mut self.devs[i];
            d.seen = now;
            if nwk < 0xFFF8 {
                d.nwk = nwk;
            }
            return Some(i);
        }
        if self.cap == 0 {
            return None;
        }
        if self.devs.len() >= self.cap {
            let (old, _) = self.devs.iter().enumerate().min_by_key(|(_, d)| d.seen)?;
            let d = self.devs.remove(old);
            self.free.push(d.slot);
            self.evicted = self.evicted.saturating_add(1);
        }
        let slot = match self.free.pop() {
            Some(s) => s,
            None => {
                let s = self.ring.len() / self.hours;
                if self.ring.len() == self.ring.capacity() {
                    // Grows with the devices heard, never past the bound;
                    // in blocks of at least 1 KiB (PSRAM: smaller ones stay
                    // in internal RAM).
                    let more = s.max(4).min(self.cap - s);
                    self.ring.reserve_exact(more * self.hours);
                }
                self.ring.resize(self.ring.len() + self.hours, Hour::default());
                s as u16
            }
        };
        let base = usize::from(slot) * self.hours;
        self.ring[base..base + self.hours].fill(Hour::default());
        if self.devs.len() == self.devs.capacity() {
            // A table for many devices (PSRAM) grows in blocks of 1 KiB
            // and more: smaller ones stay in internal RAM.
            let first = if self.cap >= 64 { 24 } else { 4 };
            let more = self.devs.len().max(first).min(self.cap - self.devs.len());
            self.devs.reserve_exact(more);
        }
        let i = self.devs.binary_search_by_key(&ieee, |d| d.ieee).unwrap_err();
        let nwk = if nwk < 0xFFF8 { nwk } else { NONE };
        self.devs.insert(
            i,
            Dev {
                ieee,
                nwk,
                slot,
                link: NONE,
                hour: now / HOUR_S,
                seen: now,
                route: 0,
                route_at: 0,
                routes: 0,
                rejoins: 0,
                rejoin_at: 0,
                rejoin: 0,
                left: LEFT_NONE,
                left_at: 0,
                sent: 0,
                failed: 0,
                flags: 0,
            },
        );
        Some(i)
    }

    /// The bucket of the hour `now` falls in (the ring moved on to it).
    fn bucket(&mut self, i: usize, now: u32) -> &mut Hour {
        let h = now / HOUR_S;
        let hours = self.hours as u32;
        let d = &mut self.devs[i];
        let base = usize::from(d.slot) * self.hours;
        if h > d.hour {
            for k in 1..=(h - d.hour).min(hours) {
                self.ring[base + ((d.hour + k) % hours) as usize] = Hour::default();
            }
            d.hour = h;
        }
        // An hour before the newest (a late report) still in the ring, or
        // its oldest.
        let h = h.max(d.hour.saturating_sub(hours - 1));
        &mut self.ring[base + (h % hours) as usize]
    }

    /// A unicast frame of the device `ieee` (`nwk`), as the coordinator
    /// measured its last hop (`lqi` `None`: not measured; `link`: the
    /// neighbour it came from, when known), and the hash of its path now
    /// ([`path_hash`]; `None`: not known).
    pub fn frame(&mut self, ieee: u64, nwk: u16, lqi: Option<u8>, rssi: Option<i8>, link: Option<u16>, route: Option<u32>) {
        let now = self.now();
        self.frame_at(ieee, nwk, lqi, rssi, link, route, now);
    }

    /// [`frame`](Self::frame) at `now`.
    #[allow(clippy::too_many_arguments)]
    pub fn frame_at(&mut self, ieee: u64, nwk: u16, lqi: Option<u8>, rssi: Option<i8>, link: Option<u16>, route: Option<u32>, now: u32) {
        let Some(i) = self.entry(ieee, nwk, now) else { return };
        if let Some(q) = lqi {
            self.bucket(i, now).add(q, rssi);
        }
        let d = &mut self.devs[i];
        if let Some(l) = link {
            d.link = l;
        }
        if let Some(r) = route {
            self.route_at(i, r, now);
        }
    }

    /// The device's path is now the one hashed `route` (a Route Record).
    pub fn route(&mut self, ieee: u64, nwk: u16, route: u32) {
        let now = self.now();
        if let Some(i) = self.entry(ieee, nwk, now) {
            self.route_at(i, route, now);
        }
    }

    fn route_at(&mut self, i: usize, route: u32, now: u32) {
        let d = &mut self.devs[i];
        if d.route == route {
            return;
        }
        let changed = d.route != 0;
        (d.route, d.route_at) = (route, now);
        if changed {
            d.routes = d.routes.saturating_add(1);
            let b = self.bucket(i, now);
            b.routes = b.routes.saturating_add(1);
        }
    }

    /// The device rejoined (`tc`: through the trust center, unsecured).
    pub fn rejoined(&mut self, ieee: u64, nwk: u16, tc: bool) {
        let now = self.now();
        self.rejoined_at(ieee, nwk, tc, now);
    }

    /// [`rejoined`](Self::rejoined) at `now`: the likely cause is what the
    /// hub saw shortly before (a leave announcing the rejoin, the child
    /// aged out, a leave, an NCP reset), else `unknown` (it lost its
    /// parent, or chose to: the device does not say).
    pub fn rejoined_at(&mut self, ieee: u64, nwk: u16, tc: bool, now: u32) {
        let reset = self.ncp_resets.iter().any(|t| now.saturating_sub(*t) <= CAUSE_S);
        let Some(i) = self.entry(ieee, nwk, now) else { return };
        let d = &mut self.devs[i];
        let since = now.saturating_sub(d.left_at);
        let cause = match d.left {
            LEFT_REJOIN if since <= CAUSE_S => 1,
            LEFT_AGED if since <= AGED_S => 2,
            LEFT if since <= CAUSE_S => 3,
            _ if reset => 4,
            _ => 0,
        };
        d.rejoins = d.rejoins.saturating_add(1);
        d.rejoin_at = now;
        d.rejoin = (u8::from(tc) << 4) | cause;
        d.left = LEFT_NONE;
        let b = self.bucket(i, now);
        b.rejoins = b.rejoins.saturating_add(1);
    }

    /// The coordinator reported that the device left (`rejoin`: it said
    /// it rejoins) or dropped it from its child table (`aged_out`); only
    /// a device it holds.
    pub fn left(&mut self, ieee: u64, rejoin: Option<bool>, aged_out: bool) {
        let now = self.now();
        self.left_at(ieee, rejoin, aged_out, now);
    }

    /// [`left`](Self::left) at `now`.
    pub fn left_at(&mut self, ieee: u64, rejoin: Option<bool>, aged_out: bool, now: u32) {
        let Some(i) = self.find(ieee) else { return };
        let d = &mut self.devs[i];
        d.left = match (aged_out, rejoin) {
            (true, _) => LEFT_AGED,
            (_, Some(true)) => LEFT_REJOIN,
            _ => LEFT,
        };
        d.left_at = now;
    }

    /// The NCP health watchdog reset the coordinator.
    pub fn ncp_reset(&mut self) {
        let now = self.now();
        self.ncp_reset_at(now);
    }

    /// [`ncp_reset`](Self::ncp_reset) at `now`.
    pub fn ncp_reset_at(&mut self, now: u32) {
        let window = self.window_s();
        self.ncp_resets.retain(|t| now.saturating_sub(*t) < window);
        if self.ncp_resets.len() >= 8 {
            self.ncp_resets.remove(0);
        }
        self.ncp_resets.push(now);
    }

    /// The confirm of an acknowledged unicast to the device: delivered or
    /// not.
    pub fn delivery(&mut self, ieee: u64, ok: bool) {
        let now = self.now();
        self.delivery_at(ieee, ok, now);
    }

    /// [`delivery`](Self::delivery) at `now`.
    pub fn delivery_at(&mut self, ieee: u64, ok: bool, now: u32) {
        let Some(i) = self.entry(ieee, NONE, now) else { return };
        let d = &mut self.devs[i];
        d.sent = d.sent.saturating_add(1);
        d.failed = d.failed.saturating_add(u32::from(!ok));
        let b = self.bucket(i, now);
        b.sent = b.sent.saturating_add(1);
        if !ok {
            b.failed = b.failed.saturating_add(1);
        }
    }

    /// Drops the devices `keep` refuses (removed from the hub).
    pub fn retain(&mut self, keep: impl Fn(u64) -> bool) {
        let free = &mut self.free;
        self.devs.retain(|d| {
            let k = keep(d.ieee);
            if !k {
                free.push(d.slot);
            }
            k
        });
    }

    /// Another network: every device goes (the samples and scans too:
    /// another network's).
    pub fn clear(&mut self) {
        self.devs.clear();
        self.devs.shrink_to_fit();
        self.ring.clear();
        self.ring.shrink_to_fit();
        self.free.clear();
        self.free.shrink_to_fit();
        self.samples.clear();
        self.tables = None;
        self.scans.clear();
        self.announced = None;
    }

    /// The ring's span, s.
    fn window_s(&self) -> u32 {
        self.hours as u32 * HOUR_S
    }

    /// Hours of the ring the table has lived through (at least 1).
    fn covered_h(&self, now: u32) -> u32 {
        (now / HOUR_S + 1).min(self.hours as u32)
    }

    /// Device `i`'s buckets, oldest first; `None` for hours without data
    /// (before the table, or since the device was last updated).
    fn hours_of(&self, i: usize, now: u32) -> impl Iterator<Item = Option<&Hour>> + '_ {
        let d = &self.devs[i];
        let base = usize::from(d.slot) * self.hours;
        let nh = i64::from(now / HOUR_S);
        let n = self.hours as i64;
        (0..n).map(move |k| {
            let h = nh - (n - 1 - k);
            (h >= 0 && h <= i64::from(d.hour)).then(|| &self.ring[base + (h % n) as usize]).filter(|b| !b.is_empty())
        })
    }

    fn sum(&self, i: usize, now: u32) -> Sum {
        let mut s = Sum { lqi_min: u8::MAX, rssi_max: i8::MIN, rssi_min: i8::MAX, ..Sum::default() };
        for b in self.hours_of(i, now).flatten() {
            if let Some(a) = b.lqi_avg() {
                s.frames += u32::from(b.frames);
                s.lqi += u64::from(a) * u64::from(b.frames);
                s.lqi_min = s.lqi_min.min(b.lqi_min);
                s.lqi_max = s.lqi_max.max(b.lqi_max);
            }
            if let Some(a) = b.rssi_avg() {
                s.rn += u32::from(b.rn);
                s.rssi += i64::from(a) * i64::from(b.rn);
                s.rssi_min = s.rssi_min.min(b.rssi_min);
                s.rssi_max = s.rssi_max.max(b.rssi_max);
            }
            s.routes += u32::from(b.routes);
            s.rejoins += u32::from(b.rejoins);
            s.sent += u32::from(b.sent);
            s.failed += u32::from(b.failed);
        }
        s
    }

    /// Why device `i` is a weak link now (`REASONS` bits): its average
    /// LQI or RSSI (only where the coordinator measures the device's own
    /// link: a neighbour, or the hop not known), with a margin before it
    /// clears; its route changes, delivery failures and rejoins.
    fn judge(&self, i: usize, now: u32) -> u8 {
        let d = &self.devs[i];
        let s = self.sum(i, now);
        let mut r = 0;
        let own = d.link == NONE || d.link == d.nwk;
        if own && s.frames >= MIN_FRAMES {
            let was = |f: u8| d.flags & f != 0;
            if s.lqi().is_some_and(|q| q < WEAK_LQI || (was(LOW_LQI) && q < CLEAR_LQI)) {
                r |= LOW_LQI;
            }
            if s.rssi().is_some_and(|x| x < WEAK_RSSI || (was(LOW_RSSI) && x < CLEAR_RSSI)) {
                r |= LOW_RSSI;
            }
        }
        if s.routes >= FLAP_MIN && s.routes * 24 >= FLAP_PER_DAY * self.covered_h(now) {
            r |= ROUTES;
        }
        if s.sent >= FAIL_MIN && s.failed * 100 >= FAIL_PCT * s.sent {
            r |= DELIVERY;
        }
        if s.rejoins >= REJOINS_MIN {
            r |= REJOINS;
        }
        r
    }

    /// Once a minute: every device judged again and the score; the events
    /// (topic `network`, `health`; JSON text) of the devices whose reasons
    /// changed and of the network when its grade changed or its score
    /// moved by 5 or more. `channel`: the network's (its last scan counts).
    pub fn evaluate(&mut self, channel: Option<u8>) -> Vec<String> {
        let now = self.now();
        self.evaluate_at(channel, now)
    }

    /// [`evaluate`](Self::evaluate) at `now`.
    pub fn evaluate_at(&mut self, channel: Option<u8>, now: u32) -> Vec<String> {
        let mut out = Vec::new();
        for i in 0..self.devs.len() {
            let r = self.judge(i, now);
            if r == self.devs[i].flags {
                continue;
            }
            self.devs[i].flags = r;
            let s = self.sum(i, now);
            let Ok(mut w) = Jw::value(160) else { continue };
            w.obj().key("topic").str("health").key("device").str(&hub_devices::hub::zigbee_id(self.devs[i].ieee));
            w.key("weak_link").num(r != 0).key("reasons").arr();
            for x in reasons(r) {
                w.str(x);
            }
            w.end_arr();
            for (k, v) in [("lqi", s.lqi().map(i16::from)), ("rssi", s.rssi().map(i16::from))] {
                match v {
                    Some(v) => w.key(k).num(v),
                    None => w.key(k).null(),
                };
            }
            w.end_obj();
            out.extend(w.finish_value().ok());
        }
        let s = self.score_at(channel, now);
        let grade = s.grade();
        let moved = self.announced.is_some_and(|(n, g)| g != grade || n.abs_diff(s.score) >= 5);
        if moved && let Ok(mut w) = Jw::value(160) {
            w.obj().key("topic").str("health").key("score").num(s.score).key("grade").str(grade).key("reasons").arr();
            for r in &s.reasons {
                w.str(r.code);
            }
            w.end_arr().end_obj();
            out.extend(w.finish_value().ok());
        }
        if moved || self.announced.is_none() {
            self.announced = Some((s.score, grade));
        }
        out
    }

    /// An energy scan is kept.
    pub fn sampled_scans(&self) -> bool {
        !self.scans.is_empty()
    }

    /// The NCP's counters were read at least once.
    pub fn sampled(&self) -> bool {
        !self.samples.is_empty()
    }

    /// Weak links now.
    pub fn weak_links(&self) -> usize {
        let now = self.now();
        self.weak_at(now)
    }

    fn weak_at(&self, now: u32) -> usize {
        (0..self.devs.len()).filter(|i| self.judge(*i, now) != 0).count()
    }

    /// The NCP's counters read now, with the coordinator's tables. A
    /// sample less than an hour after the one before the newest replaces
    /// the newest: the ring keeps samples about an hour apart over its
    /// hours, and the newest is the latest.
    pub fn sample(&mut self, s: &Sampled) {
        let now = self.now();
        self.sample_at(s, now);
    }

    /// [`sample`](Self::sample) at `now`.
    pub fn sample_at(&mut self, s: &Sampled, now: u32) {
        let x = Sample { at: now, v: s.v };
        let n = self.samples.len();
        if n >= 2 && now.saturating_sub(self.samples[n - 2].at) < HOUR_S {
            self.samples[n - 1] = x;
        } else {
            if n > self.hours {
                self.samples.remove(0);
            }
            if self.samples.capacity() == 0 {
                self.samples.reserve_exact(self.hours + 1);
            }
            self.samples.push(x);
        }
        self.tables = Some((now, s.tables));
    }

    /// A sample is due ([`FIRST_SAMPLE_S`] after the start, then hourly);
    /// it is taken now (the attempt counts).
    pub fn sample_due(&mut self) -> bool {
        let now = self.now();
        let due = self.sample_at.map_or(now >= FIRST_SAMPLE_S, |t| now.saturating_sub(t) >= SAMPLE_S);
        if due {
            self.sample_at = Some(now);
        }
        due
    }

    /// The periodic light scan is due ([`light_scan_h`](Self::light_scan_h)
    /// on; the first ten minutes after the start, then at its interval);
    /// it starts now (the attempt counts).
    pub fn light_scan_due(&mut self) -> bool {
        let now = self.now();
        let every = u32::from(self.light_scan_h) * HOUR_S;
        let due = every > 0 && self.light_at.map_or(now >= 2 * FIRST_SAMPLE_S, |t| now.saturating_sub(t) >= every);
        if due {
            self.light_at = Some(now);
        }
        due
    }

    /// An energy scan's result: per channel `(channel, average, peak)`;
    /// `light`: the periodic light scan's.
    pub fn scan(&mut self, channels: &[(u8, u8, u8)], light: bool) {
        let now = self.now();
        self.scan_at(channels, light, now);
    }

    /// [`scan`](Self::scan) at `now`.
    pub fn scan_at(&mut self, channels: &[(u8, u8, u8)], light: bool, now: u32) {
        let mut s = Scan { at: now, light, mask: 0, avg: [0; 16], max: [0; 16] };
        for &(c, avg, max) in channels.iter().filter(|c| (11..=26).contains(&c.0)) {
            let k = usize::from(c - 11);
            (s.avg[k], s.max[k]) = (avg, max);
            s.mask |= 1 << c;
        }
        if s.mask == 0 {
            return;
        }
        if self.scans.len() >= self.hours {
            self.scans.remove(0);
        }
        if self.scans.capacity() == 0 {
            self.scans.reserve_exact(self.hours);
        }
        self.scans.push(s);
    }

    /// The counters' deltas over the ring's samples (an NCP that restarted
    /// counts from 0 again), and the span they cover, s.
    fn deltas(&self) -> ([Option<u32>; NK], u32) {
        let mut d: [Option<u32>; NK] = [None; NK];
        for w in self.samples.windows(2) {
            for (k, x) in d.iter_mut().enumerate() {
                let (a, b) = (w[0].v[k], w[1].v[k]);
                if a == ABSENT || b == ABSENT {
                    continue;
                }
                let inc = if b >= a { b - a } else { b };
                *x = Some(x.unwrap_or(0).saturating_add(inc));
            }
        }
        let span = match (self.samples.first(), self.samples.last()) {
            (Some(a), Some(b)) => b.at - a.at,
            _ => 0,
        };
        (d, span)
    }

    /// The network's score (see `docs/network-health.md`): 100 less each
    /// reason's penalty.
    pub fn score(&self, channel: Option<u8>) -> Score {
        self.score_at(channel, self.now())
    }

    /// [`score`](Self::score) at `now`.
    pub fn score_at(&self, channel: Option<u8>, now: u32) -> Score {
        let mut r = Vec::new();
        let mut add = |code, penalty, value| r.push(Reason { code, penalty, value });
        let weak = self.weak_at(now) as u32;
        if weak > 0 {
            add("weak_links", (8 * weak).min(40) as u8, weak);
        }
        let (d, _) = self.deltas();
        let share = |a: usize, b: usize, min: u32| match (d[a], d[b]) {
            (Some(x), Some(t)) if t >= min => Some(pct(x, t)),
            _ => None,
        };
        if let Some(p) = share(K_MAC_FAIL, K_MAC_TX, 100).filter(|p| *p >= 5) {
            add("mac_tx_failures", if p >= 15 { 20 } else { 10 }, p);
        }
        if let (Some(ok), Some(no)) = (d[K_HUB_OK], d[K_HUB_FAIL])
            && ok + no >= 20
            && pct(no, ok + no) >= 5
        {
            let p = pct(no, ok + no);
            add("delivery_failures", if p >= 20 { 20 } else { 10 }, p);
        }
        if let Some(p) = share(K_RX_RETX, K_RX, 100).filter(|p| *p >= 5) {
            add("lost_acks", 5, p);
        }
        if let Some(p) = share(K_CCA, K_MAC_TX, 100).filter(|p| *p >= 10) {
            add("cca_failures", 10, p);
        }
        for (k, code) in [(K_REPLAY, "replay_drops"), (K_DECRYPT, "decrypt_failures")] {
            if let Some(n) = d[k].filter(|n| *n >= 10) {
                add(code, 5, n);
            }
        }
        if let Some((_, t)) = &self.tables {
            let full = |n: Option<u16>, max: Option<u16>| Some(pct(u32::from(n?), u32::from(max.filter(|m| *m > 0)?)));
            if let Some(p) = full(t.routes, t.routes_max).filter(|p| *p >= 90) {
                add("route_table_full", 10, p);
            }
            if let Some(p) = full(t.children, t.children_max).filter(|p| *p >= 90) {
                add("child_table_full", 5, p);
            }
        }
        let window = self.window_s();
        if let Some(c) = channel.filter(|c| (11..=26).contains(c))
            && let Some(s) = self.scans.iter().rev().find(|s| s.mask & (1 << c) != 0 && now.saturating_sub(s.at) < window)
            && s.avg[usize::from(c - 11)] >= 128
        {
            add("channel_energy", 10, u32::from(s.avg[usize::from(c - 11)]));
        }
        let rejoins: u32 = (0..self.devs.len()).map(|i| self.sum(i, now).rejoins).sum();
        if rejoins >= 5 {
            add("rejoins", 5, rejoins);
        }
        let resets = self.ncp_resets.iter().filter(|t| now.saturating_sub(**t) < window).count() as u32;
        if resets > 0 {
            add("ncp_resets", 10, resets);
        }
        let lost: u32 = r.iter().map(|x| u32::from(x.penalty)).sum();
        Score { score: 100u32.saturating_sub(lost) as u8, reasons: r }
    }
}

/// `REASONS` names of `bits`.
fn reasons(bits: u8) -> Vec<&'static str> {
    REASONS.iter().filter(|(b, _)| bits & b != 0).map(|(_, n)| *n).collect()
}

/// What a reply needs besides the table.
pub struct View<'a> {
    /// The devices the engine knows, in a stable order (the engine's: by
    /// IEEE).
    pub members: &'a [Member],
    /// The passive map now (routes).
    pub paths: Option<&'a Snapshot>,
    /// The network's channel.
    pub channel: Option<u8>,
    /// Wall clock, Unix s.
    pub now_s: f64,
    pub notes: &'a [&'a str],
}

fn opt<T: std::fmt::Display>(w: &mut Jw, k: &str, v: Option<T>) {
    if let Some(v) = v {
        w.key(k).num(v);
    }
}

impl Health {
    /// One device's object: its summary over the ring's hours (and with
    /// `detail` every hour's bucket).
    fn write_device(&self, w: &mut Jw, m: &Member, v: &View<'_>, now: u32, detail: bool) {
        w.obj().key("device").str(&m.id);
        if detail {
            w.key("time").num(v.now_s).key("hours").num(self.hours);
        }
        w.opt_str("name", m.name.as_deref());
        opt(w, "nwk", m.nwk);
        w.key("role").str(m.role).key("sleepy").num(m.sleepy).key("available").num(m.available);
        w.key("last_seen");
        match m.last_seen {
            Some(t) => w.num(t),
            None => w.null(),
        };
        let Some(i) = self.find(m.ieee) else {
            w.key("tracked").num(false).key("weak_link").num(false).key("reasons").arr().end_arr().end_obj();
            return;
        };
        let d = &self.devs[i];
        let s = self.sum(i, now);
        w.key("tracked").num(true).key("frames").num(s.frames);
        opt(w, "lqi", s.lqi());
        if s.frames > 0 {
            w.key("lqi_min").num(s.lqi_min).key("lqi_max").num(s.lqi_max);
        }
        opt(w, "rssi", s.rssi());
        if s.rn > 0 {
            w.key("rssi_min").num(s.rssi_min).key("rssi_max").num(s.rssi_max);
        }
        if d.link != NONE && d.link != d.nwk {
            w.key("via").num(d.link);
        }
        w.key("lqi_h").arr();
        for b in self.hours_of(i, now) {
            match b.and_then(Hour::lqi_avg) {
                Some(a) => w.num(a),
                None => w.null(),
            };
        }
        w.end_arr();
        let path = v.paths.and_then(|p| p.path_of(d.nwk));
        if let Some((p, exact, age)) = &path {
            w.key("route").obj().key("path").arr();
            for n in p {
                w.num(n);
            }
            w.end_arr().key("exact").num(exact).key("hops").num(p.len().saturating_sub(1));
            w.key("parent").num(p.get(1).copied().unwrap_or(0)).key("age_s").num(age).end_obj();
        }
        let per_day = s.routes * 24 / self.covered_h(now);
        w.key("route_changes").num(s.routes).key("route_changes_per_day").num(per_day);
        if d.route != 0 {
            w.key("route_since_s").num(now.saturating_sub(d.route_at));
        }
        w.key("rejoins").num(s.rejoins).key("rejoins_total").num(d.rejoins);
        if d.rejoins > 0 {
            let how = HOW[usize::from(d.rejoin >> 4).min(1)];
            let cause = CAUSE.get(usize::from(d.rejoin & 0xF)).copied().unwrap_or("unknown");
            w.key("last_rejoin").obj().key("age_s").num(now.saturating_sub(d.rejoin_at)).key("how").str(how).key("cause").str(cause).end_obj();
        }
        w.key("sent").num(s.sent).key("failed").num(s.failed);
        let flags = self.judge(i, now);
        w.key("weak_link").num(flags != 0).key("reasons").arr();
        for r in reasons(flags) {
            w.str(r);
        }
        w.end_arr();
        if detail {
            w.key("totals").obj().key("route_changes").num(d.routes);
            w.key("sent").num(d.sent).key("failed").num(d.failed).end_obj();
            // Seconds since the newest hour began: hour k (0 the oldest)
            // began (hours − 1 − k) × 3600 s before that.
            w.key("hour_age_s").num(now % HOUR_S).key("hours").arr();
            for b in self.hours_of(i, now) {
                let Some(b) = b else {
                    w.null();
                    continue;
                };
                w.obj().key("frames").num(b.frames);
                if let Some(a) = b.lqi_avg() {
                    w.key("lqi").arr().num(b.lqi_min).num(a).num(b.lqi_max).end_arr();
                }
                if let Some(a) = b.rssi_avg() {
                    w.key("rssi").arr().num(b.rssi_min).num(a).num(b.rssi_max).end_arr();
                }
                w.key("routes").num(b.routes).key("rejoins").num(b.rejoins).key("sent").num(b.sent).key("failed").num(b.failed);
                w.end_obj();
            }
            w.end_arr();
        }
        w.end_obj();
    }

    /// `score`, `grade`, `reasons`, `network`, `counters`, `energy`.
    fn write_network(&self, w: &mut Jw, v: &View<'_>, now: u32) {
        let s = self.score_at(v.channel, now);
        w.key("score").num(s.score).key("grade").str(s.grade()).key("reasons").arr();
        for r in &s.reasons {
            w.obj().key("code").str(r.code).key("penalty").num(r.penalty).key("value").num(r.value).end_obj();
        }
        w.end_arr();
        let count = |f: &dyn Fn(&Member) -> bool| v.members.iter().filter(|m| f(m)).count();
        let weak = v.members.iter().filter(|m| self.find(m.ieee).is_some_and(|i| self.judge(i, now) != 0)).count();
        w.key("network").obj().key("devices").num(v.members.len()).key("routers").num(count(&|m| m.role == "router"));
        w.key("end_devices").num(count(&|m| m.role == "end_device")).key("sleepy").num(count(&|m| m.sleepy));
        w.key("unavailable").num(count(&|m| !m.available)).key("weak_links").num(weak);
        if let Some((at, t)) = &self.tables {
            w.key("tables").obj().key("age_s").num(now.saturating_sub(*at));
            for (k, x) in [
                ("neighbors", t.neighbors),
                ("neighbors_max", t.neighbors_max),
                ("routers", t.routers),
                ("children", t.children),
                ("children_max", t.children_max),
                ("routes", t.routes),
                ("routes_max", t.routes_max),
            ] {
                opt(w, k, x);
            }
            w.end_obj();
        }
        w.end_obj();
        let (d, span) = self.deltas();
        w.key("counters").obj();
        if let Some(last) = self.samples.last() {
            w.key("age_s").num(now.saturating_sub(last.at)).key("window_s").num(span).key("items").arr();
            for (k, (key, _)) in COUNTERS.iter().enumerate() {
                if last.v[k] == ABSENT {
                    continue;
                }
                w.obj().key("key").str(key).key("value").num(last.v[k]);
                opt(w, "delta", d[k]);
                w.end_obj();
            }
            w.end_arr();
        }
        w.end_obj();
        w.key("energy").obj();
        opt(w, "channel", v.channel);
        w.key("light_scan_h").num(self.light_scan_h).key("scans").arr();
        for s in &self.scans {
            w.obj().key("age_s").num(now.saturating_sub(s.at)).key("light").num(s.light);
            for (k, a) in [("channels", &s.avg), ("max", &s.max)] {
                w.key(k).arr();
                for (c, e) in a.iter().enumerate() {
                    if s.mask & (1 << (c + 11)) != 0 { w.num(e) } else { w.null() };
                }
                w.end_arr();
            }
            w.end_obj();
        }
        w.end_arr().end_obj();
    }

    /// The `network/health` result frame for request `id`: the network,
    /// and the devices from `offset` on (`limit` at most) while the frame
    /// stays within `max_bytes` (`Resources::health_reply_bytes`); `next`
    /// names the first one left out (null: none).
    pub fn reply(&self, id: u64, v: &View<'_>, offset: usize, limit: Option<usize>, max_bytes: usize) -> Result<String, ApiError> {
        let now = self.now();
        self.reply_at(id, v, offset, limit, max_bytes, now)
    }

    /// [`reply`](Self::reply) at `now`.
    pub fn reply_at(&self, id: u64, v: &View<'_>, offset: usize, limit: Option<usize>, max_bytes: usize, now: u32) -> Result<String, ApiError> {
        let mut w = Jw::result(id, 2048)?;
        w.obj().key("time").num(v.now_s).key("hours").num(self.hours).key("capacity").num(self.cap);
        w.key("tracked").num(self.devs.len()).key("evicted").num(self.evicted).key("ram_bytes").num(self.ram_bytes());
        self.write_network(&mut w, v, now);
        w.key("notes").arr();
        for n in v.notes {
            w.str(n);
        }
        w.end_arr();
        let total = v.members.len();
        let start = offset.min(total);
        let end = limit.map_or(total, |l| start.saturating_add(l).min(total));
        // Room for the devices: what the rest leaves, less the tail.
        let room = max_bytes.saturating_sub(w.len() + 96);
        let mut devices = Jw::value(room.min(512 * (end - start) + 16))?;
        devices.arr();
        let mut next = None;
        for (k, m) in v.members[start..end].iter().enumerate() {
            let mut one = Jw::value(640)?;
            self.write_device(&mut one, m, v, now, false);
            let one = one.finish_value()?;
            if k > 0 && devices.len() + one.len() + 2 > room {
                next = Some(start + k);
                break;
            }
            devices.raw(&one);
        }
        devices.end_arr();
        w.key("total").num(total).key("offset").num(start).key("next");
        match next.or((end < total).then_some(end)) {
            Some(n) => w.num(n),
            None => w.null(),
        };
        w.key("devices").raw(&devices.finish_value()?).end_obj();
        w.finish()
    }

    /// The `devices/health` result frame for request `id`: device `m` with
    /// every hour of its ring.
    pub fn device_reply(&self, id: u64, m: &Member, v: &View<'_>) -> Result<String, ApiError> {
        let now = self.now();
        self.device_reply_at(id, m, v, now)
    }

    /// [`device_reply`](Self::device_reply) at `now`.
    pub fn device_reply_at(&self, id: u64, m: &Member, v: &View<'_>, now: u32) -> Result<String, ApiError> {
        let mut w = Jw::result(id, 900 + 110 * self.hours)?;
        self.write_device(&mut w, m, v, now, true);
        w.finish()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value as J, json};

    use super::*;

    /// [`Health::evaluate_at`]'s events as values.
    fn events(t: &mut Health, channel: Option<u8>, now: u32) -> Vec<J> {
        t.evaluate_at(channel, now).iter().map(|e| serde_json::from_str(e).unwrap()).collect()
    }

    const A: u64 = 0x5A52_5300_0000_00A1;
    const B: u64 = 0x5A52_5300_0000_00B2;
    const C: u64 = 0x5A52_5300_0000_00C3;

    fn member(ieee: u64, nwk: u16, role: &'static str) -> Member {
        Member {
            ieee,
            id: hub_devices::hub::zigbee_id(ieee),
            name: Some(format!("Device {:02x}", ieee & 0xFF)),
            nwk: Some(nwk),
            role,
            sleepy: role == "end_device",
            available: true,
            last_seen: Some(1_700_000_000.0),
        }
    }

    fn view<'a>(members: &'a [Member]) -> View<'a> {
        View { members, paths: None, channel: Some(15), now_s: 1_700_000_000.0, notes: &[] }
    }

    fn parse(text: &str) -> J {
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn a_bucket_keeps_min_average_and_max() {
        let mut h = Hour::default();
        for (q, r) in [(200, -50), (100, -70), (150, -60)] {
            h.add(q, Some(r));
        }
        assert_eq!((h.lqi_min, h.lqi_avg(), h.lqi_max, h.frames), (100, Some(150), 200, 3));
        assert_eq!((h.rssi_min, h.rssi_avg(), h.rssi_max, h.rn), (-70, Some(-60), -50, 3));
        // Z-Stack reports no RSSI: the LQI goes on alone.
        h.add(150, None);
        assert_eq!((h.frames, h.rn, h.rssi_avg()), (4, 3, Some(-60)));
        // Past 255 samples each still moves the average a little.
        let mut h = Hour::default();
        for _ in 0..1000 {
            h.add(100, None);
        }
        for _ in 0..1000 {
            h.add(200, None);
        }
        assert!(h.lqi_avg().unwrap() > 190, "{:?}", h.lqi_avg());
        assert_eq!(size_of::<Hour>(), 16);
    }

    /// The ring keeps the last `hours` hours: older ones are cleared as
    /// the hours go by, also across hours nothing was heard.
    #[test]
    fn the_ring_keeps_its_hours_and_no_more() {
        let mut t = Health::new(4, 6);
        for h in 0..10u32 {
            t.frame_at(A, 0x1111, Some(100 + h as u8), Some(-60), Some(0x1111), None, h * HOUR_S + 10);
        }
        let i = t.find(A).unwrap();
        let lqi: Vec<Option<u8>> = t.hours_of(i, 9 * HOUR_S + 20).map(|b| b.and_then(Hour::lqi_avg)).collect();
        assert_eq!(lqi, [104, 105, 106, 107, 108, 109].map(Some));
        // Silent for two hours, then heard: those hours are empty.
        t.frame_at(A, 0x1111, Some(50), None, None, None, 12 * HOUR_S);
        let lqi: Vec<Option<u8>> = t.hours_of(i, 12 * HOUR_S).map(|b| b.and_then(Hour::lqi_avg)).collect();
        assert_eq!(lqi, [Some(107), Some(108), Some(109), None, None, Some(50)]);
        // A late report of an hour still in the ring goes to that hour.
        t.delivery_at(A, false, 11 * HOUR_S + 5);
        assert_eq!(t.hours_of(i, 12 * HOUR_S).map(|b| b.map_or(0, |b| b.failed)).collect::<Vec<_>>(), [0, 0, 0, 0, 1, 0]);
        // Read later, the hours since are empty, nothing older shows.
        assert!(t.hours_of(i, 30 * HOUR_S).all(|b| b.is_none()));
        assert_eq!(t.ring.len(), 6, "one ring: {} buckets", t.ring.len());
    }

    /// At most `cap` devices: the least recently heard makes room and its
    /// ring is reused; the ring never grows past `cap` × `hours`.
    #[test]
    fn the_table_is_bounded() {
        let mut t = Health::new(3, 24);
        for (k, ieee) in [A, B, C].into_iter().enumerate() {
            t.frame_at(ieee, 0x1000 + k as u16, Some(200), Some(-40), None, None, k as u32);
        }
        t.frame_at(A, 0x1000, Some(200), Some(-40), None, None, 5);
        t.frame_at(0x77, 0x1077, Some(10), Some(-90), None, None, 6);
        assert_eq!(t.devs.iter().map(|d| d.ieee).collect::<Vec<_>>(), [0x77, A, C]);
        assert_eq!((t.evicted, t.ring.len()), (1, 3 * 24));
        assert!(t.ring.capacity() <= 3 * 24 && t.devs.capacity() <= 3);
        let i = t.find(0x77).unwrap();
        assert_eq!(t.sum(i, 6).frames, 1, "the reused ring starts empty");
        let mut none = Health::new(0, 24);
        none.frame_at(A, 1, Some(1), None, None, None, 0);
        assert!(none.is_empty());
        // Removed devices go, their rings are reused.
        t.retain(|i| i != C);
        t.frame_at(B, 0x1001, Some(1), None, None, None, 7);
        assert_eq!((t.len(), t.ring.len()), (3, 3 * 24));
    }

    /// A device is a weak link for a low average LQI or RSSI of its own
    /// link (not when it is measured on a relay), frequent route changes,
    /// delivery failures or rejoins; LQI and RSSI clear with a margin.
    #[test]
    fn weak_links_and_their_reasons() {
        let mut t = Health::new(8, 24);
        for k in 0..4 {
            t.frame_at(A, 0x1111, Some(60), Some(-88), Some(0x1111), None, k);
            // B's frames come through 0x1111: its LQI is the relay's.
            t.frame_at(B, 0x2222, Some(60), Some(-88), Some(0x1111), None, k);
        }
        let ev = events(&mut t, Some(15), 10);
        assert_eq!(ev.len(), 1, "{ev:?}");
        assert_eq!((&ev[0]["device"], &ev[0]["reasons"]), (&json!(hub_devices::hub::zigbee_id(A)), &json!(["low_lqi", "low_rssi"])));
        assert_eq!((&ev[0]["lqi"], &ev[0]["rssi"]), (&json!(60), &json!(-88)));
        // Better, but within the margin: still weak; above it: clear.
        for _ in 0..20 {
            t.frame_at(A, 0x1111, Some(95), Some(-83), Some(0x1111), None, 20);
        }
        assert!(events(&mut t, Some(15), 30).is_empty(), "average {:?} within the margin", t.sum(0, 30).lqi());
        for _ in 0..100 {
            t.frame_at(A, 0x1111, Some(200), Some(-60), Some(0x1111), None, 40);
        }
        let ev = events(&mut t, Some(15), 50);
        assert_eq!((&ev[0]["weak_link"], &ev[0]["reasons"]), (&json!(false), &json!([])));
        // Route changes: three in the first hour.
        for (k, r) in [1u32, 2, 1, 2].into_iter().enumerate() {
            t.frame_at(C, 0x3333, Some(200), Some(-50), Some(0x3333), Some(r), 60 + k as u32);
        }
        assert_eq!(t.devs[t.find(C).unwrap()].routes, 3);
        // Deliveries: 2 of 5 failed.
        for ok in [true, false, true, false, true] {
            t.delivery_at(B, ok, 70);
        }
        // Rejoins.
        for k in 0..3 {
            t.rejoined_at(0x44, 0x4444, false, 80 + k);
        }
        let mut ev = events(&mut t, Some(15), 90);
        ev.retain(|e| e.get("device").is_some());
        ev.sort_by_key(|e| e["device"].as_str().unwrap().to_string());
        let r: Vec<_> = ev.iter().map(|e| (e["device"].as_str().unwrap()[17..].to_string(), e["reasons"].clone())).collect();
        assert_eq!(
            r,
            [
                ("44".to_string(), json!(["rejoins"])),
                ("b2".to_string(), json!(["delivery_failures"])),
                ("c3".to_string(), json!(["route_changes"])),
            ]
        );
        assert_eq!(t.weak_at(90), 3);
        // Nothing changed: no events.
        assert!(events(&mut t, Some(15), 100).is_empty());
    }

    /// The cause of a rejoin: what the hub saw shortly before.
    #[test]
    fn rejoin_causes() {
        let mut t = Health::new(8, 24);
        let cause = |t: &Health, ieee| {
            let d = &t.devs[t.find(ieee).unwrap()];
            (HOW[usize::from(d.rejoin >> 4)], CAUSE[usize::from(d.rejoin & 0xF)], d.rejoins)
        };
        t.rejoined_at(A, 0x1111, false, 10);
        assert_eq!(cause(&t, A), ("secured", "unknown", 1));
        t.left_at(A, Some(true), false, 100);
        t.rejoined_at(A, 0x1112, false, 130);
        assert_eq!(cause(&t, A), ("secured", "leave_rejoin", 2));
        assert_eq!(t.devs[0].nwk, 0x1112);
        t.left_at(A, None, true, 1000);
        t.rejoined_at(A, 0x1112, true, 3000);
        assert_eq!(cause(&t, A), ("tc", "aged_out", 3));
        // Too long after the leave: not its cause.
        t.left_at(A, Some(false), false, 4000);
        t.rejoined_at(A, 0x1112, false, 4000 + CAUSE_S + 1);
        assert_eq!(cause(&t, A).1, "unknown");
        t.ncp_reset_at(9000);
        t.rejoined_at(A, 0x1112, false, 9100);
        assert_eq!(cause(&t, A).1, "ncp_reset");
        // A leave of a device it does not hold is not kept.
        t.left_at(B, Some(true), false, 9200);
        assert!(t.find(B).is_none());
    }

    fn sampled(pairs: &[(&'static str, u32)], hub: (u64, u64)) -> Sampled {
        let d = Diagnostics {
            counters: pairs.iter().enumerate().map(|(k, (n, v))| hub_coord::DiagCounter { id: k as u16, group: "mac", name: Some(n), value: *v }).collect(),
            ..Diagnostics::default()
        };
        let t = TablesRead { neighbors: Ok(Vec::new()), children: Ok(Vec::new()), routes: None };
        Sampled::new(&d, &t, None, hub)
    }

    /// The counters of any backend under one key (EmberZNet's summed),
    /// their deltas across an NCP restart, and the samples an hour apart.
    #[test]
    fn counters_by_key_and_their_deltas() {
        let ezsp = sampled(&[("mac_tx_unicast_success", 90), ("mac_tx_unicast_failed", 10), ("mac_tx_broadcast", 5)], (0, 0));
        assert_eq!((ezsp.v[K_MAC_TX], ezsp.v[K_MAC_FAIL], ezsp.v[K_RX_RETX]), (105, 10, ABSENT));
        let mut t = Health::new(4, 6);
        let zrhp = |tx, no_ack, rr, rx| sampled(&[("mac_tx", tx), ("mac_tx_no_ack", no_ack), ("mac_rx_retransmissions", rr), ("nwk_secured_rx", rx)], (0, 0));
        t.sample_at(&zrhp(100, 1, 0, 100), 60);
        t.sample_at(&zrhp(150, 2, 1, 200), 120);
        // Less than an hour after the one before the newest: replaces it.
        t.sample_at(&zrhp(200, 3, 2, 300), 600);
        assert_eq!(t.samples.iter().map(|s| s.at).collect::<Vec<_>>(), [60, 600]);
        t.sample_at(&zrhp(300, 4, 3, 400), 3700);
        // The NCP restarted: its counters start from 0.
        t.sample_at(&zrhp(50, 40, 30, 60), 7300);
        let (d, span) = t.deltas();
        // (A counter that went up across the restart cannot tell it: 4 → 40
        // counts 36.)
        assert_eq!((d[K_MAC_TX], d[K_MAC_FAIL], d[K_RX_RETX], d[K_RX], d[K_CCA]), (Some(250), Some(39), Some(30), Some(360), None));
        assert_eq!(span, 7240);
        // Never more than hours + 1 samples.
        for h in 3..20 {
            t.sample_at(&zrhp(400, 4, 3, 400), h * HOUR_S + 100);
        }
        assert_eq!(t.samples.len(), 7);
        assert!(t.samples.capacity() <= 7);
    }

    /// The score: 100 less each reason's penalty, with the reasons.
    #[test]
    fn the_score_and_its_reasons() {
        let mut t = Health::new(8, 24);
        assert_eq!(t.score_at(Some(15), 0), Score { score: 100, reasons: Vec::new() });
        let s = |tx, fail, ok, no| {
            let mut x = sampled(&[("mac_tx", tx), ("mac_tx_no_ack", fail), ("nwk_replay_rejects", 0)], (ok, no));
            x.tables = Tables { routes: Some(15), routes_max: Some(16), children: Some(3), children_max: Some(32), ..Tables::default() };
            x
        };
        t.sample_at(&s(1000, 10, 100, 0), 0);
        t.sample_at(&s(2000, 210, 150, 25), 4000);
        t.scan_at(&[(15, 140, 200), (25, 10, 30)], false, 4000);
        for k in 0..4 {
            t.frame_at(A, 0x1111, Some(40), Some(-90), None, None, k);
        }
        t.ncp_reset_at(100);
        events(&mut t, Some(15), 4000);
        let sc = t.score_at(Some(15), 4000);
        let codes: Vec<(&str, u8, u32)> = sc.reasons.iter().map(|r| (r.code, r.penalty, r.value)).collect();
        assert_eq!(
            codes,
            [
                ("weak_links", 8, 1),
                ("mac_tx_failures", 20, 20),
                ("delivery_failures", 20, 33),
                ("route_table_full", 10, 93),
                ("channel_energy", 10, 140),
                ("ncp_resets", 10, 1),
            ]
        );
        assert_eq!((sc.score, sc.grade()), (22, "poor"));
        // Another channel's energy does not count.
        assert!(t.score_at(Some(25), 4000).reasons.iter().all(|r| r.code != "channel_energy"));
    }

    /// Network events: when the grade changes or the score moves by 5.
    #[test]
    fn the_network_event_follows_the_grade() {
        let mut t = Health::new(8, 24);
        assert!(events(&mut t, None, 0).is_empty(), "the first evaluation announces nothing");
        for ieee in [A, B, C] {
            for k in 0..4 {
                t.frame_at(ieee, 0x1000 | (ieee as u16 & 0xFF), Some(30), None, None, None, k);
            }
        }
        let ev = events(&mut t, None, 10);
        let net = ev.iter().find(|e| e.get("score").is_some()).unwrap();
        assert_eq!((&net["score"], &net["grade"], &net["reasons"]), (&json!(76), &json!("fair"), &json!(["weak_links"])));
        assert!(events(&mut t, None, 20).is_empty());
    }

    /// `network/health` pages: the devices past the byte limit go to the
    /// next page, and every page stays within it; a device the hub does
    /// not track yet is listed untracked.
    #[test]
    fn replies_page_within_the_limit() {
        let mut t = Health::new(256, 24);
        let mut members = Vec::new();
        for n in 0..256u64 {
            let ieee = 0x5A52_5300_0001_0000 | n;
            members.push(member(ieee, 0x1000 + n as u16, if n % 3 == 0 { "router" } else { "end_device" }));
            for h in 0..24 {
                t.frame_at(ieee, 0x1000 + n as u16, Some((n % 200) as u8 + 30), Some(-60 - (n % 30) as i8), Some(0x1000), Some(h % 3 + 1), h * HOUR_S);
            }
            t.delivery_at(ieee, n % 7 != 0, 23 * HOUR_S);
        }
        members.push(member(0x5A52_5300_0002_0000, 0x2000, "router"));
        events(&mut t, Some(15), 23 * HOUR_S + 1);
        let limit = hub_core::resources::Resources::for_psram(1).health_reply_bytes();
        let v = view(&members);
        let mut offset = 0;
        let mut seen = 0;
        let mut pages = 0;
        loop {
            let text = t.reply_at(7, &v, offset, None, limit, 23 * HOUR_S + 2).unwrap();
            assert!(text.len() <= limit, "{} B", text.len());
            let r = parse(&text);
            let res = &r["result"];
            assert_eq!(res["offset"], offset);
            let page = res["devices"].as_array().unwrap();
            assert!(!page.is_empty());
            assert_eq!(page[0]["lqi_h"].as_array().unwrap().len(), 24);
            seen += page.len();
            pages += 1;
            match res["next"].as_u64() {
                Some(n) => offset = n as usize,
                None => break,
            }
        }
        assert_eq!((seen, pages), (257, 2));
        // A limit asked for.
        let r = parse(&t.reply_at(7, &v, 250, Some(3), limit, 23 * HOUR_S + 2).unwrap());
        let res = &r["result"];
        assert_eq!((res["devices"].as_array().unwrap().len(), &res["next"], &res["total"]), (3, &json!(253), &json!(257)));
        // Beyond the end: none, no next.
        let r = parse(&t.reply_at(7, &v, 400, None, limit, 0).unwrap());
        assert_eq!((r["result"]["devices"].as_array().unwrap().len(), &r["result"]["next"]), (0, &J::Null));
        // The untracked one.
        let r = parse(&t.reply_at(7, &v, 256, None, limit, 23 * HOUR_S + 2).unwrap());
        assert_eq!((&r["result"]["devices"][0]["tracked"], &r["result"]["devices"][0]["weak_link"]), (&json!(false), &json!(false)));
        // Without PSRAM: 24 devices of 6 hours fit 12 KiB in one page.
        let mut small = Health::new(24, 6);
        for m in &members[..24] {
            small.frame_at(m.ieee, m.nwk.unwrap(), Some(100), Some(-70), None, Some(1), 0);
        }
        let limit = hub_core::resources::Resources::NO_PSRAM.health_reply_bytes();
        let text = small.reply_at(7, &view(&members[..24]), 0, None, limit, 10).unwrap();
        assert!(text.len() <= limit, "{} B", text.len());
        assert_eq!(parse(&text)["result"]["next"], J::Null);
    }

    /// A day of a small synthetic network (made-up addresses), for the
    /// goldens and the web UI's screenshots: routers next to the
    /// coordinator, an end device behind one, a weak link, a router whose
    /// route flaps, a thermostat that rejoins, a lamp whose requests fail,
    /// and a sensor not heard since the start.
    #[cfg(feature = "zrhp")]
    fn scenario() -> (Health, crate::paths::Paths, Vec<Member>, u32) {
        use hub_coord::ApsIndication;
        let names = [
            ("Living room plug", "router", false),
            ("Kitchen plug", "router", false),
            ("Hallway motion", "end_device", true),
            ("Garage door", "end_device", true),
            ("Garden light", "router", false),
            ("Bedroom thermostat", "end_device", true),
            ("Office lamp", "router", false),
            ("Balcony sensor", "end_device", true),
        ];
        let ieee = |k: usize| 0x5A52_5300_0000_0010 + k as u64;
        let nwk = |k: usize| 0x1A01 + k as u16;
        let members: Vec<Member> = names
            .iter()
            .enumerate()
            .map(|(k, (n, role, sleepy))| Member {
                ieee: ieee(k),
                id: hub_devices::hub::zigbee_id(ieee(k)),
                name: Some(n.to_string()),
                nwk: Some(nwk(k)),
                role,
                sleepy: *sleepy,
                available: k != 7,
                last_seen: Some(1_800_000_000.0 - if k == 7 { 90_000.0 } else { 60.0 * k as f64 }),
            })
            .collect();
        let mut h = Health::new(32, 24);
        let mut p = crate::paths::Paths::new(32);
        let mut seed: u32 = 7;
        let mut rnd = |span: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) % span.max(1)
        };
        let ind = |k: usize, lqi: u8, rssi: i8, hop: u16| ApsIndication {
            src_nwk: nwk(k),
            src_ieee: Some(ieee(k)),
            src_ep: 1,
            dst_ep: 1,
            group: None,
            profile: 0x0104,
            cluster: 0x0402,
            payload: vec![0x18, 1, 0x0A],
            lqi,
            rssi,
            last_hop: Some(hop),
            broadcast: false,
        };
        let end = 24 * HOUR_S - 60;
        let feed = |h: &mut Health, p: &mut crate::paths::Paths, k: usize, lqi: u8, rssi: i8, hop: u16, t: u32| {
            let i = ind(k, lqi, rssi, hop);
            p.frame_at(&i, t);
            let (route, link) = p.route_of(nwk(k)).unwrap_or((None, None));
            h.frame_at(ieee(k), nwk(k), Some(lqi), Some(rssi), link, route, t);
        };
        for t in (0..end).step_by(600) {
            let hour = t / HOUR_S;
            // Evening interference: the links dip from 18:00.
            let dip = if (18..21).contains(&hour) { 25 } else { 0 };
            feed(&mut h, &mut p, 0, (215 - dip + rnd(20)) as u8, -46 - (dip / 5) as i8 - rnd(4) as i8, nwk(0), t);
            feed(&mut h, &mut p, 1, (165 - dip + rnd(30)) as u8, -60 - (dip / 5) as i8 - rnd(5) as i8, nwk(1), t + 5);
            feed(&mut h, &mut p, 2, (150 + rnd(30)) as u8, -66 - rnd(5) as i8, nwk(1), t + 9);
            feed(&mut h, &mut p, 3, (55 + rnd(30) - dip / 2) as u8, -86 - rnd(6) as i8, nwk(3), t + 13);
            // Through the living room plug, or the kitchen's, by turns.
            let via = if (t / 2400) % 3 == 0 { nwk(1) } else { nwk(0) };
            feed(&mut h, &mut p, 4, (120 + rnd(40)) as u8, -70 - rnd(6) as i8, via, t + 17);
            if t % 1800 == 0 {
                feed(&mut h, &mut p, 5, (110 + rnd(30)) as u8, -74 - rnd(5) as i8, nwk(5), t + 21);
            }
            feed(&mut h, &mut p, 6, (140 + rnd(30)) as u8, -64 - rnd(5) as i8, nwk(6), t + 25);
            if t % 1200 == 0 {
                h.delivery_at(ieee(6), rnd(10) >= 3, t + 26);
                h.delivery_at(ieee(0), true, t + 27);
            }
            // The thermostat: a leave to rejoin, a child that aged out, and
            // a rejoin out of the blue.
            match t / 600 {
                54 => {
                    h.left_at(ieee(5), Some(true), false, t + 30);
                    h.rejoined_at(ieee(5), nwk(5), false, t + 60);
                }
                90 => h.left_at(ieee(5), None, true, t + 30),
                91 => h.rejoined_at(ieee(5), nwk(5), true, t + 300),
                132 => h.rejoined_at(ieee(5), nwk(5), false, t + 30),
                _ => {}
            }
        }
        let counters = |tx: u32, fail: u32, retx: u32, rx: u32, replay: u32, ok: u64, no: u64| {
            let d = Diagnostics {
                counters: [
                    ("mac_tx", tx),
                    ("mac_tx_no_ack", fail),
                    ("mac_tx_errors", 3),
                    ("mac_rx_retransmissions", retx),
                    ("nwk_secured_rx", rx),
                    ("nwk_replay_rejects", replay),
                    ("aps_tx", tx / 3),
                    ("aps_tx_failed", fail / 4),
                    ("indications_dropped", 0),
                ]
                .iter()
                .enumerate()
                .map(|(k, (n, v))| hub_coord::DiagCounter { id: k as u16, group: "mac", name: Some(n), value: *v })
                .collect(),
                ..Diagnostics::default()
            };
            let n = |dt| hub_coord::Neighbor { ieee: [0; 8], nwk: 1, device_type: dt, rx_on: true, relationship: 2, lqi: 200, outgoing_cost: 1, age: 1 };
            let c = hub_coord::Child { ieee: [0; 8], nwk: 2, capability: 0x80, timeout_exp: 8, last_poll_ms: 0 };
            let r = hub_coord::Route { dst: 1, next_hop: 1, status: 0, flags: 0 };
            let t = TablesRead { neighbors: Ok(vec![n(1), n(1), n(1), n(1), n(2)]), children: Ok(vec![c; 3]), routes: Some(Ok(vec![r; 6])) };
            let mut x = Sampled::new(&d, &t, None, (ok, no));
            (x.tables.neighbors_max, x.tables.children_max, x.tables.routes_max) = (Some(26), Some(32), Some(16));
            x
        };
        h.sample_at(&counters(10_000, 150, 12, 9_000, 1, 400, 6), 300);
        for k in 1..24u32 {
            h.sample_at(&counters(10_000 + 600 * k, 150 + 9 * k, 12 + k, 9_000 + 550 * k, 1 + k / 8, 400 + 30 * u64::from(k), 6 + 2 * u64::from(k)), k * HOUR_S + 300);
        }
        let ch = |base: [u8; 16]| (11u8..=26).zip(base).map(|(c, e)| (c, e, e.saturating_add(40))).collect::<Vec<_>>();
        h.scan_at(&ch([40, 35, 30, 60, 70, 170, 160, 120, 45, 30, 28, 70, 90, 60, 25, 20]), false, 2 * HOUR_S);
        h.scan_at(&ch([42, 33, 31, 58, 65, 180, 150, 110, 40, 33, 30, 75, 95, 55, 22, 24]), true, 20 * HOUR_S);
        h.light_scan_h = 6;
        h.evaluate_at(Some(15), end);
        (h, p, members, end)
    }

    /// `network/health` and `devices/health` of [`scenario`], as goldens.
    #[cfg(feature = "zrhp")]
    #[test]
    fn health_goldens() {
        let (h, mut p, members, now) = scenario();
        let snap = p.snapshot_at(now);
        let notes = ["the zigbee-rs NCP sends no Route Records yet: route changes are changes of a device's last hop"];
        let v = View { members: &members, paths: Some(&snap), channel: Some(15), now_s: 1_800_000_000.0, notes: &notes };
        let net = parse(&h.reply_at(1, &v, 0, None, 96 * 1024, now).unwrap());
        let dev = parse(&h.device_reply_at(2, &members[5], &v, now).unwrap());
        let r = &net["result"];
        let weak: Vec<(&str, &J)> =
            r["devices"].as_array().unwrap().iter().filter(|d| d["weak_link"] == true).map(|d| (d["name"].as_str().unwrap(), &d["reasons"])).collect();
        assert_eq!(
            weak,
            [
                ("Garage door", &json!(["low_lqi", "low_rssi"])),
                ("Garden light", &json!(["route_changes"])),
                ("Bedroom thermostat", &json!(["rejoins"])),
                ("Office lamp", &json!(["delivery_failures"])),
            ]
        );
        assert_eq!((&r["grade"], &r["devices"][2]["via"], &r["devices"][7]["tracked"]), (&json!("fair"), &json!(0x1A02), &json!(false)), "{r}");
        assert_eq!(dev["result"]["last_rejoin"], json!({"age_s": 2 * HOUR_S - 90, "how": "secured", "cause": "unknown"}));
        let hours = dev["result"]["hours"].as_array().unwrap();
        let rejoins: Vec<usize> = (0..24).filter(|k| hours[*k]["rejoins"] != 0).collect();
        assert_eq!(rejoins, [9, 15, 22]);
        crate::baseline::assert_all(vec![
            crate::baseline::check("health/network_health.json", &crate::baseline::json(&net, &["/result/ram_bytes"])),
            crate::baseline::check("health/device_health.json", &crate::baseline::json(&dev, &[])),
        ]);
    }

    #[test]
    fn ram_per_device() {
        assert!(size_of::<Dev>() <= 56, "{} B", size_of::<Dev>());
        let mut t = Health::new(24, 6);
        for n in 0..24u64 {
            t.frame_at(n + 1, n as u16 + 1, Some(1), None, None, None, 0);
        }
        // About 150 B a device without PSRAM.
        assert!(t.ram_bytes() <= 24 * (56 + 6 * 16) + 256, "{} B", t.ram_bytes());
    }
}
