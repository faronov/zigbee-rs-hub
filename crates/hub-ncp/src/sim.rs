//! Simulated ZRHP NCP (feature `sim`): the shared link on the NCP side over
//! an in-memory pipe, with enough of the command set for the host core's
//! tests and for `hubctl --sim`. Not a Zigbee stack: formation, joins and
//! APS confirms are scripted.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use zigbee_zrhp::codec::{Bytes8, List};
use zigbee_zrhp::frame::{ResetReason, TX_BUFFER_LEN};
use zigbee_zrhp::link::{Link, LinkConfig, LinkEvent};
use zigbee_zrhp::msg::backup::{
    BkpExportBegin, BkpExportBeginRsp, BkpExportRead, BkpRestoreBegin, BkpRestoreBeginRsp, BkpRestoreCommitRsp, BkpRestorePutRsp, RestoreNote,
};
use zigbee_zrhp::msg::data::{ApsDataRequest, EvtApsDataConfirm, tx_options};
use zigbee_zrhp::msg::diag::{
    Child, Counter, DiagGetChildren, DiagGetChildrenRsp, DiagGetCounters, DiagGetCountersRsp, DiagGetNeighbors, DiagGetNeighborsRsp, DiagGetRoutes,
    DiagGetRoutesRsp, DiagResetCounters, Neighbor, Route,
};
use zigbee_zrhp::msg::firmware::{FwBegin, FwBeginRsp, FwFinishRsp, FwGetSlotsRsp, FwSlot, FwWrite, FwWriteRsp};
use zigbee_zrhp::msg::network::{
    AckFramePending, EnergyResult, EvtChannelChanged, EvtEnergyScanResult, EvtNetworkState, EvtPermitJoinState, EvtChildPoll, NwkActiveScan, NwkActiveScanRsp, NwkChangeChannel,
    NwkEnergyScan, NwkForm, NwkGetInfoRsp, NwkInit, NwkInitRsp, NwkPermitJoin, NwkSetTxPower, NwkSetTxPowerRsp, ScanResult,
};
use zigbee_zrhp::msg::security::{EvtFcCheckpoint, SecGetFrameCountersRsp, SecGetNetworkKeyRsp};
use zigbee_zrhp::msg::system::{Capacity, EvtFatal, EvtNcpReady, SysGetInfoRsp, SysGetStatusRsp, SysNegotiateReq, SysNegotiateRsp, SysSetUart, capacity, caps};
use zigbee_zrhp::msg::tables::{PushResult, TableKey, TblInvalidate, TblPush, TblPushRsp, TblRead, TblReadEntry, TblReadRsp, TblStatsRsp, TblSyncRsp};
use zigbee_zrhp::msg::{Batch, Kind, RawMessage, ids};
use zigbee_zrhp::queue::EndpointQueues;
use zigbee_zrhp::records::{ChildInfo, DeviceRecord, LinkBlock, Record, device_flags};
use zigbee_zrhp::records::{NetworkKeyRecord, NetworkRecord, NodeRecord, RawRecords, RsParamsRecord, StreamCrc, TcLinkKeyRecord, verify_stream};
use zigbee_zrhp::types::{Endpoint, Ieee, Status};

use crate::fw::{sha256, slot_state};
use crate::transport::{PortRx, pipe};

/// A test process's logger, as the firmware's: lines up to Info are
/// written (debug and trace are compiled out there), the target `ncp`'s
/// kept for [`ncp_lines`]. The hub counts and rate-limits only the NCP log
/// records its logger writes: a test that checks them installs it.
pub struct TestLogger;

static NCP_LINES: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

impl log::Log for TestLogger {
    fn enabled(&self, m: &log::Metadata<'_>) -> bool {
        m.level() <= log::Level::Info
    }
    fn log(&self, r: &log::Record<'_>) {
        if r.target() == "ncp" && self.enabled(r.metadata()) {
            let mut l = NCP_LINES.lock().unwrap();
            if l.len() == 1024 {
                l.pop_front();
            }
            l.push_back(format!("{} {}", r.level(), r.args()));
        }
    }
    fn flush(&self) {}
}

/// Installs [`TestLogger`] (once a process; a logger set before stays).
pub fn install_logger() {
    if log::set_logger(&TestLogger).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
}

/// The `ncp` lines [`TestLogger`] wrote, oldest first (the last 1024).
pub fn ncp_lines() -> Vec<String> {
    NCP_LINES.lock().unwrap().iter().cloned().collect()
}

/// Stride of the simulated frame-counter reservations.
pub const STRIDE: u32 = 0x400;

/// Simulated NCP state, inspectable by tests.
#[derive(Debug, Clone)]
pub struct SimState {
    /// Boot cookie.
    pub cookie: u32,
    /// Boots so far.
    pub boots: u32,
    /// Boots keep the cookie, like an NCP whose per-boot cookie is not
    /// random (spec 5.3 wants a fresh one): the host sees a resync.
    pub same_cookie_reboots: bool,
    /// 0 none, 1 formed-down, 2 up.
    pub network_state: u8,
    /// PAN ID.
    pub pan_id: u16,
    /// EPID.
    pub ext_pan_id: [u8; 8],
    /// Channel.
    pub channel: u8,
    /// Network key.
    pub key: [u8; 16],
    /// NWK frame-counter durable limit.
    pub nwk_limit: u32,
    /// APS frame-counter durable limit.
    pub aps_limit: u32,
    /// `NWK_INIT` floors received.
    pub floors: Vec<(u32, u32)>,
    /// Request IDs received (with the `RETRY` flag).
    pub requests: Vec<(u16, bool)>,
    /// `Some`: every request from now on, in arrival order, as
    /// `(msg_id, payload)`: first transmissions only (retransmissions are
    /// in `requests`), stalled ones included. Off by default; the hub's
    /// wire baseline test turns it on.
    pub trace: Option<Vec<(u16, Vec<u8>)>>,
    /// Host endpoints registered this boot.
    pub endpoints: Vec<u8>,
    /// Their descriptors `(endpoint, profile, input clusters, output
    /// clusters)`: the NCP's ZDO server answers `Match_Desc_req` with them.
    pub endpoint_descs: Vec<(u8, u16, Vec<u16>, Vec<u16>)>,
    /// The ZDO responses the NCP's ZDO server sent devices on its own:
    /// `(destination, cluster, ASDU)`.
    pub zdo_answers: Vec<(u16, u16, Vec<u8>)>,
    /// Slot images `(version, sha256)`; index = slot.
    pub slots: [(u32, [u8; 32]); 2],
    /// Running slot.
    pub running: u8,
    /// Running image is on trial.
    pub trial: bool,
    /// Staging buffer.
    pub staging: Option<(u32, [u8; 32], u32, Vec<u8>)>,
    /// Verified staged image `(version, sha)` waiting for `FW_ACTIVATE`.
    pub staged: Option<(u32, [u8; 32])>,
    /// Slot to boot on trial at the next reboot.
    pub activate: Option<u8>,
    /// Slot to roll back to.
    pub prev: u8,
    /// The trial image crashes at once (the bootloader rolls back).
    pub crash_trial: bool,
    /// The trial image boots without the network (it does not find the
    /// previous image's network data): `NONE` until it rolls back.
    pub trial_without_network: bool,
    /// The network state the trial image did not see, back after the
    /// rollback.
    pub hidden_network: Option<u8>,
    /// `SYS_GET_INFO.board` and `.product`.
    pub board: Vec<u8>,
    /// See [`SimState::board`].
    pub product: Vec<u8>,
    /// `SEC_GET_FRAME_COUNTERS` reports the NWK counter this much lower
    /// (an NCP whose counter went back).
    pub fc_back: u32,
    /// `FW_FINISH` refuses the image with this status (a bad signature:
    /// `SECURITY_ERROR`, a downgrade: `ACCESS_DENIED`).
    pub finish_refusal: Option<Status>,
    /// `NWK_FORM` refused with this status, nothing formed.
    pub form_refusal: Option<Status>,
    /// Requests with these IDs refused with the status, without effect.
    pub refusals: Vec<(u16, Status)>,
    /// A 4 MB image on a 2 MB chip (zigbee-rs NCP layout mismatch): 2 MB
    /// reported, `EVT_FATAL` kind 1 after `EVT_NCP_READY`, `NWK_INIT` and
    /// `NWK_FORM` refused `INVALID_STATE`.
    pub layout_mismatch: bool,
    /// The flash size `SYS_GET_INFO` reports (0: 4 MB; 2 MB with
    /// `layout_mismatch`).
    pub flash_size: u32,
    /// Swallow requests with this ID (no response) while set.
    pub stall: Option<u16>,
    /// Requests with this ID wait, unanswered, while set; cleared, the NCP
    /// takes them in order (a slow answer).
    pub hold: Option<u16>,
    /// The host's frames on this endpoint get no credit back while set
    /// (cleared, the NCP returns what it owes): the host runs out of
    /// credit and queues what it sends there.
    pub withhold_credit: Option<Endpoint>,
    /// Held requests the NCP takes now, in order, while `hold` stays set:
    /// a test lets one through and holds the next (one pass of a scan at
    /// a time).
    pub release_held: u32,
    /// A stuck stack: every request swallowed (no response), a reboot
    /// included, while the link still acknowledges frames.
    pub stuck: bool,
    /// `stuck` after this many more requests (`None`: never): a cut in the
    /// middle of a job.
    pub stuck_after: Option<u32>,
    /// The link resets after this command is done and before its answer goes
    /// out, once: an NCP that did not serve its link while it worked. With
    /// `true` its retry cache has the answer (not that of a restore's commit
    /// up to 0.1.13).
    pub lose_answer: Option<(u16, bool)>,
    /// A restore leaves the frame counter limits as they are.
    pub restore_keeps_counter: bool,
    /// Retry-cache hits served.
    pub retries_served: u32,
    /// Payloads of every `APS_DATA_REQUEST`.
    pub aps: Vec<Vec<u8>>,
    /// Other requests worth checking: `(msg_id, payload)`.
    pub log: Vec<(u16, Vec<u8>)>,
    /// Next ZCL TSN returned by remote GP requests.
    pub gp_tsn: u8,
    /// `DEVICE` table for `TBL_READ`: `(ieee, nwk, capability of a child)`.
    pub table_devices: Vec<([u8; 8], u16, Option<u8>)>,
    /// `DIAG_GET_CHILDREN`: `(ieee, nwk, capability)`; `None` answers
    /// `UNSUPPORTED_COMMAND` (as the master NCP image does).
    pub children: Option<Vec<([u8; 8], u16, u8)>>,
    /// `DIAG_GET_NEIGHBORS`: `(ieee, nwk, device type, relationship)`.
    pub neighbors: Option<Vec<SimNeighbor>>,
    /// No `EVT_PERMIT_JOIN_STATE` (as the zigbee-rs NCP image).
    pub silent_permit_join: bool,
    /// `(dst_nwk, zb_status)`: `APS_DATA_REQUEST`s to these addresses are
    /// confirmed as not delivered.
    pub undeliverable: Vec<(u16, u8)>,
    /// Requests answered `UNSUPPORTED_COMMAND` (to mimic an NCP image that
    /// lacks them, e.g. `NWK_ENERGY_SCAN`).
    pub unsupported: Vec<u16>,
    /// NWK update ID.
    pub nwk_update_id: u8,
    /// TX power (dBm).
    pub tx_power: i8,
    /// Energy per channel 11–26 for `NWK_ENERGY_SCAN`.
    pub energy: [u8; 16],
    /// Delay of `EVT_CHANNEL_CHANGED` after `NWK_CHANGE_CHANNEL`.
    pub channel_delay: Duration,
    /// `DIAG_GET_ROUTES`: `(dst, next_hop, status)`.
    pub routes: Vec<(u16, u16, u8)>,
    /// `DIAG_GET_COUNTERS`: `(id, value)`; the group is the ID's high byte.
    pub counters: Vec<(u16, u32)>,
    /// Remote nodes answering ZDO Mgmt_Lqi_req / Mgmt_Rtg_req sent as APS
    /// data (the over-the-air topology scan).
    pub remotes: Vec<SimRemote>,
    /// Device link keys exported with `DEVICE` records: `(ieee, key)`.
    pub link_keys: Vec<([u8; 8], [u8; 16])>,
    /// Those of [`link_keys`](Self::link_keys) given by the host with
    /// `TBL_PUSH`, whatever they were (NCP 0.1.13).
    pub host_keys: Vec<[u8; 8]>,
    /// Link keys a restore stages; the rest is "host-backed" and not in the
    /// table (NCP 0.1.13: 64).
    pub staged_keys: usize,
    /// Capacity of the `DEVICE` table (256, 128 on the CC2652P7).
    pub table_capacity: usize,
    /// `TBL_PUSH` keeps a key's origin, stores those of a request with one
    /// write and leaves known devices as they are (capability bit 28).
    pub key_batches: bool,
    /// Journal writes of `TBL_PUSH` that fail next (with
    /// [`Self::key_batches`]).
    pub failing_key_stores: u32,
    /// This device gets another key (`EE`...) from the trust center right
    /// before its key is pushed.
    pub rekeyed: Option<[u8; 8]>,
    /// Writes of the `DEVICE` table's journal by `TBL_PUSH`.
    pub key_stores: u32,
    /// Devices whose key `TBL_PUSH` never takes (answered as the NCP
    /// answers any failure: no space).
    pub refused_keys: Vec<[u8; 8]>,
    /// `TBL_PUSH`es taken before the NCP refuses them.
    pub pushes_left: Option<u32>,
    /// Running export `(txn, stream, offset)`.
    pub export: Option<(u16, Vec<u8>, usize)>,
    /// Running restore `(txn, nwk_margin, aps_margin, stream)`.
    pub restore: Option<(u16, u32, u32, Vec<u8>)>,
    /// The last committed restore stream.
    pub restored: Option<Vec<u8>>,
    /// Beacons `NWK_ACTIVE_SCAN` finds: `(channel, PAN, EPID, src, LQI,
    /// RSSI, permit join)`.
    pub beacons: Vec<SimBeacon>,
    /// How long an energy or active scan takes.
    pub scan_time: Duration,
    /// Send the proposed `EVT_SCAN_PROGRESS` (0x018B) after each channel.
    pub scan_progress: bool,
    /// The last `SYS_SET_CONFIG` `log_level`.
    pub log_level: Option<u8>,
    /// The NCP's send window in the last session: the frames it sends
    /// unacknowledged at most (the host's `rx_window`, at most its 16
    /// slots); 0 before the first.
    pub link_tx_window: u8,
    /// Sequence of the next `EVT_LOG_RECORD`.
    pub log_seq: u16,
    /// Advertise `CHILD_POLL_EVENTS` (capability bit 25), as zigbee-rs NCP
    /// images after 0.1.3.
    pub child_polls: bool,
    /// `NWK_SET_TX_POWER` range reported as capacities 20/21 (`None`: not
    /// reported, as NCP 0.1.3); `NWK_SET_TX_POWER` clamps to it.
    pub tx_power_range: Option<(i8, i8)>,
    /// `host_caps` of every `SYS_NEGOTIATE`.
    pub negotiations: Vec<u64>,
    /// The next this many `APS_DATA_REQUEST`s are refused with `BUSY` (the
    /// NCP's queue full).
    pub busy: u32,
    /// Delay of `EVT_APS_DATA_CONFIRM` after the request.
    pub aps_confirm_delay: Duration,
    /// While set, `EVT_APS_DATA_CONFIRM`s are held back (their payloads in
    /// [`Self::held_confirms`]) until [`SimNcp::release_confirms`]; a
    /// reboot drops them.
    pub hold_confirms: bool,
    /// The `EVT_APS_DATA_CONFIRM` payloads held back now.
    pub held_confirms: Vec<Vec<u8>>,
    /// Sleepy children of the NCP `(ieee, nwk)`: a unicast to one waits in
    /// the indirect queue ([`Self::indirect`]) until the child polls
    /// ([`SimNcp::child_poll`]); a reboot drops what waits.
    pub sleepy: Vec<([u8; 8], u16)>,
    /// The confirms of the frames waiting for a sleepy child's poll:
    /// `(child, payload)`.
    pub indirect: Vec<(u16, Vec<u8>)>,
    /// An injected admitted `EVT_DEVICE_JOINED` other than a secured
    /// rejoin is followed by `EVT_DEVICE_AUTHORIZED` (result 0), as NCP
    /// 0.1.5 sends it at the device's first announcement (the simulated
    /// devices do not announce); `false`: an NCP before 0.1.5.
    pub authorize: bool,
    /// Devices behind routers ([`SimNcp::route`]): `(device, relays in
    /// Route Record order)`. Their unicasts reach the NCP from the last
    /// relay (`last_hop_nwk`).
    pub paths: Vec<(u16, Vec<u16>)>,
    /// [`SimNcp::route`] also sends `EVT_ROUTE_RECORD`, as a zigbee-rs
    /// NCP with capability bit 26 does for a host that opted in.
    pub route_records: bool,
    /// Config `0x000D` `concentrator` mode (`SYS_GET_CONFIG`): 2 high-RAM,
    /// the full-capacity images' default; 0 off, as on the `compact` tier.
    pub concentrator_mode: u8,
    /// Advertise `INSTALL_KEYS` (capability bit 27, capacity 22
    /// [`SIM_INSTALL_KEY_TABLE`]) and take `SEC_SET_INSTALL_KEY` and
    /// `NWK_PERMIT_JOIN` flags bit 1; `false`: an NCP before them, which
    /// answers the command `UNSUPPORTED_COMMAND` and ignores the flag.
    pub install_codes: bool,
    /// The manufacturer code of the node descriptor (`NWK_SET_MANUFACTURER_CODE`;
    /// the image's `0x0000` again at a reboot); `None`: an NCP before it,
    /// which answers the command `UNSUPPORTED_COMMAND`.
    pub manufacturer_code: Option<u16>,
    /// The trust center's install-key table (RAM: a reboot,
    /// `NWK_LEAVE_RESET`, `NWK_FORM` and a restore drop it).
    pub install_keys: Vec<SimInstallKey>,
    /// The open window admits devices with an install key only.
    pub codes_only: bool,
    /// The window the last `NWK_PERMIT_JOIN` opened.
    pub permit_until: Option<Instant>,
    /// The UART between the host and this NCP ([`SimLine`]).
    pub line: Arc<SimLine>,
    /// `SYS_GET_INFO.uart_flow`.
    pub uart_flow: u8,
    /// Rates `SYS_SET_UART` accepts (with RTS/CTS).
    pub uart_rates: Vec<u32>,
    /// `SYS_SET_UART` requests: `(baud, flow)`.
    pub set_uart: Vec<(u32, u8)>,
    /// The next this many `SEC_SET_INSTALL_KEY`s are answered
    /// `INVALID_STATE` without effect (the network not up at that moment).
    pub install_key_refusals: u32,
}

