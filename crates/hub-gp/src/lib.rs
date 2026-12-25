//! The Green Power sink on the hub, for coordinators whose NCP has none
//! (EmberZNet, Z-Stack): zigbee-gp's [`Sink`] as the zigbee-rs NCP runs it,
//! behind the same [`GpRequest`]s and [`GpEvent`]s (`docs/green-power.md`).
//!
//! [`HostSink`] does no I/O and stores nothing. Its owner hands it the
//! pairings it has stored ([`HostSink::load`]), feeds it the frames for the
//! GP endpoint ([`HostSink::indication`]) and the GPDFs the NCP's radio
//! heard ([`HostSink::gpdf`]), and calls [`HostSink::poll`] when
//! [`HostSink::next_due`] has passed. After each of them it first stores
//! the pairing that was made or removed ([`HostSink::change`],
//! [`HostSink::settle_change`]); only then it sends what
//! [`HostSink::take_out`] asks for and passes on the events. What could not
//! be stored has not happened. Frame counters are stored afterwards
//! ([`HostSink::unsaved`]).

mod convert;
#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use hub_coord::gp::{DirectGpdf, GpFrame, GpSinkRecord, GpdfSend, GpRequest};
use hub_coord::{ApsDst, ApsIndication, ApsRequest, CoordError, EndpointConfig, GpEvent, TxOptions};
use log::debug;
use zigbee_crypto::SoftwareAesProvider;
use zigbee_gp::cluster::{
    CommissioningNotification, GppGpdLink, Notification, ProxyCommissioningMode, ProxyInfo, Response, client_cmd,
    exit_mode, server_cmd,
};
use zigbee_gp::config::SinkTableResponse;
use zigbee_gp::frame::{GP_PROTOCOL_VERSION, parse};
use zigbee_gp::proxy::{DestAddr, TxFrame};
use zigbee_gp::sink::{
    MAX_SINK_ENTRY_ENCODED_LEN, ServerCommand, Sink, SinkConfig, SinkCommissioningExit, SinkEntry, SinkEvent, SinkOutcome, SinkTableRequest,
    SinkTx, exit_mode_attr, zcl_status,
};
use zigbee_gp::types::{GpdId, KeyType, SecurityLevel, cmd};
use zigbee_gp::{GP_CLUSTER_ID, GP_ENDPOINT, GP_PROFILE_ID};

/// GPDs the sink pairs with, as the zigbee-rs NCP's.
pub const SINK_ENTRIES: usize = 16;
/// The endpoint of the sink.
pub const ENDPOINT: u8 = GP_ENDPOINT;
/// The coordinator's short address.
const OWN: u16 = 0x0000;
/// The broadcast address of the proxies (all that receive when idle).
const PROXIES: u16 = 0xFFFD;
/// A Commissioning Reply waits this long for the GPD's next frame: a switch
/// sends that at the user's next press.
const REPLY_LIFETIME_MS: u64 = 30_000;
/// Before a new proxy is told the pairings: its joining goes first.
const TELL_AFTER_MS: u64 = 10_000;
/// Between two of them.
const TELL_MS: u64 = 500;
/// The same when all proxies are told: each is a broadcast.
const TELL_ALL_MS: u64 = 3_000;

/// How long the proxies' commissioning mode stays closed before it opens
/// again ([`HostSink::refresh_proxies`]). Of the proxies tried, some missed 0.7 s.
const REOPEN_MS: u64 = 1_000;

/// [`GpEvent::CommissioningFailed`] reason: the hub could not store the
/// pairing (the others are the sink's own).
pub const NOT_STORED: u8 = 0x80;
/// The same: the hub has no room for another device.
pub const NO_ROOM: u8 = 11;
/// The same: the hub has too little memory for another device.
pub const LOW_MEMORY: u8 = 0x81;

/// Version of a stored pairing ([`HostSink::load`]).
const VERSION: u8 = 1;
/// Its counter was written exactly.
const EXACT: u8 = 0x01;

const ZCL_CLUSTER_SPECIFIC: u8 = 0x01;
const ZCL_MANUFACTURER: u8 = 0x04;
const ZCL_TO_CLIENT: u8 = 0x08;
const ZCL_NO_DEFAULT_RESPONSE: u8 = 0x10;
const ZCL_DEFAULT_RESPONSE: u8 = 0x0B;
/// `RemoteSinkTableRequest.index`: by GPD ID.
const BY_GPD: u8 = 0xFF;

/// The GP endpoint the backend registers for the sink. `direct`: the NCP
/// hands over the GPDFs its radio hears (GP Target+, else GP Target).
pub fn endpoint(direct: bool) -> EndpointConfig {
    EndpointConfig {
        ep: GP_ENDPOINT,
        profile: GP_PROFILE_ID,
        device_id: if direct { 0x0062 } else { 0x0063 },
        version: 0,
        in_clusters: vec![GP_CLUSTER_ID],
        out_clusters: vec![GP_CLUSTER_ID],
    }
}

/// Whether `i` is the sink's: a Green Power command of a proxy to a sink.
/// Not what a device answers to a request of the engine (the attributes of
/// its Green Power cluster, a default response). Not by its destination
/// endpoint: Z-Stack names endpoint 1 for a groupcast.
pub fn is_gp(i: &ApsIndication) -> bool {
    let command = |fc: &u8| fc & 0x03 == ZCL_CLUSTER_SPECIFIC && fc & (ZCL_TO_CLIENT | ZCL_MANUFACTURER) == 0;
    i.profile == GP_PROFILE_ID
        && i.cluster == GP_CLUSTER_ID
        && i.src_ep == GP_ENDPOINT
        && i.payload.first().is_some_and(command)
}

