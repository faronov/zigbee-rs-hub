//! A simulated Z-Stack 3.x.0 coordinator (Koenkk's ZNP builds) speaking
//! MT over an in-memory UART on a virtual clock, for host tests and
//! `hubctl --backend znp --sim`.
//!
//! The model keeps its NV like the real NCP (OSAL items and the extended
//! tables, the 32-bit-aligned structures), loses its RAM state (AF
//! endpoints, the ZDO callback registration, the BDB channel, the running
//! network) on every reset, honours `ZCD_NV_STARTUP_OPTION`, forms a
//! network from the NV commissioning items on BDB formation (and on
//! `ZDO_STARTUP_FROM_APP` without one, as the real stack does), and
//! answers data requests with `AF_DATA_CONFIRM` for unicasts and groups
//! of a non-ZDO source endpoint only. Behaviour without a document
//! (timings, statuses of corner cases) is a choice, marked UNVERIFIED in
//! `docs/znp-backend.md`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use crate::command::{Callback, DeviceInfo, Incoming, Request, Response, Version, id};
use crate::frame::{Deframer, Frame};
use crate::host::{Clock, Transport};
use crate::types::*;

/// The simulated network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SimNetwork {
    pub pan_id: u16,
    pub ext_pan_id: [u8; 8],
    pub channel: u8,
    pub channel_mask: u32,
    pub key: [u8; 16],
    pub key_seq: u8,
    pub update_id: u8,
    pub nwk_frame_counter: u32,
}

impl Default for SimNetwork {
    fn default() -> Self {
        SimNetwork {
            pan_id: 0x1A62,
            ext_pan_id: [0xDD; 8],
            channel: 15,
            channel_mask: 1 << 15,
            key: [
                0x01, 0x03, 0x05, 0x07, 0x09, 0x0B, 0x0D, 0x0F, 0x00, 0x02, 0x04, 0x06, 0x08, 0x0A,
                0x0C, 0x0D,
            ],
            key_seq: 0,
            update_id: 0,
            nwk_frame_counter: 1000,
        }
    }
}

/// How late the simulated coordinator reports itself started after a BDB
/// formation with an application endpoint registered (see
/// `Request::BdbStartCommissioning`).
pub const FORMATION_WITH_ENDPOINTS_MS: u64 = 90_000;

/// How much later the raw copy of a ZDO response (`ZDO_MSG_CB_INCOMING`)
/// reaches the host than its own AREQ (`ZDO_*_RSP`). Z-Stack sends both:
/// `ZDP_IncomingData` (`zd_profile.c`) posts the raw frame to the MT task
/// as an OSAL message (`ZDO_SendMsgCBs`), then calls `MT_ZdoDirectCB`,
/// which sends the AREQ at once; the raw copy follows when the MT task
/// runs, about 7 ms later. A host that takes the first copy meets the
/// second while it waits for its next answer.
pub const MSG_CB_LAG_MS: u64 = 8;

/// Mgmt_Lqi_rsp and Mgmt_Rtg_rsp entries per page (Z-Stack's
/// `ZDO_MAX_LQI_ITEMS`, `ZDO_MAX_RTG_ITEMS`).
const LQI_PAGE: usize = 3;
const RTG_PAGE: usize = 10;

/// Simulator parameters.
#[derive(Debug, Clone)]
pub struct SimConfig {
    /// The chip's factory IEEE (wire order).
    pub ieee: [u8; 8],
    /// `SYS_PING` capabilities.
    pub capabilities: u16,
    /// `SYS_VERSION`.
    pub version: Version,
    /// The NV holds this network at the start.
    pub formed: bool,
    pub network: SimNetwork,
    pub tclk_seed: [u8; 16],
    /// `UTIL_ASSOC_FIND_DEVICE` entry size: 36 aligned (ARM), 28 packed.
    pub assoc_entry: usize,
    /// The extended NV commands exist (Z-Stack 3.x.0; 3.0.x has none).
    pub ex_nv: bool,
    /// The APS group table.
    pub groups: usize,
    /// Entries of the address manager, TCLK, APS key data and NWK
    /// security material tables.
    pub addr_mgr: u16,
    pub tclk_table: u16,
    pub aps_key_table: u16,
    /// Entries of the APS link key table.
    pub aps_link_table: u16,
    pub sec_material: u16,
    /// Delay of indications after the request that causes them (ms).
    pub latency_ms: u64,
    /// Devices the address manager holds at the start: IEEE (wire order),
    /// NWK, a child of the coordinator.
    pub devices: Vec<([u8; 8], u16, bool)>,
    /// How long a BDB formation takes to report the coordinator started
    /// (ms; a noisy channel).
    pub formation_ms: u64,
    /// How long it boots after a reset (ms): `SYS_RESET_IND` then; frames
    /// of the host before it are lost (a CC2652P stick: 3.6 to 4.4 s
    /// after its reset line).
    pub boot_ms: u64,
}

impl Default for SimConfig {
    fn default() -> Self {
        SimConfig {
            ieee: [0xD4, 0xC3, 0xB2, 0xA1, 0x00, 0x4B, 0x12, 0x00],
            capabilities: 0x07D9,
            version: Version {
                transport: 2,
                product: product::ZSTACK_3X0,
                major: 2,
                minor: 7,
                maint: 1,
                code_revision: Some(20250321),
            },
            formed: true,
            network: SimNetwork::default(),
            tclk_seed: core::array::from_fn(|i| 0x5C ^ (i as u8 * 0x11)),
            assoc_entry: AssocDevice::SIZE,
            ex_nv: true,
            groups: 16,
            addr_mgr: 40,
            tclk_table: 40,
            aps_key_table: 8,
            aps_link_table: 8,
            sec_material: 4,
            latency_ms: 20,
            devices: Vec::new(),
            formation_ms: 0,
            boot_ms: 400,
        }
    }
}

/// A data request the simulated NCP accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentData {
    pub mode: u8,
    /// NWK or group (non-IEEE modes).
    pub nwk: u16,
    pub ieee: Option<[u8; 8]>,
    pub dst_ep: u8,
    pub src_ep: u8,
    pub cluster: u16,
    pub tsn: u8,
    pub options: u8,
    pub data: Vec<u8>,
}

/// A test's action when the NCP takes a request ([`SimZnp::on_request`]).
pub struct Hook(pub Box<dyn FnMut() + Send>);

impl std::fmt::Debug for Hook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Hook")
    }
}

/// The simulated Z-Stack.
#[derive(Debug)]
pub struct SimZnp {
    cfg: SimConfig,
    osal: BTreeMap<u16, Vec<u8>>,
    ex: BTreeMap<(u16, u16), Vec<u8>>,
    // RAM.
    running: bool,
    dev_state: u8,
    endpoints: Vec<(u8, u16)>,
    /// The AF endpoints' input and output clusters (`Match_Desc_req`).
    clusters: BTreeMap<u8, (Vec<u16>, Vec<u16>)>,
    msg_cb: bool,
    bdb_primary: u32,
    permit_until: u64,
    tx_power: i8,
    /// Groups (endpoint, group): the APS group table (kept in NV).
    groups: Vec<(u8, u16)>,
    /// Install-code keys of the trust center (IEEE, key; kept in NV,
    /// Z-Stack's TCLK entries with their install code entry).
    ic_keys: Vec<([u8; 8], [u8; 16])>,
    /// `bdbJoinUsesInstallCodeKey` (RAM).
    join_uses_ic: bool,
    // Test control.
    sent: Vec<SentData>,
    /// What the stack's ZDO server answered devices on its own.
    zdo_answers: Vec<SentData>,
    requests: Vec<(u8, u8)>,
    unreachable: BTreeSet<u16>,
    busy: u32,
    hold_confirms: bool,
    held: Vec<Frame>,
    /// Sleepy children: a unicast to one waits in the indirect queue
    /// ([`Self::indirect`]) until the child polls ([`Self::child_poll`]).
    sleepy: BTreeSet<u16>,
    /// The confirms of the frames waiting for a sleepy child's poll.
    indirect: Vec<(u16, Frame)>,
    stalled: Option<(u8, u8)>,
    slow: Option<(u8, u8, u64)>,
    early: Option<((u8, u8), Vec<Callback>)>,
    hook: Option<((u8, u8), Hook)>,
    mute_after: Option<u32>,
    mute: bool,
    booting_until: u64,
    removals: Vec<([u8; 8], u16)>,
    resets: u32,
    /// The routing table (destination, status, next hop).
    routes: Vec<(u16, u8, u16)>,
    /// Devices behind routers ([`SimZnp::route`]): (device, relays in
    /// Route Record order).
    paths: Vec<(u16, Vec<u16>)>,
    /// Sequence number of the ZDO responses it reports.
    zdo_seq: u8,
    // I/O.
    out: VecDeque<(u64, Frame)>,
    now: u64,
}

