//! The Green Power sink on the hub, for coordinators whose NCP has none
//! (EmberZNet, Z-Stack): zigbee-gp's [`Sink`] as the zigbee-rs NCP runs it,
//! behind the same [`GpRequest`]s and [`GpEvent`]s (`docs/green-power.md`).
//!
//! [`HostSink`] does no I/O. Its owner feeds it the frames for the GP
//! endpoint ([`HostSink::indication`]) and the GPDFs the NCP's radio heard
//! ([`HostSink::gpdf`]), calls [`HostSink::poll`] after each and when
//! [`HostSink::next_due`] has passed, and carries out what
//! [`HostSink::take_out`] asks for before it does the slow part, writing
//! the records ([`HostSink::save`]).
//!
//! It pairs and answers nothing before [`HostSink::attach`]: only once the
//! network is known to be the one the records belong to.

mod convert;
pub mod mirror;
mod remote;
mod store;
#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::io;

use hub_coord::gp::{DirectGpdf, GpFrame, GpdfSend, GpRequest};
use hub_coord::{ApsDst, ApsIndication, ApsRequest, CoordError, EndpointConfig, GpEvent, TxOptions};
use hub_store::Kv;
use log::{debug, info, warn};
use zigbee_crypto::SoftwareAesProvider;
use zigbee_gp::cluster::{
    CommissioningNotification, GppGpdLink, Notification, ProxyCommissioningMode, ProxyInfo, Response, client_cmd,
    exit_mode, server_cmd,
};
use zigbee_gp::frame::{GP_PROTOCOL_VERSION, parse};
use zigbee_gp::proxy::{DestAddr, GroupChange, TxFrame};
use zigbee_gp::sink::{
    ServerCommand, Sink, SinkCommissioningExit, SinkEntry, SinkEvent, SinkOutcome, SinkTx,
    exit_mode_attr, zcl_status,
};
use zigbee_gp::types::{CommunicationMode, GpdId, KeyType, SecurityLevel, cmd};
use zigbee_gp::{GP_CLUSTER_ID, GP_ENDPOINT, GP_PROFILE_ID};

pub use store::{ENTRIES, SHARED_KEY};

/// GPDs the sink pairs with, as the zigbee-rs NCP's.
pub const SINK_ENTRIES: usize = 16;
/// The coordinator's short address.
const OWN: u16 = 0x0000;
/// The broadcast address of the proxies (all that receive when idle).
const PROXIES: u16 = 0xFFFD;
/// A Commissioning Reply waits this long for the GPD's next frame: a switch sends that at the user's next press.
const REPLY_LIFETIME_MS: u16 = 30_000;
/// Before a new proxy is told the pairings: its joining goes first.
const TELL_AFTER_MS: u64 = 10_000;
/// Between two of them.
const TELL_MS: u64 = 500;

/// GPDs remembered to have a reply in the NCP.
const MAX_REPLYING: usize = 4;
/// How long the proxies' commissioning mode stays closed before it opens
/// again ([`ProxyWindow`]). Of the proxies tried, some missed 0.7 s.
const REOPEN_MS: u64 = 1_000;

const ZCL_CLUSTER_SPECIFIC: u8 = 0x01;
const ZCL_MANUFACTURER: u8 = 0x04;
const ZCL_TO_CLIENT: u8 = 0x08;
const ZCL_NO_DEFAULT_RESPONSE: u8 = 0x10;
const ZCL_DEFAULT_RESPONSE: u8 = 0x0B;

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