/// The frame that asks the light (or its like) `r` names for its Sink
/// Table, with the ZCL sequence number `tsn`.
pub fn remote_request(r: &GpRequest, tsn: u8) -> Option<ApsRequest> {
    let GpRequest::RemoteSinkTableRequest { dst, index, gpd_id } = r else { return None };
    let ask = match *index {
        BY_GPD => SinkTableRequest::ByGpdId(convert::sink_gpd_id(gpd_id)),
        i => SinkTableRequest::ByIndex(i),
    };
    let mut b = [0; 16];
    let n = ask.encode(&mut b).ok()?;
    let mut zcl = vec![ZCL_CLUSTER_SPECIFIC | ZCL_NO_DEFAULT_RESPONSE, tsn, server_cmd::SINK_TABLE_REQUEST];
    zcl.extend(&b[..n]);
    Some(aps(ApsDst::Nwk(*dst), zcl))
}

/// What a frame for the GP endpoint that is not the sink's ([`is_gp`])
/// answers to a [`remote_request`]. `Some(None)`: it is another sink's
/// command to proxies, which may carry a GPD's key: nobody's here.
pub fn remote_answer(i: &ApsIndication) -> Option<Option<GpEvent>> {
    if i.profile != GP_PROFILE_ID || i.cluster != GP_CLUSTER_ID || i.src_ep != GP_ENDPOINT {
        return None;
    }
    let [fc, tsn, command_id, payload @ ..] = &i.payload[..] else { return None };
    let (src_nwk, zcl_tsn) = (i.src_nwk, *tsn);
    match (fc & 0x03 == ZCL_CLUSTER_SPECIFIC, *command_id) {
        (true, client_cmd::SINK_TABLE_RESPONSE) => Some(SinkTableResponse::decode(payload).ok().map(|r| {
            let records: Vec<_> = r.entries().map_while(Result::ok).map(|e| convert::record(&e)).collect();
            GpEvent::RemoteSinkTable {
                src_nwk,
                zcl_tsn,
                status: r.status,
                total: r.total,
                start_index: r.start_index,
                incomplete: records.len() < usize::from(r.count),
                records,
            }
        })),
        (true, _) => Some(None),
        // Its Default Response: there is no such table.
        (false, ZCL_DEFAULT_RESPONSE) if payload.first() == Some(&server_cmd::SINK_TABLE_REQUEST) => {
            let zcl_status = payload.get(1).copied().unwrap_or(zcl_status::UNSUP_COMMAND);
            let command_id = server_cmd::SINK_TABLE_REQUEST;
            Some(Some(GpEvent::RemoteStatus { src_nwk, zcl_tsn, command_id, zcl_status }))
        }
        _ => None,
    }
}

/// The network the sink works in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Network {
    /// PAN ID.
    pub pan_id: u16,
    /// Channel.
    pub channel: u8,
    /// The coordinator's IEEE address (wire order).
    pub ieee: [u8; 8],
    /// The NCP sends GPDFs in a GPD's receive window ([`Out::Gpdf`]).
    pub bidirectional: bool,
}

/// Fills a buffer with random bytes; leaves it as it is when it cannot.
pub type Random<'a> = &'a dyn Fn(&mut [u8]);

/// What the sink wants done, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Out {
    /// Send an APS frame. It may carry a GPD's key: not to be logged.
    Aps(ApsRequest),
    /// Send a GPDF in the GPD's receive window. As [`Out::Aps`].
    Gpdf(GpdfSend),
}

/// A pairing made or removed, to be stored before anything follows from it.
#[derive(Debug, PartialEq, Eq)]
pub struct Change {
    /// The GPD.
    pub gpd_id: hub_coord::gp::GpdId,
    /// The pairing to store (it holds the GPD's key: not to be logged), and
    /// what the hub may know of it; `None`: removed.
    pub part: Option<(Vec<u8>, GpSinkRecord)>,
    /// The payload of the Commissioning command, if the input brought it.
    pub payload: Option<Vec<u8>>,
}

/// Frames the sink took and why it dropped others.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    /// Accepted.
    pub accepted: u32,
    /// Dropped, by `SinkDrop` reason code - 1.
    pub dropped: [u32; 15],
    /// Not a frame the sink can read.
    pub malformed: u32,
}

/// What a frame tells besides the sink's outcome.
struct Meta {
    /// 1 direct, 2 GP Notification, 3 GP Commissioning Notification.
    origin: u8,
    gpd_id: GpdId,
    /// Command as received: for the commissioning commands only, which are
    /// not encrypted.
    command_id: u8,
    level: SecurityLevel,
    key_type: u8,
    counter: u32,
    rx_after_tx: bool,
    /// The forwarding proxy.
    proxy: u16,
    link: Option<GppGpdLink>,
    lqi: u8,
}

/// The one Commissioning Reply that waits for its GPD's next frame. There is
/// one at a time: EmberZNet holds a single GPDF, and a proxy that did not
/// get rid of its reply has none for the next GPD.
struct Waiting {
    gpd: GpdId,
    /// Since the first reply: more of them do not prolong it.
    until: u64,
    /// The coordinator's radio has it.
    radio: bool,
    /// A proxy has it.
    proxy: bool,
}

/// The sink. See the crate's documentation.
pub struct HostSink {
    sink: Box<Sink<SINK_ENTRIES, 4>>,
    aes: SoftwareAesProvider,
    net: Option<Network>,
    out: VecDeque<Out>,
    events: VecDeque<GpEvent>,
    /// The GPD of the input under way and its pairing before it.
    before: Option<(GpdId, Option<SinkEntry>)>,
    /// What there was to send before that input.
    mark: usize,
    /// The counters' stored form changed since [`Self::unsaved`] looked.
    dirty: bool,
    /// The stored form of each pairing, hashed.
    saved: Vec<(GpdId, u32)>,
    waiting: Option<Waiting>,
    /// When the window ends, if the proxies share it.
    proxies: Option<u64>,
    /// Their commissioning mode is closed: when it opens again.
    reopen: Option<u64>,
    /// Proxies that are being told the pairings, the next entry of the first
    /// one and when it goes out.
    telling: VecDeque<u16>,
    tell: (usize, u64),
    tsn: u8,
    stats: Stats,
}