const NOT_USED_ASSOC: u8 = node_relation::NOT_USED;

/// ZDO `Match_Desc_req`.
const MATCH_DESC_REQ: u16 = 0x0006;

/// A `Match_Desc_req` with its sequence number.
struct MatchDescReq {
    tsn: u8,
    /// NWKAddrOfInterest.
    aoi: u16,
    profile: u16,
    ins: Vec<u16>,
    outs: Vec<u16>,
}

impl MatchDescReq {
    fn parse(p: &[u8]) -> Option<MatchDescReq> {
        let list = |p: &[u8], at: usize| -> Option<(Vec<u16>, usize)> {
            let n = usize::from(*p.get(at)?);
            let b = p.get(at + 1..at + 1 + 2 * n)?;
            Some((
                b.chunks(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect(),
                at + 1 + 2 * n,
            ))
        };
        let (ins, at) = list(p, 5)?;
        let (outs, _) = list(p, at)?;
        Some(MatchDescReq {
            tsn: *p.first()?,
            aoi: u16::from_le_bytes([*p.get(1)?, *p.get(2)?]),
            profile: u16::from_le_bytes([*p.get(3)?, *p.get(4)?]),
            ins,
            outs,
        })
    }
}

impl SimZnp {
    pub fn new(cfg: SimConfig) -> SimZnp {
        let mut s = SimZnp {
            osal: BTreeMap::new(),
            ex: BTreeMap::new(),
            running: false,
            dev_state: dev_state::HOLD,
            endpoints: Vec::new(),
            clusters: BTreeMap::new(),
            msg_cb: false,
            bdb_primary: 0,
            permit_until: 0,
            tx_power: 5,
            groups: Vec::new(),
            ic_keys: Vec::new(),
            join_uses_ic: false,
            sent: Vec::new(),
            zdo_answers: Vec::new(),
            requests: Vec::new(),
            unreachable: BTreeSet::new(),
            busy: 0,
            hold_confirms: false,
            held: Vec::new(),
            sleepy: BTreeSet::new(),
            indirect: Vec::new(),
            stalled: None,
            slow: None,
            early: None,
            hook: None,
            mute_after: None,
            mute: false,
            booting_until: 0,
            removals: Vec::new(),
            resets: 0,
            routes: Vec::new(),
            paths: Vec::new(),
            zdo_seq: 0,
            out: VecDeque::new(),
            now: 0,
            cfg,
        };
        s.factory_nv();
        if s.cfg.formed {
            let n = s.cfg.network;
            s.write_network(&n);
        }
        for (ieee, nwk, child) in s.cfg.devices.clone() {
            s.add_device(ieee, nwk, child, Some(0));
        }
        s
    }

    /// The NV of a freshly flashed coordinator.
    fn factory_nv(&mut self) {
        let c = &self.cfg;
        let mut nib = Nib::blank();
        nib.set_pan_id(0xFFFE);
        let tables = [
            (exnv::ADDRMGR, c.addr_mgr, AddrMgrEntry::empty().encode()),
            (
                exnv::TCLK_TABLE,
                c.tclk_table,
                TclkDevEntry::empty().encode(),
            ),
            (
                exnv::APS_KEY_DATA_TABLE,
                c.aps_key_table,
                ApsKeyData {
                    key: [0; 16],
                    tx_counter: 0,
                    rx_counter: 0,
                }
                .encode(),
            ),
            (
                exnv::NWK_SEC_MATERIAL_TABLE,
                c.sec_material,
                NwkSecMaterial {
                    frame_counter: 0,
                    ext_pan_id: [0; 8],
                }
                .encode(),
            ),
        ];
        let link_table = encode_link_key_table(
            &[],
            2 + ApsLinkKeyEntry::SIZE * usize::from(c.aps_link_table),
        );
        let items: [(u16, Vec<u8>); 18] = [
            (nv::EXTADDR, c.ieee.to_vec()),
            (nv::STARTUP_OPTION, vec![0]),
            (nv::NIB, nib.0),
            (nv::LOGICAL_TYPE, vec![LOGICAL_TYPE_COORDINATOR]),
            (nv::PANID, 0xFFFFu16.to_le_bytes().to_vec()),
            (nv::EXTENDED_PAN_ID, vec![0; 8]),
            (nv::APS_USE_EXT_PANID, vec![0; 8]),
            (nv::CHANLIST, (1u32 << 11).to_le_bytes().to_vec()),
            (nv::PRECFGKEY, vec![0; 16]),
            (nv::PRECFGKEYS_ENABLE, vec![0]),
            (nv::TCLK_SEED, c.tclk_seed.to_vec()),
            (nv::NWK_ACTIVE_KEY_INFO, vec![0; NwkKeyDesc::SIZE]),
            (nv::NWK_ALTERN_KEY_INFO, vec![0; NwkKeyDesc::SIZE]),
            (nv::APS_LINK_KEY_TABLE, link_table),
            (nv::CONCENTRATOR_ENABLE, vec![0]),
            (nv::ZDO_DIRECT_CB, vec![0]),
            (nv::BCAST_DELIVERY_TIME, vec![30]),
            (nv::BDBNODEISONANETWORK, vec![0]),
        ];
        for (id, v) in items {
            self.osal.insert(id, v);
        }
        for (item, n, fill) in tables {
            for sub in 0..n {
                self.ex.insert((item, sub), fill.clone());
            }
        }
    }

    /// Writes `n` as the formed network.
    fn write_network(&mut self, n: &SimNetwork) {
        let mut nib = self.nib();
        nib.set_pan_id(n.pan_id);
        nib.set_ext_pan_id(n.ext_pan_id);
        nib.set_channel(n.channel);
        nib.set_channel_list(n.channel_mask);
        nib.set_update_id(n.update_id);
        nib.set_key_loaded(true);
        nib.set_security_level(5);
        nib.set_dev_address(0);
        self.osal.insert(nv::NIB, nib.0);
        let key = NwkKeyDesc {
            seq: n.key_seq,
            key: n.key,
        };
        self.osal.insert(nv::NWK_ACTIVE_KEY_INFO, key.encode());
        self.osal.insert(nv::NWK_ALTERN_KEY_INFO, key.encode());
        self.osal.insert(nv::EXTENDED_PAN_ID, n.ext_pan_id.to_vec());
        self.osal
            .insert(nv::APS_USE_EXT_PANID, n.ext_pan_id.to_vec());
        self.osal.insert(nv::PANID, n.pan_id.to_le_bytes().to_vec());
        self.osal.insert(nv::BDBNODEISONANETWORK, vec![1]);
        self.set_frame_counter(n.ext_pan_id, n.nwk_frame_counter);
    }

    fn set_frame_counter(&mut self, epid: [u8; 8], fc: u32) {
        let n = self.cfg.sec_material;
        let mut slot = None;
        for sub in 0..n {
            let e = NwkSecMaterial::decode(&self.ex[&(exnv::NWK_SEC_MATERIAL_TABLE, sub)]).unwrap();
            if e.ext_pan_id == epid {
                slot = Some(sub);
                break;
            }
            if slot.is_none() && e.ext_pan_id == [0; 8] {
                slot = Some(sub);
            }
        }
        if let Some(sub) = slot {
            let e = NwkSecMaterial {
                frame_counter: fc,
                ext_pan_id: epid,
            };
            self.ex
                .insert((exnv::NWK_SEC_MATERIAL_TABLE, sub), e.encode());
        }
    }

    pub fn config(&self) -> &SimConfig {
        &self.cfg
    }

    pub fn nib(&self) -> Nib {
        Nib::decode(&self.osal[&nv::NIB]).unwrap()
    }

    fn ieee(&self) -> [u8; 8] {
        self.osal
            .get(&nv::EXTADDR)
            .and_then(|v| v.as_slice().try_into().ok())
            .unwrap_or(self.cfg.ieee)
    }

    /// The network NV holds (formed and on a network).
    pub fn formed(&self) -> bool {
        self.nib().formed() && self.osal.get(&nv::BDBNODEISONANETWORK) == Some(&vec![1])
    }

    /// The network runs.
    pub fn running(&self) -> bool {
        self.running
    }

