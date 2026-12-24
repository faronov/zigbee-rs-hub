//! A simulated ZiGate running the Hub NCP ABI image (`HUB_NCP=1`), over an
//! in-memory byte pipe in real time: tests and `zigbee-rs-hub --radio sim
//! --backend zigate`. It models what the backend relies on, not ZPS:
//!
//! - framing (the trailing LQI byte), the outer `0x8000` before each typed
//!   response, unknown commands answered `UNHANDLED`;
//! - boot: `0x8024`/`0x8006` with a stored network or `0x8007`, then
//!   `0x8D3F` with a new boot nonce; hub modes off after every reset and
//!   at a stock host's first command (`mode::STOCK_HOST_ONLY`);
//! - `HUB_APS_SEND` with its checks, the APS counter, `0x8012`/`0x8702`
//!   confirms and `0x8011` ACKs; a sleepy child's frames wait for its poll;
//! - passthrough indications (`0x8D35`), ZDO answers of the simulated
//!   devices, the energy scan's `Mgmt_NWK_Update_notify`;
//! - network state, table pages, the neighbour and route pages, groups,
//!   the manufacturer code, link keys, the key export with its unlock;
//! - forming, erasing and resetting;
//! - a stock firmware (`SimConfig::stock`): every hub command unhandled.
//!
//! Test hooks hold confirms back, refuse sends as busy, make devices
//! unreachable, stall a command and restart the radio.

use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::frame::{Deframer, Frame, encode_with_lqi};
use crate::host::{SystemClock, Transport};
use crate::msg::*;
use crate::wire::{Reader, Writer};

/// The stack's status for an over-long ASDU.
const ZPS_ASDU_TOO_LONG: u8 = 0xA0;
/// MAC: no acknowledgement.
pub const MAC_NO_ACK: u8 = 0xE9;
/// The hub image's firmware version (`VERSION`).
pub const HUB_FW_VERSION: u32 = 0x0003_0323;

/// A network stored on the simulated radio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SimNetwork {
    pub pan_id: u16,
    pub ext_pan_id: u64,
    pub channel: u8,
    pub key: [u8; 16],
    pub key_seq: u8,
    pub nwk_frame_counter: u32,
    pub update_id: u8,
}

impl Default for SimNetwork {
    fn default() -> Self {
        Self {
            pan_id: 0x1A62,
            ext_pan_id: 0xDDDD_DDDD_DDDD_DDDD,
            channel: 15,
            key: [0x5A; 16],
            key_seq: 0,
            nwk_frame_counter: 1000,
            update_id: 0,
        }
    }
}

/// A device in the simulated network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SimDevice {
    pub ieee: u64,
    pub nwk: u16,
    /// A sleepy child of the coordinator: frames wait for its poll.
    pub sleepy: bool,
}

/// What the simulated radio starts with.
#[derive(Debug, Clone)]
pub struct SimConfig {
    pub ieee: u64,
    pub network: Option<SimNetwork>,
    /// A stock firmware of this version: no hub ABI, no key export.
    pub stock: Option<u32>,
    pub devices: Vec<SimDevice>,
    /// The APDU size (the largest payload accepted).
    pub apdu_size: u8,
    /// The stack's nominal unfragmented payload.
    pub max_payload: u8,
    /// Link keys in the flash TCLK area.
    pub link_keys: Vec<(u64, [u8; 16])>,
    /// `HUB_INFO` capability bits. Without
    /// [`hub_cap::RESUMED_NETWORK_UP`] (images before it) a stored network
    /// resumed at boot stays node state 1.
    pub hub_caps: u32,
    /// The stack never brings the stored network up after a boot.
    pub resume_fails: bool,
    /// The persisted state is another firmware's: node state 3, the node
    /// runs factory new until erased or formed.
    pub persist_rejected: bool,
    /// The RF module variant `HUB_INFO` reports (0: LEGACY, 1:
    /// JN5169_M00_ETSI, 8: ZHWG11LM_SKY66112).
    pub rf_module: u8,
    /// A formation raises no `0x8024` (images whose report latch an
    /// earlier failed start of the same boot consumed): only
    /// `HUB_NET_STATE` tells the network is up.
    pub formed_report_lost: bool,
}

impl Default for SimConfig {
    fn default() -> Self {
        Self {
            ieee: 0x0015_8D00_0051_6901,
            network: Some(SimNetwork::default()),
            stock: None,
            devices: vec![SimDevice {
                ieee: 0x0015_8D00_0012_3401,
                nwk: 0x1234,
                sleepy: false,
            }],
            apdu_size: 100,
            max_payload: 82,
            link_keys: Vec::new(),
            hub_caps: 0x1BFF,
            resume_fails: false,
            persist_rejected: false,
            formed_report_lost: false,
            rf_module: 0,
        }
    }
}

/// The simulated radio.
pub struct Ncp {
    cfg: SimConfig,
    network: Option<SimNetwork>,
    /// `ZPS_EVENT_NWK_STARTED` seen in this boot: only a formation raises
    /// it; a coordinator resuming its stored network at boot gets none, so
    /// the hub image reports node state 1 (down) for it, as on hardware.
    nwk_started: bool,
    /// Node state 3 ([`SimConfig::persist_rejected`]).
    rejected: bool,
    /// Changes every `HUB_NET_STATE` answer (a test hook).
    tamper: Option<fn(&mut HubNetState)>,
    /// Changes every `OCB_LINK_KEY` answer (a test hook).
    tamper_link_key: Option<fn(&mut OcbLinkKey)>,
    /// A `HUB_TABLE_PAGE` table whose pages fail (`NO_BUFFER`).
    failing_table: Option<u8>,
    /// A `HUB_TABLE_PAGE` table whose cursor does not advance.
    stuck_table: Option<u8>,
    /// The next `.1` commands of type `.0` are answered `BUSY`.
    busy_commands: (u16, u32),
    mode: u8,
    nonce: u32,
    rng: u64,
    aps_counter: u8,
    seq: u8,
    deframer: Deframer,
    out: VecDeque<u8>,
    hold: bool,
    held: VecDeque<Vec<u8>>,
    indirect: Vec<(u16, Vec<u8>)>,
    busy: u32,
    no_ack_handle: u32,
    route_pending: Vec<u16>,
    unreachable: Vec<u16>,
    stall: Option<u16>,
    sent: Vec<ApsSend>,
    groups: Vec<(u8, u16)>,
    permit: u8,
    channel_mask: u32,
    epid: u64,
    manuf: u16,
    challenge: Option<(u32, u32)>,
    /// Unlocks and reads still refused `LOCKED` (the hub image's tick
    /// timer window, hub-zigate `with_unlocked`).
    ocb_refusals: u32,
    unlocked: Option<u32>,
    link_keys: Vec<(u64, [u8; 16])>,
    resets: u32,
    commands: Vec<u16>,
}