impl HostSink {
    /// A sink that pairs GPDs to `group`; nothing is paired yet. Not
    /// inlined: the sink is built on the stack (4.5 KB) before it moves to
    /// the heap, and the caller runs the hub from its frame.
    #[inline(never)]
    pub fn new(group: u16) -> Self {
        Self {
            sink: Box::new(Sink::new(convert::sink_config(group))),
            aes: SoftwareAesProvider::new(),
            net: None,
            out: VecDeque::new(),
            events: VecDeque::new(),
            before: None,
            mark: 0,
            dirty: false,
            saved: Vec::new(),
            waiting: None,
            proxies: None,
            reopen: None,
            telling: VecDeque::new(),
            tell: (0, 0),
            tsn: 0,
            stats: Stats::default(),
        }
    }

    /// A stored pairing ([`Change::part`]). `false`: it cannot be read, or
    /// the sink holds [`SINK_ENTRIES`] already.
    pub fn load(&mut self, part: &[u8]) -> bool {
        let [VERSION, flags, entry @ ..] = part else { return false };
        let Ok((e, n)) = SinkEntry::decode(entry) else { return false };
        let gpd = e.gpd_id;
        if n != entry.len() || self.sink.restore(e.with_counter_exact(flags & EXACT != 0)).is_err() {
            return false;
        }
        self.sink.take_dirty();
        self.note_saved(gpd);
        true
    }

    /// The pairing of `gpd` as it is stored, if it is paired.
    pub fn part(&self, gpd: &hub_coord::gp::GpdId) -> Option<Vec<u8>> {
        encode(self.entry(&convert::sink_gpd_id(gpd))?)
    }

    /// The pairing the last input made or removed: to be stored now.
    pub fn change(&self) -> Option<Change> {
        self.events.iter().find_map(|e| match e {
            GpEvent::Commissioned { gpd_id, record, .. } => {
                let payload = self.events.iter().find_map(|e| match e {
                    GpEvent::Frame(f) if f.gpd_id == *gpd_id && f.command_id == cmd::COMMISSIONING => Some(f.payload.clone()),
                    _ => None,
                });
                let part = self.part(gpd_id).map(|p| (p, record.clone()));
                Some(Change { gpd_id: *gpd_id, part, payload })
            },
            GpEvent::Decommissioned { gpd_id } => Some(Change { gpd_id: *gpd_id, part: None, payload: None }),
            _ => None,
        })
    }

    /// Whether the store took [`Self::change`]. If not (`Err`: the reason of
    /// the failed commissioning), the pairing is as it was before and
    /// nothing else follows from the input.
    pub fn settle_change(&mut self, stored: Result<(), u8>) {
        let Some(c) = self.change() else { return };
        let gpd = convert::sink_gpd_id(&c.gpd_id);
        let Err(reason) = stored else {
            self.note_saved(gpd);
            return;
        };
        let mut at = 0;
        self.out.retain(|o| {
            at += 1;
            at <= self.mark || !matches!(o, Out::Aps(a) if a.payload.get(2) == Some(&client_cmd::PAIRING))
        });
        self.events.retain(|e| matches!(e, GpEvent::Commissioning { .. }));
        match self.before.take().filter(|(g, _)| g.matches(&gpd)) {
            Some((_, Some(e))) => drop(self.sink.reinstate(e)),
            _ => drop(self.sink.remove_quietly(&gpd)),
        }
        while self.sink.take_event().is_some() {}
        self.dirty |= self.sink.take_dirty();
        if c.part.is_some() {
            self.events.push_back(GpEvent::CommissioningFailed { gpd_id: c.gpd_id, reason });
        }
    }

    /// Pairings whose stored form is not the store's yet: a frame counter
    /// went on. Stored after what the frame did, so that a slow or failing
    /// store does not hold up a press. They count as stored then: the owner
    /// sees to those the store does not take.
    pub fn unsaved(&mut self) -> Vec<(hub_coord::gp::GpdId, Vec<u8>)> {
        if !std::mem::take(&mut self.dirty) {
            return Vec::new();
        }
        let mut unsaved = Vec::new();
        self.saved.retain(|(g, _)| self.sink.entries().iter().any(|e| e.gpd_id.matches(g)));
        for e in self.sink.entries() {
            let Some(part) = encode(e) else { continue };
            let h = hash(&part);
            match self.saved.iter_mut().find(|(g, _)| g.matches(&e.gpd_id)) {
                Some((_, known)) if *known == h => continue,
                Some((_, known)) => *known = h,
                None => self.saved.push((e.gpd_id, h)),
            }
            unsaved.push((convert::gpd_id(&e.gpd_id), part));
        }
        unsaved
    }

    fn note_saved(&mut self, gpd: GpdId) {
        self.saved.retain(|(g, _)| !g.matches(&gpd));
        if let Some(part) = self.entry(&gpd).and_then(encode) {
            self.saved.push((gpd, hash(&part)));
        }
    }

    /// The hub has dropped the device: so is its pairing, without a word on
    /// the network.
    pub fn forget(&mut self, gpd: &hub_coord::gp::GpdId) {
        self.sink.remove_quietly(&convert::sink_gpd_id(gpd));
        while self.sink.take_event().is_some() {}
        self.dirty |= self.sink.take_dirty();
    }

    /// The network's records are gone: so is every pairing, a commissioning
    /// under way and the window. The proxies are told to close theirs.
    pub fn clear(&mut self, now_ms: u64) {
        let gpd = self.waiting.as_ref().map(|w| w.gpd);
        if let Some(gpd) = gpd {
            self.cancel(gpd);
        }
        self.sink.exit_commissioning();
        while let Some(tx) = self.net.and_then(|_| self.sink.poll(now_ms as u32)) {
            self.transmit(tx, now_ms);
        }
        self.events.clear();
        self.take_events();
        self.sink.clear();
        self.sink.take_dirty();
        (self.before, self.dirty, self.proxies, self.reopen) = (None, false, None, None);
        self.saved.clear();
        self.telling.clear();
    }