    /// The running (or stored) network.
    pub fn network(&self) -> SimNetwork {
        let nib = self.nib();
        let key = NwkKeyDesc::decode(&self.osal[&nv::NWK_ACTIVE_KEY_INFO]).unwrap();
        SimNetwork {
            pan_id: nib.pan_id(),
            ext_pan_id: nib.ext_pan_id(),
            channel: nib.channel(),
            channel_mask: nib.channel_list(),
            key: key.key,
            key_seq: key.seq,
            update_id: nib.update_id(),
            nwk_frame_counter: self.frame_counter(),
        }
    }

    /// The NWK frame counter of the network NV holds.
    pub fn frame_counter(&self) -> u32 {
        let epid = self.nib().ext_pan_id();
        (0..self.cfg.sec_material)
            .filter_map(|s| self.ex.get(&(exnv::NWK_SEC_MATERIAL_TABLE, s)))
            .filter_map(|v| NwkSecMaterial::decode(v).ok())
            .find(|e| e.ext_pan_id == epid)
            .map_or(0, |e| e.frame_counter)
    }

    /// OSAL NV item (tests).
    pub fn osal(&self, id: u16) -> Option<&Vec<u8>> {
        self.osal.get(&id)
    }

    /// Extended NV item (tests).
    pub fn ex_item(&self, item: u16, sub: u16) -> Option<&Vec<u8>> {
        self.ex.get(&(item, sub))
    }

    /// Registered endpoints.
    pub fn endpoints(&self) -> Vec<u8> {
        self.endpoints.iter().map(|(e, _)| *e).collect()
    }

    /// The ZDO callback registration.
    pub fn msg_cb(&self) -> bool {
        self.msg_cb
    }

    /// Data requests accepted so far.
    pub fn sent(&self) -> &[SentData] {
        &self.sent
    }

    /// The ZDO responses the stack sent devices on its own since the last
    /// call (`Match_Desc_rsp`), as data requests from endpoint 0.
    pub fn take_zdo_answers(&mut self) -> Vec<SentData> {
        std::mem::take(&mut self.zdo_answers)
    }

    /// `(subsystem, id)` of every request the NCP got.
    pub fn requests(&self) -> &[(u8, u8)] {
        &self.requests
    }

    /// Joining is open on the coordinator.
    pub fn permit_open(&self) -> bool {
        self.now < self.permit_until
    }

    /// A group an endpoint is in from an earlier run (it is kept in NV).
    pub fn left_in_group(&mut self, ep: u8, group: u16) {
        self.groups.push((ep, group));
    }

    /// Groups of endpoint `ep`.
    pub fn groups(&self, ep: u8) -> Vec<u16> {
        self.groups
            .iter()
            .filter(|(e, _)| *e == ep)
            .map(|(_, g)| *g)
            .collect()
    }

    pub fn tx_power(&self) -> i8 {
        self.tx_power
    }

    /// The trust center's install-code keys (IEEE in wire order, key).
    pub fn ic_keys(&self) -> &[([u8; 8], [u8; 16])] {
        &self.ic_keys
    }

    /// `bdbJoinUsesInstallCodeKey`.
    pub fn join_uses_ic(&self) -> bool {
        self.join_uses_ic
    }

    /// The trust center's answer to a new device `ieee` that holds the
    /// link key `key`: `None` refused (joining closed, or
    /// `bdbJoinUsesInstallCodeKey` and no install code of its own), else
    /// whether it could read the network key, sent encrypted with its
    /// install code's key if the trust center has one, else with the
    /// well-known key.
    pub fn tc_admits(&self, ieee: [u8; 8], key: [u8; 16]) -> Option<bool> {
        if !self.permit_open() {
            return None;
        }
        let own = self
            .ic_keys
            .iter()
            .find(|(e, _)| *e == ieee)
            .map(|(_, k)| *k);
        if self.join_uses_ic && own.is_none() {
            return None;
        }
        Some(own.unwrap_or(*b"ZigBeeAlliance09") == key)
    }

    /// `ZDO_EXT_SEC_APS_REMOVE_REQ`s and `ZDO_REMOVE_LINK_KEY`s (parent
    /// 0xFFFF).
    pub fn removals(&self) -> &[([u8; 8], u16)] {
        &self.removals
    }

    /// Resets the NCP has done.
    pub fn resets(&self) -> u32 {
        self.resets
    }

    /// Unicasts to `nwk` fail: `MAC_NO_ACK`, or `APS_NO_ACK` when an APS
    /// acknowledgement was asked for.
    pub fn set_unreachable(&mut self, nwk: u16, on: bool) {
        if on {
            self.unreachable.insert(nwk);
        } else {
            self.unreachable.remove(&nwk);
        }
    }

    /// The next `n` data requests are refused with `MEM_ERROR`.
    pub fn busy_sends(&mut self, n: u32) {
        self.busy = n;
    }

    /// Holds `AF_DATA_CONFIRM`s until [`Self::release_confirms`].
    pub fn hold_confirms(&mut self, on: bool) {
        self.hold_confirms = on;
    }

    pub fn held_confirms(&self) -> usize {
        self.held.len()
    }

    pub fn release_confirms(&mut self) {
        let now = self.now;
        for f in std::mem::take(&mut self.held) {
            self.out.push_back((now + 1, f));
        }
    }

    /// `nwk` is a sleepy child: unicasts to it wait for its poll
    /// ([`Self::child_poll`]); a reset drops what waits.
    pub fn set_sleepy(&mut self, nwk: u16, on: bool) {
        if on {
            self.sleepy.insert(nwk);
        } else {
            self.sleepy.remove(&nwk);
        }
    }

    /// Sleepy child `nwk` polls: the frames waiting for it go out and are
    /// confirmed, oldest first. Z-Stack reports no poll to the host.
    pub fn child_poll(&mut self, nwk: u16) {
        let now = self.now;
        let (mine, rest) = std::mem::take(&mut self.indirect)
            .into_iter()
            .partition(|f| f.0 == nwk);
        self.indirect = rest;
        for (_, f) in mine {
            self.out.push_back((now + 1, f));
        }
    }

    /// The NCP stops answering `(subsystem, id)` (`None`: answers again).
    pub fn stall(&mut self, cmd: Option<(u8, u8)>) {
        self.stalled = cmd;
    }

    /// The NCP answers `(subsystem, id)` only after `ms` (virtual), the
    /// answer's effect at once (`None`: at once again).
    pub fn slow(&mut self, cmd: Option<(u8, u8, u64)>) {
        self.slow = cmd;
    }

    /// Sends `cbs` right before the answer to the next `(subsystem, id)`
    /// (a device state that changes while the host reads), not changing
    /// the NCP's own state.
    pub fn callbacks_before_answer_to(&mut self, cmd: (u8, u8), cbs: Vec<Callback>) {
        self.early = Some((cmd, cbs));
    }

    /// Runs `f` (once) when the NCP takes the next `(subsystem, id)`,
    /// before it answers: something the test does meanwhile (a reconnect
    /// of the radio's link).
    pub fn on_request(&mut self, cmd: (u8, u8), f: Hook) {
        self.hook = Some((cmd, f));
    }

    /// The stack gets stuck ([`Self::mute`]) after `n` more frames of the
    /// host (`None`: never): a cut in the middle of a job.
    pub fn mute_after(&mut self, n: Option<u32>) {
        self.mute_after = n;
    }

    /// A stuck stack: no frame of the host gets an answer (nor has an
    /// effect), across resets too; it still boots and reports it.
    pub fn mute(&mut self, on: bool) {
        self.mute = on;
    }

    /// The board pulses its reset line.
    pub fn reset_line(&mut self) {
        self.reboot(0x01);
    }

    /// Sends an indication now.
    pub fn callback(&mut self, cb: Callback) {
        let now = self.now;
        self.out.push_back((now + 1, cb.frame()));
    }

    fn later(&mut self, ms: u64, cb: Callback) {
        let due = self.now + ms.max(1);
        let at = self
            .out
            .iter()
            .position(|(t, _)| *t > due)
            .unwrap_or(self.out.len());
        self.out.insert(at, (due, cb.frame()));
    }

