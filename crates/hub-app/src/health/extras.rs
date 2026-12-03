//! The network health's extras (feature `health-extras`: every image but
//! the 4 MB S3's): the NCP's counters sampled about hourly with the
//! coordinator's tables, the energy scans with the periodic light scan,
//! the score's reasons from them, and every hour of a device in
//! `devices/health`.

use hub_coord::{Capabilities, Diagnostics, TablesRead};

use super::{FIRST_SAMPLE_S, HOUR_S, Health, Hour, SAMPLE_S, View, opt};
use crate::jw::Jw;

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
pub(super) const NK: usize = COUNTERS.len();
pub(super) const K_MAC_TX: usize = 0;
pub(super) const K_MAC_FAIL: usize = 1;
pub(super) const K_RX_RETX: usize = 3;
pub(super) const K_CCA: usize = 4;
pub(super) const K_RX: usize = 6;
const K_DECRYPT: usize = 7;
const K_REPLAY: usize = 8;
const K_HUB_OK: usize = 14;
const K_HUB_FAIL: usize = 15;
/// A counter the NCP does not report.
pub(super) const ABSENT: u32 = u32::MAX;

/// One sample of the NCP's counters ([`COUNTERS`], [`ABSENT`] when not
/// reported).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Sample {
    pub(super) at: u32,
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
    pub(super) v: [u32; NK],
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

fn pct(part: u32, of: u32) -> u32 {
    (u64::from(part) * 100 / u64::from(of.max(1))) as u32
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

/// What the extras keep.
#[derive(Debug, Default)]
pub(super) struct Extras {
    /// Oldest first, about an hour apart (the newest the latest).
    pub(super) samples: Vec<Sample>,
    tables: Option<(u32, Tables)>,
    /// Oldest first.
    scans: Vec<Scan>,
    /// The periodic light scan's interval, h (0: off).
    light_scan_h: u8,
    light_at: Option<u32>,
    sample_at: Option<u32>,
}

impl Extras {
    pub(super) fn ram_bytes(&self) -> usize {
        self.samples.capacity() * size_of::<Sample>() + self.scans.capacity() * size_of::<Scan>()
    }

    /// Another network's: the samples and scans go.
    pub(super) fn clear(&mut self) {
        self.samples.clear();
        self.tables = None;
        self.scans.clear();
    }
}

impl Health {
    /// An energy scan is kept.
    pub fn sampled_scans(&self) -> bool {
        !self.x.scans.is_empty()
    }

    /// The NCP's counters were read at least once.
    pub fn sampled(&self) -> bool {
        !self.x.samples.is_empty()
    }

    /// The periodic light scan's interval, h (0: off).
    pub fn light_scan_h(&self) -> u8 {
        self.x.light_scan_h
    }

    /// Sets [`light_scan_h`](Self::light_scan_h).
    pub fn set_light_scan_h(&mut self, h: u8) {
        self.x.light_scan_h = h;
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
        let samples = &mut self.x.samples;
        let n = samples.len();
        if n >= 2 && now.saturating_sub(samples[n - 2].at) < HOUR_S {
            samples[n - 1] = x;
        } else {
            if n > self.hours {
                samples.remove(0);
            }
            if samples.capacity() == 0 {
                samples.reserve_exact(self.hours + 1);
            }
            samples.push(x);
        }
        self.x.tables = Some((now, s.tables));
    }

    /// A sample is due ([`FIRST_SAMPLE_S`] after the start, then hourly
    /// after the last one started).
    pub fn sample_due(&self) -> bool {
        let now = self.now();
        self.x.sample_at.map_or(now >= FIRST_SAMPLE_S, |t| now.saturating_sub(t) >= SAMPLE_S)
    }

    /// The sample job started (a refused one is tried again at the next
    /// evaluation).
    pub fn sample_started(&mut self) {
        self.x.sample_at = Some(self.now());
    }

    /// The periodic light scan is due ([`light_scan_h`](Self::light_scan_h)
    /// on; the first ten minutes after the start, then at its interval
    /// after the last one started).
    pub fn light_scan_due(&self) -> bool {
        let now = self.now();
        let every = u32::from(self.x.light_scan_h) * HOUR_S;
        every > 0 && self.x.light_at.map_or(now >= 2 * FIRST_SAMPLE_S, |t| now.saturating_sub(t) >= every)
    }

    /// The light scan started (a refused one is tried again at the next
    /// evaluation).
    pub fn light_scan_started(&mut self) {
        self.x.light_at = Some(self.now());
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
        let scans = &mut self.x.scans;
        if scans.len() >= self.hours {
            scans.remove(0);
        }
        if scans.capacity() == 0 {
            // With PSRAM (24 h: 1 056 B) a block clearly above the 1 KiB
            // that would stay in internal RAM.
            let n = if self.hours * size_of::<Scan>() > 512 { self.hours.max(1536 / size_of::<Scan>()) } else { self.hours };
            scans.reserve_exact(n);
        }
        scans.push(s);
    }

    /// The counters' deltas over the ring's samples (an NCP that restarted
    /// counts from 0 again), and the span they cover, s.
    pub(super) fn deltas(&self) -> ([Option<u32>; NK], u32) {
        let mut d: [Option<u32>; NK] = [None; NK];
        for w in self.x.samples.windows(2) {
            for (k, x) in d.iter_mut().enumerate() {
                let (a, b) = (w[0].v[k], w[1].v[k]);
                if a == ABSENT || b == ABSENT {
                    continue;
                }
                let inc = if b >= a { b - a } else { b };
                *x = Some(x.unwrap_or(0).saturating_add(inc));
            }
        }
        let span = match (self.x.samples.first(), self.x.samples.last()) {
            (Some(a), Some(b)) => b.at - a.at,
            _ => 0,
        };
        (d, span)
    }

    /// The score's reasons from the counters, the tables and the energy
    /// on the network's `channel`.
    pub(super) fn extra_reasons(&self, channel: Option<u8>, now: u32, add: &mut dyn FnMut(&'static str, u8, u32)) {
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
        if let Some((_, t)) = &self.x.tables {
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
            && let Some(s) = self.x.scans.iter().rev().find(|s| s.mask & (1 << c) != 0 && now.saturating_sub(s.at) < window)
            && s.avg[usize::from(c - 11)] >= 128
        {
            add("channel_energy", 10, u32::from(s.avg[usize::from(c - 11)]));
        }
    }

    /// `network` `tables` (the last sample's).
    pub(super) fn write_tables(&self, w: &mut Jw, now: u32) {
        let Some((at, t)) = &self.x.tables else { return };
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

    /// `counters` and `energy`.
    pub(super) fn write_counters_energy(&self, w: &mut Jw, v: &View<'_>, now: u32) {
        let (d, span) = self.deltas();
        w.key("counters").obj();
        if let Some(last) = self.x.samples.last() {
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
        w.key("light_scan_h").num(self.x.light_scan_h).key("scans").arr();
        for s in &self.x.scans {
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

    /// `devices/health` `hours`: device `i`'s every hour, oldest first.
    pub(super) fn write_hours(&self, w: &mut Jw, i: usize, now: u32) {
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
            if let Some(a) = Hour::rssi_avg(b) {
                w.key("rssi").arr().num(b.rssi_min).num(a).num(b.rssi_max).end_arr();
            }
            w.key("routes").num(b.routes).key("rejoins").num(b.rejoins).key("sent").num(b.sent).key("failed").num(b.failed);
            w.end_obj();
        }
        w.end_arr();
    }
}