    /// Nothing is paired, no window is open and nothing waits to be taken:
    /// the sink is not needed.
    pub fn idle(&self) -> bool {
        self.paired() == 0
            && !self.sink.in_commissioning_mode()
            && self.waiting.is_none()
            && self.out.is_empty()
            && self.events.is_empty()
    }

    /// Tells all proxies the pairings once, by broadcasts: they may have
    /// missed one when the hub or its radio stopped right after a
    /// commissioning.
    pub fn tell_all(&mut self, now_ms: u64) {
        self.tell_to(PROXIES, now_ms);
    }

    /// Tells the proxy of the router `nwk` the pairings, one GP Pairing
    /// every [`TELL_MS`] after a pause for its joining. Known pairings do
    /// not change there.
    pub fn new_proxy(&mut self, nwk: u16, now_ms: u64) {
        if nwk != OWN && nwk < 0xFFF8 {
            self.tell_to(nwk, now_ms);
        }
    }

    fn tell_to(&mut self, nwk: u16, now_ms: u64) {
        if self.paired() == 0 || self.telling.contains(&nwk) {
            return;
        }
        if self.telling.is_empty() {
            self.tell = (0, now_ms + TELL_AFTER_MS);
        }
        self.telling.push_back(nwk);
    }

    fn tell_proxy(&mut self, now_ms: u64) {
        let (at, due) = self.tell;
        let Some(&nwk) = self.telling.front() else { return };
        if now_ms < due || self.net.is_none() {
            return;
        }
        self.tell = (at + 1, now_ms + if nwk == PROXIES { TELL_ALL_MS } else { TELL_MS });
        let Some(e) = self.sink.entries().get(at) else {
            self.telling.pop_front();
            self.tell.0 = 0;
            return;
        };
        let mut b = [0u8; 80];
        let p = convert::pairing(e, OWN, self.net.map_or([0; 8], |n| n.ieee));
        let Ok(n) = p.encode(&mut b) else { return };
        self.command(ApsDst::Nwk(nwk), None, client_cmd::PAIRING, &b[..n]);
    }

    /// The network the pairings belong to; `None` while it is not up or not
    /// known to be theirs: the sink takes no frame then.
    pub fn set_network(&mut self, net: Option<Network>) {
        if let Some(n) = net {
            self.sink.set_own_address(OWN, n.ieee, n.pan_id);
            self.sink.set_operational_channel(n.channel);
            self.sink.set_direct_bidirectional(n.bidirectional);
        }
        self.net = net;
    }

    /// Whether the GPD is paired here.
    pub fn has(&self, gpd: &hub_coord::gp::GpdId) -> bool {
        self.entry(&convert::sink_gpd_id(gpd)).is_some()
    }

    /// What the hub may know of the pairing of `gpd`, with its live counter.
    pub fn record(&self, gpd: &hub_coord::gp::GpdId) -> Option<GpSinkRecord> {
        self.entry(&convert::sink_gpd_id(gpd)).map(convert::record)
    }

    /// Paired GPDs.
    pub fn paired(&self) -> usize {
        self.sink.entries().len()
    }

    /// Frame counters for diagnostics.
    pub fn stats(&self) -> Stats {
        self.stats
    }

    fn entry(&self, gpd: &GpdId) -> Option<&SinkEntry> {
        self.sink.entries().iter().find(|e| e.gpd_id.matches(gpd))
    }

    fn next_tsn(&mut self) -> u8 {
        self.tsn = self.tsn.wrapping_add(1);
        self.tsn
    }

    /// Carries out `r`. `random` makes the key for GPDs that ask for one.
    pub fn request(&mut self, r: &GpRequest, random: Random<'_>, now_ms: u64) -> Result<(), CoordError> {
        if self.net.is_none() {
            return Err(CoordError::described(
                CoordError::LinkDown,
                "the Green Power sink waits for the network",
            ));
        }
        self.poll(now_ms);
        match r {
            GpRequest::SinkConfig { security_level, .. } => self.set_security_level(*security_level),
            GpRequest::SinkCommissioning { action: 0, .. } => self.sink.exit_commissioning(),
            GpRequest::SinkCommissioning { flags, window_s, .. } => {
                // Each GPD gets a key of its own, derived from this one,
                // which lives as long as the window: nothing to keep.
                let mut k = [0; 16];
                random(&mut k);
                let kind = if k == [0; 16] { KeyType::NoKey } else { KeyType::DerivedIndividualKey };
                self.sink.set_shared_key(kind, k);
                let mut c = *self.sink.config();
                if *window_s != 0 {
                    c.commissioning_window_s = *window_s;
                }
                c.exit_mode &= !exit_mode_attr::ON_FIRST_PAIRING;
                if flags & 0x02 != 0 {
                    c.exit_mode |= exit_mode_attr::ON_FIRST_PAIRING;
                }
                self.sink.set_config(c);
                self.sink
                    .enter_commissioning(now_ms as u32, flags & 0x01 != 0)
                    .map_err(|_| CoordError::Busy)?;
                let until = now_ms + u64::from(c.commissioning_window_s) * 1000;
                self.proxies = (flags & 0x01 != 0).then_some(until);
                self.reopen = None;
            }
            // The owner has deleted its record: this cannot fail. It may be
            // not paired here (a GPD of an earlier sink).
            GpRequest::SinkRemove { gpd_id, flags } => {
                let gpd = convert::sink_gpd_id(gpd_id);
                if flags & 0x01 != 0 {
                    self.sink.remove(&gpd);
                } else {
                    self.sink.remove_quietly(&gpd);
                }
            }
            _ => return Err(CoordError::Unsupported),
        }
        self.poll(now_ms);
        Ok(())
    }

    /// Policy for new pairings (`gpsSecurityLevel`).
    pub fn set_security_level(&mut self, security_level: u8) {
        self.sink.set_config(SinkConfig { security_level, ..*self.sink.config() });
    }