    /// A ZDO response from `src` as Z-Stack reports it: its AREQ
    /// (`rsp_id`) after `ms`, then, with the ZDO callback registered, the
    /// raw frame (`cluster`) [`MSG_CB_LAG_MS`] later.
    fn zdo_response(&mut self, ms: u64, rsp_id: u8, src: u16, cluster: u16, payload: Vec<u8>) {
        if self.msg_cb {
            self.zdo_seq = self.zdo_seq.wrapping_add(1);
            self.later(
                ms + MSG_CB_LAG_MS,
                Callback::ZdoMsg {
                    src,
                    was_broadcast: false,
                    cluster,
                    security_use: false,
                    tsn: self.zdo_seq,
                    mac_dst: 0,
                    data: payload.clone(),
                },
            );
        }
        self.later(
            ms,
            Callback::ZdoRsp {
                id: rsp_id,
                src,
                payload,
            },
        );
    }

    /// A routing table entry (`status`: 0 active, 3 inactive, …).
    pub fn add_route(&mut self, dst: u16, next_hop: u16, status: u8) {
        self.routes.push((dst, status, next_hop));
    }

    /// `src` reaches the coordinator through `relays` (Route Record order:
    /// the first nearest `src`; empty: a neighbour) from now on: its Route
    /// Record updates the source route table (`ZDO_SRC_RTG_IND`), its
    /// frames come from the last relay (`MacSrcAddr`).
    pub fn route(&mut self, src: u16, relays: &[u16]) {
        self.paths.retain(|(d, _)| *d != src);
        self.paths.push((src, relays.to_vec()));
        self.callback(Callback::SrcRtg {
            dst: src,
            relays: relays.to_vec(),
        });
    }

    /// A device joins through the trust center: its address manager entry
    /// (a child when `child`), its hashed link key, `ZDO_TC_DEV_IND`, then
    /// its announcement (`ZDO_END_DEVICE_ANNCE_IND` and, with the ZDO
    /// callback registered, `ZDO_MSG_CB_INCOMING`).
    pub fn join(&mut self, ieee: [u8; 8], nwk: u16, child: bool, capability: u8) {
        self.add_device(ieee, nwk, child, Some(3));
        let lat = self.cfg.latency_ms;
        self.later(
            lat,
            Callback::TcDevice {
                nwk,
                ieee,
                parent: if child { 0 } else { 0xFFFE },
            },
        );
        self.announce(ieee, nwk, capability, 2 * lat);
    }

    /// The device's Device_annce.
    pub fn announce(&mut self, ieee: [u8; 8], nwk: u16, capability: u8, after_ms: u64) {
        self.later(
            after_ms,
            Callback::EndDeviceAnnce {
                src: nwk,
                nwk,
                ieee,
                capabilities: capability,
            },
        );
        if self.msg_cb {
            let mut data = nwk.to_le_bytes().to_vec();
            data.extend_from_slice(&ieee);
            data.push(capability);
            self.later(
                after_ms,
                Callback::ZdoMsg {
                    src: nwk,
                    was_broadcast: true,
                    cluster: 0x0013,
                    security_use: false,
                    tsn: 0x80,
                    mac_dst: 0xFFFD,
                    data,
                },
            );
        }
    }

    /// Adds a device to the address manager (and its hashed key with
    /// `shift`).
    pub fn add_device(&mut self, ieee: [u8; 8], nwk: u16, child: bool, shift: Option<u8>) {
        let mut user = addr_mgr_user::SECURITY;
        if child {
            user |= addr_mgr_user::ASSOC;
        }
        let entry = AddrMgrEntry { user, nwk, ieee };
        let mut free = None;
        for sub in 0..self.cfg.addr_mgr {
            let e = AddrMgrEntry::decode(&self.ex[&(exnv::ADDRMGR, sub)]).unwrap();
            if e.ieee == ieee {
                free = Some(sub);
                break;
            }
            if free.is_none() && e.user == 0xFF {
                free = Some(sub);
            }
        }
        if let Some(sub) = free {
            self.ex.insert((exnv::ADDRMGR, sub), entry.encode());
        }
        if let Some(shift) = shift {
            let mut free = None;
            for sub in 0..self.cfg.tclk_table {
                let e = TclkDevEntry::decode(&self.ex[&(exnv::TCLK_TABLE, sub)]).unwrap();
                if e.ieee == ieee {
                    free = Some(sub);
                    break;
                }
                if free.is_none() && e.ieee == [0; 8] {
                    free = Some(sub);
                }
            }
            if let Some(sub) = free {
                let e = TclkDevEntry {
                    tx_counter: 4,
                    rx_counter: 2,
                    ieee,
                    key_attributes: key_attr::VERIFIED,
                    key_type: 0,
                    seed_shift: shift,
                };
                self.ex.insert((exnv::TCLK_TABLE, sub), e.encode());
            }
        }
    }

    /// The state of a device's hashed link key.
    pub fn set_key_attributes(&mut self, ieee: [u8; 8], attributes: u8) {
        for sub in 0..self.cfg.tclk_table {
            let item = self.ex.get_mut(&(exnv::TCLK_TABLE, sub)).unwrap();
            let e = TclkDevEntry::decode(item).unwrap();
            if e.ieee == ieee {
                let e = TclkDevEntry {
                    key_attributes: attributes,
                    ..e
                };
                *item = e.encode();
            }
        }
    }

    /// Devices of the address manager.
    pub fn devices(&self) -> Vec<AddrMgrEntry> {
        (0..self.cfg.addr_mgr)
            .filter_map(|s| self.ex.get(&(exnv::ADDRMGR, s)))
            .filter_map(|v| AddrMgrEntry::decode(v).ok())
            .filter(AddrMgrEntry::is_device)
            .collect()
    }

    /// The coordinator reports that a device left.
    pub fn leave(&mut self, ieee: [u8; 8], nwk: u16, rejoin: bool) {
        self.callback(Callback::Leave {
            nwk,
            ieee,
            request: false,
            remove: false,
            rejoin,
        });
    }

    /// An APS frame from a device reaches the coordinator: delivered to the
    /// destination endpoint if registered (a group frame to the member
    /// endpoints), a ZDO frame (profile 0) as `ZDO_MSG_CB_INCOMING`.
    #[allow(clippy::too_many_arguments)]
    pub fn incoming(
        &mut self,
        src: u16,
        src_ep: u8,
        dst_ep: u8,
        profile: u16,
        cluster: u16,
        group: Option<u16>,
        payload: &[u8],
        lqi: u8,
    ) {
        if profile == 0 {
            if cluster == MATCH_DESC_REQ {
                self.match_desc(src, payload);
            }
            if !self.msg_cb || payload.is_empty() {
                return;
            }
            self.callback(Callback::ZdoMsg {
                src,
                was_broadcast: false,
                cluster,
                security_use: false,
                tsn: payload[0],
                mac_dst: 0,
                data: payload[1..].to_vec(),
            });
            return;
        }
        let eps: Vec<u8> = match group {
            Some(g) => self
                .groups
                .iter()
                .filter(|(e, x)| *x == g && self.endpoints.iter().any(|(r, _)| r == e))
                .map(|(e, _)| *e)
                .collect(),
            None if dst_ep == 0xFF => self.endpoints.iter().map(|(e, _)| *e).collect(),
            None => self
                .endpoints
                .iter()
                .filter(|(e, _)| *e == dst_ep)
                .map(|(e, _)| *e)
                .collect(),
        };
        for ep in eps {
            let m = Incoming {
                group: group.unwrap_or(0),
                cluster,
                src,
                src_ieee: None,
                src_ep,
                dst_ep: ep,
                was_broadcast: false,
                lqi,
                security_use: false,
                timestamp: self.now as u32,
                tsn: 0,
                data: payload.to_vec(),
                mac_src: self
                    .paths
                    .iter()
                    .find(|(d, _)| *d == src)
                    .and_then(|(_, r)| r.last().copied())
                    .unwrap_or(src),
                radius: 29,
                ext: payload.len() > 100,
            };
            self.callback(Callback::Incoming(Box::new(m)));
        }
    }

    /// The NV holds network `n` from now on (another host wrote it).
    pub fn set_network(&mut self, n: SimNetwork) {
        self.write_network(&n);
    }

    /// Another host (Zigbee2MQTT, ZHA on the same bridge) took the stick
    /// meanwhile, as zigpy-znp and zigbee-herdsman do: a reset, network `n`
    /// written to NV and started, its own endpoint `ep` (Home Automation)
    /// and the ZDO callbacks registered. Its indications, the reset's
    /// `SYS_RESET_IND` included, went to that host.
    pub fn another_host_runs(&mut self, n: SimNetwork, ep: u8) {
        self.reboot(0x00);
        self.out.clear();
        self.booting_until = self.now;
        self.write_network(&n);
        self.running = true;
        self.dev_state = dev_state::ZB_COORD;
        self.endpoints.push((ep, 0x0104));
        self.msg_cb = true;
    }