fn ieee_of(n: &Ncp, nwk: u16) -> Option<u64> {
    n.cfg.devices.iter().find(|d| d.nwk == nwk).map(|d| d.ieee)
}

impl Ncp {
    fn new(cfg: SimConfig) -> Self {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos() as u64)
            | 1;
        let mut n = Self {
            network: cfg.network,
            nwk_started: false,
            rejected: cfg.persist_rejected,
            tamper: None,
            tamper_link_key: None,
            failing_table: None,
            stuck_table: None,
            busy_commands: (0, 0),
            link_keys: cfg.link_keys.clone(),
            cfg,
            mode: 0,
            nonce: 0,
            rng: seed,
            aps_counter: 0,
            seq: 0,
            deframer: Deframer::new(false),
            out: VecDeque::new(),
            hold: false,
            held: VecDeque::new(),
            indirect: Vec::new(),
            busy: 0,
            no_ack_handle: 0,
            route_pending: Vec::new(),
            unreachable: Vec::new(),
            stall: None,
            sent: Vec::new(),
            groups: Vec::new(),
            permit: 0,
            channel_mask: 0x07FF_F800,
            epid: 0,
            manuf: 0x1147,
            challenge: None,
            ocb_refusals: 0,
            unlocked: None,
            resets: 0,
            commands: Vec::new(),
        };
        if n.rejected {
            n.network = None;
        }
        n.nwk_started = n.resumes_up();
        n.nonce = n.random().max(1);
        n
    }

    fn random(&mut self) -> u32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng >> 16) as u32
    }

    fn emit(&mut self, t: u16, data: &[u8], lqi: u8) {
        let b = encode_with_lqi(t, data, lqi).expect("simulated frame fits");
        self.out.extend(b);
    }

    fn status(&mut self, t: u16, status: u8, seq: u8) {
        let s = Status { status, seq, ty: t }.encode();
        self.emit(ty::STATUS, &s, 0);
    }

    /// An outcome frame: held back while confirms are held.
    fn outcome(&mut self, t: u16, data: &[u8], lqi: u8) {
        let b = encode_with_lqi(t, data, lqi).expect("simulated frame fits");
        if self.hold {
            self.held.push_back(b);
        } else {
            self.out.extend(b);
        }
    }

    fn input(&mut self, bytes: &[u8]) {
        let mut frames = Vec::new();
        self.deframer.push(bytes, &mut frames);
        for f in frames {
            self.command(f);
        }
    }

    fn node_state(&self) -> u8 {
        if self.rejected {
            return node_state::PERSIST_REJECTED;
        }
        match (self.network.is_some(), self.nwk_started) {
            (false, _) => node_state::NO_NETWORK,
            (true, true) => node_state::UP,
            (true, false) => node_state::DOWN,
        }
    }

    /// A stored network the stack resumes at boot is reported up by an
    /// image with [`hub_cap::RESUMED_NETWORK_UP`].
    fn resumes_up(&self) -> bool {
        self.network.is_some()
            && self.cfg.hub_caps & hub_cap::RESUMED_NETWORK_UP != 0
            && !self.cfg.resume_fails
    }

    fn boot(&mut self, reason: u8) {
        self.resets += 1;
        self.nwk_started = self.resumes_up();
        self.mode = 0;
        self.permit = 0;
        self.held.clear();
        self.indirect.clear();
        self.challenge = None;
        self.unlocked = None;
        self.manuf = 0x1147;
        self.nonce = self.random().max(1);
        if let Some(n) = self.network {
            let f = Formed {
                status: formed::FORMED,
                nwk: 0,
                ieee: self.cfg.ieee,
                channel: n.channel,
            };
            self.emit(ty::NETWORK_JOINED_FORMED, &f.encode(), 0);
            self.emit(ty::RESTART_NOT_FACTORY_NEW, &[0], 0);
        } else {
            self.emit(ty::RESTART_FACTORY_NEW, &[0], 0);
        }
        if self.cfg.stock.is_none() {
            let r = Ready {
                abi: HUB_ABI,
                boot_nonce: self.nonce,
                reset_reason: reason,
                node_state: self.node_state(),
            };
            self.emit(ty::HUB_READY, &r.encode(), 0);
        }
    }

    fn command(&mut self, f: Frame) {
        self.commands.push(f.ty);
        if mode::STOCK_HOST_ONLY.contains(&f.ty) {
            self.mode = 0;
        }
        if self.stall == Some(f.ty) {
            return;
        }
        if self.busy_commands.0 == f.ty && self.busy_commands.1 > 0 {
            self.busy_commands.1 -= 1;
            return self.status(f.ty, status::BUSY, 0);
        }
        let hub = (ty::HUB_INFO..=ty::HUB_LINK_KEY).contains(&f.ty)
            || (ty::OCB_CHALLENGE..=ty::OCB_LINK_KEY).contains(&f.ty);
        if hub && self.cfg.stock.is_some() {
            return self.status(f.ty, status::UNHANDLED_COMMAND, 0);
        }
        let d = f.data.as_slice();
        match f.ty {
            ty::GET_VERSION => {
                self.status(f.ty, 0, 0);
                let v = self.cfg.stock.unwrap_or(HUB_FW_VERSION);
                self.emit(ty::VERSION, &v.to_be_bytes(), 0);
            }
            ty::RESET => {
                self.status(f.ty, 0, 0);
                self.boot(0x10);
            }
            ty::ERASE_PERSISTENT_DATA => {
                self.status(f.ty, 0, 0);
                self.network = None;
                self.rejected = false;
                self.link_keys.clear();
                self.groups.clear();
                self.boot(0x11);
            }
            ty::SET_EXT_PANID => {
                if self.network.is_some() {
                    return self.status(f.ty, status::STACK_ALREADY_STARTED, 0);
                }
                self.epid = Reader::new(d).u64().unwrap_or(0);
                self.status(f.ty, 0, 0);
            }
            ty::SET_CHANNEL_MASK => {
                let mut m = Reader::new(d).u32().unwrap_or(0);
                if (11..=26).contains(&m) {
                    m = 1 << m;
                }
                m &= 0x07FF_F800;
                self.channel_mask = if m == 0 { 0x07FF_F800 } else { m };
                self.status(f.ty, 0, 0);
            }
            ty::START_NETWORK => {
                self.status(f.ty, 0, 0);
                let st = if self.network.is_some() {
                    formed::ON_A_NETWORK
                } else {
                    let channel = (11..=26)
                        .find(|c| self.channel_mask & (1 << c) != 0)
                        .unwrap_or(11);
                    let mut key = [0u8; 16];
                    for k in key.chunks_mut(4) {
                        k.copy_from_slice(&self.random().to_be_bytes());
                    }
                    let epid = if self.epid == 0 {
                        self.cfg.ieee
                    } else {
                        self.epid
                    };
                    self.network = Some(SimNetwork {
                        pan_id: (self.random() as u16) & 0x3FFF | 1,
                        ext_pan_id: epid,
                        channel,
                        key,
                        key_seq: 0,
                        nwk_frame_counter: 0,
                        update_id: 0,
                    });
                    self.nwk_started = true;
                    self.rejected = false;
                    formed::FORMED
                };
                let n = self.network.unwrap();
                if st == formed::FORMED && self.cfg.formed_report_lost {
                    return;
                }
                let fm = Formed {
                    status: st,
                    nwk: 0,
                    ieee: self.cfg.ieee,
                    channel: n.channel,
                };
                self.emit(ty::NETWORK_JOINED_FORMED, &fm.encode(), 0);
            }
            ty::PERMIT_JOIN => {
                let mut r = Reader::new(d);
                let _ = r.u16();
                self.permit = r.u8().unwrap_or(0);
                self.seq = self.seq.wrapping_add(1);
                self.status(f.ty, 0, self.seq);
            }
            ty::MGMT_NWK_UPDATE => self.nwk_update(d),
            ty::GROUP_OP => {
                let mut r = Reader::new(d);
                let (_, op, ep, group) = (
                    r.u8().unwrap_or(0),
                    r.u8().unwrap_or(0),
                    r.u8().unwrap_or(0),
                    r.u16().unwrap_or(0),
                );
                self.status(f.ty, 0, 0);
                match op {
                    group_op::ADD if !self.groups.contains(&(ep, group)) => {
                        self.groups.push((ep, group))
                    }
                    group_op::REMOVE => self.groups.retain(|g| *g != (ep, group)),
                    _ => {}
                }
                let rsp = GroupRsp {
                    status: 0,
                    op,
                    endpoint: ep,
                    group,
                    zps_status: 0,
                    used: self.groups.len() as u8,
                    total: 16,
                };
                self.emit(ty::GROUP_OP_RSP, &rsp.encode(), 0);
            }
            ty::NEIGHBOURS => {
                self.status(f.ty, 0, 0);
                let start = d.get(1).copied().unwrap_or(0);
                let rows: Vec<Neighbour> = self
                    .cfg
                    .devices
                    .iter()
                    .enumerate()
                    .skip(usize::from(start))
                    .take(usize::from(NEIGHBOURS_MAX))
                    .map(|(i, dev)| Neighbour {
                        index: i as u8,
                        used: true,
                        nwk: dev.nwk,
                        ieee: dev.ieee,
                        relationship: 1,
                        ffd: !dev.sleepy,
                        rx_on: !dev.sleepy,
                        authenticated: true,
                        lqi: 180,
                        age: 1,
                        tx_failed: 0,
                        outgoing_cost: 1,
                        tx_power: 0,
                        mac_id: 0,
                        zed_timeout: 8,
                    })
                    .collect();
                // A 26-entry table, NEIGHBOURS_MAX slots a page, as the
                // stack pages it.
                let next = start.saturating_add(NEIGHBOURS_MAX).min(26);
                let rsp = Neighbour::encode_page(start, 26, next, &rows);
                self.emit(ty::NEIGHBOURS_RSP, &rsp, 0);
            }
            ty::ROUTES => {
                self.status(f.ty, 0, 0);
                let start = d.get(1).copied().unwrap_or(0);
                let rows: Vec<RouteRow> = self
                    .cfg
                    .devices
                    .iter()
                    .filter(|d| !d.sleepy)
                    .enumerate()
                    .skip(usize::from(start))
                    .take(usize::from(ROUTES_MAX))
                    .map(|(i, d)| RouteRow {
                        index: i as u8,
                        dst: d.nwk,
                        next_hop: d.nwk,
                        status: 0,
                        expiry: 0,
                        flags: 0,
                        tx_failures: 0,
                    })
                    .collect();
                let next = start.saturating_add(ROUTES_MAX).min(40);
                let rsp = RouteRow::encode_page(start, 40, next, &rows);
                self.emit(ty::ROUTES_RSP, &rsp, 0);
            }
            ty::MANUFACTURER_CODE => {
                let mut r = Reader::new(d);
                let (_, op, code) = (
                    r.u8().unwrap_or(0),
                    r.u8().unwrap_or(0),
                    r.u16().unwrap_or(0),
                );
                self.status(f.ty, 0, 0);
                match op {
                    manuf_op::SET => self.manuf = code,
                    manuf_op::RESTORE => self.manuf = 0x1147,
                    _ => {}
                }
                let rsp = ManufRsp {
                    status: 0,
                    effective: self.manuf,
                    default: 0x1147,
                };
                self.emit(ty::MANUFACTURER_CODE_RSP, &rsp.encode(), 0);
            }
            ty::OCB_CHALLENGE..=ty::OCB_LINK_KEY => self.ocb(f.ty, d),
            ty::HUB_INFO => self.hub_info(d),
            ty::HUB_SET_MODE => {
                if d.len() != 4 {
                    return self.status(f.ty, status::INCORRECT_PARAMETERS, 0);
                }
                self.status(f.ty, 0, 0);
                let ok = d[3] & !mode::ALL == 0;
                if ok {
                    self.mode = d[3];
                }
                let st = if ok {
                    hub_status::OK
                } else {
                    hub_status::INVALID_PARAMETER
                };
                let rsp = Writer::default()
                    .u8(HUB_VERSION)
                    .bytes(&d[1..3])
                    .u8(st)
                    .u8(self.mode)
                    .done();
                self.emit(ty::HUB_SET_MODE_RSP, &rsp, 0);
            }
            ty::HUB_APS_SEND => self.aps_send(d),
            ty::HUB_NET_STATE => {
                if d.len() != 3 {
                    return self.status(f.ty, status::INCORRECT_PARAMETERS, 0);
                }
                self.status(f.ty, 0, 0);
                let token = u16::from_be_bytes([d[1], d[2]]);
                let rsp = self.net_state(token);
                self.emit(ty::HUB_NET_STATE_RSP, &rsp.encode(), 0);
            }
            ty::HUB_TABLE_PAGE => self.table_page(d),
            ty::HUB_LINK_KEY => self.link_key(d),
            _ => self.status(f.ty, status::UNHANDLED_COMMAND, 0),
        }
    }

    fn net_state(&self, token: u16) -> HubNetState {
        let n = self.network.unwrap_or_default();
        let up = self.network.is_some();
        let children = self.cfg.devices.iter().filter(|d| d.sleepy).count() as u8;
        let mut s = HubNetState {
            token,
            status: hub_status::OK,
            node_state: self.node_state(),
            device_type: 0,
            ieee: self.cfg.ieee,
            nwk: 0,
            pan_id: if up { n.pan_id } else { 0xFFFF },
            ext_pan_id: if up { n.ext_pan_id } else { 0 },
            channel: if up { n.channel } else { 11 },
            nwk_update_id: n.update_id,
            key_seq: n.key_seq,
            nwk_frame_counter: if up { n.nwk_frame_counter } else { 0 },
            permit_join: self.permit > 0,
            neighbours: self.cfg.devices.len() as u8,
            children,
            address_map: self.cfg.devices.len() as u8,
            flash_tclk: self.link_keys.len() as u8,
            npdu_use: 0,
            apdu_use: 0,
            mode: self.mode,
        };
        if let Some(f) = self.tamper {
            f(&mut s);
        }
        s
    }

    fn hub_info(&mut self, d: &[u8]) {
        if d.len() != 5 || d[0] != HUB_VERSION {
            return self.status(ty::HUB_INFO, status::INCORRECT_PARAMETERS, 0);
        }
        self.status(ty::HUB_INFO, 0, 0);
        let i = HubInfo {
            token: u16::from_be_bytes([d[1], d[2]]),
            status: 0,
            abi: HUB_ABI,
            diag_protocol: (1, 2),
            sdk_build: 2395,
            build_id: 0x011C_C53E,
            diag_caps: 0x1D_C60F,
            hub_caps: self.cfg.hub_caps,
            boot_nonce: self.nonce,
            reset_reason: 0,
            ieee: self.cfg.ieee,
            chip: CHIP_JN5169,
            baud: 115_200,
            flow_control: false,
            apdu_size: self.cfg.apdu_size,
            max_payload: self.cfg.max_payload,
            neighbours: 26,
            children: 20,
            routes: 40,
            address_map: 10,
            mac_table: 36,
            flash_tclk: 70,
            aps_keys: 1,
            groups: 16,
            mode: self.mode,
            rf_module: self.cfg.rf_module,
            rf_flags: 0x80,
            tx_max: 10,
            tx_max_ch26: 10,
        };
        self.emit(ty::HUB_INFO_RSP, &i.encode(), 0);
    }

    fn aps_send(&mut self, d: &[u8]) {
        let Ok((token, a)) = ApsSend::decode(d) else {
            return self.status(ty::HUB_APS_SEND, status::INCORRECT_PARAMETERS, 0);
        };
        let profile_ok = match a.src_ep {
            0 => a.profile == 0,
            1 => a.profile == 0x0104,
            _ => false,
        };
        let dst16 = a.dst as u16;
        let addr_ok = match a.mode {
            dst_mode::NWK => a.dst >> 16 == 0 && dst16 < 0xFFF8,
            dst_mode::GROUP => a.dst >> 16 == 0,
            dst_mode::IEEE => a.dst != 0 && a.dst != u64::MAX,
            dst_mode::BROADCAST => a.dst >> 16 == 0 && BROADCASTS.contains(&dst16),
            _ => false,
        };
        let mut st = hub_status::OK;
        let mut zps = 0;
        if !profile_ok || !addr_ok || a.flags & !0x07 != 0 {
            st = hub_status::INVALID_PARAMETER;
        } else if self.network.is_none() {
            st = hub_status::NOT_READY;
        } else if a.payload.len() > usize::from(self.cfg.apdu_size) {
            st = hub_status::TOO_LARGE;
        } else if self.busy > 0 {
            self.busy -= 1;
            st = hub_status::NO_BUFFER;
        } else if self.no_ack_handle > 0 && a.flags & tx_flag::ACK != 0 {
            // As the JN5169 out of APS ACK handles: the extended status
            // first, then the refusal.
            self.no_ack_handle -= 1;
            self.emit(ty::EXTENDED_STATUS, &[0x83], 0);
            st = hub_status::STACK_REFUSED;
            zps = 0xA3;
        } else if a.payload.len() > usize::from(self.cfg.max_payload) {
            st = hub_status::STACK_REFUSED;
            zps = ZPS_ASDU_TOO_LONG;
        }
        let counter = if st == hub_status::OK {
            self.aps_counter = self.aps_counter.wrapping_add(1);
            self.aps_counter
        } else {
            0
        };
        self.status(ty::HUB_APS_SEND, 0, counter);
        let rsp = ApsSendRsp {
            token,
            status: st,
            zps_status: zps,
            aps_counter: counter,
            max_payload: self.cfg.max_payload,
        };
        self.emit(ty::HUB_APS_SEND_RSP, &rsp.encode(), 0);
        if st != hub_status::OK {
            return;
        }
        if let Some(n) = self.network.as_mut() {
            n.nwk_frame_counter += 1;
        }
        self.sent.push(a.clone());
        self.deliver(&a, counter);
    }

    fn deliver(&mut self, a: &ApsSend, counter: u8) {
        let unicast = matches!(a.mode, dst_mode::NWK | dst_mode::IEEE);
        let nwk = match a.mode {
            dst_mode::IEEE => self
                .cfg
                .devices
                .iter()
                .find(|d| d.ieee == a.dst)
                .map_or(0xFFFE, |d| d.nwk),
            _ => a.dst as u16,
        };
        let confirm = |status| ApsConfirm {
            status,
            src_ep: a.src_ep,
            dst_ep: a.dst_ep,
            dst_mode: match a.mode {
                dst_mode::BROADCAST => addr_mode::NWK,
                m => m,
            },
            dst: a.dst,
            seq: counter,
        };
        let mut frames: Vec<(u16, Vec<u8>)> = Vec::new();
        if unicast && self.route_pending.contains(&nwk) {
            // As a JN5169 unicast to an address that left: buffered for a
            // route discovery at once, its failure later (released).
            self.outcome(ty::APS_DATA_CONFIRM_FAILED, &confirm(0xD4).encode(), 0);
            let last = if a.flags & tx_flag::ACK != 0 {
                let ack = ApsAck {
                    status: 0xA7,
                    dst: nwk,
                    dst_ep: a.dst_ep,
                    cluster: a.cluster,
                    seq: counter,
                };
                (ty::APS_DATA_ACK, ack.encode())
            } else {
                (ty::APS_DATA_CONFIRM_FAILED, confirm(0xD0).encode())
            };
            let b = encode_with_lqi(last.0, &last.1, 0).expect("fits");
            self.held.push_back(b);
            return;
        }
        if unicast && self.unreachable.contains(&nwk) {
            frames.push((ty::APS_DATA_CONFIRM_FAILED, confirm(MAC_NO_ACK).encode()));
        } else {
            frames.push((ty::APS_DATA_CONFIRM, confirm(0).encode()));
            if unicast && a.flags & tx_flag::ACK != 0 {
                let ack = ApsAck {
                    status: 0,
                    dst: nwk,
                    dst_ep: a.dst_ep,
                    cluster: a.cluster,
                    seq: counter,
                };
                frames.push((ty::APS_DATA_ACK, ack.encode()));
            }
        }
        let sleepy = unicast && self.cfg.devices.iter().any(|d| d.nwk == nwk && d.sleepy);
        for (t, data) in frames {
            if sleepy {
                let b = encode_with_lqi(t, &data, 0).expect("fits");
                self.indirect.push((nwk, b));
            } else {
                self.outcome(t, &data, 0);
            }
        }
        // A device answers the hub's ZDO request.
        if unicast
            && a.src_ep == 0
            && a.dst_ep == 0
            && !self.unreachable.contains(&nwk)
            && self.mode & mode::PASSTHROUGH_ZDO != 0
            && ieee_of(self, nwk).is_some()
            && a.cluster < 0x8000
        {
            let tsn = a.payload.first().copied().unwrap_or(0);
            let mut p = vec![tsn, 0x00];
            p.extend_from_slice(&nwk.to_le_bytes());
            if a.cluster == 0x0005 {
                p.extend_from_slice(&[1, 1]);
            }
            let ind = self.indication(nwk, 0, 0, 0, a.cluster | 0x8000, &p, false);
            self.outcome(ty::HUB_APS_IND, &ind, 170);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn indication(
        &self,
        nwk: u16,
        src_ep: u8,
        dst_ep: u8,
        profile: u16,
        cluster: u16,
        payload: &[u8],
        broadcast: bool,
    ) -> Vec<u8> {
        ApsInd {
            flags: if broadcast { ind_flag::BROADCAST } else { 0 },
            status: 0,
            security_status: 0xAF,
            profile,
            cluster,
            src_ep,
            dst_ep,
            src_mode: addr_mode::NWK,
            src: u64::from(nwk),
            dst_mode: addr_mode::NWK,
            dst: if broadcast { 0xFFFD } else { 0 },
            rx_time: 0,
            payload: payload.to_vec(),
        }
        .encode()
    }

    fn nwk_update(&mut self, d: &[u8]) {
        let mut r = Reader::new(d);
        let target = r.u16().unwrap_or(0);
        let mask = r.u32().unwrap_or(0);
        let duration = r.u8().unwrap_or(0);
        self.seq = self.seq.wrapping_add(1);
        let tsn = self.seq;
        self.status(ty::MGMT_NWK_UPDATE, 0, tsn);
        if target != 0 || duration > 5 {
            return;
        }
        let channels: Vec<u8> = (11..=26u8).filter(|c| mask & (1 << c) != 0).collect();
        let mut p = vec![tsn, 0];
        p.extend_from_slice(&mask.to_le_bytes());
        p.extend_from_slice(&(channels.len() as u16).to_le_bytes());
        p.extend_from_slice(&0u16.to_le_bytes());
        p.push(channels.len() as u8);
        for c in &channels {
            p.push(c.wrapping_mul(7));
        }
        if self.mode & mode::PASSTHROUGH_ZDO != 0 {
            let ind = self.indication(0, 0, 0, 0, 0x8038, &p, false);
            self.emit(ty::HUB_APS_IND, &ind, 255);
        } else {
            let mut q = Writer::default().u8(tsn).u8(0).u16(0).u16(0);
            q = q.u32(mask).u8(channels.len() as u8);
            for c in &channels {
                q = q.u8(c.wrapping_mul(7));
            }
            self.emit(ty::MGMT_NWK_UPDATE_RSP, &q.done(), 255);
        }
    }

    fn table_page(&mut self, d: &[u8]) {
        if d.len() != 5 {
            return self.status(ty::HUB_TABLE_PAGE, status::INCORRECT_PARAMETERS, 0);
        }
        self.status(ty::HUB_TABLE_PAGE, 0, 0);
        let token = u16::from_be_bytes([d[1], d[2]]);
        let (table, start) = (d[3], d[4]);
        let all: Vec<TableRow> = match table {
            table::ADDRESS_MAP => self
                .cfg
                .devices
                .iter()
                .take(10)
                .enumerate()
                .map(|(i, d)| TableRow {
                    index: i as u8,
                    nwk: Some(d.nwk),
                    ieee: Some(d.ieee),
                })
                .collect(),
            table::MAC => self
                .cfg
                .devices
                .iter()
                .enumerate()
                .map(|(i, d)| TableRow {
                    index: i as u8,
                    nwk: None,
                    ieee: Some(d.ieee),
                })
                .collect(),
            table::FLASH_TCLK => self
                .link_keys
                .iter()
                .enumerate()
                .map(|(i, (ieee, _))| TableRow {
                    index: i as u8,
                    nwk: None,
                    ieee: Some(*ieee),
                })
                .collect(),
            _ => Vec::new(),
        };
        let total = match table {
            table::ADDRESS_MAP => 10,
            table::MAC => 36,
            _ => 70,
        };
        let rows: Vec<TableRow> = all
            .into_iter()
            .filter(|r| r.index >= start)
            .take(12)
            .collect();
        let next = match rows.last() {
            Some(r) if usize::from(r.index) + 1 < usize::from(total) && rows.len() == 12 => {
                r.index + 1
            }
            _ => 0xFF,
        };
        let next = if self.stuck_table == Some(table) {
            start
        } else {
            next
        };
        let st = if table > 2 {
            hub_status::INVALID_PARAMETER
        } else if self.failing_table == Some(table) {
            hub_status::NO_BUFFER
        } else {
            hub_status::OK
        };
        let p = TablePage {
            token,
            status: st,
            table,
            total,
            start,
            next,
            rows,
        };
        self.emit(ty::HUB_TABLE_PAGE_RSP, &p.encode(), 0);
    }

    fn link_key(&mut self, d: &[u8]) {
        if d.len() != 28 {
            return self.status(ty::HUB_LINK_KEY, status::INCORRECT_PARAMETERS, 0);
        }
        self.status(ty::HUB_LINK_KEY, 0, 0);
        let mut r = Reader::new(d);
        let _ = r.u8();
        let token = r.u16().unwrap_or(0);
        let op = r.u8().unwrap_or(0);
        let ieee = r.u64().unwrap_or(0);
        let key: [u8; 16] = r.array().unwrap_or([0; 16]);
        let st = match op {
            link_key_op::ADD => {
                self.link_keys.retain(|(i, _)| *i != ieee);
                self.link_keys.push((ieee, key));
                hub_status::OK
            }
            link_key_op::REMOVE => {
                self.link_keys.retain(|(i, _)| *i != ieee);
                hub_status::OK
            }
            _ => hub_status::INVALID_PARAMETER,
        };
        let rsp = LinkKeyRsp {
            token,
            status: st,
            zps_status: 0,
            ieee,
        };
        self.emit(ty::HUB_LINK_KEY_RSP, &rsp.encode(), 0);
    }

    fn ocb(&mut self, t: u16, d: &[u8]) {
        let len = match t {
            ty::OCB_UNLOCK => 14,
            ty::OCB_LINK_KEY => 8,
            _ => 6,
        };
        if d.len() != len {
            return self.status(t, status::INCORRECT_PARAMETERS, 0);
        }
        self.status(t, 0, 0);
        let mut r = Reader::new(d);
        let _ = r.bytes(2);
        let txn = r.u32().unwrap_or(0);
        let refuse = t != ty::OCB_CHALLENGE && self.ocb_refusals > 0;
        if refuse {
            self.ocb_refusals -= 1;
            self.unlocked = None;
        }
        let unlocked = self.unlocked == Some(txn);
        match t {
            ty::OCB_CHALLENGE => {
                let nonce = self.random();
                self.challenge = Some((txn, nonce));
                self.unlocked = None;
                let rsp = ocb_challenge_response(txn, nonce);
                self.emit(ty::OCB_CHALLENGE_RSP, &rsp, 0);
            }
            ty::OCB_UNLOCK => {
                let nonce = r.u32().unwrap_or(0);
                let conf = r.u32().unwrap_or(0);
                let ok = !refuse
                    && self.challenge == Some((txn, nonce))
                    && conf == nonce ^ txn ^ OCB_CONFIRM_MAGIC;
                self.unlocked = ok.then_some(txn);
                let st = if ok {
                    ocb_status::OK
                } else {
                    ocb_status::LOCKED
                };
                self.emit(ty::OCB_UNLOCK_RSP, &ocb_unlock_response(txn, st), 0);
            }
            ty::OCB_SECRET_CORE => {
                let n = self.network.unwrap_or_default();
                let up = self.network.is_some();
                let rsp = SecretCore {
                    txn,
                    status: if unlocked {
                        ocb_status::OK
                    } else {
                        ocb_status::LOCKED
                    },
                    available: if unlocked && up {
                        ocb_avail::NWK_KEY
                            | ocb_avail::NWK_OUT_COUNTER
                            | ocb_avail::TC_LINK_KEY
                            | ocb_avail::APS_OUT_COUNTER
                    } else {
                        0
                    },
                    limitations: 0x1F,
                    nwk_seq: n.key_seq,
                    nwk_key: if unlocked && up { n.key } else { [0; 16] },
                    nwk_out: n.nwk_frame_counter,
                    tc_type: 0,
                    tc_key: if unlocked {
                        *b"ZigBeeAlliance09"
                    } else {
                        [0; 16]
                    },
                    tc_out: 77,
                    tc_in: 0,
                };
                self.emit(ty::OCB_SECRET_CORE_RSP, &rsp.encode(), 0);
            }
            ty::OCB_LINK_KEY => {
                let kind = r.u8().unwrap_or(0);
                let index = r.u8().unwrap_or(0);
                let found = (kind == ocb_kind::FLASH_TCLK)
                    .then(|| self.link_keys.get(usize::from(index)).copied())
                    .flatten();
                let status = match (unlocked, found) {
                    (false, _) => ocb_status::LOCKED,
                    (true, None) => ocb_status::NOT_FOUND,
                    (true, Some(_)) => ocb_status::OK,
                };
                let (eui64, key) = found.unwrap_or((0, [0; 16]));
                let mut rsp = OcbLinkKey {
                    txn,
                    status,
                    kind,
                    index,
                    eui64,
                    available: if status == ocb_status::OK {
                        ocb_avail::TC_LINK_KEY | ocb_avail::EUI
                    } else {
                        0
                    },
                    key_type: 0,
                    key,
                    aps_out: 0,
                    aps_in: 0,
                };
                if let Some(f) = self.tamper_link_key {
                    f(&mut rsp);
                }
                self.emit(ty::OCB_LINK_KEY_RSP, &rsp.encode(), 0);
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------ hooks

    /// APS sends the radio took.
    pub fn sent(&self) -> &[ApsSend] {
        &self.sent
    }

    /// Commands received, in order (stalled ones too).
    pub fn commands(&self) -> &[u16] {
        &self.commands
    }

    /// The next `n` unlocks or key reads are refused `LOCKED`.
    pub fn refuse_key_export(&mut self, n: u32) {
        self.ocb_refusals = n;
    }

    /// While `on`, outcome frames are held back.
    pub fn hold_confirms(&mut self, on: bool) {
        self.hold = on;
    }

    /// The held outcome frames go out, oldest first.
    pub fn release_confirms(&mut self) {
        while let Some(b) = self.held.pop_front() {
            self.out.extend(b);
        }
    }

    /// The next `n` acknowledged APS sends are refused as ZPS refuses them
    /// out of APS ACK handles (`0x9999` `0x83`, then `STACK_REFUSED` with
    /// `0xA3`).
    pub fn refuse_ack_handles(&mut self, n: u32) {
        self.no_ack_handle = n;
    }

    /// Unicasts to `nwk` wait for a route discovery (`0xD4` at once) that
    /// fails: their outcome waits for [`Self::release_confirms`].
    pub fn set_route_pending(&mut self, nwk: u16, on: bool) {
        self.route_pending.retain(|n| *n != nwk);
        if on {
            self.route_pending.push(nwk);
        }
    }

    /// The next `n` APS sends are refused `NO_BUFFER`.
    pub fn busy_sends(&mut self, n: u32) {
        self.busy = n;
    }

    /// Unicasts to `nwk` fail with `MAC_NO_ACK`.
    pub fn set_unreachable(&mut self, nwk: u16, on: bool) {
        self.unreachable.retain(|n| *n != nwk);
        if on {
            self.unreachable.push(nwk);
        }
    }

    /// Commands of type `t` get no answer at all (`None`: all answered).
    pub fn stall(&mut self, t: Option<u16>) {
        self.stall = t;
    }

    /// The radio restarts by itself (watchdog, power).
    pub fn spontaneous_reset(&mut self) {
        self.boot(0x00);
    }

    /// The radio restarts and its restart frames are lost (a link that was
    /// down): passthrough off, a new boot nonce, nothing sent.
    pub fn silent_reset(&mut self) {
        let keep = self.out.len();
        self.boot(0x00);
        self.out.truncate(keep);
    }

    /// Sends a frame as given (a capture of a real radio's).
    pub fn frame(&mut self, t: u16, data: &[u8], lqi: u8) {
        self.emit(t, data, lqi);
    }

    /// `nwk` polls: the frames held for it go out.
    pub fn child_poll(&mut self, nwk: u16) {
        let (mine, rest): (Vec<_>, Vec<_>) = self.indirect.drain(..).partition(|(n, _)| *n == nwk);
        self.indirect = rest;
        for (_, b) in mine {
            if self.hold {
                self.held.push_back(b);
            } else {
                self.out.extend(b);
            }
        }
    }

    /// `nwk` sends the hub an APS frame: `0x8D35` with passthrough on, else
    /// the stock raw `0x8002`.
    #[allow(clippy::too_many_arguments)]
    pub fn incoming(
        &mut self,
        nwk: u16,
        src_ep: u8,
        dst_ep: u8,
        profile: u16,
        cluster: u16,
        payload: &[u8],
        lqi: u8,
    ) {
        let on = if dst_ep == 0 {
            mode::PASSTHROUGH_ZDO
        } else {
            mode::PASSTHROUGH_ZCL
        };
        if self.mode & on == 0 {
            let mut d = vec![0x00];
            d.extend_from_slice(&profile.to_be_bytes());
            d.extend_from_slice(&cluster.to_be_bytes());
            d.extend_from_slice(&[src_ep, dst_ep, addr_mode::NWK]);
            d.extend_from_slice(&nwk.to_be_bytes());
            d.push(addr_mode::NWK);
            d.extend_from_slice(&[0x00, 0x00]);
            d.extend_from_slice(payload);
            self.emit(ty::DATA_INDICATION, &d, lqi);
            return;
        }
        let ind = self.indication(nwk, src_ep, dst_ep, profile, cluster, payload, false);
        self.emit(ty::HUB_APS_IND, &ind, lqi);
    }

    /// A device joins the coordinator directly and announces itself.
    pub fn join(&mut self, ieee: u64, nwk: u16, capability: u8, rejoin: bool) {
        let j = Joined {
            nwk,
            ieee,
            capability,
            rejoin: Some(u8::from(rejoin)),
        };
        self.emit(ty::DEVICE_ANNOUNCE, &j.encode(), 200);
        if !self.cfg.devices.iter().any(|d| d.ieee == ieee) {
            self.cfg.devices.push(SimDevice {
                ieee,
                nwk,
                sleepy: capability & 0x08 == 0,
            });
        }
        if self.mode & mode::PASSTHROUGH_ZDO != 0 {
            let mut p = vec![0x80];
            p.extend_from_slice(&nwk.to_le_bytes());
            p.extend_from_slice(&ieee.to_le_bytes());
            p.push(capability);
            let ind = self.indication(nwk, 0, 0, 0, 0x0013, &p, true);
            self.emit(ty::HUB_APS_IND, &ind, 200);
        }
    }

    /// A device leaves.
    pub fn leave(&mut self, ieee: u64, rejoin: bool) {
        let l = Leave { ieee, rejoin };
        self.emit(ty::LEAVE_INDICATION, &l.encode(), 0);
    }

    /// Raw bytes from the radio (noise, broken frames).
    pub fn raw(&mut self, bytes: &[u8]) {
        self.out.extend(bytes.iter().copied());
    }

    /// The network runs.
    pub fn running(&self) -> bool {
        self.network.is_some()
    }

    pub fn network(&self) -> Option<SimNetwork> {
        self.network
    }

    pub fn mode(&self) -> u8 {
        self.mode
    }

    /// Restarts so far.
    pub fn resets(&self) -> u32 {
        self.resets
    }

    /// Joining open (seconds the last permit asked).
    pub fn permit(&self) -> u8 {
        self.permit
    }

    pub fn groups(&self) -> &[(u8, u16)] {
        &self.groups
    }

    pub fn link_keys(&self) -> &[(u64, [u8; 16])] {
        &self.link_keys
    }

    pub fn manufacturer_code(&self) -> u16 {
        self.manuf
    }

    /// The stack reports its network up or down from now on (a start it
    /// refused, or accepted again).
    pub fn set_network_up(&mut self, up: bool) {
        self.nwk_started = up;
    }

    /// An unsolicited `0x8024` for the stored network (status 4, already
    /// on a network): a network-state report the host did not ask for.
    pub fn report_formed(&mut self) {
        if let Some(n) = self.network {
            let f = Formed {
                status: formed::ON_A_NETWORK,
                nwk: 0,
                ieee: self.cfg.ieee,
                channel: n.channel,
            };
            self.emit(ty::NETWORK_JOINED_FORMED, &f.encode(), 0);
        }
    }

    /// Another radio from the next boot on: `HUB_INFO` reports `ieee`.
    pub fn set_ieee(&mut self, ieee: u64) {
        self.cfg.ieee = ieee;
    }

    /// Every page of `HUB_TABLE_PAGE` table `t` fails from now on.
    pub fn fail_table(&mut self, t: Option<u8>) {
        self.failing_table = t;
    }

    /// The cursor of `HUB_TABLE_PAGE` table `t` does not advance from now
    /// on: every page names its own start as the next one.
    pub fn stick_table(&mut self, t: Option<u8>) {
        self.stuck_table = t;
    }

    /// The next `n` commands of type `t` are answered `BUSY` (the outer
    /// `0x8000`).
    pub fn busy_commands(&mut self, t: u16, n: u32) {
        self.busy_commands = (t, n);
    }

    /// `f` changes every `OCB_LINK_KEY` answer from now on.
    pub fn tamper_link_key(&mut self, f: Option<fn(&mut OcbLinkKey)>) {
        self.tamper_link_key = f;
    }

    /// `f` changes every `HUB_NET_STATE` answer from now on.
    pub fn tamper_net_state(&mut self, f: Option<fn(&mut HubNetState)>) {
        self.tamper = f;
    }

    pub fn ieee(&self) -> u64 {
        self.cfg.ieee
    }

    /// The APS counter of the last accepted send.
    pub fn aps_counter(&self) -> u8 {
        self.aps_counter
    }
}

/// The simulated radio, shared with its transport.
#[derive(Clone)]
pub struct Sim {
    ncp: Arc<Mutex<Ncp>>,
}

impl Sim {
    /// A radio with `cfg`, its transport and a clock.
    pub fn new(cfg: SimConfig) -> (Sim, SimTransport, SystemClock) {
        let ncp = Arc::new(Mutex::new(Ncp::new(cfg)));
        (
            Sim { ncp: ncp.clone() },
            SimTransport { ncp },
            SystemClock::default(),
        )
    }

    /// Acts on the radio.
    pub fn ncp<R>(&self, f: impl FnOnce(&mut Ncp) -> R) -> R {
        f(&mut self.ncp.lock().unwrap())
    }
}

/// The host's side of the simulated UART.
pub struct SimTransport {
    ncp: Arc<Mutex<Ncp>>,
}

impl Transport for SimTransport {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        self.ncp.lock().unwrap().input(data);
        Ok(())
    }

    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        let t = Instant::now();
        loop {
            {
                let mut n = self.ncp.lock().unwrap();
                if !n.out.is_empty() {
                    let k = buf.len().min(n.out.len());
                    for (d, s) in buf.iter_mut().zip(n.out.drain(..k)) {
                        *d = s;
                    }
                    return Ok(k);
                }
            }
            if t.elapsed() >= timeout {
                return Ok(0);
            }
            std::thread::sleep(Duration::from_millis(1).min(timeout));
        }
    }

    fn discard_input(&mut self) -> io::Result<()> {
        self.ncp.lock().unwrap().out.clear();
        Ok(())
    }
}