    /// A commissioning frame of `gpd` comes. `false`: another GPD's reply waits, and
    /// this one asks for one (`rx_after_tx`) too.
    fn admit(&mut self, gpd: GpdId, rx_after_tx: bool) -> bool {
        let other = |w: &Waiting| w.gpd != GpdId::SrcId(0) && !w.gpd.matches(&gpd);
        if rx_after_tx && gpd != GpdId::SrcId(0) && self.waiting.as_ref().is_some_and(other) {
            debug!("gp: {} waits: another device is being answered", convert::gpd_id(&gpd));
            return false;
        }
        true
    }

    /// The one two-way commissioning at a time is that of `gpd` from the
    /// moment the sink has taken it up: its reply may go out later (a proxy
    /// is elected first).
    fn reserve(&mut self, gpd: GpdId, rx_after_tx: bool, now_ms: u64) {
        if rx_after_tx && self.waiting.is_none() && self.sink.is_pending(&gpd) {
            self.waiting = Some(Waiting { gpd, until: now_ms + REPLY_LIFETIME_MS, radio: false, proxy: false });
        }
    }

    /// Ends the commissioning of `gpd` under way, and takes back the reply
    /// that waits for it. A pairing it has stays.
    fn cancel(&mut self, gpd: GpdId) {
        self.sink.cancel_commissioning(&gpd);
        if self.waiting.take_if(|w| w.gpd == gpd).is_some_and(|w| w.radio) {
            self.take_back(convert::gpd_id(&gpd));
        }
    }

    /// The pairing of `gpd` before an input of it, whatever that is: a
    /// removal is not always told by what can be read of the frame. In case
    /// what it leads to cannot be stored.
    fn remember(&mut self, gpd: GpdId) {
        self.before = Some((gpd, self.entry(&gpd).cloned()));
        self.mark = self.out.len();
    }

    /// A frame for the GP endpoint ([`is_gp`]).
    pub fn indication(&mut self, i: &ApsIndication, now_ms: u64) {
        if self.net.is_none() || i.src_nwk == OWN || !is_gp(i) {
            return;
        }
        self.poll(now_ms);
        let [fc, tsn, command_id, payload @ ..] = &i.payload[..] else {
            self.stats.malformed += 1;
            return;
        };
        let unicast = i.group.is_none() && !i.broadcast;
        let c = ServerCommand { src_nwk: i.src_nwk, unicast, tsn: *tsn, command_id: *command_id, payload };
        let status = self.server_command(&c, i.lqi, now_ms);
        if unicast && status != zcl_status::SUCCESS && fc & ZCL_NO_DEFAULT_RESPONSE == 0 {
            let fc = ZCL_TO_CLIENT | ZCL_NO_DEFAULT_RESPONSE;
            let zcl = vec![fc, *tsn, ZCL_DEFAULT_RESPONSE, *command_id, status];
            self.aps(ApsDst::Nwk(i.src_nwk), zcl);
        }
        self.poll(now_ms);
    }

    /// The sink's part of a client command; its ZCL status.
    #[inline(never)]
    fn server_command(&mut self, c: &ServerCommand<'_>, lqi: u8, now_ms: u64) -> u8 {
        let mut two_way = None;
        match c.command_id {
            server_cmd::SINK_TABLE_REQUEST | server_cmd::PAIRING_SEARCH => {}
            server_cmd::NOTIFICATION => {
                if let Ok(n) = Notification::decode(c.payload) {
                    self.remember(n.gpd_id);
                }
            }
            server_cmd::COMMISSIONING_NOTIFICATION => {
                if let Ok(n) = CommissioningNotification::decode(c.payload) {
                    if !self.admit(n.gpd_id, n.rx_after_tx) {
                        return zcl_status::SUCCESS;
                    }
                    self.remember(n.gpd_id);
                    two_way = n.rx_after_tx.then_some(n.gpd_id);
                }
            }
            // Only the hub opens its window or changes a pairing.
            _ => return zcl_status::UNSUP_COMMAND,
        }
        let (status, outcome) = match self.sink.on_server_command(&mut self.aes, c, now_ms as u32) {
            Ok(r) => r,
            Err(zigbee_gp::Error::Unsupported) => return zcl_status::UNSUP_COMMAND,
            Err(_) => {
                self.stats.malformed += 1;
                return zcl_status::INVALID_FIELD;
            }
        };
        if let Some(gpd) = two_way {
            self.reserve(gpd, true, now_ms);
        }
        let Some(outcome) = outcome else { return status };
        let proxy = |p: ProxyInfo| match p {
            ProxyInfo::Link { gpp_short, link } => (gpp_short, Some(link)),
            ProxyInfo::Distance { gpp_short, .. } => (gpp_short, None),
            ProxyInfo::None => (c.src_nwk, None),
        };
        let (meta, raw) = match c.command_id {
            server_cmd::NOTIFICATION => {
                let Ok(n) = Notification::decode(c.payload) else { return status };
                let (proxy, link) = proxy(n.proxy_info);
                let meta = Meta {
                    origin: 2,
                    gpd_id: n.gpd_id,
                    command_id: n.command_id,
                    level: n.security_level,
                    key_type: n.key_type as u8,
                    counter: n.frame_counter,
                    rx_after_tx: n.rx_after_tx,
                    proxy,
                    link,
                    lqi,
                };
                (meta, n.payload)
            }
            _ => {
                let Ok(n) = CommissioningNotification::decode(c.payload) else { return status };
                let (proxy, link) = proxy(n.proxy_info);
                let meta = Meta {
                    origin: 3,
                    gpd_id: n.gpd_id,
                    command_id: n.command_id,
                    level: n.security_level,
                    key_type: n.key_type as u8,
                    counter: n.frame_counter,
                    rx_after_tx: n.rx_after_tx,
                    proxy,
                    link,
                    lqi,
                };
                (meta, n.payload.filter(|_| n.security_failed.is_none()))
            }
        };
        self.report(&meta, outcome, raw);
        status
    }