    /// `Match_Desc_req` (ZDO `tsn | NWKAddrOfInterest | profile | in | out`)
    /// as Z-Stack's `ZDO_ProcessMatchDescReq` answers it: the AF endpoints
    /// with the profile (or any, for the wildcard 0xFFFF) and an input
    /// cluster among the input clusters asked for or an output cluster
    /// among the output ones. A request for another device, or one that
    /// matches nothing, is not answered (only broadcast ones are modelled).
    fn match_desc(&mut self, src: u16, payload: &[u8]) {
        let Some(req) = MatchDescReq::parse(payload) else {
            return;
        };
        let MatchDescReq {
            tsn,
            aoi,
            profile,
            ins,
            outs,
        } = req;
        if aoi != 0x0000 && aoi < 0xFFFC {
            return;
        }
        let eps: Vec<u8> = self
            .endpoints
            .iter()
            .filter(|(e, p)| {
                let (i, o) = self
                    .clusters
                    .get(e)
                    .map_or((&[][..], &[][..]), |(i, o)| (&i[..], &o[..]));
                (*p == profile || profile == 0xFFFF)
                    && (ins.iter().any(|c| i.contains(c)) || outs.iter().any(|c| o.contains(c)))
            })
            .map(|(e, _)| *e)
            .collect();
        if eps.is_empty() {
            return;
        }
        let mut data = vec![tsn, 0x00, 0x00, 0x00, eps.len() as u8];
        data.extend_from_slice(&eps);
        self.zdo_answers.push(SentData {
            mode: addr_mode::NWK,
            nwk: src,
            ieee: None,
            dst_ep: 0,
            src_ep: 0,
            cluster: MATCH_DESC_REQ | 0x8000,
            tsn,
            options: 0,
            data,
        });
    }

    /// The NCP restarts by itself (watchdog, brown-out).
    pub fn spontaneous_reset(&mut self) {
        self.reboot(0x02);
    }

    fn reboot(&mut self, reason: u8) {
        self.resets += 1;
        self.out.clear();
        self.held.clear();
        self.indirect.clear();
        self.running = false;
        self.dev_state = dev_state::HOLD;
        self.endpoints.clear();
        self.clusters.clear();
        self.msg_cb = false;
        self.bdb_primary = 0;
        self.permit_until = 0;
        self.join_uses_ic = false;
        self.routes.clear();
        let opt = self.osal.get(&nv::STARTUP_OPTION).map_or(0, |v| v[0]);
        if opt & startup_option::CLEAR_STATE != 0 {
            self.ic_keys.clear();
            let mut nib = Nib::blank();
            nib.set_pan_id(0xFFFE);
            self.osal.insert(nv::NIB, nib.0);
            self.osal.insert(nv::BDBNODEISONANETWORK, vec![0]);
            self.osal
                .insert(nv::NWK_ACTIVE_KEY_INFO, vec![0; NwkKeyDesc::SIZE]);
            self.osal
                .insert(nv::NWK_ALTERN_KEY_INFO, vec![0; NwkKeyDesc::SIZE]);
            self.groups.clear();
            for sub in 0..self.cfg.addr_mgr {
                self.ex
                    .insert((exnv::ADDRMGR, sub), AddrMgrEntry::empty().encode());
            }
            for sub in 0..self.cfg.tclk_table {
                self.ex
                    .insert((exnv::TCLK_TABLE, sub), TclkDevEntry::empty().encode());
            }
        }
        if opt & startup_option::CLEAR_CONFIG != 0 {
            for id in [nv::PANID, nv::EXTENDED_PAN_ID, nv::APS_USE_EXT_PANID] {
                if let Some(v) = self.osal.get_mut(&id) {
                    v.fill(if id == nv::PANID { 0xFF } else { 0 });
                }
            }
            self.osal.insert(nv::CONCENTRATOR_ENABLE, vec![0]);
            self.osal.insert(nv::ZDO_DIRECT_CB, vec![0]);
        }
        if opt != 0 {
            self.osal.insert(nv::STARTUP_OPTION, vec![0]);
        }
        let v = self.cfg.version;
        let boot = self.cfg.boot_ms;
        self.booting_until = self.now + boot;
        self.later(
            boot,
            Callback::ResetInd {
                reason,
                transport: v.transport,
                product: v.product,
                major: v.major,
                minor: v.minor,
                maint: v.maint,
            },
        );
    }

    /// Forms a network from the NV commissioning items.
    fn form(&mut self) {
        let pan = u16::from_le_bytes(self.osal[&nv::PANID][..2].try_into().unwrap());
        let epid: [u8; 8] = self.osal[&nv::APS_USE_EXT_PANID][..8].try_into().unwrap();
        let chanlist = u32::from_le_bytes(self.osal[&nv::CHANLIST][..4].try_into().unwrap());
        let mask = if self.bdb_primary != 0 {
            self.bdb_primary
        } else {
            chanlist
        };
        let channel = channels(mask).next().unwrap_or(11);
        let key: [u8; 16] = self.osal[&nv::PRECFGKEY][..16].try_into().unwrap();
        let pan_id = if pan == 0xFFFF {
            0x1000 | (self.now as u16 & 0x0FFF)
        } else {
            pan
        };
        let ext_pan_id = if epid == [0; 8] { self.ieee() } else { epid };
        let fc = {
            let old = self.frame_counter_of(ext_pan_id);
            old.max(1)
        };
        let n = SimNetwork {
            pan_id,
            ext_pan_id,
            channel,
            channel_mask: mask,
            key,
            key_seq: 0,
            update_id: 0,
            nwk_frame_counter: fc,
        };
        self.write_network(&n);
    }

    fn frame_counter_of(&self, epid: [u8; 8]) -> u32 {
        (0..self.cfg.sec_material)
            .filter_map(|s| self.ex.get(&(exnv::NWK_SEC_MATERIAL_TABLE, s)))
            .filter_map(|v| NwkSecMaterial::decode(v).ok())
            .find(|e| e.ext_pan_id == epid)
            .map_or(0, |e| e.frame_counter)
    }

    fn start_network(&mut self) {
        self.start_network_after(0);
    }

    fn start_network_after(&mut self, delay: u64) {
        let lat = self.cfg.latency_ms;
        self.later(
            lat,
            Callback::StateChange {
                state: dev_state::COORD_STARTING,
            },
        );
        self.later(
            delay + 4 * lat,
            Callback::StateChange {
                state: dev_state::ZB_COORD,
            },
        );
        self.running = true;
        self.dev_state = dev_state::ZB_COORD;
    }

    fn bump_frame_counter(&mut self) {
        let epid = self.nib().ext_pan_id();
        let fc = self.frame_counter_of(epid) + 1;
        self.set_frame_counter(epid, fc);
    }

    fn assoc_of(&self, e: &AddrMgrEntry, index: u16) -> AssocDevice {
        AssocDevice {
            nwk: e.nwk,
            addr_index: index,
            relation: if e.user & addr_mgr_user::ASSOC != 0 {
                node_relation::CHILD_RFD
            } else {
                node_relation::NEIGHBOR
            },
        }
    }

    fn assoc_entry(&self, a: Option<AssocDevice>) -> Vec<u8> {
        let a = a.unwrap_or(AssocDevice {
            nwk: 0xFFFE,
            addr_index: 0xFFFF,
            relation: NOT_USED_ASSOC,
        });
        let mut v = a.encode();
        v.resize(self.cfg.assoc_entry, 0);
        v
    }

    fn lqi_payload(&self, start: u8) -> Vec<u8> {
        let devs = self.devices();
        let epid = self.nib().ext_pan_id();
        let mut p = vec![0, devs.len() as u8, start];
        let list: Vec<_> = devs
            .iter()
            .skip(usize::from(start))
            .take(LQI_PAGE)
            .collect();
        p.push(list.len() as u8);
        for d in list {
            p.extend_from_slice(&epid);
            p.extend_from_slice(&d.ieee);
            p.extend_from_slice(&d.nwk.to_le_bytes());
            let child = d.user & addr_mgr_user::ASSOC != 0;
            // Device type, rx on when idle, relationship.
            let (ty, rx, rel) = if child { (2, 0, 1) } else { (1, 1, 2) };
            p.push(ty | rx << 2 | rel << 4);
            p.push(2);
            p.push(1);
            p.push(200);
        }
        p
    }