/// Whether `i` is for the GP endpoint. Not by its destination endpoint:
/// Z-Stack names endpoint 1 for a groupcast.
pub fn is_gp(i: &ApsIndication) -> bool {
    i.profile == GP_PROFILE_ID && i.cluster == GP_CLUSTER_ID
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
    /// Join or leave a group on the GP endpoint.
    Group {
        /// Group.
        group: u16,
        /// Join.
        add: bool,
    },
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

/// The commissioning window the proxies share. A proxy that answered a
/// two-way GPD can keep the reply it did not get rid of and has then none
/// for the next GPD: leaving the commissioning mode clears it. So once
/// their commissionings have ended, or nothing came of them, the mode is closed and opened again for
/// the rest of the window.
#[derive(Default)]
struct ProxyWindow {
    /// When the window ends (the hub opened it, with the proxies).
    until: Option<u64>,
    /// GPDs a proxy has been given a reply for, and how long it waits.
    answered: Vec<(GpdId, u64)>,
    /// Closed now: when it opens again.
    reopen: Option<u64>,
}

/// The sink. See the crate's documentation.
pub struct HostSink {
    sink: Box<Sink<SINK_ENTRIES, 4>>,
    aes: SoftwareAesProvider,
    net: Option<Network>,
    attached: bool,
    /// Pre-commissioned group of new pairings, always joined.
    group: u16,
    /// Stored records that could not be read: kept.
    unread: Vec<String>,
    dirty: bool,
    out: VecDeque<Out>,
    events: VecDeque<GpEvent>,
    /// GPDs whose reply waits in the NCP ([`Out::Gpdf`]) and until when,
    /// oldest first.
    replying: VecDeque<(GpdId, u64)>,
    proxies: ProxyWindow,
    /// Proxies that are being told the pairings, the next entry of the first
    /// one and when it goes out.
    telling: VecDeque<u16>,
    tell: (usize, u64),
    /// Remote requests waiting for their answers: device, ZCL TSN.
    remote: VecDeque<(u16, u8)>,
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
            attached: false,
            group,
            unread: Vec::new(),
            dirty: false,
            out: VecDeque::new(),
            events: VecDeque::new(),
            replying: VecDeque::new(),
            proxies: ProxyWindow::default(),
            telling: VecDeque::new(),
            tell: (0, 0),
            remote: VecDeque::new(),
            tsn: 0,
            stats: Stats::default(),
        }
    }

    /// The network's records are the hub's: the paired GPDs are read, and
    /// the sink works from now on. `false`: they are hidden.
    pub fn attach(&mut self, kv: &dyn Kv) -> bool {
        self.detach();
        let Some(l) = store::load(kv) else {
            return false;
        };
        self.unread = l.unread;
        for e in l.entries {
            let key = store::key(&e);
            if self.sink.restore(e).is_err() {
                warn!("gp: {key} is stored but not paired: the sink holds {SINK_ENTRIES} devices");
                self.unread.push(key);
            }
        }
        if let Some(k) = l.shared {
            self.sink.set_shared_key(KeyType::DerivedIndividualKey, k);
        }
        self.sink.take_dirty();
        // The records are this sink's from now on (an empty store gets that
        // with its first pairing).
        let owner = kv.get(mirror::OWNER);
        let other = owner.map_or(self.paired() > 0, |v| v != mirror::HUB.as_bytes());
        self.dirty = l.stale || other;
        self.attached = true;
        if !self.sink.entries().is_empty() {
            info!("gp: {} paired devices restored", self.sink.entries().len());
        }
        self.join_groups();
        true
    }

    /// The network is not (or no longer) the one of the records: every GPD
    /// is forgotten here, the records stay.
    pub fn detach(&mut self) {
        if self.sink.in_commissioning_mode() {
            self.events.push_back(commissioning_left(SinkCommissioningExit::Explicit));
        }
        self.sink.clear();
        self.sink.take_dirty();
        self.sink.set_shared_key(KeyType::NoKey, [0; 16]);
        self.dirty = false;
        self.attached = false;
        self.unread.clear();
        self.out.clear();
        self.replying.clear();
        self.proxies = ProxyWindow::default();
        self.telling.clear();
        self.tell = (0, 0);
        self.remote.clear();
    }

    /// Tells the proxy of the router `nwk` the pairings, one GP Pairing
    /// every [`TELL_MS`] after a pause for its joining. Known pairings do
    /// not change there.
    pub fn new_proxy(&mut self, nwk: u16, now_ms: u64) {
        if !self.attached || self.paired() == 0 || self.telling.contains(&nwk) || nwk == OWN || nwk >= 0xFFF8 {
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
        self.tell = (at + 1, now_ms + TELL_MS);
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

    /// Whether the sink works ([`Self::attach`]).
    pub fn attached(&self) -> bool {
        self.attached
    }

    /// The network as the NCP's session reports it (`None`: not up). A new
    /// session needs its groups joined again: [`Self::join_groups`].
    pub fn set_network(&mut self, net: Option<Network>) {
        if let Some(n) = net {
            self.sink.set_own_address(OWN, n.ieee, n.pan_id);
            self.sink.set_operational_channel(n.channel);
            self.sink.set_direct_bidirectional(n.bidirectional);
        }
        self.net = net;
    }

    /// Asks for the groups of the GP endpoint (once per NCP session).
    pub fn join_groups(&mut self) {
        let mut groups = vec![self.group];
        for g in self.sink.required_groups() {
            if !groups.contains(&g) {
                groups.push(g);
            }
        }
        self.out.extend(groups.into_iter().map(|group| Out::Group { group, add: true }));
    }

    /// Whether the GPD is paired here.
    pub fn has(&self, gpd: &hub_coord::gp::GpdId) -> bool {
        self.entry(&convert::sink_gpd_id(gpd)).is_some()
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

    /// Carries out `r`; the ZCL TSN of a remote request, whose answer comes
    /// as an event. `kv` and `random` make the network's shared GPD key at
    /// the first commissioning.
    pub fn request(
        &mut self,
        r: &GpRequest,
        kv: &mut dyn Kv,
        random: Option<Random<'_>>,
        now_ms: u64,
    ) -> Result<Option<u8>, CoordError> {
        if !self.attached || self.net.is_none() {
            return Err(CoordError::described(
                CoordError::LinkDown,
                "the Green Power sink waits for the network",
            ));
        }
        match r {
            GpRequest::SinkConfig { communication_mode, group, exit_mode, window_s, security_level, groupcast_radius, .. } => {
                let mut c = *self.sink.config();
                c.communication_mode = CommunicationMode::from_bits(*communication_mode);
                c.commissioned_group = Some(*group);
                c.exit_mode = *exit_mode;
                c.commissioning_window_s = *window_s;
                c.security_level = *security_level;
                c.groupcast_radius = (*groupcast_radius != 0).then_some(*groupcast_radius);
                self.sink.set_config(c);
                if self.group != *group {
                    self.group = *group;
                    self.out.push_back(Out::Group { group: *group, add: true });
                }
            }
            GpRequest::SinkCommissioning { action: 0, .. } => self.sink.exit_commissioning(),
            GpRequest::SinkCommissioning { flags, window_s, .. } => {
                self.shared_key(kv, random);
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
                self.proxies = ProxyWindow { until: (flags & 0x01 != 0).then_some(until), ..Default::default() };
            }
            // Not paired here (a GPD of an earlier sink): nothing to undo.
            GpRequest::SinkRemove { gpd_id, flags } => {
                let gpd = convert::sink_gpd_id(gpd_id);
                if flags & 0x01 != 0 {
                    self.sink.remove(&gpd);
                } else {
                    self.sink.remove_quietly(&gpd);
                }
            }
            r => return self.remote_request(r).map(Some),
        }
        self.poll(now_ms);
        Ok(None)
    }

    /// The key for GPDs that ask for one, each getting its own derived from
    /// it: made once per network, never the network key.
    fn shared_key(&mut self, kv: &mut dyn Kv, random: Option<Random<'_>>) {
        if self.sink.shared_key_type() != KeyType::NoKey {
            return;
        }
        let Some(random) = random else { return };
        let mut k = [0; 16];
        random(&mut k);
        if k == [0; 16] {
            return;
        }
        // First what [`store::save`] has to clean up.
        if self.save(kv).is_err() {
            return;
        }
        match store::mark(kv).and_then(|()| kv.put(SHARED_KEY, &k)) {
            Ok(()) => self.sink.set_shared_key(KeyType::DerivedIndividualKey, k),
            Err(e) => warn!("gp: no key for devices that ask for one: {e}"),
        }
    }

    /// A frame for the GP endpoint ([`is_gp`]).
    pub fn indication(&mut self, i: &ApsIndication, now_ms: u64) {
        if !self.attached || self.net.is_none() || i.src_nwk == OWN {
            return;
        }
        let (Some(&fc), true) = (i.payload.first(), i.src_ep == GP_ENDPOINT) else {
            self.stats.malformed += 1;
            return;
        };
        let [_, tsn, command_id, payload @ ..] = &i.payload[..] else {
            self.stats.malformed += 1;
            return;
        };
        if fc & ZCL_MANUFACTURER != 0 {
            return;
        }
        let specific = fc & 0x03 == ZCL_CLUSTER_SPECIFIC;
        let to_client = fc & ZCL_TO_CLIENT != 0;
        if remote::is_answer(specific, to_client, *command_id) {
            let Some(at) = self.remote.iter().position(|w| *w == (i.src_nwk, *tsn)) else {
                return;
            };
            self.remote.remove(at);
            self.events.extend(remote::answer(i.src_nwk, *tsn, specific, *command_id, payload));
            return;
        }
        if !specific || to_client {
            return;
        }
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
        let (status, outcome) = match self.sink.on_server_command(&mut self.aes, c, now_ms as u32) {
            Ok(r) => r,
            Err(zigbee_gp::Error::Unsupported) => return zcl_status::UNSUP_COMMAND,
            Err(_) => {
                self.stats.malformed += 1;
                return zcl_status::INVALID_FIELD;
            }
        };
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
        if !self.attached || self.net.is_none() {
            return;
        }
        let level = SecurityLevel::from_bits(f.security_level);
        let gpd_id = convert::sink_gpd_id(&f.gpd_id);
        let commissioning = cmd::is_commissioning(f.command_id);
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

    /// The sink's timers, frames and events until nothing is due.
    pub fn poll(&mut self, now_ms: u64) {
        if !self.attached {
            return;
        }
        while self.replying.front().is_some_and(|(_, until)| now_ms >= *until) {
            let Some((gpd, _)) = self.replying.pop_front() else { break };
            self.take_back(convert::gpd_id(&gpd));
        }
        if self.net.is_some() {
            while let Some(tx) = self.sink.poll(now_ms as u32) {
                self.transmit(tx, now_ms);
            }
        }
        // A commissioning that has ended (done, the device removed, the
        // window closed) leaves no reply in the radio. A Channel
        // Configuration belongs to no device yet.
        while let Some(i) =
            self.replying.iter().position(|(g, _)| *g != GpdId::SrcId(0) && !self.sink.is_pending(g))
        {
            let Some((gpd, _)) = self.replying.remove(i) else { break };
            self.take_back(convert::gpd_id(&gpd));
        }
        self.refresh_proxies(now_ms);
        self.tell_proxy(now_ms);
        while let Some(g) = self.sink.take_group_change() {
            self.out.extend(match g {
                GroupChange::Join(group) => Some(Out::Group { group, add: true }),
                GroupChange::Leave(group) => (group != self.group).then_some(Out::Group { group, add: false }),
            });
        }
        self.take_events();
        self.dirty |= self.sink.take_dirty();
    }

    /// See [`ProxyWindow`].
    fn refresh_proxies(&mut self, now_ms: u64) {
        let Some(until) = self.proxies.until else { return };
        if !self.sink.in_commissioning_mode() {
            self.proxies = ProxyWindow::default();
            return;
        }
        let enter = match self.proxies.reopen {
            Some(at) if now_ms >= at => true,
            None if !self.proxies.answered.is_empty()
                && !self.proxies.answered.iter().any(|(g, until)| now_ms < *until && self.sink.is_pending(g)) =>
            {
                false
            }
            _ => return,
        };
        self.proxies.reopen = (!enter).then_some(now_ms + REOPEN_MS);
        self.proxies.answered.clear();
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
        if r.temp_master_short != OWN {
            if self.forget_reply(&r.gpd_id) {
                self.take_back(gpd_id);
            }
            let answered = &mut self.proxies.answered;
            // A Channel Configuration belongs to no device yet.
            if self.proxies.until.is_some() && r.gpd_id != GpdId::SrcId(0) {
                answered.retain(|(g, _)| *g != r.gpd_id);
                answered.truncate(MAX_REPLYING - 1);
                answered.push((r.gpd_id, now_ms + u64::from(REPLY_LIFETIME_MS)));
            }
            return;
        }
        if !net.bidirectional {
            return;
        }
        if r.tx_channel() != net.channel {
            debug!("gp: a device listens on channel {}: the coordinator stays on {}", r.tx_channel(), net.channel);
            return;
        }
        self.forget_reply(&r.gpd_id);
        if self.replying.len() == MAX_REPLYING {
            self.replying.pop_front();
        }
        self.replying.push_back((r.gpd_id, now_ms + u64::from(REPLY_LIFETIME_MS)));
        self.out.push_back(Out::Gpdf(GpdfSend {
            gpd_id,
            command_id: r.command_id,
            payload: r.payload.to_vec(),
            lifetime_ms: REPLY_LIFETIME_MS,
        }));
    }

    fn forget_reply(&mut self, gpd: &GpdId) -> bool {
        let n = self.replying.len();
        self.replying.retain(|(g, _)| !g.matches(gpd));
        self.replying.len() != n
    }

    fn take_back(&mut self, gpd_id: hub_coord::gp::GpdId) {
        let command_id = cmd::COMMISSIONING_REPLY;
        self.out.push_back(Out::Gpdf(GpdfSend { gpd_id, command_id, payload: Vec::new(), lifetime_ms: 0 }));
    }

    fn aps(&mut self, dst: ApsDst, payload: Vec<u8>) {
        let ack = matches!(dst, ApsDst::Nwk(n) if n < 0xFFF8);
        self.out.push_back(Out::Aps(ApsRequest {
            dst,
            dst_ep: GP_ENDPOINT,
            src_ep: GP_ENDPOINT,
            profile: GP_PROFILE_ID,
            cluster: GP_CLUSTER_ID,
            payload,
            options: TxOptions { ack, ..TxOptions::default() },
        }));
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
        if !self.attached || self.net.is_none() {
            return None;
        }
        if self.sink.has_tx() {
            return Some(now_ms);
        }
        let sink = self.sink.next_deadline().map(|d| {
            let left = d.wrapping_sub(now_ms as u32);
            now_ms + if left < 0x8000_0000 { u64::from(left) } else { 0 }
        });
        let reply = self.replying.front().map(|(_, until)| *until);
        let tell = self.telling.front().map(|_| self.tell.1);
        let answered = self.proxies.answered.iter().map(|(_, until)| *until).max();
        sink.into_iter().chain(reply).chain(tell).chain(self.proxies.reopen.or(answered)).min()
    }

    /// The process ends: the next [`Self::save`] writes every counter as it
    /// is, so that no press after the start is taken for a replay.
    pub fn settle(&mut self) {
        self.sink.settle_all();
        self.dirty |= self.sink.take_dirty();
    }

    /// Whether [`Self::save`] has something to write.
    pub fn dirty(&self) -> bool {
        self.dirty
    }

    /// Writes the changed records. What fails is tried again by the next
    /// call: [`Self::dirty`] stays set.
    pub fn save(&mut self, kv: &mut dyn Kv) -> io::Result<()> {
        if !self.dirty || !self.attached {
            return Ok(());
        }
        store::save(kv, self.sink.entries(), &self.unread)?;
        if kv.get(mirror::OWNER).is_none_or(|v| v != mirror::HUB.as_bytes()) {
            kv.put(mirror::OWNER, mirror::HUB.as_bytes())?;
        }
        self.dirty = false;
        Ok(())
    }
}

fn commissioning_left(reason: SinkCommissioningExit) -> GpEvent {
    let exit_reason = match reason {
        SinkCommissioningExit::Explicit => 1,
        SinkCommissioningExit::FirstPairing => 2,
        SinkCommissioningExit::Timeout => 3,
    };
    GpEvent::Commissioning { state: 0, window_s: 0xFFFF, exit_reason }
}