    /// A GPDF the NCP's radio heard.
    pub fn gpdf(&mut self, f: &DirectGpdf, now_ms: u64) {
        if self.net.is_none() {
            return;
        }
        self.poll(now_ms);
        let level = SecurityLevel::from_bits(f.security_level);
        let gpd_id = convert::sink_gpd_id(&f.gpd_id);
        let commissioning = cmd::is_commissioning(f.command_id);
        if commissioning && !self.admit(gpd_id, f.rx_after_tx) {
            return;
        }
        self.remember(gpd_id);
        let meta = Meta {
            origin: 1,
            gpd_id,
            command_id: f.command_id,
            level,
            key_type: match (level.is_protected(), f.individual_key) {
                (false, _) => KeyType::NoKey,
                // The frame tells the kind only, the pairing the type.
                (true, individual) => match self.entry(&gpd_id).map(|e| e.key_type) {
                    Some(t) if t.is_individual() == individual => t,
                    _ if individual => KeyType::IndividualKey,
                    _ => KeyType::GpdGroupKey,
                },
            } as u8,
            counter: if level.is_protected() { f.frame_counter } else { f.mac_seq.into() },
            rx_after_tx: f.rx_after_tx,
            proxy: 0xFFFF,
            link: Some(GppGpdLink(f.link)),
            lqi: f.lqi,
        };
        let outcome = if level.is_protected() && f.opened {
            self.opened(f, &meta, commissioning, now_ms)
        } else {
            self.sealed(f, level, now_ms)
        };
        let Some(outcome) = outcome else {
            self.stats.malformed += 1;
            return;
        };
        self.reserve(gpd_id, f.rx_after_tx, now_ms);
        let readable = commissioning && (!level.is_protected() || f.opened);
        self.report(&meta, outcome, readable.then_some(&f.payload));
        self.poll(now_ms);
    }

    /// The frame as it was on air, for the sink to verify.
    #[inline(never)]
    fn sealed(&mut self, f: &DirectGpdf, level: SecurityLevel, now_ms: u64) -> Option<SinkOutcome> {
        let mut b = Vec::with_capacity(16 + f.payload.len());
        // A Channel Request comes in a Maintenance frame without a GPD ID.
        let maintenance = matches!(f.gpd_id, hub_coord::gp::GpdId::SrcId(0));
        let fc = GP_PROTOCOL_VERSION << 2 | u8::from(maintenance) | u8::from(f.auto_commissioning) << 6;
        let ieee = match f.gpd_id {
            _ if maintenance => {
                b.push(fc);
                None
            }
            id => {
                let app = u8::from(id.src_id().is_none()) << 1;
                // EmberZNet does not say whether a plain frame had the
                // extended field: it matters to the MIC only, and a
                // protected frame always has it.
                b.push(fc | 0x80);
                b.push(app | f.security_level << 3 | u8::from(f.individual_key) << 5 | u8::from(f.rx_after_tx) << 6);
                match id {
                    hub_coord::gp::GpdId::SrcId(s) => {
                        b.extend(s.to_le_bytes());
                        None
                    }
                    hub_coord::gp::GpdId::Ieee { ieee, endpoint } => {
                        b.push(endpoint);
                        Some(ieee.to_le_bytes())
                    }
                }
            }
        };
        if level.is_protected() {
            b.extend(f.frame_counter.to_le_bytes());
        }
        b.push(f.command_id);
        b.extend(&f.payload);
        if level.is_protected() {
            b.extend(f.mic);
        }
        let g = parse(&b, f.mac_seq, ieee).ok()?;
        Some(self.sink.on_gpdf(&mut self.aes, &g, now_ms as u32))
    }

    /// A frame the NCP verified and decrypted with its own table's key: as
    /// trustworthy as one a proxy verified, and handled as such.
    #[inline(never)]
    fn opened(&mut self, f: &DirectGpdf, m: &Meta, commissioning: bool, now_ms: u64) -> Option<SinkOutcome> {
        let key_type = KeyType::from_bits(m.key_type).ok()?;
        let proxy_info = ProxyInfo::Link { gpp_short: OWN, link: GppGpdLink(f.link) };
        let bidirectional_cap = self.net.is_some_and(|n| n.bidirectional);
        let payload = Some(&f.payload[..]);
        let mut b = [0u8; 160];
        let (command_id, n) = if commissioning {
            let n = CommissioningNotification {
                gpd_id: m.gpd_id,
                rx_after_tx: f.rx_after_tx,
                security_level: m.level,
                key_type,
                security_failed: None,
                bidirectional_cap,
                frame_counter: f.frame_counter,
                command_id: f.command_id,
                payload,
                proxy_info,
            };
            (server_cmd::COMMISSIONING_NOTIFICATION, n.encode(&mut b))
        } else {
            let n = Notification {
                gpd_id: m.gpd_id,
                also_unicast: false,
                also_derived_group: false,
                also_commissioned_group: false,
                security_level: m.level,
                key_type,
                rx_after_tx: f.rx_after_tx,
                tx_queue_full: false,
                bidirectional_cap,
                frame_counter: f.frame_counter,
                command_id: f.command_id,
                payload,
                proxy_info,
            };
            (server_cmd::NOTIFICATION, n.encode(&mut b))
        };
        let c = ServerCommand { src_nwk: OWN, unicast: false, tsn: 0, command_id, payload: &b[..n.ok()?] };
        self.sink.on_server_command(&mut self.aes, &c, now_ms as u32).ok()?.1
    }