    fn rtg_payload(&self, start: u8) -> Vec<u8> {
        let mut p = vec![0, self.routes.len() as u8, start];
        let list: Vec<_> = self
            .routes
            .iter()
            .skip(usize::from(start))
            .take(RTG_PAGE)
            .collect();
        p.push(list.len() as u8);
        for (dst, status, next) in list {
            p.extend_from_slice(&dst.to_le_bytes());
            p.push(*status);
            p.extend_from_slice(&next.to_le_bytes());
        }
        p
    }

    /// Handles one frame of the host.
    fn handle(&mut self, f: Frame) {
        if self.now < self.booting_until {
            return;
        }
        self.requests.push((f.subsystem, f.id));
        if let Some(n) = self.mute_after.as_mut() {
            if *n == 0 {
                (self.mute, self.mute_after) = (true, None);
            } else {
                *n -= 1;
            }
        }
        if self.mute || self.stalled == Some((f.subsystem, f.id)) {
            return;
        }
        if self
            .hook
            .as_ref()
            .is_some_and(|(c, _)| *c == (f.subsystem, f.id))
        {
            let (_, mut hook) = self.hook.take().unwrap();
            (hook.0)();
        }
        if self
            .early
            .as_ref()
            .is_some_and(|(c, _)| *c == (f.subsystem, f.id))
        {
            let (_, cbs) = self.early.take().unwrap();
            for cb in cbs {
                self.callback(cb);
            }
        }
        let req = match Request::decode(&f) {
            Ok(Some(r)) => r,
            Ok(None) | Err(_) => {
                self.answer(
                    &f,
                    Response::RpcError {
                        code: 2,
                        req_subsystem: f.subsystem,
                        req_id: f.id,
                    },
                );
                return;
            }
        };
        let st = |s: Status| Response::Status {
            subsystem: f.subsystem,
            id: f.id,
            status: s,
        };
        let ok = st(Status::SUCCESS);
        let lat = self.cfg.latency_ms;
        let r = match req {
            Request::ResetReq { .. } => {
                self.reboot(0x00);
                return;
            }
            Request::NvCreate { .. }
            | Request::NvDelete { .. }
            | Request::NvLength { .. }
            | Request::NvRead { .. }
            | Request::NvWrite { .. }
                if !self.cfg.ex_nv =>
            {
                Response::RpcError {
                    code: 2,
                    req_subsystem: f.subsystem,
                    req_id: f.id,
                }
            }
            Request::Ping => Response::Ping {
                capabilities: self.cfg.capabilities,
            },
            Request::Version => Response::Version(self.cfg.version),
            Request::GetExtAddr => Response::ExtAddr { ieee: self.ieee() },
            Request::Random => Response::Random {
                value: (self.now as u16).wrapping_mul(0x9E37) ^ 0x5A5A,
            },
            Request::SetTxPower { dbm } => {
                if (-20..=20).contains(&dbm) {
                    self.tx_power = dbm;
                    Response::TxPower { value: 0 }
                } else {
                    Response::TxPower { value: 2 }
                }
            }
            Request::OsalNvLength { id } => Response::OsalNvLength {
                len: self.osal.get(&id).map_or(0, |v| v.len() as u16),
            },
            Request::OsalNvReadExt { id, offset } => match self.osal.get(&id) {
                Some(v) => {
                    let o = usize::from(offset).min(v.len());
                    let end = (o + 244).min(v.len());
                    Response::OsalNvRead {
                        status: Status::SUCCESS,
                        data: v[o..end].to_vec(),
                    }
                }
                None => Response::OsalNvRead {
                    status: Status::INVALID_PARAMETER,
                    data: vec![],
                },
            },
            Request::OsalNvWriteExt { id, offset, data } => match self.osal.get_mut(&id) {
                Some(v) if usize::from(offset) + data.len() <= v.len() => {
                    v[usize::from(offset)..usize::from(offset) + data.len()].copy_from_slice(&data);
                    ok
                }
                Some(_) => st(Status::NV_BAD_ITEM_LEN),
                None => st(Status::NV_ITEM_UNINIT),
            },
            Request::OsalNvItemInit { id, len, init } => match self.osal.entry(id) {
                std::collections::btree_map::Entry::Occupied(_) => ok,
                std::collections::btree_map::Entry::Vacant(e) => {
                    let mut v = vec![0u8; usize::from(len)];
                    let n = init.len().min(v.len());
                    v[..n].copy_from_slice(&init[..n]);
                    e.insert(v);
                    st(Status::NV_ITEM_UNINIT)
                }
            },
            Request::OsalNvDelete { id, .. } => {
                if self.osal.remove(&id).is_some() {
                    ok
                } else {
                    st(Status::NV_ITEM_UNINIT)
                }
            }
            Request::NvLength { item, sub, .. } => Response::NvLength {
                len: self.ex.get(&(item, sub)).map_or(0, |v| v.len() as u32),
            },
            Request::NvRead {
                item,
                sub,
                offset,
                len,
                ..
            } => match self.ex.get(&(item, sub)) {
                Some(v) => {
                    let o = usize::from(offset).min(v.len());
                    let end = (o + usize::from(len)).min(v.len());
                    Response::NvRead {
                        status: Status::SUCCESS,
                        data: v[o..end].to_vec(),
                    }
                }
                None => Response::NvRead {
                    status: Status::NV_ITEM_UNINIT,
                    data: vec![],
                },
            },
            Request::NvWrite {
                item,
                sub,
                offset,
                data,
                ..
            } => match self.ex.get_mut(&(item, sub)) {
                Some(v) if usize::from(offset) + data.len() <= v.len() => {
                    v[usize::from(offset)..usize::from(offset) + data.len()].copy_from_slice(&data);
                    ok
                }
                Some(_) => st(Status::NV_BAD_ITEM_LEN),
                None => st(Status::NV_ITEM_UNINIT),
            },
            Request::NvCreate { item, sub, len, .. } => match self.ex.entry((item, sub)) {
                std::collections::btree_map::Entry::Occupied(_) => ok,
                std::collections::btree_map::Entry::Vacant(e) => {
                    e.insert(vec![0; len as usize]);
                    st(Status::NV_ITEM_UNINIT)
                }
            },
            Request::NvDelete { item, sub, .. } => {
                if self.ex.remove(&(item, sub)).is_some() {
                    ok
                } else {
                    st(Status::NV_ITEM_UNINIT)
                }
            }
            Request::AfRegister {
                ep,
                profile,
                in_clusters,
                out_clusters,
                ..
            } => {
                if self.endpoints.iter().any(|(e, _)| *e == ep) {
                    st(Status::APS_DUPLICATE_ENTRY)
                } else {
                    self.endpoints.push((ep, profile));
                    self.clusters.insert(ep, (in_clusters, out_clusters));
                    ok
                }
            }
            Request::AfDataRequestExt {
                mode,
                addr,
                dst_ep,
                src_ep,
                cluster,
                tsn,
                options,
                data,
                ..
            } => {
                if !self.running {
                    st(Status::NWK_INVALID_REQUEST)
                } else if self.busy > 0 {
                    self.busy -= 1;
                    st(Status::MEM_ERROR)
                } else {
                    let nwk = u16::from_le_bytes([addr[0], addr[1]]);
                    let ieee = (mode == addr_mode::IEEE).then_some(addr);
                    let dst_nwk = match ieee {
                        Some(i) => self
                            .devices()
                            .iter()
                            .find(|d| d.ieee == i)
                            .map_or(0xFFFE, |d| d.nwk),
                        None => nwk,
                    };
                    self.sent.push(SentData {
                        mode,
                        nwk: dst_nwk,
                        ieee,
                        dst_ep,
                        src_ep,
                        cluster,
                        tsn,
                        options,
                        data,
                    });
                    self.bump_frame_counter();
                    let unicast = mode == addr_mode::NWK || mode == addr_mode::IEEE;
                    if src_ep != 0 && (unicast || mode == addr_mode::GROUP) {
                        let status = if unicast && self.unreachable.contains(&dst_nwk) {
                            if options & tx_options::ACK_REQUEST != 0 {
                                Status::APS_NO_ACK
                            } else {
                                Status::MAC_NO_ACK
                            }
                        } else if unicast && dst_nwk == 0xFFFE {
                            Status::NWK_NO_ROUTE
                        } else {
                            Status::SUCCESS
                        };
                        let cb = Callback::DataConfirm {
                            status,
                            ep: src_ep,
                            tsn,
                        };
                        if self.hold_confirms {
                            self.held.push(cb.frame());
                        } else if unicast && self.sleepy.contains(&dst_nwk) {
                            self.indirect.push((dst_nwk, cb.frame()));
                        } else {
                            self.later(lat, cb);
                        }
                    }
                    ok
                }
            }
            Request::StartupFromApp { .. } => {
                if self.running {
                    Response::Startup {
                        state: startup::RESTORED_NETWORK_STATE,
                    }
                } else if self.formed() {
                    self.start_network();
                    Response::Startup {
                        state: startup::RESTORED_NETWORK_STATE,
                    }
                } else {
                    self.form();
                    self.start_network();
                    Response::Startup {
                        state: startup::NEW_NETWORK_STATE,
                    }
                }
            }
            Request::BdbSetChannel { primary, channels } => {
                if primary {
                    self.bdb_primary = channels;
                }
                ok
            }
            Request::BdbStartCommissioning { mode } => {
                if mode & bdb_mode::NWK_FORMATION != 0 {
                    let status = if self.formed() {
                        bdb_status::FORMATION_FAILURE
                    } else {
                        self.form();
                        bdb_status::SUCCESS
                    };
                    // On a CC2652P stick (Koenkk 20250321) the coordinator
                    // reports itself started 76 to 93 s after a formation
                    // with an application endpoint registered, ~11 s
                    // without one (HIL).
                    let delay = self.cfg.formation_ms
                        + if self.endpoints.is_empty() {
                            0
                        } else {
                            FORMATION_WITH_ENDPOINTS_MS
                        };
                    if !self.running {
                        self.start_network_after(delay);
                    }
                    self.later(
                        delay + 5 * lat,
                        Callback::BdbCommissioning {
                            status,
                            mode: bdb_mode::NWK_FORMATION,
                            remaining: 0,
                        },
                    );
                }
                ok
            }
            Request::MsgCallbackRegister { .. } => {
                self.msg_cb = true;
                ok
            }
            Request::MgmtPermitJoinReq { dst, duration, .. } => {
                if !self.running {
                    st(Status::NWK_INVALID_REQUEST)
                } else {
                    let coord = dst == 0x0000 || dst >= 0xFFF8;
                    if coord {
                        self.permit_until = self.now + u64::from(duration) * 1000;
                    }
                    let src = if coord { 0 } else { dst };
                    if !self.unreachable.contains(&src) {
                        self.zdo_response(lat, id::ZDO_MGMT_PERMIT_JOIN_RSP, src, 0x8036, vec![0]);
                    }
                    ok
                }
            }
            Request::MgmtLeaveReq { dst, .. } => {
                if !self.unreachable.contains(&dst) {
                    self.zdo_response(lat, id::ZDO_MGMT_LEAVE_RSP, dst, 0x8034, vec![0]);
                }
                ok
            }
            Request::MgmtNwkUpdateReq {
                channels: mask,
                duration,
                ..
            } => {
                if !self.running {
                    st(Status::NWK_INVALID_REQUEST)
                } else if duration == 0xFE {
                    if let Some(ch) = channels(mask).next() {
                        let mut nib = self.nib();
                        nib.set_channel(ch);
                        nib.set_update_id(nib.update_id().wrapping_add(1));
                        self.osal.insert(nv::NIB, nib.0);
                    }
                    ok
                } else if duration <= 5 {
                    let chans: Vec<u8> = channels(mask).collect();
                    let mut p = vec![0];
                    p.extend_from_slice(&mask.to_le_bytes());
                    p.extend_from_slice(&0u16.to_le_bytes());
                    p.extend_from_slice(&0u16.to_le_bytes());
                    p.push(chans.len() as u8);
                    for c in &chans {
                        p.push(if *c == 15 { 40 } else { 120 + c });
                    }
                    let per = (15.36 * f64::from((1u32 << duration) + 1)) as u64;
                    let t = per * chans.len() as u64 + lat;
                    self.zdo_response(t, id::ZDO_MGMT_NWK_UPDATE_NOTIFY, 0, 0x8038, p);
                    ok
                } else {
                    st(Status::INVALID_PARAMETER)
                }
            }
            Request::MgmtLqiReq { dst, start } => {
                if dst == 0 && self.running {
                    let p = self.lqi_payload(start);
                    self.zdo_response(lat, id::ZDO_MGMT_LQI_RSP, 0, 0x8031, p);
                }
                ok
            }
            Request::MgmtRtgReq { dst, start } => {
                if dst == 0 && self.running {
                    let p = self.rtg_payload(start);
                    self.zdo_response(lat, id::ZDO_MGMT_RTG_RSP, 0, 0x8032, p);
                }
                ok
            }
            Request::ExtRouteDisc { .. } => ok,
            Request::ExtAddGroup { ep, group, .. } => {
                if self.groups.contains(&(ep, group)) {
                    st(Status::APS_DUPLICATE_ENTRY)
                } else if self.groups.len() >= self.cfg.groups {
                    st(Status::APS_TABLE_FULL)
                } else {
                    self.groups.push((ep, group));
                    ok
                }
            }
            Request::ExtRemoveGroup { ep, group } => {
                let n = self.groups.len();
                self.groups.retain(|x| *x != (ep, group));
                if self.groups.len() < n {
                    ok
                } else {
                    st(Status::FAILURE)
                }
            }
            Request::ExtRemoveAllGroups { ep } => {
                self.groups.retain(|(e, _)| *e != ep);
                ok
            }
            Request::ExtCountAllGroups => Response::CountAllGroups {
                count: self.groups.len() as u8,
            },
            Request::ExtSecApsRemoveReq { ieee, parent, .. } => {
                self.removals.push((ieee, parent));
                ok
            }
            Request::BdbAddInstallCode { format, ieee, code } => {
                // The hub sends the derived key (format 2) only.
                match <[u8; 16]>::try_from(code.as_slice()) {
                    Ok(key) if format == crate::command::install_code_format::KEY => {
                        self.ic_keys.retain(|(e, _)| *e != ieee);
                        self.ic_keys.push((ieee, key));
                        ok
                    }
                    _ => st(Status::INVALID_PARAMETER),
                }
            }
            Request::BdbSetJoinUsesInstallCodeKey { on } => {
                self.join_uses_ic = on;
                ok
            }
            Request::RemoveLinkKey { ieee } => {
                self.removals.push((ieee, 0xFFFF));
                self.ic_keys.retain(|(e, _)| *e != ieee);
                for sub in 0..self.cfg.tclk_table {
                    let e = TclkDevEntry::decode(&self.ex[&(exnv::TCLK_TABLE, sub)]).unwrap();
                    if e.ieee == ieee {
                        self.ex
                            .insert((exnv::TCLK_TABLE, sub), TclkDevEntry::empty().encode());
                    }
                }
                ok
            }
            Request::GetDeviceInfo => Response::DeviceInfo(DeviceInfo {
                status: Status::SUCCESS,
                ieee: self.ieee(),
                nwk: 0,
                device_type: 0x07,
                state: self.dev_state,
                associated: self
                    .devices()
                    .iter()
                    .filter(|d| d.user & addr_mgr_user::ASSOC != 0)
                    .map(|d| d.nwk)
                    .collect(),
            }),
            Request::AddrMgrExtAddrLookup { ieee } => Response::NwkAddr {
                nwk: self
                    .devices()
                    .iter()
                    .find(|d| d.ieee == ieee)
                    .map_or(0xFFFE, |d| d.nwk),
            },
            Request::AddrMgrNwkAddrLookup { nwk } => Response::IeeeAddr {
                ieee: self
                    .devices()
                    .iter()
                    .find(|d| d.nwk == nwk)
                    .map_or([0xFF; 8], |d| d.ieee),
            },
            Request::AssocCount { .. } => Response::AssocCount {
                count: self
                    .devices()
                    .iter()
                    .filter(|d| d.user & addr_mgr_user::ASSOC != 0)
                    .count() as u16,
            },
            Request::AssocFindDevice { index } => {
                let children: Vec<_> = self
                    .devices()
                    .into_iter()
                    .filter(|d| d.user & addr_mgr_user::ASSOC != 0)
                    .collect();
                let a = children
                    .get(usize::from(index))
                    .map(|d| self.assoc_of(d, u16::from(index)));
                Response::AssocDevice {
                    data: self.assoc_entry(a),
                }
            }
            Request::AssocGetWithAddress { ieee, .. } => {
                let a = self
                    .devices()
                    .iter()
                    .enumerate()
                    .find(|(_, d)| d.ieee == ieee)
                    .map(|(i, d)| self.assoc_of(d, i as u16));
                Response::AssocDevice {
                    data: self.assoc_entry(a),
                }
            }
            Request::AssocRemove { ieee } => {
                for sub in 0..self.cfg.addr_mgr {
                    let mut e = AddrMgrEntry::decode(&self.ex[&(exnv::ADDRMGR, sub)]).unwrap();
                    if e.ieee == ieee {
                        e.user &= !addr_mgr_user::ASSOC;
                        self.ex.insert((exnv::ADDRMGR, sub), e.encode());
                    }
                }
                ok
            }
        };
        self.answer(&f, r);
    }