/// One entry of the simulated trust center's install-key table.
#[derive(Clone)]
pub struct SimInstallKey {
    /// The device.
    pub ieee: u64,
    /// Its link key.
    pub key: [u8; 16],
    /// When the entry goes.
    pub until: Instant,
    /// The device associated and was admitted with the key.
    pub admitted: bool,
}

/// Without the key.
impl std::fmt::Debug for SimInstallKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SimInstallKey({:016X}, admitted {})", self.ieee, self.admitted)
    }
}

/// Entries of the simulated install-key table (capacity 22), as the
/// zigbee-rs NCP's.
pub const SIM_INSTALL_KEY_TABLE: usize = 8;

/// The well-known trust center link key.
pub const ZIGBEE_ALLIANCE_09: [u8; 16] = *b"ZigBeeAlliance09";

impl SimState {
    /// Joining is open.
    pub fn permit_open(&self) -> bool {
        self.permit_until.is_some_and(|t| Instant::now() < t)
    }

    /// The live install-key entries (expired ones go).
    fn live_keys(&mut self) -> &mut Vec<SimInstallKey> {
        let now = Instant::now();
        self.install_keys.retain(|k| k.until > now);
        &mut self.install_keys
    }

    /// The network or the RAM is gone: the install keys and the window's
    /// policy with it.
    fn drop_install_keys(&mut self) {
        self.install_keys.clear();
        self.codes_only = false;
        self.permit_until = None;
    }

    /// `SEC_SET_INSTALL_KEY` as the zigbee-rs NCP takes it.
    fn set_install_key(&mut self, payload: &[u8]) -> Status {
        use crate::install_key::{MAX_TTL_S, SecSetInstallKey};
        let Ok(r) = zigbee_zrhp::codec::Reader::new(payload).read::<SecSetInstallKey>() else {
            return Status::InvalidParameter;
        };
        let ieee = r.ieee.to_u64();
        if ieee == 0 || ieee == u64::MAX || r.ttl_s > MAX_TTL_S {
            return Status::InvalidParameter;
        }
        if r.ttl_s == 0 {
            self.live_keys().retain(|k| k.ieee != ieee);
            return Status::Success;
        }
        if r.key == [0; 16] {
            return Status::InvalidParameter;
        }
        if self.network_state != 2 {
            return Status::InvalidState;
        }
        let until = Instant::now() + Duration::from_secs(r.ttl_s.into());
        let keys = self.live_keys();
        if let Some(k) = keys.iter_mut().find(|k| k.ieee == ieee) {
            *k = SimInstallKey { ieee, key: r.key, until, admitted: false };
        } else if keys.len() >= SIM_INSTALL_KEY_TABLE {
            return Status::NoSpace;
        } else {
            keys.push(SimInstallKey { ieee, key: r.key, until, admitted: false });
        }
        Status::Success
    }

    /// A unicast indication of a device behind routers comes from its last
    /// relay.
    fn relay(&self, payload: &mut [u8]) {
        if payload.len() < 24 || payload[0] != 0x02 {
            return;
        }
        let src = u16::from_le_bytes([payload[4], payload[5]]);
        if let Some(last) = self.paths.iter().find(|(d, _)| *d == src).and_then(|(_, r)| r.last()) {
            payload[22..24].copy_from_slice(&last.to_le_bytes());
        }
    }
}

/// A network the simulated NCP hears in an active scan.
pub type SimBeacon = (u8, u16, [u8; 8], u16, u8, i8, bool);

/// A router (or any node) of the simulated network answering Mgmt_Lqi_req
/// and Mgmt_Rtg_req over the air.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimRemote {
    /// Its short address.
    pub nwk: u16,
    /// Its IEEE.
    pub ieee: [u8; 8],
    /// Neighbor table: `(ieee, nwk, device type, relationship, lqi)`.
    pub neighbors: Vec<([u8; 8], u16, u8, u8, u8)>,
    /// Routing table: `(dst, next_hop, status)`.
    pub routes: Vec<(u16, u16, u8)>,
}

/// `(ieee, nwk, device type, relationship)` of a simulated neighbor.
pub type SimNeighbor = ([u8; 8], u16, u8, u8);

type Injected = Arc<Mutex<Vec<(u16, Vec<u8>)>>>;

/// Largest unfragmented ASDU of the simulated NCP (`max_asdu`, as the
/// zigbee-rs NCP); longer ones are refused with `TOO_LARGE`.
pub const SIM_MAX_ASDU: usize = 82;

/// `max_aps_inflight` of the simulated NCP.
pub const SIM_MAX_APS_INFLIGHT: usize = 4;