    /// `EVT_GP_FRAME` and the sink's events of one frame. `raw`: the
    /// payload of a commissioning command, as received.
    #[inline(never)]
    fn report(&mut self, m: &Meta, outcome: SinkOutcome, raw: Option<&[u8]>) {
        let id = convert::gpd_id(&m.gpd_id);
        let result = match (convert::result(outcome), outcome) {
            (Some(r), _) => r,
            (None, SinkOutcome::Dropped(d)) => {
                let reason = convert::drop_reason(d);
                self.stats.dropped[usize::from(reason) - 1] += 1;
                debug!("gp: frame of {id} from 0x{:04X} dropped: {d:?}", m.proxy);
                return self.take_events();
            }
            (None, _) => return,
        };
        self.stats.accepted += 1;
        let frame = |device_id, command_id, payload| {
            GpEvent::Frame(GpFrame {
                origin: m.origin,
                result,
                gpd_id: id,
                device_id,
                command_id,
                frame_counter: m.counter,
                security_level: m.level as u8,
                key_type: m.key_type,
                flags: u8::from(m.rx_after_tx) | u8::from(m.level == SecurityLevel::Encrypted) << 1,
                proxy_nwk: m.proxy,
                gpp_gpd_link: m.link.map_or(0, |l| l.0),
                rssi: m.link.map_or(ApsIndication::RSSI_UNKNOWN, |l| l.rssi_dbm() as i8),
                lqi: m.lqi,
                payload,
            })
        };
        if outcome == SinkOutcome::PassedThrough {
            while let Some(e) = self.sink.take_event() {
                let ev = match e {
                    SinkEvent::GpdCommand { device_id, command_id, payload, .. } => {
                        frame(device_id, command_id, payload.to_vec())
                    }
                    e => match self.event(e) {
                        Some(e) => e,
                        None => continue,
                    },
                };
                self.events.push_back(ev);
            }
            return;
        }
        // The payload first: the engine reads the device's identity from it.
        if cmd::is_commissioning(m.command_id) {
            let device_id = self.entry(&m.gpd_id).map_or(0xFF, |e| e.device_id);
            self.events.push_back(frame(device_id, m.command_id, raw.unwrap_or_default().to_vec()));
        }
        self.take_events();
    }

    fn take_events(&mut self) {
        while let Some(e) = self.sink.take_event() {
            let e = self.event(e);
            self.events.extend(e);
        }
    }

    fn event(&self, e: SinkEvent) -> Option<GpEvent> {
        Some(match e {
            SinkEvent::CommissioningEntered { window_s, .. } => {
                GpEvent::Commissioning { state: 1, window_s: window_s.unwrap_or(0xFFFF), exit_reason: 0 }
            }
            SinkEvent::CommissioningLeft(reason) => commissioning_left(reason),
            SinkEvent::Commissioned { gpd_id, device_id } => {
                let e = self.entry(&gpd_id)?;
                GpEvent::Commissioned {
                    gpd_id: convert::gpd_id(&gpd_id),
                    device_id,
                    flags: u8::from(e.rx_on_cap) | u8::from(e.key.is_some()) << 1,
                    record: convert::record(e),
                }
            }
            SinkEvent::CommissioningFailed { gpd_id, reason } => GpEvent::CommissioningFailed {
                gpd_id: convert::gpd_id(&gpd_id),
                reason: convert::drop_reason(reason),
            },
            SinkEvent::Decommissioned { gpd_id } => GpEvent::Decommissioned { gpd_id: convert::gpd_id(&gpd_id) },
            // The engine has no use for the descriptors yet.
            SinkEvent::GpdCommand { .. } | SinkEvent::ApplicationDescription(_) => return None,
        })
    }

    /// The sink's timers, frames and events until nothing is due. Every
    /// input runs it first: a window that has ended takes no pairing.
    pub fn poll(&mut self, now_ms: u64) {
        if self.net.is_some() {
            while let Some(tx) = self.sink.poll(now_ms as u32) {
                self.transmit(tx, now_ms);
            }
        }
        self.end_waiting(now_ms);
        self.tell_proxy(now_ms);
        // The backend's one group is the owner's to join.
        while self.sink.take_group_change().is_some() {}
        self.take_events();
        self.dirty |= self.sink.take_dirty();
    }

    /// A commissioning that has ended (done, the device removed, the window
    /// closed) or took too long leaves no reply behind. A Channel
    /// Configuration belongs to no device yet.
    fn end_waiting(&mut self, now_ms: u64) {
        let over = |w: &&Waiting| {
            now_ms >= w.until || (w.gpd != GpdId::SrcId(0) && !self.sink.is_pending(&w.gpd))
        };
        let ended = self.waiting.as_ref().filter(over).map(|w| (w.gpd, w.proxy));
        if let Some((gpd, _)) = ended {
            self.cancel(gpd);
        }
        self.refresh_proxies(ended.is_some_and(|(_, proxy)| proxy), now_ms);
    }

    /// A proxy that answered a two-way GPD can keep the reply it did not get
    /// rid of and has then none for the next GPD: leaving the commissioning
    /// mode clears it. So once a reply has `ended`, the mode is closed and
    /// opened again for the rest of the window.
    fn refresh_proxies(&mut self, ended: bool, now_ms: u64) {
        let Some(until) = self.proxies else { return };
        if !self.sink.in_commissioning_mode() {
            (self.proxies, self.reopen) = (None, None);
            return;
        }
        let enter = match self.reopen {
            Some(at) if now_ms >= at => true,
            None if ended => false,
            _ => return,
        };
        self.reopen = (!enter).then_some(now_ms + REOPEN_MS);
        let left = until.saturating_sub(now_ms).div_ceil(1000);
        let explicit = self.sink.config().exit_mode & exit_mode_attr::ON_PROXY_COMMISSIONING_MODE_EXIT != 0;
        let mode = ProxyCommissioningMode {
            enter,
            exit_mode: if explicit { exit_mode::ON_EXPLICIT_EXIT } else { 0 },
            window_s: enter.then_some(left as u16),
            channel: None,
            unicast: false,
        };
        let mut b = [0; 4];
        let Ok(n) = mode.encode(&mut b) else { return };
        self.command(ApsDst::Nwk(PROXIES), None, client_cmd::PROXY_COMMISSIONING_MODE, &b[..n]);
    }

    #[inline(never)]
    fn transmit(&mut self, tx: SinkTx, now_ms: u64) {
        let TxFrame::GpCommand { command_id, payload } = &tx.tx.frame else {
            // A Device_annce for the GPD's alias has to come from that
            // alias, which these NCPs do not send.
            return;
        };
        if *command_id == client_cmd::RESPONSE {
            self.own_response(payload, now_ms);
        }
        let dst = match tx.tx.dest {
            DestAddr::Group(g) => ApsDst::Group(g),
            DestAddr::Broadcast(n) | DestAddr::Unicast { nwk: n, .. } => ApsDst::Nwk(n),
        };
        self.command(dst, tx.tsn, *command_id, payload);
    }