    /// The SRSP goes before the indications the request scheduled.
    fn answer(&mut self, req: &Frame, r: Response) {
        let due = self.now
            + 1
            + match self.slow {
                Some((s, i, ms)) if (s, i) == (req.subsystem, req.id) => ms,
                _ => 0,
            };
        let at = self
            .out
            .iter()
            .position(|(t, _)| *t > due)
            .unwrap_or(self.out.len());
        self.out.insert(at, (due, r.frame(req.subsystem, req.id)));
    }

    fn next_due(&self) -> Option<u64> {
        self.out.front().map(|(t, _)| *t)
    }
}

/// Z-Stack's MT receiver (`npi_frame_mt.c`): after an SOF it takes LEN
/// and the LEN + 3 bytes after it as one frame, whatever they are, before
/// it looks for the next SOF (no search inside a frame, no inter-byte
/// timeout). Bytes of another protocol with an `FE` in them can leave it
/// waiting for up to 258 more. A reset starts it afresh.
#[derive(Debug, Default)]
struct MtRx {
    frame: Vec<u8>,
    /// Bytes the frame has in all, once LEN is known.
    len: Option<usize>,
    /// The NCP's resets when it last started afresh.
    resets: u32,
}

impl MtRx {
    /// Whole candidate frames of `bytes`, each starting with its SOF.
    fn push(&mut self, bytes: &[u8], out: &mut Vec<Vec<u8>>) {
        for &b in bytes {
            match self.len {
                None if self.frame.is_empty() => {
                    if b == crate::frame::SOF {
                        self.frame.push(b);
                    }
                }
                None => {
                    self.frame.push(b);
                    self.len = Some(2 + usize::from(b) + 3);
                }
                Some(n) => {
                    self.frame.push(b);
                    if self.frame.len() == n {
                        out.push(std::mem::take(&mut self.frame));
                        self.len = None;
                    }
                }
            }
        }
    }
}

#[derive(Debug)]
struct World {
    now: Arc<AtomicU64>,
    pace: Option<u64>,
    ncp: SimZnp,
    mt_rx: MtRx,
    deframer: Deframer,
    /// Host → NCP bytes in flight (due, bytes).
    to_ncp: VecDeque<(u64, Vec<u8>)>,
    /// NCP → host bytes delivered and not read yet.
    to_host: VecDeque<u8>,
}

impl World {
    fn now(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }

    fn step(&mut self) {
        let now = self.now();
        self.ncp.now = now;
        while let Some((t, _)) = self.to_ncp.front() {
            if *t > now {
                break;
            }
            let (_, bytes) = self.to_ncp.pop_front().unwrap();
            if self.mt_rx.resets != self.ncp.resets {
                self.mt_rx = MtRx {
                    resets: self.ncp.resets,
                    ..MtRx::default()
                };
            }
            let mut candidates = Vec::new();
            self.mt_rx.push(&bytes, &mut candidates);
            let mut frames = Vec::new();
            for c in candidates {
                // A bad check byte drops the candidate whole (the
                // deframer would search inside it).
                let fcs = c[1..c.len() - 1].iter().fold(0u8, |a, b| a ^ b);
                if fcs == c[c.len() - 1] {
                    self.deframer.push(&c, &mut frames);
                }
                self.deframer.clear();
            }
            for f in frames {
                self.ncp.handle(f);
            }
        }
        while let Some((t, _)) = self.ncp.out.front() {
            if *t > now {
                break;
            }
            let (_, f) = self.ncp.out.pop_front().unwrap();
            if let Some(b) = f.encode() {
                self.to_host.extend(b);
            }
        }
    }

    fn next_event(&self) -> Option<u64> {
        [self.to_ncp.front().map(|(t, _)| *t), self.ncp.next_due()]
            .into_iter()
            .flatten()
            .min()
    }
}

/// Handle on a simulation.
#[derive(Debug, Clone)]
pub struct Sim {
    world: Arc<Mutex<World>>,
}

/// Host side of the simulated UART.
#[derive(Debug)]
pub struct SimTransport {
    world: Arc<Mutex<World>>,
    /// [`Transport::reset_radio`] is offered (a stick's RTS line).
    pub reset_line: bool,
}

/// Virtual clock shared by the host and the simulator.
#[derive(Debug, Clone)]
pub struct SimClock(Arc<AtomicU64>);

impl Clock for SimClock {
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

fn lock(world: &Mutex<World>) -> MutexGuard<'_, World> {
    world.lock().unwrap_or_else(|p| p.into_inner())
}

impl Sim {
    pub fn new(cfg: SimConfig) -> (Sim, SimTransport, SimClock) {
        let now = Arc::new(AtomicU64::new(0));
        let world = Arc::new(Mutex::new(World {
            now: now.clone(),
            pace: None,
            ncp: SimZnp::new(cfg),
            mt_rx: MtRx::default(),
            deframer: Deframer::new(),
            to_ncp: VecDeque::new(),
            to_host: VecDeque::new(),
        }));
        (
            Sim {
                world: world.clone(),
            },
            SimTransport {
                world,
                reset_line: true,
            },
            SimClock(now),
        )
    }

    /// Runs `f` on the NCP model.
    pub fn ncp<R>(&self, f: impl FnOnce(&mut SimZnp) -> R) -> R {
        let mut w = lock(&self.world);
        w.ncp.now = w.now();
        f(&mut w.ncp)
    }

    /// Ties the virtual clock to real time while the host waits for input
    /// (see `hub_ezsp::sim::Sim::set_pace`).
    pub fn set_pace(&self, virtual_ms_per_real_ms: Option<u64>) {
        lock(&self.world).pace = virtual_ms_per_real_ms.map(|p| p.max(1));
    }

    pub fn now_ms(&self) -> u64 {
        lock(&self.world).now()
    }

    /// Bytes to the host now, outside the frames (noise, a bootloader).
    pub fn to_host_raw(&self, bytes: &[u8]) {
        lock(&self.world).to_host.extend(bytes.iter().copied());
    }

    /// Lets `ms` of virtual time pass without the host reading.
    pub fn advance(&self, ms: u64) {
        let mut w = lock(&self.world);
        let end = w.now() + ms;
        loop {
            w.step();
            let now = w.now();
            if now >= end {
                return;
            }
            let next = w.next_event().filter(|t| *t > now).unwrap_or(end).min(end);
            w.now.store(next, Ordering::SeqCst);
        }
    }
}

impl Transport for SimTransport {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        let mut w = lock(&self.world);
        let now = w.now();
        let due = w.to_ncp.back().map_or(now, |(t, _)| *t).max(now) + 1 + data.len() as u64 / 11;
        w.to_ncp.push_back((due, data.to_vec()));
        Ok(())
    }

    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        let mut w = lock(&self.world);
        let deadline = w.now() + timeout.as_millis() as u64;
        loop {
            w.step();
            if !w.to_host.is_empty() {
                let n = buf.len().min(w.to_host.len());
                for (d, s) in buf.iter_mut().zip(w.to_host.drain(..n)) {
                    *d = s;
                }
                return Ok(n);
            }
            let now = w.now();
            if now >= deadline {
                return Ok(0);
            }
            let next = w.next_event().unwrap_or(deadline).clamp(now + 1, deadline);
            match w.pace {
                None => w.now.store(next, Ordering::SeqCst),
                Some(pace) => {
                    let next = next.min(now + pace);
                    drop(w);
                    std::thread::sleep(Duration::from_millis(1));
                    w = lock(&self.world);
                    w.now.fetch_max(next, Ordering::SeqCst);
                }
            }
        }
    }

    fn reset_radio(&mut self) -> io::Result<bool> {
        if !self.reset_line {
            return Ok(false);
        }
        let mut w = lock(&self.world);
        w.ncp.now = w.now();
        w.ncp.reboot(0x01);
        Ok(true)
    }
}