/// One `APS_DATA_REQUEST` as a [`SimApsHook`] sees it.
#[derive(Debug, Clone, Copy)]
pub struct SimAps<'a> {
    /// Destination NWK (`0xFFFF` for groups and broadcasts).
    pub dst: u16,
    /// Destination endpoint.
    pub dst_ep: u8,
    /// Source endpoint.
    pub src_ep: u8,
    /// Profile.
    pub profile: u16,
    /// Cluster.
    pub cluster: u16,
    /// ASDU.
    pub asdu: &'a [u8],
}

/// A simulated remote application (a device's ZCL client, e.g. an OTA
/// client): sees every APS data request and returns the
/// `EVT_APS_DATA_INDICATION` payloads it answers with ([`indication`]).
pub type SimApsHook = Box<dyn FnMut(&SimAps<'_>) -> Vec<Vec<u8>> + Send>;

/// `EVT_APS_DATA_INDICATION` payload of a unicast from `src_nwk` (with its
/// IEEE) to the coordinator.
pub fn indication(src_nwk: u16, src_ieee: u64, src_ep: u8, dst_ep: u8, profile: u16, cluster: u16, asdu: &[u8]) -> Vec<u8> {
    let mut p = vec![0x02, 0, 0, dst_ep];
    p.extend(src_nwk.to_le_bytes());
    p.extend(src_ieee.to_le_bytes());
    p.push(src_ep);
    p.extend(profile.to_le_bytes());
    p.extend(cluster.to_le_bytes());
    p.push(0x06);
    p.push(180);
    p.push(-60i8 as u8);
    p.extend(src_nwk.to_le_bytes());
    p.push(0);
    p.push(0);
    p.extend(0u32.to_le_bytes());
    p.extend((asdu.len() as u16).to_le_bytes());
    p.extend(asdu);
    p
}

/// Handle to a running simulated NCP.
#[derive(Clone)]
pub struct SimNcp {
    state: Arc<Mutex<SimState>>,
    reboot: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    inject: Injected,
    aps_hook: Arc<Mutex<Option<SimApsHook>>>,
}

impl SimNcp {
    /// Start the NCP on `end` of a pipe; the other end is the host's.
    pub fn start(end: pipe::End) -> Self {
        let state = Arc::new(Mutex::new(SimState {
            cookie: 0x5100_0001,
            boots: 1,
            same_cookie_reboots: false,
            network_state: 0,
            pan_id: 0,
            ext_pan_id: [0; 8],
            channel: 0,
            key: [0; 16],
            nwk_limit: STRIDE,
            aps_limit: STRIDE,
            floors: Vec::new(),
            requests: Vec::new(),
            trace: None,
            endpoints: Vec::new(),
            endpoint_descs: Vec::new(),
            zdo_answers: Vec::new(),
            slots: [(0x0001_0000, [0x11; 32]), (0, [0; 32])],
            running: 0,
            trial: false,
            staging: None,
            staged: None,
            activate: None,
            prev: 0,
            crash_trial: false,
            trial_without_network: false,
            hidden_network: None,
            board: b"sim".to_vec(),
            product: b"sim-ncp".to_vec(),
            fc_back: 0,
            finish_refusal: None,
            form_refusal: None,
            refusals: Vec::new(),
            layout_mismatch: false,
            flash_size: 0,
            stall: None,
            hold: None,
            withhold_credit: None,
            release_held: 0,
            stuck: false,
            stuck_after: None,
            lose_answer: None,
            restore_keeps_counter: false,
            retries_served: 0,
            aps: Vec::new(),
            log: Vec::new(),
            gp_tsn: 0x40,
            table_devices: Vec::new(),
            children: None,
            neighbors: None,
            silent_permit_join: false,
            undeliverable: Vec::new(),
            unsupported: Vec::new(),
            nwk_update_id: 0,
            tx_power: 8,
            energy: [30, 25, 60, 120, 180, 200, 170, 90, 35, 20, 28, 40, 30, 22, 18, 26],
            channel_delay: Duration::from_millis(50),
            routes: Vec::new(),
            counters: vec![(0x0101, 120), (0x0103, 2), (0x0111, 118), (0x0113, 1), (0x0701, 3), (0x0702, 0), (0x0703, 0)],
            remotes: Vec::new(),
            link_keys: Vec::new(),
            host_keys: Vec::new(),
            staged_keys: 64,
            table_capacity: 256,
            key_batches: false,
            failing_key_stores: 0,
            rekeyed: None,
            key_stores: 0,
            refused_keys: Vec::new(),
            pushes_left: None,
            export: None,
            restore: None,
            restored: None,
            beacons: Vec::new(),
            scan_time: Duration::from_millis(20),
            scan_progress: true,
            log_level: None,
            link_tx_window: 0,
            log_seq: 0,
            child_polls: false,
            tx_power_range: None,
            negotiations: Vec::new(),
            busy: 0,
            aps_confirm_delay: Duration::from_millis(10),
            hold_confirms: false,
            held_confirms: Vec::new(),
            sleepy: Vec::new(),
            indirect: Vec::new(),
            authorize: true,
            paths: Vec::new(),
            route_records: false,
            concentrator_mode: 2,
            install_codes: true,
            manufacturer_code: Some(0x0000),
            install_keys: Vec::new(),
            codes_only: false,
            install_key_refusals: 0,
            permit_until: None,
            line: Arc::new(SimLine::new(SIM_UART_BAUD)),
            uart_flow: 1,
            uart_rates: vec![460_800, 921_600, 1_500_000, 2_000_000],
            set_uart: Vec::new(),
        }));
        let inject = Arc::new(Mutex::new(Vec::new()));
        let sim = Self {
            state,
            reboot: Arc::new(AtomicBool::new(false)),
            stop: Arc::new(AtomicBool::new(false)),
            inject,
            aps_hook: Arc::new(Mutex::new(None)),
        };
        let worker = sim.clone();
        thread::Builder::new().name("sim-ncp".into()).spawn(move || worker.run(end)).expect("sim thread");
        sim
    }

    /// Inspect the state.
    pub fn state(&self) -> SimState {
        self.state.lock().unwrap().clone()
    }

    /// Modify the state.
    pub fn with<R>(&self, f: impl FnOnce(&mut SimState) -> R) -> R {
        f(&mut self.state.lock().unwrap())
    }

    /// Reboot (new cookie; the network survives as formed-down; an
    /// unconfirmed trial image rolls back).
    pub fn reboot(&self) {
        self.reboot.store(true, Ordering::SeqCst);
    }

    /// Sends the `EVT_APS_DATA_CONFIRM`s held back
    /// ([`SimState::hold_confirms`]), oldest first.
    pub fn release_confirms(&self) {
        for p in self.with(|s| std::mem::take(&mut s.held_confirms)) {
            self.inject_event(ids::EVT_APS_DATA_CONFIRM, p);
        }
    }

    /// A sleepy child of the NCP ([`SimState::sleepy`]), also in its child
    /// table (`DIAG_GET_CHILDREN`) and its `DEVICE` table.
    pub fn add_sleepy_child(&self, ieee: [u8; 8], nwk: u16) {
        // Capability: allocate address only (no receiver on when idle).
        const SLEEPY_CAPABILITY: u8 = 0x80;
        self.with(|s| {
            s.sleepy.push((ieee, nwk));
            s.children.get_or_insert_with(Vec::new).push((ieee, nwk, SLEEPY_CAPABILITY));
            s.table_devices.push((ieee, nwk, Some(SLEEPY_CAPABILITY)));
        });
    }

    /// Sleepy child `nwk` ([`SimState::sleepy`]) polls: `EVT_CHILD_POLL`
    /// (when [`SimState::child_polls`] is advertised), Frame Pending set
    /// when a frame waits for it; then the frames waiting for it go out and
    /// are confirmed, oldest first. A device that is not its child polls in
    /// vain: nothing is reported, nothing goes out.
    pub fn child_poll(&self, nwk: u16) {
        let Some((ieee, notify, frames)) = self.with(|s| {
            let ieee = s.sleepy.iter().find(|c| c.1 == nwk).map(|c| Ieee(c.0))?;
            let (mine, rest) = std::mem::take(&mut s.indirect).into_iter().partition(|f| f.0 == nwk);
            s.indirect = rest;
            Some((ieee, s.child_polls, mine))
        }) else {
            return;
        };
        if notify {
            let pending = if frames.is_empty() { AckFramePending::Clear } else { AckFramePending::Set };
            if let Action::Event(id, p) = event(&EvtChildPoll::new(nwk, Some(ieee), pending, 0)) {
                self.inject_event(id, p);
            }
        }
        for (_, p) in frames {
            self.inject_event(ids::EVT_APS_DATA_CONFIRM, p);
        }
    }

    /// Install a simulated remote application ([`SimApsHook`]).
    pub fn set_aps_hook(&self, hook: SimApsHook) {
        *self.aps_hook.lock().unwrap() = Some(hook);
    }

    /// Send an event (on its endpoint, ZIGBEE for unknown IDs) with a raw
    /// payload, as if the network produced it (indications, joins, GP
    /// frames).
    pub fn inject_event(&self, msg_id: u16, payload: Vec<u8>) {
        if msg_id == ids::EVT_APS_DATA_INDICATION {
            self.zdo_server(&payload);
        }
        let authorized = (msg_id == ids::EVT_DEVICE_JOINED && self.with(|s| s.authorize))
            .then(|| <zigbee_zrhp::msg::network::EvtDeviceJoined as zigbee_zrhp::codec::Wire>::read(&mut zigbee_zrhp::codec::Reader::new(&payload)).ok())
            .flatten()
            .filter(|j| j.decision == 0 && j.join_type != 1)
            .map(|j| {
                let e = zigbee_zrhp::msg::network::EvtDeviceAuthorized { nwk: j.nwk, ieee: j.ieee, result: 0, link_key_type: 0 };
                let mut b = vec![0u8; 32];
                let n = zigbee_zrhp::codec::encode_into(&e, &mut b).unwrap();
                b.truncate(n);
                b
            });
        let mut q = self.inject.lock().unwrap();
        q.push((msg_id, payload));
        if let Some(b) = authorized {
            q.push((ids::EVT_DEVICE_AUTHORIZED, b));
        }
    }

    /// The NCP's ZDO server (zigbee-rs `handle_match_desc_req`): a
    /// `Match_Desc_req` about the NCP (or a broadcast address) gets the host
    /// endpoints with the profile and an input cluster among the input
    /// clusters asked for or an output cluster among the output ones;
    /// nothing when none matches (only broadcast requests are modelled).
    fn zdo_server(&self, indication: &[u8]) {
        use zigbee_zrhp::msg::data::EvtApsDataIndication;
        let Ok(i) = <EvtApsDataIndication as zigbee_zrhp::codec::Wire>::read(&mut zigbee_zrhp::codec::Reader::new(indication)) else {
            return;
        };
        let p = i.asdu.0;
        if i.profile != 0 || i.dst_ep != 0 || i.cluster != 0x0006 {
            return;
        }
        let list = |at: usize| -> Option<(Vec<u16>, usize)> {
            let n = usize::from(*p.get(at)?);
            let b = p.get(at + 1..at + 1 + 2 * n)?;
            Some((b.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect(), at + 1 + 2 * n))
        };
        let parsed = (|| {
            let aoi = u16::from_le_bytes([*p.get(1)?, *p.get(2)?]);
            let profile = u16::from_le_bytes([*p.get(3)?, *p.get(4)?]);
            let (ins, at) = list(5)?;
            let (outs, _) = list(at)?;
            Some((p[0], aoi, profile, ins, outs))
        })();
        let Some((tsn, aoi, profile, ins, outs)) = parsed else { return };
        if aoi != 0x0000 && aoi < 0xFFFC {
            return;
        }
        self.with(|s| {
            let eps: Vec<u8> = s
                .endpoint_descs
                .iter()
                .filter(|(_, pr, i, o)| *pr == profile && (ins.iter().any(|c| i.contains(c)) || outs.iter().any(|c| o.contains(c))))
                .map(|d| d.0)
                .collect();
            if !eps.is_empty() {
                let mut rsp = vec![tsn, 0x00, 0x00, 0x00, eps.len() as u8];
                rsp.extend_from_slice(&eps);
                s.zdo_answers.push((i.src_nwk, 0x8006, rsp));
            }
        });
    }

    /// `src` reaches the NCP through `relays` (Route Record order: the
    /// first nearest `src`; empty: a neighbour) from now on; with
    /// [`SimState::route_records`] its Route Record comes as
    /// `EVT_ROUTE_RECORD`, while the concentrator runs
    /// ([`SimState::concentrator_mode`] ≠ 0), as on a zigbee-rs NCP.
    pub fn route(&self, src: u16, src_ieee: u64, relays: &[u16]) {
        let report = self.with(|s| {
            s.paths.retain(|(d, _)| *d != src);
            s.paths.push((src, relays.to_vec()));
            s.route_records && s.concentrator_mode != 0
        });
        if report {
            let e = zigbee_zrhp::msg::network::EvtRouteRecord {
                src_nwk: src,
                src_ieee: zigbee_zrhp::types::Ieee::from_u64(src_ieee),
                relays: zigbee_zrhp::codec::List::new(relays),
            };
            let mut b = vec![0u8; 16 + 2 * relays.len()];
            let n = zigbee_zrhp::codec::encode_into(&e, &mut b).unwrap();
            b.truncate(n);
            self.inject_event(ids::EVT_ROUTE_RECORD, b);
        }
    }

    /// The install keys the trust center holds now: `(ieee, key)`.
    pub fn install_keys(&self) -> Vec<(u64, [u8; 16])> {
        self.with(|s| s.live_keys().iter().map(|k| (k.ieee, k.key)).collect())
    }

    /// The trust center's answer to a device `ieee` joining with the link
    /// key `key` (a MAC association, direct or through a router): `None`
    /// refused (joining closed, or open to install codes only and no entry
    /// for `ieee`), else whether the device could read the network key,
    /// sent under its install key if the trust center holds one, else
    /// under the well-known key.
    pub fn tc_admits(&self, ieee: u64, key: [u8; 16]) -> Option<bool> {
        self.with(|s| {
            if !s.permit_open() {
                return None;
            }
            let own = s.live_keys().iter().find(|k| k.ieee == ieee).map(|k| k.key);
            if s.codes_only && own.is_none() {
                return None;
            }
            Some(own.unwrap_or(ZIGBEE_ALLIANCE_09) == key)
        })
    }

    /// A device associates (`EVT_DEVICE_JOINED`, join type 0, parent the
    /// coordinator): refused (decision 1) while joining is open to install
    /// codes only and the trust center holds no key of `ieee`, else
    /// admitted (its entry marked so). Joining need not be open: the
    /// simulated devices' scripted joins come without a window. `true`
    /// when admitted.
    pub fn associate(&self, ieee: u64, nwk: u16) -> bool {
        let admitted = self.with(|s| {
            let codes_only = s.codes_only && s.permit_open();
            match s.live_keys().iter_mut().find(|k| k.ieee == ieee) {
                Some(k) => {
                    k.admitted = true;
                    true
                }
                None => !codes_only,
            }
        });
        let e = zigbee_zrhp::msg::network::EvtDeviceJoined {
            nwk,
            ieee: Ieee::from_u64(ieee),
            parent_nwk: 0,
            join_type: 0,
            capability: 0x8E,
            decision: u8::from(!admitted),
        };
        let mut b = vec![0u8; 32];
        let n = zigbee_zrhp::codec::encode_into(&e, &mut b).unwrap();
        b.truncate(n);
        self.inject_event(ids::EVT_DEVICE_JOINED, b);
        admitted
    }

    /// An `EVT_LOG_RECORD` (LOG endpoint: sent once the host grants it
    /// credit).
    pub fn log_record(&self, level: u8, text: &str) {
        let seq = self.with(|s| {
            s.log_seq = s.log_seq.wrapping_add(1);
            s.log_seq
        });
        let e = zigbee_zrhp::msg::log::EvtLogRecord { time_ms: 10 * u32::from(seq), level, module: 0, seq, text: zigbee_zrhp::codec::Rest(text.as_bytes()) };
        let mut b = vec![0u8; 256];
        let n = zigbee_zrhp::codec::encode_into(&e, &mut b).unwrap();
        b.truncate(n);
        self.inject_event(ids::EVT_LOG_RECORD, b);
    }

    /// Stop the thread.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }

    fn boot(&self, s: &mut SimState) {
        s.boots += 1;
        if !s.same_cookie_reboots {
            s.cookie = s.cookie.wrapping_mul(0x9E37_79B1).wrapping_add(s.boots) | 1;
        }
        if s.network_state == 2 {
            s.network_state = 1;
        }
        if let Some(slot) = s.activate.take().filter(|_| !s.crash_trial) {
            s.prev = s.running;
            s.running = slot;
            s.trial = true;
            if s.trial_without_network {
                s.hidden_network = Some(s.network_state);
                s.network_state = 0;
            }
        } else if s.trial {
            // Not confirmed: the bootloader returns to the previous slot.
            s.running = s.prev;
            s.trial = false;
            if let Some(state) = s.hidden_network.take() {
                s.network_state = state;
            }
        }
        s.endpoints.clear();
        s.endpoint_descs.clear();
        s.held_confirms.clear();
        s.indirect.clear();
        s.drop_install_keys();
        if s.manufacturer_code.is_some() {
            s.manufacturer_code = Some(0x0000);
        }
        s.staging = None;
        // A restore being staged is RAM: gone (spec 9.4 rule 1).
        s.restore = None;
        s.line.ncp.store(SIM_UART_BAUD, Ordering::SeqCst);
        s.nwk_limit += STRIDE;
        s.aps_limit += STRIDE;
    }

    fn run(self, end: pipe::End) {
        let (mut rx, tx) = end.split();
        let clock = Instant::now();
        let now = || clock.elapsed().as_micros() as u64;
        let cookie = self.state().cookie;
        // Credit is returned by hand ([`SimState::withhold_credit`]).
        let mut link = Box::new(Link::<16, 16>::new(LinkConfig { auto_credit: false, ..LinkConfig::ncp() }, cookie));
        let mut owed = [0u8; Endpoint::COUNT];
        let mut q: Box<EndpointQueues<4096>> = Box::new(EndpointQueues::new());
        let mut out = [0u8; TX_BUFFER_LEN];
        let mut buf = [0u8; 1024];
        let mut seq = 0u16;
        let mut cache: VecDeque<(u16, u16, Vec<u8>)> = VecDeque::new();
        let mut after: Vec<(Instant, Action)> = Vec::new();
        let mut held: Vec<(zigbee_zrhp::msg::MsgHeader, Vec<u8>)> = Vec::new();
        // A `SYS_SET_UART` switch: back to `prev` at `at` unless a frame
        // arrives at the new rate (spec 7.1).
        let mut revert: Option<(Instant, u32, u32)> = None;
        link.open(now(), ResetReason::PowerOn);
        while !self.stop.load(Ordering::SeqCst) {
            if self.reboot.swap(false, Ordering::SeqCst) {
                let c = self.with(|s| {
                    self.boot(s);
                    s.cookie
                });
                q.clear();
                after.clear();
                held.clear();
                cache.clear();
                revert = None;
                link.reopen(now(), c, ResetReason::PeerRequested);
                owed = [0; Endpoint::COUNT];
            }
            let withheld = self.with(|s| s.withhold_credit);
            for (i, n) in owed.iter_mut().enumerate() {
                if *n > 0 && withheld.is_none_or(|w| w as usize != i) {
                    link.release_credit(Endpoint::from_u8(i as u8).unwrap(), *n);
                    *n = 0;
                }
            }
            if let Some((at, prev, frames)) = revert {
                if link.counters().rx_frames != frames {
                    revert = None;
                } else if Instant::now() >= at {
                    self.with(|s| s.line.ncp.store(prev, Ordering::SeqCst));
                    revert = None;
                }
            }
            let due: Vec<Action> = {
                let t = Instant::now();
                let (ready, rest): (Vec<_>, Vec<_>) = after.drain(..).partition(|(at, _)| *at <= t);
                after = rest;
                ready.into_iter().map(|(_, a)| a).collect()
            };
            let release = match held.len() {
                0 => 0,
                n => self.with(|s| match s.hold {
                    None => n,
                    Some(_) => {
                        let k = n.min(s.release_held as usize);
                        s.release_held -= k as u32;
                        k
                    }
                }),
            };
            if release > 0 {
                for (header, payload) in held.drain(..release).collect::<Vec<_>>() {
                    let (id, tid) = (header.msg_id, header.tid);
                    let (rsp, actions) = self.handle(&RawMessage { header, payload: &payload });
                    let ep = zigbee_zrhp::msg::home_endpoint(id).unwrap_or(Endpoint::System);
                    let _ = q.queue(ep).raw(Kind::Response, id, tid, &rsp);
                    cache.push_back((tid, id, rsp));
                    for (delay, a) in actions {
                        after.push((Instant::now() + delay, a));
                    }
                }
            }
            let injected: Vec<Action> =
                self.inject.lock().unwrap().drain(..).map(|(id, p)| Action::Event(id, p)).collect();
            for a in due.into_iter().chain(injected) {
                match a {
                    Action::Reboot => self.reboot(),
                    Action::SetUart(baud) => {
                        let prev = self.with(|s| s.line.ncp.swap(baud, Ordering::SeqCst));
                        revert = Some((Instant::now() + Duration::from_secs(3), prev, link.counters().rx_frames));
                    }
                    Action::Event(id, mut payload) => {
                        if id == ids::EVT_APS_DATA_INDICATION {
                            self.with(|s| s.relay(&mut payload));
                        }
                        seq = seq.wrapping_add(1);
                        let ep = zigbee_zrhp::msg::home_endpoint(id).unwrap_or(Endpoint::Zigbee);
                        let _ = q.queue(ep).raw(Kind::Event, id, seq, &payload);
                    }
                }
            }
            while let Some(n) = link.poll_transmit(now(), &mut *q, &mut out) {
                if tx.send(&out[..n]).is_err() {
                    return;
                }
            }
            let n = match rx.read(&mut buf, Duration::from_millis(2)) {
                Ok(n) => n,
                Err(_) => return,
            };
            let mut off = 0;
            loop {
                off += link.push_rx(&buf[off..n], now());
                let mut frames = Vec::new();
                let mut credits = Vec::new();
                while let Some(ev) = link.poll_event() {
                    match ev {
                        LinkEvent::Established(info) => {
                            self.with(|s| s.link_tx_window = info.tx_window);
                            frames.push(None);
                        }
                        LinkEvent::Data { endpoint, payload } => {
                            frames.push(Some(payload.to_vec()));
                            credits.push(endpoint);
                        }
                        _ => {}
                    }
                }
                let withheld = self.with(|s| s.withhold_credit);
                for ep in credits {
                    if withheld == Some(ep) {
                        owed[ep as usize] += 1;
                    } else {
                        link.release_credit(ep, 1);
                    }
                }
                for f in frames {
                    match f {
                        None => {
                            let s = self.state();
                            let ready = EvtNcpReady {
                                ncp_cookie: s.cookie,
                                reset_reason: if s.boots == 1 { 1 } else { 2 },
                                network_state: s.network_state,
                                table_epoch: 0xE0E0_0001,
                                nwk_fc_limit: s.nwk_limit,
                                aps_fc_limit: s.aps_limit,
                                dirty_writebacks: 0,
                                dropped_indications: 0,
                            };
                            seq = 1;
                            let _ = q.event(seq, &ready);
                            if s.layout_mismatch {
                                seq += 1;
                                let _ = q.event(seq, &EvtFatal { kind: 1, code: 2 << 20, text: Bytes8(b"layout mismatch") });
                            }
                        }
                        Some(payload) => {
                            let Ok(batch) = Batch::parse(&payload) else {
                                continue;
                            };
                            for m in batch.iter() {
                                if m.header.kind != Kind::Request {
                                    continue;
                                }
                                let (id, tid) = (m.header.msg_id, m.header.tid);
                                if m.header.retry
                                    && let Some((_, _, bytes)) =
                                        cache.iter().find(|(t, i, _)| *t == tid && *i == id).cloned()
                                    {
                                        self.with(|s| {
                                            s.requests.push((id, true));
                                            s.retries_served += 1;
                                        });
                                        let ep = zigbee_zrhp::msg::home_endpoint(id).unwrap_or(Endpoint::System);
                                        let _ = q.queue(ep).raw(Kind::Response, id, tid, &bytes);
                                        continue;
                                    }
                                let stalled = self.with(|s| {
                                    s.requests.push((id, m.header.retry));
                                    if let Some(t) = s.trace.as_mut().filter(|_| !m.header.retry) {
                                        t.push((id, m.payload.to_vec()));
                                    }
                                    if let Some(n) = s.stuck_after.as_mut() {
                                        if *n == 0 {
                                            (s.stuck, s.stuck_after) = (true, None);
                                        } else {
                                            *n -= 1;
                                        }
                                    }
                                    s.stuck || s.stall == Some(id)
                                });
                                if stalled {
                                    continue;
                                }
                                if self.with(|s| s.hold == Some(id)) {
                                    if !held.iter().any(|(h, _)| h.tid == tid && h.msg_id == id) {
                                        held.push((m.header, m.payload.to_vec()));
                                    }
                                    continue;
                                }
                                let (rsp, actions) = self.handle(&m);
                                let ep = zigbee_zrhp::msg::home_endpoint(id).unwrap_or(Endpoint::System);
                                if let Some((_, cached)) = self.with(|s| s.lose_answer.take_if(|c| c.0 == id)) {
                                    link.reopen(now(), cookie, ResetReason::PeerTimeout);
                                    if !cached {
                                        continue;
                                    }
                                } else {
                                    let _ = q.queue(ep).raw(Kind::Response, id, tid, &rsp);
                                }
                                cache.push_back((tid, id, rsp));
                                if cache.len() > 64 {
                                    cache.pop_front();
                                }
                                for (delay, a) in actions {
                                    after.push((Instant::now() + delay, a));
                                }
                            }
                        }
                    }
                }
                if off >= n {
                    break;
                }
            }
        }
    }

    fn handle(&self, m: &RawMessage<'_>) -> (Vec<u8>, Vec<(Duration, Action)>) {
        let tid = m.header.tid;
        let ok = |body: Vec<u8>| {
            let mut v = vec![0u8];
            v.extend(body);
            v
        };
        let enc = |body: &dyn Fn(&mut [u8]) -> usize| {
            let mut b = vec![0u8; 640];
            let n = body(&mut b);
            b.truncate(n);
            b
        };
        macro_rules! encode {
            ($v:expr) => {{
                let v = $v;
                enc(&|b: &mut [u8]| zigbee_zrhp::codec::encode_into(&v, b).unwrap())
            }};
        }
        let status = |s: Status| vec![s.to_u8()];
        let mut actions = Vec::new();
        let mut s = self.state.lock().unwrap();
        if s.unsupported.contains(&m.header.msg_id) {
            return (status(Status::UnsupportedCommand), actions);
        }
        if let Some((_, st)) = s.refusals.iter().find(|(id, _)| *id == m.header.msg_id) {
            return (status(*st), actions);
        }
        if s.layout_mismatch && matches!(m.header.msg_id, ids::NWK_INIT | ids::NWK_FORM) {
            return (status(Status::InvalidState), actions);
        }
        let rsp = match m.header.msg_id {
            ids::SYS_NEGOTIATE => {
                let r: SysNegotiateReq = m.decode().unwrap();
                s.negotiations.push(r.host_caps);
                let mut capacities = vec![
                    Capacity { id: capacity::MAX_APS_INFLIGHT, value: SIM_MAX_APS_INFLIGHT as u32 },
                    Capacity { id: capacity::MAX_ASDU, value: SIM_MAX_ASDU as u32 },
                    Capacity { id: capacity::FC_STRIDE, value: STRIDE },
                ];
                if let Some((min, max)) = s.tx_power_range {
                    capacities.push(Capacity { id: capacity::TX_POWER_MIN_DBM, value: i32::from(min) as u32 });
                    capacities.push(Capacity { id: capacity::TX_POWER_MAX_DBM, value: i32::from(max) as u32 });
                }
                if s.install_codes {
                    capacities.push(Capacity { id: crate::install_key::INSTALL_KEY_TABLE, value: SIM_INSTALL_KEY_TABLE as u32 });
                }
                let v = s.slots[usize::from(s.running)].0;
                let fw = format!("sim-ncp {}.{}.{}", v >> 24, (v >> 16) & 0xFF, v & 0xFFFF);
                ok(encode!(SysNegotiateRsp {
                    major: 1,
                    minor: 0,
                    ncp_caps: caps::NCP_FW_UPDATE
                        | caps::KEY_EXPORT
                        | caps::UART_FLOW_CONTROL
                        | caps::BACKUP_RESTORE
                        | if s.unsupported.contains(&ids::NWK_ENERGY_SCAN) { 0 } else { caps::ENERGY_SCAN }
                        | if s.unsupported.contains(&ids::NWK_SET_TX_POWER) { 0 } else { caps::TX_POWER }
                        | if s.child_polls { caps::CHILD_POLL_EVENTS } else { 0 }
                        | if s.route_records { crate::driver::NCP_ROUTE_RECORD_EVENTS } else { 0 }
                        | if s.install_codes { crate::install_key::INSTALL_KEYS } else { 0 }
                        | if s.key_batches { crate::linkkeys::LINK_KEY_BATCH } else { 0 },
                    capacities: List::new(&capacities),
                    fw: Bytes8(fw.as_bytes()),
                    build_id: [0x51; 8],
                    chip: 1,
                }))
            }
            ids::SYS_GET_INFO => ok(encode!(SysGetInfoRsp {
                ieee_factory: Ieee([0x5A, 0x51, 0, 0, 0, 0, 0x01, 0x02]),
                ieee_active: Ieee([0x5A, 0x51, 0, 0, 0, 0, 0x01, 0x02]),
                ieee_source: 0,
                chip_rev: 1,
                flash_size: if s.layout_mismatch {
                    2 << 20
                } else if s.flash_size != 0 {
                    s.flash_size
                } else {
                    4 << 20
                },
                transport: 2,
                uart_baud: s.line.ncp.load(Ordering::SeqCst),
                uart_flow: s.uart_flow,
                board: Bytes8(&s.board),
                product: Bytes8(&s.product),
            })),
            ids::SYS_ECHO => ok(m.payload.to_vec()),
            ids::SYS_SET_UART => {
                let r: SysSetUart = m.decode().unwrap();
                s.set_uart.push((r.baud, r.flow));
                if s.uart_rates.contains(&r.baud) && (r.flow == 0 || s.uart_flow == 1) {
                    actions.push((Duration::from_millis(r.apply_delay_ms.into()), Action::SetUart(r.baud)));
                    vec![0]
                } else {
                    status(Status::InvalidParameter)
                }
            }
            ids::SYS_RESET => {
                actions.push((Duration::from_millis(20), Action::Reboot));
                status(Status::Success)
            }
            ids::NWK_INIT => {
                if s.network_state == 0 {
                    status(Status::NotFormed)
                } else {
                    let init: NwkInit = m.decode().unwrap();
                    s.floors.push((init.nwk_fc_floor, init.aps_fc_floor));
                    s.nwk_limit = s.nwk_limit.max(init.nwk_fc_floor);
                    s.aps_limit = s.aps_limit.max(init.aps_fc_floor);
                    let was = s.network_state;
                    s.network_state = 2;
                    if was == 1 {
                        actions.push((Duration::from_millis(5), event(&EvtNetworkState { state: 2, reason: 0, zb_status: 0, req_tid: tid })));
                    }
                    ok(encode!(NwkInitRsp { network_state: was }))
                }
            }
            ids::NWK_FORM => {
                if let Some(refusal) = s.form_refusal {
                    status(refusal)
                } else if s.network_state != 0 {
                    status(Status::InvalidState)
                } else {
                    s.drop_install_keys();
                    let form: NwkForm = m.decode().unwrap();
                    s.pan_id = form.pan_id;
                    s.ext_pan_id = form.ext_pan_id;
                    s.key = form.network_key;
                    s.channel = (11..=26).find(|c| form.channel_mask & (1 << c) != 0).unwrap_or(11);
                    s.network_state = 2;
                    actions.push((Duration::from_millis(30), event(&EvtNetworkState { state: 2, reason: 0, zb_status: 0, req_tid: tid })));
                    actions.push((Duration::from_millis(40), event(&EvtFcCheckpoint { domain: 1, key_seq: 0, durable_limit: s.nwk_limit, generation: 1 })));
                    status(Status::Success)
                }
            }
            // Like the real NCP: the NIB is loaded by NWK_INIT, so a
            // formed-down network reports no PAN, EPID or channel.
            ids::NWK_GET_INFO => ok(encode!(NwkGetInfoRsp {
                state: s.network_state,
                pan_id: if s.network_state == 2 { s.pan_id } else { 0xFFFF },
                ext_pan_id: if s.network_state == 2 { s.ext_pan_id } else { [0; 8] },
                channel: if s.network_state == 2 { s.channel } else { 0 },
                channel_mask: 1 << s.channel,
                short: 0,
                ieee: Ieee([0x5A, 0x51, 0, 0, 0, 0, 0x01, 0x02]),
                nwk_update_id: s.nwk_update_id,
                nwk_manager: 0,
                key_seq: 0,
                security_level: 5,
                tx_power: s.tx_power,
                stack_profile: 2,
            })),
            ids::NWK_ENERGY_SCAN => {
                let r: NwkEnergyScan = m.decode().unwrap();
                let results: Vec<EnergyResult> = (11u8..=26)
                    .filter(|c| r.channel_mask & (1 << c) != 0)
                    .map(|c| {
                        let energy = s.energy[usize::from(c - 11)];
                        EnergyResult { channel: c, max_rssi_dbm: (-100 + i16::from(energy) * 60 / 255) as i8, energy }
                    })
                    .collect();
                if s.scan_progress {
                    let n = results.len() as u32;
                    for (i, c) in results.iter().enumerate() {
                        let p = scan_progress(tid, 0, c.channel, i + 1, n, 0);
                        actions.push((s.scan_time * (i as u32 + 1) / (n + 1), p));
                    }
                }
                actions.push((s.scan_time, event(&EvtEnergyScanResult { req_tid: tid, status: 0, results: List::new(&results) })));
                status(Status::Success)
            }
            ids::NWK_CHANGE_CHANNEL => {
                let r: NwkChangeChannel = m.decode().unwrap();
                if s.network_state != 2 {
                    status(Status::InvalidState)
                } else if !(11..=26).contains(&r.channel) {
                    status(Status::InvalidParameter)
                } else {
                    if r.channel != s.channel {
                        s.nwk_update_id = if r.nwk_update_id == 0 { s.nwk_update_id.wrapping_add(1) } else { r.nwk_update_id };
                        s.channel = r.channel;
                    }
                    s.log.push((m.header.msg_id, m.payload.to_vec()));
                    let ev = EvtChannelChanged { channel: s.channel, nwk_update_id: s.nwk_update_id, req_tid: tid };
                    actions.push((s.channel_delay, event(&ev)));
                    status(Status::Success)
                }
            }
            ids::NWK_ACTIVE_SCAN => {
                let r: NwkActiveScan = m.decode().unwrap();
                // The real response comes after the scan; this thread only
                // holds the sim, not the link.
                let (wait, progress) = (s.scan_time, s.scan_progress);
                let chans: Vec<u8> = (11u8..=26).filter(|c| r.channel_mask & (1 << c) != 0).collect();
                let n = chans.len().max(1) as u32;
                drop(s);
                for (i, &c) in chans.iter().enumerate() {
                    thread::sleep(wait / n);
                    if progress && let Action::Event(id, p) = scan_progress(tid, 1, c, i + 1, n, 0) {
                        self.inject.lock().unwrap().push((id, p));
                    }
                }
                s = self.state.lock().unwrap();
                let found: Vec<ScanResult> = s
                    .beacons
                    .iter()
                    .filter(|b| r.channel_mask & (1 << b.0) != 0)
                    .map(|&(channel, pan, epid, src, lqi, rssi, permit)| ScanResult {
                        channel,
                        pan,
                        epid,
                        src,
                        lqi,
                        rssi,
                        permit: u8::from(permit),
                        stack_profile: 2,
                        update_id: 0,
                    })
                    .collect();
                ok(encode!(NwkActiveScanRsp { results: List::new(&found) }))
            }
            ids::NWK_SET_TX_POWER => {
                let r: NwkSetTxPower = m.decode().unwrap();
                let (min, max) = s.tx_power_range.unwrap_or((-24, 20));
                s.tx_power = r.dbm.clamp(min, max);
                s.log.push((m.header.msg_id, m.payload.to_vec()));
                ok(encode!(NwkSetTxPowerRsp { applied_dbm: s.tx_power }))
            }
            ids::NWK_LEAVE_RESET => {
                s.drop_install_keys();
                // The network's tables go with it.
                s.table_devices.clear();
                s.link_keys.clear();
                s.host_keys.clear();
                if let Some(c) = &mut s.children {
                    c.clear();
                }
                s.network_state = 0;
                s.pan_id = 0;
                s.ext_pan_id = [0; 8];
                s.key = [0; 16];
                s.channel = 0;
                s.log.push((m.header.msg_id, m.payload.to_vec()));
                status(Status::Success)
            }
            ids::SYS_GET_STATUS => ok(encode!(SysGetStatusRsp {
                network_state: s.network_state,
                uptime_s: 3600,
                free_aps_slots: 4,
                host_absent_queue: 0,
                dirty_writebacks: 0,
                restore_in_progress: u8::from(s.restore.is_some()),
                flags: 0,
            })),
            ids::DIAG_GET_COUNTERS => {
                let r: DiagGetCounters = m.decode().unwrap();
                let list: Vec<Counter> = s
                    .counters
                    .iter()
                    .filter(|(id, _)| (id >> 8) >= 1 && (id >> 8) <= 8 && r.group_mask & (1 << ((id >> 8) - 1)) != 0)
                    .map(|&(id, value)| Counter { id, value })
                    .collect();
                ok(encode!(DiagGetCountersRsp { counters: List::new(&list) }))
            }
            ids::DIAG_RESET_COUNTERS => {
                let r: DiagResetCounters = m.decode().unwrap();
                for (id, v) in s.counters.iter_mut() {
                    if (*id >> 8) >= 1 && (*id >> 8) <= 8 && r.group_mask & (1 << ((*id >> 8) - 1)) != 0 {
                        *v = 0;
                    }
                }
                status(Status::Success)
            }
            ids::DIAG_GET_ROUTES => {
                let r: DiagGetRoutes = m.decode().unwrap();
                let entries: Vec<Route> = s
                    .routes
                    .iter()
                    .skip(r.start as usize)
                    .take(2)
                    .map(|&(dst, next_hop, status)| Route { dst, next_hop, status, flags: 0 })
                    .collect();
                ok(encode!(DiagGetRoutesRsp { total: s.routes.len() as u8, entries: List::new(&entries) }))
            }
            ids::BKP_EXPORT_BEGIN => {
                let r: BkpExportBegin = m.decode().unwrap();
                if s.network_state != 2 {
                    status(Status::InvalidState)
                } else {
                    let stream = export_stream(&s, r.flags & 1 != 0);
                    let count = RawRecords::new(&stream).count() as u32;
                    s.export = Some((tid, stream, 0));
                    ok(encode!(BkpExportBeginRsp { txn: tid, record_count: count }))
                }
            }
            ids::BKP_EXPORT_READ => {
                let r: BkpExportRead = m.decode().unwrap();
                match s.export.as_mut().filter(|e| e.0 == r.txn) {
                    None => status(Status::NotFound),
                    Some((_, stream, off)) => {
                        let mut end = *off;
                        for (_, tlv) in RawRecords::new(&stream[*off..]).flatten() {
                            if end - *off + tlv.len() > usize::from(r.max_bytes) {
                                break;
                            }
                            end += tlv.len();
                        }
                        let mut v = vec![0, u8::from(end < stream.len())];
                        v.extend_from_slice(&stream[*off..end]);
                        *off = end;
                        v
                    }
                }
            }
            ids::BKP_EXPORT_END => {
                s.export = None;
                status(Status::Success)
            }
            ids::BKP_RESTORE_BEGIN => {
                let r: BkpRestoreBegin = m.decode().unwrap();
                if s.restore.is_some() {
                    status(Status::InProgress)
                } else {
                    s.restore = Some((tid, r.nwk_margin, r.aps_margin, Vec::new()));
                    ok(encode!(BkpRestoreBeginRsp { txn: tid, max_records_per_put: 12 }))
                }
            }
            ids::BKP_RESTORE_PUT => {
                let txn = u16::from_le_bytes([m.payload[0], m.payload[1]]);
                let staged = s.staged_keys;
                match s.restore.as_mut().filter(|r| r.0 == txn) {
                    None => status(Status::NotFound),
                    Some(r) => {
                        let before = RawRecords::new(&r.3).count();
                        r.3.extend_from_slice(&m.payload[2..]);
                        let mut keys = 0;
                        let notes: Vec<RestoreNote> = RawRecords::new(&r.3)
                            .flatten()
                            .enumerate()
                            .filter_map(|(i, (t, tlv))| {
                                keys += usize::from(record_key(tlv).is_some());
                                let note = if t == zigbee_zrhp::records::record_type::GP_PROXY {
                                    3
                                } else if record_key(tlv).is_some() && keys > staged {
                                    1
                                } else {
                                    return None;
                                };
                                (i >= before).then_some(RestoreNote { index: i as u16, note })
                            })
                            .collect();
                        let accepted = RawRecords::new(&r.3).count() as u16;
                        ok(encode!(BkpRestorePutRsp { accepted, notes: List::new(&notes) }))
                    }
                }
            }
            ids::BKP_RESTORE_COMMIT => match s.restore.take() {
                None => status(Status::NotFound),
                Some((_, nwk_margin, aps_margin, stream)) => match verify_stream(&stream) {
                    Err(_) => status(Status::InvalidParameter),
                    Ok(_) => {
                        let mut nwk_fc = 0u32;
                        let mut aps_fc = 0u32;
                        let mut children = 0u16;
                        let (mut keys, mut host_backed) = (0u16, 0u16);
                        s.table_devices.clear();
                        s.link_keys.clear();
                        s.host_keys.clear();
                        // The restored rx-off children are the NCP's sleepy
                        // children: it serves their polls.
                        s.sleepy.clear();
                        if let Some(c) = &mut s.children {
                            c.clear();
                        }
                        for (_, tlv) in RawRecords::new(&stream).flatten() {
                            match zigbee_zrhp::codec::Reader::new(tlv).read::<Record>() {
                                Ok(Record::Network(n)) => {
                                    s.pan_id = n.pan_id;
                                    s.ext_pan_id = n.ext_pan_id;
                                    s.channel = n.channel;
                                    s.nwk_update_id = n.nwk_update_id;
                                }
                                Ok(Record::NetworkKey(k)) => {
                                    s.key = k.key;
                                    nwk_fc = nwk_fc.max(k.tx_counter);
                                }
                                Ok(Record::TcLinkKey(k)) => aps_fc = aps_fc.max(k.tx_counter),
                                Ok(Record::RsParams(p)) => {
                                    nwk_fc = nwk_fc.max(p.nwk_fc_limit);
                                    aps_fc = aps_fc.max(p.aps_fc_limit);
                                }
                                Ok(Record::Device(d)) => {
                                    children += u16::from(d.child.is_some());
                                    if let Some(l) = d.link {
                                        aps_fc = aps_fc.max(l.tx_counter);
                                        if usize::from(keys) == s.staged_keys {
                                            host_backed += 1;
                                            continue;
                                        }
                                        keys += 1;
                                        s.link_keys.push((d.ieee.0, l.key));
                                    }
                                    s.table_devices.push((d.ieee.0, d.nwk, d.child.as_ref().map(|c| c.capability)));
                                    if let Some(c) = d.child.as_ref().filter(|_| d.nwk != 0xFFFF) {
                                        if let Some(children) = &mut s.children {
                                            children.push((d.ieee.0, d.nwk, c.capability));
                                        }
                                        if c.capability & 0x08 == 0 {
                                            s.sleepy.push((d.ieee.0, d.nwk));
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                        if !s.restore_keeps_counter {
                            s.nwk_limit = s.nwk_limit.max(nwk_fc.saturating_add(nwk_margin));
                            s.aps_limit = s.aps_limit.max(aps_fc.saturating_add(aps_margin));
                        }
                        s.network_state = 2;
                        s.restored = Some(stream);
                        s.drop_install_keys();
                        ok(encode!(BkpRestoreCommitRsp {
                            nwk_fc_start: s.nwk_limit,
                            aps_fc_start: s.aps_limit,
                            link_keys_on_ncp: keys,
                            link_keys_host_backed: host_backed,
                            children,
                        }))
                    }
                },
            },
            ids::BKP_RESTORE_ABORT => {
                s.restore = None;
                status(Status::Success)
            }
            ids::NWK_PERMIT_JOIN => {
                let p: NwkPermitJoin = m.decode().unwrap();
                s.permit_until = (p.duration_s > 0).then(|| Instant::now() + Duration::from_secs(p.duration_s.into()));
                // An NCP without INSTALL_KEYS ignores flags bit 1.
                s.codes_only = s.install_codes && p.duration_s > 0 && p.flags & crate::install_key::PERMIT_INSTALL_CODES_ONLY != 0;
                if !s.silent_permit_join {
                    actions.push((Duration::from_millis(5), event(&EvtPermitJoinState { remaining_s: p.duration_s })));
                }
                status(Status::Success)
            }
            ids::NWK_ADD_ENDPOINT => {
                s.endpoints.push(m.payload.first().copied().unwrap_or(0));
                if let Ok(e) = m.decode::<zigbee_zrhp::msg::network::NwkAddEndpoint>() {
                    // A registered endpoint with the same number is replaced.
                    s.endpoint_descs.retain(|d| d.0 != e.ep);
                    s.endpoint_descs.push((e.ep, e.profile, e.in_clusters.iter().collect(), e.out_clusters.iter().collect()));
                }
                status(Status::Success)
            }
            ids::APS_DATA_REQUEST => {
                s.aps.push(m.payload.to_vec());
                let req: ApsDataRequest = m.decode().unwrap();
                if req.asdu.len() > SIM_MAX_ASDU {
                    return (status(Status::TooLarge), actions);
                }
                let dst = match req.dst {
                    zigbee_zrhp::msg::data::ApsDst::Nwk(n) => n,
                    _ => 0xFFFF,
                };
                if s.busy > 0 {
                    s.busy -= 1;
                    return (status(Status::Busy), actions);
                }
                let zb_status = s.undeliverable.iter().find(|u| u.0 == dst).map_or(0, |u| u.1);
                // As the zigbee-rs NCP: flags bit0 (APS ACK received) only for a
                // unicast that asked for the ACK; the others are confirmed after
                // the transmission.
                let acked = req.tx_options & tx_options::APS_ACK != 0
                    && match req.dst {
                        zigbee_zrhp::msg::data::ApsDst::Nwk(n) => n < 0xFFF8,
                        zigbee_zrhp::msg::data::ApsDst::Ieee(_) => true,
                        _ => false,
                    };
                let (st, flags) = if zb_status == 0 { (0, u8::from(acked)) } else { (1, 0) };
                if let Some(hook) = self.aps_hook.lock().unwrap().as_mut() {
                    let a = SimAps { dst, dst_ep: req.dst_ep, src_ep: req.src_ep, profile: req.profile, cluster: req.cluster, asdu: req.asdu };
                    for p in hook(&a) {
                        actions.push((Duration::from_millis(5), Action::Event(ids::EVT_APS_DATA_INDICATION, p)));
                    }
                }
                let confirm = event(&EvtApsDataConfirm { req_tid: tid, status: st, zb_status, aps_counter: 7, dst_nwk: dst, flags, elapsed_ms: 10 });
                match confirm {
                    Action::Event(_, p) if s.hold_confirms => s.held_confirms.push(p),
                    Action::Event(_, p) if s.sleepy.iter().any(|c| c.1 == dst) => s.indirect.push((dst, p)),
                    confirm => actions.push((s.aps_confirm_delay, confirm)),
                }
                if req.profile == 0
                    && let Some(rsp) = s.remotes.iter().find(|r| r.nwk == dst).and_then(|r| remote_zdo(r, req.cluster, req.asdu))
                {
                    actions.push((Duration::from_millis(15), Action::Event(ids::EVT_APS_DATA_INDICATION, rsp)));
                }
                status(Status::Success)
            }
            ids::SEC_GET_NETWORK_KEY => ok(encode!(SecGetNetworkKeyRsp { key: s.key, seq: 0, nwk_fc_limit: s.nwk_limit })),
            ids::SEC_GET_FRAME_COUNTERS => ok(encode!(SecGetFrameCountersRsp {
                nwk_current: (s.nwk_limit - STRIDE).saturating_sub(s.fc_back),
                nwk_limit: s.nwk_limit,
                aps_current: s.aps_limit - STRIDE,
                aps_limit: s.aps_limit,
                stride: STRIDE,
            })),
            ids::TBL_SYNC => {
                ok(encode!(TblSyncRsp { ncp_table_epoch: 0xE0E0_0001, host_acked_rev: 0, dirty: 0, cached_devices: 0, cached_routes: 0, paging_active: 0 }))
            }
            ids::LOG_CONFIG => status(Status::Success),
            ids::SYS_SET_CONFIG => {
                use zigbee_zrhp::msg::system::{ConfigStatus, SysSetConfig, SysSetConfigRsp, config};
                let r: SysSetConfig = m.decode().unwrap();
                let results: Vec<ConfigStatus> = r
                    .values
                    .iter()
                    .map(|v| ConfigStatus {
                        id: v.id,
                        status: match (v.id, v.value.0) {
                            (config::LOG_LEVEL, [l]) if *l <= 5 => {
                                s.log_level = Some(*l);
                                Status::Success
                            }
                            (config::LOG_LEVEL, _) => Status::InvalidParameter,
                            _ => Status::UnsupportedCommand,
                        },
                    })
                    .collect();
                ok(encode!(SysSetConfigRsp { results: List::new(&results) }))
            }
            ids::SYS_GET_CONFIG => {
                use zigbee_zrhp::codec::Bytes8;
                use zigbee_zrhp::msg::system::{ConfigReadItem, SysGetConfig, SysGetConfigRsp};
                let r: SysGetConfig = m.decode().unwrap();
                // Mode, 10 s / 60 s, default radius.
                let concentrator = [s.concentrator_mode, 10, 0, 60, 0, 0];
                let items: Vec<ConfigReadItem> = r
                    .ids
                    .iter()
                    .map(|id| match id {
                        crate::driver::CONFIG_CONCENTRATOR => {
                            ConfigReadItem { id, status: Status::Success, value: Bytes8(&concentrator) }
                        }
                        _ => ConfigReadItem { id, status: Status::UnsupportedCommand, value: Bytes8(&[]) },
                    })
                    .collect();
                ok(encode!(SysGetConfigRsp { items: List::new(&items) }))
            }
            ids::TBL_STATS => ok(encode!(TblStatsRsp {
                capacity: s.table_capacity as u16,
                used: s.table_devices.len() as u16,
                dirty: 0,
                pinned: 0,
                hits: 0,
                misses: 0,
                evictions: 0,
                lookup_timeouts: 0,
            })),
            // As the zigbee-rs NCP: the key of a device replaces the one the
            // table has, and is the host's.
            ids::TBL_PUSH if s.pushes_left == Some(0) => status(Status::Failure),
            ids::TBL_PUSH => {
                s.log.push((m.header.msg_id, m.payload.to_vec()));
                s.pushes_left = s.pushes_left.map(|n| n - 1);
                let r: TblPush = m.decode().unwrap();
                let mut results = Vec::new();
                let fails = s.key_batches && s.failing_key_stores > 0;
                s.failing_key_stores -= u32::from(fails);
                let stores = s.link_keys.len();
                for record in r.records.iter() {
                    let Record::Device(DeviceRecord { ieee, link: Some(l), .. }) = record else {
                        results.push(PushResult { status: Status::InvalidParameter, rev: 0 });
                        continue;
                    };
                    if s.rekeyed.take_if(|d| *d == ieee.0).is_some() {
                        s.table_devices.push((ieee.0, 0x5678, None));
                        s.link_keys.push((ieee.0, [0xEE; 16]));
                    }
                    let known = s.table_devices.iter().any(|d| d.0 == ieee.0);
                    if s.key_batches
                        && let Some(k) = s.link_keys.iter().find(|k| k.0 == ieee.0)
                    {
                        let same = k.1 == l.key;
                        results.push(PushResult { status: if same { Status::Success } else { Status::Conflict }, rev: 0 });
                        continue;
                    }
                    if s.refused_keys.contains(&ieee.0) || !known && s.table_devices.len() >= s.table_capacity {
                        results.push(PushResult { status: Status::NoSpace, rev: 0 });
                        continue;
                    }
                    if fails {
                        results.push(PushResult { status: Status::StorageError, rev: 0 });
                        continue;
                    }
                    if !known {
                        s.table_devices.push((ieee.0, 0xFFFF, None));
                    }
                    s.link_keys.retain(|k| k.0 != ieee.0);
                    s.link_keys.push((ieee.0, l.key));
                    if !s.key_batches {
                        s.host_keys.push(ieee.0);
                        s.key_stores += 1;
                    }
                    results.push(PushResult { status: Status::Success, rev: 0 });
                }
                s.key_stores += u32::from(s.key_batches && s.link_keys.len() != stores);
                ok(encode!(TblPushRsp { results: List::new(&results) }))
            }
            // Pages of two, to exercise the cursors.
            ids::TBL_READ => {
                let r: TblRead = m.decode().unwrap();
                let start = r.cursor as usize;
                let entries: Vec<TblReadEntry> = s
                    .table_devices
                    .iter()
                    .skip(start)
                    .take(2)
                    .map(|&(ieee, nwk, cap)| {
                        let link = link_block(&s, ieee);
                        TblReadEntry {
                            rev: 1,
                            state: 0,
                            record: Record::Device(DeviceRecord {
                                ieee: Ieee(ieee),
                                nwk,
                                flags: if nwk == 0xFFFF { 0 } else { device_flags::NWK_VALID }
                                    | if cap.is_some() { device_flags::IS_CHILD } else { 0 }
                                    | if link.is_some() { device_flags::LINK } else { 0 },
                                child: cap.map(|capability| ChildInfo { capability, timeout_exp: 8 }),
                                link,
                            }),
                        }
                    })
                    .collect();
                let end = start + entries.len();
                let next_cursor = if r.table != 5 || end >= s.table_devices.len() { 0xFFFF } else { end as u16 };
                let entries = if r.table == 5 { entries } else { Vec::new() };
                ok(encode!(TblReadRsp { next_cursor, entries: List::new(&entries) }))
            }
            ids::DIAG_GET_CHILDREN => match &s.children {
                None => status(Status::UnsupportedCommand),
                Some(list) => {
                    let r: DiagGetChildren = m.decode().unwrap();
                    let entries: Vec<Child> = list
                        .iter()
                        .skip(r.start as usize)
                        .take(2)
                        .map(|&(ieee, nwk, capability)| Child { ieee: Ieee(ieee), nwk, capability, timeout_exp: 8, last_poll_ms: 100 })
                        .collect();
                    ok(encode!(DiagGetChildrenRsp { total: list.len() as u8, entries: List::new(&entries) }))
                }
            },
            ids::DIAG_GET_NEIGHBORS => match &s.neighbors {
                None => status(Status::UnsupportedCommand),
                Some(list) => {
                    let r: DiagGetNeighbors = m.decode().unwrap();
                    let entries: Vec<Neighbor> = list
                        .iter()
                        .skip(r.start as usize)
                        .take(2)
                        .map(|&(ieee, nwk, device_type, relationship)| Neighbor {
                            ieee: Ieee(ieee),
                            nwk,
                            device_type,
                            rx_on: 1,
                            relationship,
                            lqi: 200,
                            outgoing_cost: 1,
                            age: 0,
                        })
                        .collect();
                    ok(encode!(DiagGetNeighborsRsp { total: list.len() as u8, entries: List::new(&entries) }))
                }
            },
            ids::NWK_GROUP_MEMBERSHIP | ids::NWK_REMOVE_DEVICE | ids::GP_SINK_CONFIG | ids::GP_SINK_COMMISSIONING | ids::GP_SINK_REMOVE => {
                s.log.push((m.header.msg_id, m.payload.to_vec()));
                status(Status::Success)
            }
            ids::NWK_SET_MANUFACTURER_CODE => {
                s.log.push((m.header.msg_id, m.payload.to_vec()));
                match (s.manufacturer_code, m.payload.get(..2)) {
                    (None, _) => status(Status::UnsupportedCommand),
                    (Some(_), Some(b)) => {
                        s.manufacturer_code = Some(u16::from_le_bytes([b[0], b[1]]));
                        status(Status::Success)
                    }
                    (Some(_), None) => status(Status::InvalidParameter),
                }
            }
            // As the zigbee-rs NCP: the Trust Center record and key go; a
            // child (an entry with a capability) stays in the table, as do
            // child and neighbor entries; an unknown device is no error.
            ids::TBL_INVALIDATE => {
                s.log.push((m.header.msg_id, m.payload.to_vec()));
                let r: TblInvalidate = m.decode().unwrap();
                let ieee = match r.key {
                    TableKey::Ieee(ieee) => Some(ieee.0),
                    TableKey::Nwk(nwk) => s.table_devices.iter().find(|d| d.1 == nwk).map(|d| d.0),
                };
                if r.table != 5 {
                    status(Status::UnsupportedCommand)
                } else {
                    if let Some(ieee) = ieee {
                        s.table_devices.retain(|d| d.0 != ieee || d.2.is_some());
                        s.link_keys.retain(|k| k.0 != ieee);
                    }
                    status(Status::Success)
                }
            }
            ids::GP_PAIRING_CONFIGURATION..=ids::GP_REMOTE_PROXY_TABLE_REQUEST => {
                s.log.push((m.header.msg_id, m.payload.to_vec()));
                s.gp_tsn = s.gp_tsn.wrapping_add(1);
                vec![0, s.gp_tsn]
            }
            ids::FW_GET_SLOTS => {
                let slots: [FwSlot; 2] = core::array::from_fn(|i| {
                    let (version, sha) = s.slots[i];
                    let state = if i as u8 == s.running {
                        if s.trial { slot_state::RUNNING_TRIAL } else { slot_state::RUNNING }
                    } else if s.staged.is_some() {
                        slot_state::STAGED
                    } else if version != 0 {
                        slot_state::INACTIVE
                    } else {
                        slot_state::EMPTY
                    };
                    FwSlot { slot: i as u8, state, version, sha256: sha }
                });
                ok(encode!(FwGetSlotsRsp { slots: List::new(&slots) }))
            }
            ids::FW_BEGIN => {
                let b: FwBegin = m.decode().unwrap();
                if b.image_size > 0x1E_0000 {
                    status(Status::TooLarge)
                } else {
                    s.staging = Some((b.version, b.sha256, b.image_size, Vec::new()));
                    s.staged = None;
                    ok(encode!(FwBeginRsp { max_chunk: 512, slot: s.running ^ 1 }))
                }
            }
            ids::FW_WRITE => {
                let w: FwWrite = m.decode().unwrap();
                match s.staging.as_mut() {
                    None => status(Status::InvalidState),
                    Some((_, _, size, data)) => {
                        let off = w.offset as usize;
                        let chunk = w.data.0;
                        if off < data.len() {
                            if data.get(off..off + chunk.len()) == Some(chunk) {
                                ok(encode!(FwWriteRsp { next_offset: data.len() as u32 }))
                            } else {
                                status(Status::Conflict)
                            }
                        } else if off > data.len() || data.len() + chunk.len() > *size as usize {
                            status(Status::InvalidParameter)
                        } else {
                            data.extend_from_slice(chunk);
                            ok(encode!(FwWriteRsp { next_offset: data.len() as u32 }))
                        }
                    }
                }
            }
            ids::FW_FINISH => match s.staging.take() {
                Some(_) if s.finish_refusal.is_some() => status(s.finish_refusal.unwrap_or(Status::SecurityError)),
                Some((version, sha, size, data)) if data.len() == size as usize && sha256(&data) == sha => {
                    let slot = (s.running ^ 1) as usize;
                    s.slots[slot] = (version, sha);
                    s.staged = Some((version, sha));
                    ok(encode!(FwFinishRsp { verify_result: 0 }))
                }
                Some(_) => status(Status::SecurityError),
                None => status(Status::InvalidState),
            },
            ids::FW_ACTIVATE => {
                if s.staged.take().is_some() {
                    s.activate = Some(s.running ^ 1);
                    actions.push((Duration::from_millis(30), Action::Reboot));
                    status(Status::Success)
                } else {
                    status(Status::InvalidState)
                }
            }
            // As the NCP: refused only with its network formed but down; an
            // NCP without a network confirms (the host decides whether it
            // should), and a confirmed trial keeps its slot for good.
            ids::FW_CONFIRM => {
                if s.network_state == 1 {
                    status(Status::InvalidState)
                } else {
                    s.trial = false;
                    s.hidden_network = None;
                    status(Status::Success)
                }
            }
            ids::FW_ABORT => {
                s.staging = None;
                status(Status::Success)
            }
            crate::install_key::SEC_SET_INSTALL_KEY if s.install_codes => {
                s.log.push((m.header.msg_id, m.payload.to_vec()));
                let st = if s.install_key_refusals > 0 {
                    s.install_key_refusals -= 1;
                    Status::InvalidState
                } else {
                    s.set_install_key(m.payload)
                };
                status(st)
            }
            _ => status(Status::UnsupportedCommand),
        };
        (rsp, actions)
    }
}

enum Action {
    Reboot,
    Event(u16, Vec<u8>),
    SetUart(u32),
}

/// The NCP's rate after every boot.
pub const SIM_UART_BAUD: u32 = 921_600;

/// The UART between the host and the simulated NCP, for tests of line
/// switches: with the host's ends wrapped in [`GatedRx`]/[`GatedTx`], bytes
/// cross only while both sides are on the same rate and it works.
#[derive(Debug)]
pub struct SimLine {
    /// The host's rate (0: not set yet).
    pub host: AtomicU32,
    /// The NCP's rate.
    pub ncp: AtomicU32,
    /// Rates that carry nothing (a line too fast for the board).
    pub dead: Mutex<Vec<u32>>,
}

impl SimLine {
    fn new(ncp: u32) -> Self {
        Self { host: AtomicU32::new(0), ncp: AtomicU32::new(ncp), dead: Mutex::new(Vec::new()) }
    }

    fn passes(&self) -> bool {
        let host = self.host.load(Ordering::SeqCst);
        host == self.ncp.load(Ordering::SeqCst) && !self.dead.lock().unwrap().contains(&host)
    }
}

/// The host's receive half through a [`SimLine`].
pub struct GatedRx(pub pipe::Rx, pub Arc<SimLine>);
/// The host's transmit half through a [`SimLine`].
pub struct GatedTx(pub pipe::Tx, pub Arc<SimLine>);

impl crate::transport::PortRx for GatedRx {
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> std::io::Result<usize> {
        let n = self.0.read(buf, timeout)?;
        Ok(if self.1.passes() { n } else { 0 })
    }
}

impl crate::transport::PortTx for GatedTx {
    fn write_all(&mut self, data: &[u8]) -> std::io::Result<()> {
        if self.1.passes() { self.0.send(data) } else { Ok(()) }
    }
    fn set_line(&mut self, line: crate::transport::Line) -> std::io::Result<()> {
        self.1.host.store(line.baud, Ordering::SeqCst);
        Ok(())
    }
    fn line_rate(&self, line: crate::transport::Line) -> u32 {
        line.baud
    }
}

/// The link key of a `DEVICE` record.
fn record_key(tlv: &[u8]) -> Option<LinkBlock> {
    match zigbee_zrhp::codec::Reader::new(tlv).read::<Record>() {
        Ok(Record::Device(d)) => d.link,
        _ => None,
    }
}

/// The link key the simulated trust center has of `ieee`.
fn link_block(s: &SimState, ieee: [u8; 8]) -> Option<LinkBlock> {
    let (_, key) = s.link_keys.iter().find(|(i, _)| *i == ieee)?;
    let host = s.host_keys.contains(&ieee);
    let (attrs, origin) = if host { (0, 3) } else { (2, 2) };
    Some(LinkBlock { key: *key, key_seq: 0, attrs, origin, tx_counter: s.aps_limit, rx_floor: 0 })
}

/// The export stream of the simulated network (spec 9.5 order).
fn export_stream(s: &SimState, keys: bool) -> Vec<u8> {
    let ieee = Ieee([0x5A, 0x51, 0, 0, 0, 0, 0x01, 0x02]);
    let mut records = vec![
        Record::Node(NodeRecord { ieee, nwk: 0, logical_type: 0, flags: 0 }),
        Record::Network(NetworkRecord {
            pan_id: s.pan_id,
            ext_pan_id: s.ext_pan_id,
            channel: s.channel,
            channel_mask: 1 << s.channel,
            nwk_update_id: s.nwk_update_id,
            nwk_manager: 0,
            security_level: 5,
            tx_power: s.tx_power,
        }),
    ];
    if keys {
        records.push(Record::NetworkKey(NetworkKeyRecord { key: s.key, seq: 0, tx_counter: s.nwk_limit, flags: 1 }));
        records.push(Record::TcLinkKey(TcLinkKeyRecord { key: *b"ZigBeeAlliance09", tc_ieee: ieee, tx_counter: s.aps_limit, flags: 0 }));
    }
    for &(ieee, nwk, cap) in &s.table_devices {
        let link = link_block(s, ieee).filter(|_| keys);
        records.push(Record::Device(DeviceRecord {
            ieee: Ieee(ieee),
            nwk,
            flags: if nwk == 0xFFFF { 0 } else { device_flags::NWK_VALID }
                | if cap.is_some() { device_flags::IS_CHILD | device_flags::CHILD_INFO } else { 0 }
                | if link.is_some() { device_flags::LINK } else { 0 },
            child: cap.map(|capability| ChildInfo { capability, timeout_exp: 8 }),
            link,
        }));
    }
    records.push(Record::RsParams(RsParamsRecord {
        fc_stride: STRIDE,
        table_epoch: 0xE0E0_0001,
        nwk_fc_limit: s.nwk_limit,
        aps_fc_limit: s.aps_limit,
        flags: 0,
    }));
    let mut buf = vec![0u8; 64 + 64 * records.len()];
    let mut w = zigbee_zrhp::codec::Writer::new(&mut buf);
    let mut crc = StreamCrc::new();
    for r in &records {
        crc.write_record(r, &mut w).unwrap();
    }
    zigbee_zrhp::codec::Wire::write(&Record::End(crc.end()), &mut w).unwrap();
    let n = w.len();
    buf.truncate(n);
    buf
}

/// A remote node's answer to a ZDO request (as `EVT_APS_DATA_INDICATION`
/// payload): Mgmt_Lqi_rsp and Mgmt_Rtg_rsp, three entries per page.
fn remote_zdo(r: &SimRemote, cluster: u16, asdu: &[u8]) -> Option<Vec<u8>> {
    let (&tsn, &start) = (asdu.first()?, asdu.get(1)?);
    let mut zdp = vec![tsn, 0];
    let rsp_cluster: u16 = match cluster {
        0x0031 => {
            zdp.extend([r.neighbors.len() as u8, start]);
            let page: Vec<_> = r.neighbors.iter().skip(usize::from(start)).take(3).collect();
            zdp.push(page.len() as u8);
            for &&(ieee, nwk, dtype, rel, lqi) in &page {
                zdp.extend([0xDD; 8]);
                zdp.extend(ieee);
                zdp.extend(nwk.to_le_bytes());
                let rx_on = if dtype == 2 { 0 } else { 1 };
                zdp.push(dtype & 3 | rx_on << 2 | (rel & 7) << 4);
                zdp.push(2);
                zdp.push(1);
                zdp.push(lqi);
            }
            0x8031
        }
        0x0032 => {
            zdp.extend([r.routes.len() as u8, start]);
            let page: Vec<_> = r.routes.iter().skip(usize::from(start)).take(3).collect();
            zdp.push(page.len() as u8);
            for &&(dst, next_hop, status) in &page {
                zdp.extend(dst.to_le_bytes());
                zdp.push(status & 7);
                zdp.extend(next_hop.to_le_bytes());
            }
            0x8032
        }
        _ => return None,
    };
    let mut p = vec![0x02, 0, 0, 0];
    p.extend(r.nwk.to_le_bytes());
    p.extend(r.ieee);
    p.push(0);
    p.extend(0u16.to_le_bytes());
    p.extend(rsp_cluster.to_le_bytes());
    p.push(0x06);
    p.push(180);
    p.push(-60i8 as u8);
    p.extend(r.nwk.to_le_bytes());
    p.push(0);
    p.push(0);
    p.extend(0u32.to_le_bytes());
    p.extend((zdp.len() as u16).to_le_bytes());
    p.extend(zdp);
    Some(p)
}

/// The proposed `EVT_SCAN_PROGRESS`: `u16 req_tid, u8 scan, u8 channel,
/// u8 done, u8 total, u8 networks_found`.
fn scan_progress(tid: u16, scan: u8, channel: u8, done: usize, total: u32, found: u8) -> Action {
    let mut p = tid.to_le_bytes().to_vec();
    p.extend([scan, channel, done as u8, total as u8, found]);
    Action::Event(0x018B, p)
}

fn event<'a, T: zigbee_zrhp::codec::Wire<'a> + zigbee_zrhp::msg::MessageDef>(body: &T) -> Action {
    let mut b = vec![0u8; 640];
    let n = zigbee_zrhp::codec::encode_into(body, &mut b).unwrap();
    b.truncate(n);
    Action::Event(T::ID, b)
}