    /// Sends a GP command to clients (proxies).
    fn command(&mut self, dst: ApsDst, tsn: Option<u8>, command_id: u8, payload: &[u8]) {
        let tsn = tsn.unwrap_or_else(|| self.next_tsn());
        let mut zcl = Vec::with_capacity(3 + payload.len());
        zcl.extend([ZCL_CLUSTER_SPECIFIC | ZCL_TO_CLIENT | ZCL_NO_DEFAULT_RESPONSE, tsn, command_id]);
        zcl.extend(payload);
        self.aps(dst, zcl);
    }

    /// A GP Response that names the coordinator: its own radio answers the
    /// GPD. The broadcast goes out as well, for the proxies to drop what
    /// they hold for it. One that names a proxy takes back the coordinator's
    /// earlier reply: the GPD would get two.
    fn own_response(&mut self, payload: &[u8], now_ms: u64) {
        let (Ok(r), Some(net)) = (Response::decode(payload), self.net) else { return };
        let gpd_id = convert::gpd_id(&r.gpd_id);
        // The first reply's time counts for all of them.
        let before = self.waiting.take().filter(|w| w.gpd.matches(&r.gpd_id));
        let mut w = before.unwrap_or(Waiting {
            gpd: r.gpd_id,
            until: now_ms + REPLY_LIFETIME_MS,
            radio: false,
            proxy: false,
        });
        if r.temp_master_short != OWN {
            if std::mem::take(&mut w.radio) {
                self.take_back(gpd_id);
            }
            w.proxy = true;
            self.waiting = Some(w);
            return;
        }
        w.radio |= net.bidirectional && r.tx_channel() == net.channel;
        let until = w.until;
        let kept = w.radio || w.proxy || self.sink.is_pending(&w.gpd);
        self.waiting = kept.then_some(w);
        if !net.bidirectional {
            return;
        }
        if r.tx_channel() != net.channel {
            debug!("gp: a device listens on channel {}: the coordinator stays on {}", r.tx_channel(), net.channel);
            return;
        }
        self.out.push_back(Out::Gpdf(GpdfSend {
            gpd_id,
            command_id: r.command_id,
            payload: r.payload.to_vec(),
            until: Some(Instant::now() + Duration::from_millis(until.saturating_sub(now_ms))),
        }));
    }

    fn take_back(&mut self, gpd_id: hub_coord::gp::GpdId) {
        let command_id = cmd::COMMISSIONING_REPLY;
        self.out.push_back(Out::Gpdf(GpdfSend { gpd_id, command_id, payload: Vec::new(), until: None }));
    }

    fn aps(&mut self, dst: ApsDst, payload: Vec<u8>) {
        self.out.push_back(Out::Aps(aps(dst, payload)));
    }

    /// The next thing to do.
    pub fn take_out(&mut self) -> Option<Out> {
        self.out.pop_front()
    }

    /// The next event for the engine.
    pub fn take_event(&mut self) -> Option<GpEvent> {
        self.events.pop_front()
    }

    /// When [`Self::poll`] is due next (the clock of `now_ms`).
    pub fn next_due(&self, now_ms: u64) -> Option<u64> {
        if !self.out.is_empty() || !self.events.is_empty() {
            return Some(now_ms);
        }
        self.net?;
        if self.sink.has_tx() {
            return Some(now_ms);
        }
        let sink = self.sink.next_deadline().map(|d| {
            let left = d.wrapping_sub(now_ms as u32);
            now_ms + if left < 0x8000_0000 { u64::from(left) } else { 0 }
        });
        let waiting = self.waiting.as_ref().map(|w| w.until);
        let tell = self.telling.front().map(|_| self.tell.1);
        sink.into_iter().chain(waiting).chain(tell).chain(self.reopen).min()
    }

    /// The process ends: [`Self::unsaved`] gives every counter as it is, so
    /// that no press after the start is taken for a replay.
    pub fn settle(&mut self) {
        self.sink.settle_all();
        self.dirty = true;
    }
}

/// A frame from the GP endpoint to that of `dst`.
fn aps(dst: ApsDst, payload: Vec<u8>) -> ApsRequest {
    let ack = matches!(dst, ApsDst::Nwk(n) if n < 0xFFF8);
    ApsRequest {
        dst,
        dst_ep: GP_ENDPOINT,
        src_ep: GP_ENDPOINT,
        profile: GP_PROFILE_ID,
        cluster: GP_CLUSTER_ID,
        payload,
        options: TxOptions { ack, ..TxOptions::default() },
    }
}

/// The stored form of `e`: version, flags, the Sink Table entry. Its frame
/// counter is the one the sink last asked to be stored, not the live one
/// (an unsecured GPD's MAC sequence number is not kept).
fn encode(e: &SinkEntry) -> Option<Vec<u8>> {
    let mut v = vec![0; 2 + MAX_SINK_ENTRY_ENCODED_LEN];
    v[0] = VERSION;
    v[1] = u8::from(e.counter_exact()) * EXACT;
    let n = if e.security_level.is_protected() {
        e.encode_stored(&mut v[2..])
    } else {
        let mut e = e.clone();
        e.frame_counter = 0;
        e.encode(&mut v[2..])
    }
    .ok()?;
    v.truncate(2 + n);
    Some(v)
}

/// FNV-1a.
fn hash(b: &[u8]) -> u32 {
    b.iter().fold(0x811C_9DC5, |h, x| (h ^ u32::from(*x)).wrapping_mul(0x0100_0193))
}

fn commissioning_left(reason: SinkCommissioningExit) -> GpEvent {
    let exit_reason = match reason {
        SinkCommissioningExit::Explicit => 1,
        SinkCommissioningExit::FirstPairing => 2,
        SinkCommissioningExit::Timeout => 3,
    };
    GpEvent::Commissioning { state: 0, window_s: 0xFFFF, exit_reason }
}
