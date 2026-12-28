//! One suite, run on every coordinator backend: the app on the ZRHP host
//! core, on the EZSP backend and (feature `znp`) on the ZNP backend, each
//! with its simulated NCP and a device of the engine's device simulator
//! behind it. Join → interview → command
//! → report, groups, permit join, forming and resetting the network,
//! device leaves and the network log; on EZSP also the `NcpNv` ownership
//! decision (design §2.5,
//! §2.7): unverified records become the hub's once the NCP's network
//! matches their tag, another network's are foreign (no device traffic)
//! until adopted or cleared, records of unknown origin stay closed until
//! the operator decides.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use hub_coord::{BackendKind, NetworkIdentity, OwnerTag};
use hub_devices::testutil::sim::SimDevice;
use hub_devices::transport::{ApsDst, ApsIndication, ApsRequest, TxOptions};
use hub_devices::zcl::{TypedValue, ZclType, ZclValue};
use hub_devices::zdo::LogicalType;
use hub_ezsp::ezsp::command::{Callback, Command};
use hub_ezsp::ezsp::{
    ApsFrame, ApsOptions, DeviceUpdate, Eui64, IncomingMessageType, JoinDecision, OutgoingMessageType,
};
use hub_store::{Flash, KvStore, MemFlash, OWNER_KEY, Store, kv};
use serde_json::{Value as J, json};

use crate::tests::{T, call, cfg, ok, session};
use crate::{App, Backend};

mod left;

const PLUG: u64 = 0x5A52_5300_0000_0001;
const PLUG_NWK: u16 = 0x5A01;
const SWITCH: &str = "zb:5a52530000000001:1:switch";

#[cfg(feature = "host-gp")]
mod green_power;

fn plug() -> SimDevice {
    SimDevice::new(PLUG, PLUG_NWK, LogicalType::Router, true, 0x1234)
        .endpoint(1, 0x0104, 0x0051, &[0x0000, 0x0003, 0x0006], &[])
        .basic("zigbee-rs", "SIM-PLUG", 1)
        .attr(1, 0x0006, 0x0000, TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(false))))
}

#[cfg(feature = "znp")]
const REPEATER: u64 = 0x5A52_5300_0000_0021;
#[cfg(feature = "znp")]
const REPEATER_NWK: u16 = 0x5A21;

/// A router that joining can be opened on.
#[cfg(feature = "znp")]
fn repeater() -> SimDevice {
    SimDevice::new(REPEATER, REPEATER_NWK, LogicalType::Router, true, 0x1234)
        .endpoint(1, 0x0104, 0x0008, &[0x0000, 0x0003], &[])
        .basic("zigbee-rs", "SIM-REPEATER", 1)
}

/// A simulated NCP as the suite drives it.
trait SimLink: Send + Sync {
    /// Unicasts to a short address the NCP sent since the last call.
    fn requests(&self) -> Vec<ApsRequest>;
    /// A device's frame reaches the NCP.
    fn indicate(&self, i: &ApsIndication);
    /// A device joins through the trust center.
    fn join(&self, ieee: u64, nwk: u16) {
        self.join_as(ieee, nwk, 0, false);
    }
    /// A join (`how` as ZRHP's `join_type`: 0 association, 1 secured
    /// rejoin, 2 trust center rejoin) the trust center admits or refuses.
    fn join_as(&self, ieee: u64, nwk: u16, how: u8, denied: bool);
    /// The coordinator reports that a device left (ZRHP, ZNP: its own
    /// Leave, without rejoin).
    fn leave(&self, ieee: u64, nwk: u16);
    /// The same without knowing whether it rejoins.
    fn leave_reported(&self, ieee: u64, nwk: u16) {
        self.leave(ieee, nwk);
    }
    /// Joining is open on the NCP.
    fn permit_open(&self) -> bool;
    /// Groups the hub endpoint is a member of on the NCP.
    fn groups(&self) -> Vec<u16>;
    /// `src` reaches the coordinator through `relays` from now on (Route
    /// Record order; empty: a neighbour): its Route Record, and its frames
    /// come from the last relay where the NCP names the last hop.
    fn route(&self, src: u16, ieee: u64, relays: &[u16]);
    /// Sleepy child `nwk` (`ieee`) polls the coordinator.
    fn poll(&self, _nwk: u16, _ieee: u64) {
        unimplemented!("child polls on this backend")
    }
    /// Install-code keys the trust center holds now (EZSP: its transient
    /// keys but the wildcard; ZNP: its install code entries; ZRHP: its
    /// install-key table).
    fn install_keys(&self) -> Vec<(u64, [u8; 16])> {
        Vec::new()
    }
    /// The manufacturer code the NCP answers a `Node_Desc_req` with;
    /// `None` where the hub cannot set it (ZNP).
    fn manufacturer_code(&self) -> Option<u16> {
        None
    }
    /// The NCP resets (its RAM state goes).
    fn reset_ncp(&self) {
        unimplemented!("NCP reset on this backend")
    }
}

struct Zrhp {
    sim: hub_ncp::sim::SimNcp,
}

impl SimLink for Zrhp {
    fn requests(&self) -> Vec<ApsRequest> {
        use zigbee_zrhp::codec::{Reader, Wire};
        use zigbee_zrhp::msg::data::{ApsDataRequest, ApsDst as Dst};
        let (raw, zdo) = self.sim.with(|s| (std::mem::take(&mut s.aps), std::mem::take(&mut s.zdo_answers)));
        let answers = zdo.into_iter().map(|(dst, cluster, payload)| ApsRequest {
            dst: ApsDst::Nwk(dst),
            dst_ep: 0,
            src_ep: 0,
            profile: 0,
            cluster,
            payload,
            options: TxOptions::default(),
        });
        raw.iter()
            .filter_map(|p| {
                let r = ApsDataRequest::read(&mut Reader::new(p)).ok()?;
                let Dst::Nwk(nwk) = r.dst else { return None };
                Some(ApsRequest {
                    dst: ApsDst::Nwk(nwk),
                    dst_ep: r.dst_ep,
                    src_ep: r.src_ep,
                    profile: r.profile,
                    cluster: r.cluster,
                    payload: r.asdu.to_vec(),
                    options: TxOptions::default(),
                })
            })
            .chain(answers)
            .collect()
    }

    fn indicate(&self, i: &ApsIndication) {
        let mut p = hub_ncp::sim::indication(i.src_nwk, i.src_ieee.unwrap_or(0), i.src_ep, i.dst_ep, i.profile, i.cluster, &i.payload);
        // The frame's link quality (after dst mode, group, dst ep, src NWK,
        // IEEE, src ep, profile, cluster and flags).
        (p[20], p[21]) = (i.lqi, i.rssi as u8);
        if let Some(g) = i.group {
            // The NCP's APS drops a groupcast to a group without the hub endpoint.
            if !self.groups().contains(&g) {
                return;
            }
            p[0] = 0x01;
            p[1..3].copy_from_slice(&g.to_le_bytes());
        }
        self.sim.inject_event(zigbee_zrhp::msg::ids::EVT_APS_DATA_INDICATION, p);
    }

    fn join_as(&self, ieee: u64, nwk: u16, how: u8, denied: bool) {
        use zigbee_zrhp::msg::network::EvtDeviceJoined;
        let ev = EvtDeviceJoined {
            nwk,
            ieee: zigbee_zrhp::types::Ieee::from_u64(ieee),
            parent_nwk: 0,
            join_type: how,
            capability: 0x8E,
            decision: denied.into(),
        };
        self.sim.inject_event(zigbee_zrhp::msg::ids::EVT_DEVICE_JOINED, hub_ncp::driver::encode_body(&ev).unwrap());
    }

    fn leave(&self, ieee: u64, nwk: u16) {
        use zigbee_zrhp::msg::network::EvtDeviceLeft;
        let ev = EvtDeviceLeft { nwk, ieee: zigbee_zrhp::types::Ieee::from_u64(ieee), flags: 0, reason: 1 };
        self.sim.inject_event(zigbee_zrhp::msg::ids::EVT_DEVICE_LEFT, hub_ncp::driver::encode_body(&ev).unwrap());
    }

    fn leave_reported(&self, ieee: u64, nwk: u16) {
        use zigbee_zrhp::msg::network::EvtDeviceLeft;
        let ev = EvtDeviceLeft { nwk, ieee: zigbee_zrhp::types::Ieee::from_u64(ieee), flags: 4, reason: 2 };
        self.sim.inject_event(zigbee_zrhp::msg::ids::EVT_DEVICE_LEFT, hub_ncp::driver::encode_body(&ev).unwrap());
    }

    fn permit_open(&self) -> bool {
        self.sim.with(|s| {
            let last = s.trace.iter().flatten().rev().find(|(id, _)| *id == zigbee_zrhp::msg::ids::NWK_PERMIT_JOIN);
            last.is_some_and(|(_, p)| p[0] > 0)
        })
    }

    fn install_keys(&self) -> Vec<(u64, [u8; 16])> {
        self.sim.install_keys()
    }

    fn groups(&self) -> Vec<u16> {
        let mut g: Vec<u16> = Vec::new();
        self.sim.with(|s| {
            for (_, p) in s.log.iter().filter(|(id, _)| *id == zigbee_zrhp::msg::ids::NWK_GROUP_MEMBERSHIP) {
                let group = u16::from_le_bytes([p[1], p[2]]);
                match p[0] {
                    1 if !g.contains(&group) => g.push(group),
                    2 => g.retain(|x| *x != group),
                    3 => g.clear(),
                    _ => {}
                }
            }
        });
        g
    }
    fn route(&self, src: u16, ieee: u64, relays: &[u16]) {
        self.sim.route(src, ieee, relays);
    }
    fn manufacturer_code(&self) -> Option<u16> {
        self.sim.with(|s| s.manufacturer_code)
    }
    fn reset_ncp(&self) {
        self.sim.reboot();
    }
    fn poll(&self, nwk: u16, ieee: u64) {
        use zigbee_zrhp::msg::network::{AckFramePending, EvtChildPoll};
        let ev = EvtChildPoll::new(nwk, Some(zigbee_zrhp::types::Ieee::from_u64(ieee)), AckFramePending::Clear, 0);
        self.sim.inject_event(zigbee_zrhp::msg::ids::EVT_CHILD_POLL, hub_ncp::driver::encode_body(&ev).unwrap());
    }
}

struct Ezsp {
    sim: hub_ezsp::sim::Sim,
    seen: Mutex<usize>,
}

impl SimLink for Ezsp {
    fn requests(&self) -> Vec<ApsRequest> {
        let mut seen = self.seen.lock().unwrap();
        self.sim.ncp(|n| {
            // On the air: a sleepy child's once it polled for them.
            let answers = n.take_zdo_answers();
            let sent = n.delivered();
            let new = sent.get(*seen..).unwrap_or_default();
            *seen = sent.len();
            new.iter()
                .chain(&answers)
                .filter_map(|m| match &m.command {
                    Command::SendUnicast { kind, index_or_destination, aps, message, .. } if *kind == OutgoingMessageType::DIRECT => {
                        Some(ApsRequest {
                            dst: ApsDst::Nwk(*index_or_destination),
                            dst_ep: aps.destination_endpoint,
                            src_ep: aps.source_endpoint,
                            profile: aps.profile_id,
                            cluster: aps.cluster_id,
                            payload: message.clone(),
                            options: TxOptions::default(),
                        })
                    }
                    _ => None,
                })
                .collect()
        })
    }

    fn indicate(&self, i: &ApsIndication) {
        let (kind, group_id) = match i.group {
            // The NCP drops a multicast to a group its multicast table lacks.
            Some(g) if !self.groups().contains(&g) => return,
            Some(g) => (IncomingMessageType::MULTICAST, g),
            None => (IncomingMessageType::UNICAST, 0),
        };
        let aps = ApsFrame {
            profile_id: i.profile,
            cluster_id: i.cluster,
            source_endpoint: i.src_ep,
            destination_endpoint: i.dst_ep,
            options: ApsOptions::NONE,
            group_id,
            sequence: 0,
        };
        self.sim.ncp(|n| {
            let mut cb = n.incoming_message(kind, aps, i.src_nwk, &i.payload);
            if let Callback::IncomingMessage { info, .. } = &mut cb {
                (info.last_hop_lqi, info.last_hop_rssi) = (i.lqi, i.rssi);
            }
            n.receive(cb);
        });
    }

    fn join_as(&self, ieee: u64, nwk: u16, how: u8, denied: bool) {
        let status = match how {
            1 => DeviceUpdate::STANDARD_SECURITY_SECURED_REJOIN,
            2 => DeviceUpdate::STANDARD_SECURITY_UNSECURED_REJOIN,
            _ => DeviceUpdate::STANDARD_SECURITY_UNSECURED_JOIN,
        };
        let policy_decision = if denied { JoinDecision::DENY_JOIN } else { JoinDecision::USE_PRECONFIGURED_KEY };
        self.sim.ncp(|n| {
            n.callback(Callback::TrustCenterJoin {
                new_node_id: nwk,
                new_node_eui64: Eui64::from_u64(ieee),
                status,
                policy_decision,
                parent_of_new_node_id: 0,
            })
        });
    }

    fn leave(&self, ieee: u64, nwk: u16) {
        self.sim.ncp(|n| {
            n.callback(Callback::TrustCenterJoin {
                new_node_id: nwk,
                new_node_eui64: Eui64::from_u64(ieee),
                status: DeviceUpdate::DEVICE_LEFT,
                policy_decision: JoinDecision::NO_ACTION,
                parent_of_new_node_id: 0,
            })
        });
    }

    fn permit_open(&self) -> bool {
        self.sim.ncp(|n| n.permit_joining() > 0)
    }

    fn install_keys(&self) -> Vec<(u64, [u8; 16])> {
        self.sim.ncp(|n| n.transient_keys().iter().filter(|(e, _)| e.0 != [0xFF; 8]).map(|(e, k)| (e.to_u64(), *k)).collect())
    }

    fn groups(&self) -> Vec<u16> {
        self.sim.ncp(|n| n.multicast_table().iter().filter(|e| e.endpoint != 0).map(|e| e.multicast_id).collect())
    }
    fn route(&self, src: u16, ieee: u64, relays: &[u16]) {
        self.sim.ncp(|n| n.route_record(src, Eui64::from_u64(ieee), relays));
    }
    fn poll(&self, nwk: u16, _ieee: u64) {
        self.sim.ncp(|n| n.child_poll(nwk));
    }
    fn manufacturer_code(&self) -> Option<u16> {
        Some(self.sim.ncp(|n| n.manufacturer_code()))
    }
    fn reset_ncp(&self) {
        self.sim.ncp(|n| n.spontaneous_reset(hub_ezsp::ResetCode::WATCHDOG));
    }
}

#[cfg(feature = "znp")]
struct Znp {
    sim: hub_znp::sim::Sim,
    seen: Mutex<usize>,
}

#[cfg(feature = "znp")]
impl SimLink for Znp {
    fn requests(&self) -> Vec<ApsRequest> {
        use hub_znp::types::addr_mode;
        let mut seen = self.seen.lock().unwrap();
        self.sim.ncp(|n| {
            let answers = n.take_zdo_answers();
            let sent = n.sent();
            let new = sent.get(*seen..).unwrap_or_default();
            *seen = sent.len();
            new.iter()
                .chain(&answers)
                .filter(|d| d.mode == addr_mode::NWK || d.mode == addr_mode::IEEE)
                .map(|d| ApsRequest {
                    dst: ApsDst::Nwk(d.nwk),
                    dst_ep: d.dst_ep,
                    src_ep: d.src_ep,
                    // MT names no profile: the hub endpoint's, ZDO's from endpoint 0.
                    profile: if d.src_ep == 0 { 0 } else { 0x0104 },
                    cluster: d.cluster,
                    payload: d.data.clone(),
                    options: TxOptions::default(),
                })
                .collect()
        })
    }

    fn indicate(&self, i: &ApsIndication) {
        self.sim.ncp(|n| n.incoming(i.src_nwk, i.src_ep, i.dst_ep, i.profile, i.cluster, i.group, &i.payload, i.lqi));
    }

    /// Z-Stack reports no refused join, and a join and a rejoin alike
    /// (`ZDO_TC_DEV_IND`, here with the coordinator as the parent; after a
    /// rejoin the device announces itself): the backend reports a join
    /// within a joining window, else a secured rejoin.
    fn join_as(&self, ieee: u64, nwk: u16, how: u8, denied: bool) {
        if !denied {
            self.sim.ncp(|n| znp_admit(n, ieee, nwk, 0, how != 0));
        }
    }

    fn leave(&self, ieee: u64, nwk: u16) {
        self.sim.ncp(|n| n.leave(ieee.to_le_bytes(), nwk, false));
    }

    fn permit_open(&self) -> bool {
        self.sim.ncp(|n| n.permit_open())
    }

    fn install_keys(&self) -> Vec<(u64, [u8; 16])> {
        self.sim.ncp(|n| n.ic_keys().iter().map(|(e, k)| (u64::from_le_bytes(*e), *k)).collect())
    }

    fn groups(&self) -> Vec<u16> {
        self.sim.ncp(|n| n.groups(1))
    }
    fn reset_ncp(&self) {
        self.sim.ncp(|n| n.spontaneous_reset());
    }
    fn route(&self, src: u16, _ieee: u64, relays: &[u16]) {
        self.sim.ncp(|n| n.route(src, relays));
    }
}

/// The Z-Stack trust center admits `ieee` (as `nwk`, through `parent`):
/// its address manager entry, `ZDO_TC_DEV_IND`, and with `annce` the
/// device's announcement.
#[cfg(feature = "znp")]
fn znp_admit(n: &mut hub_znp::sim::SimZnp, ieee: u64, nwk: u16, parent: u16, annce: bool) {
    n.add_device(ieee.to_le_bytes(), nwk, false, Some(0));
    n.callback(hub_znp::command::Callback::TcDevice { nwk, ieee: ieee.to_le_bytes(), parent });
    if annce {
        n.announce(ieee.to_le_bytes(), nwk, 0x8E, 1);
    }
}

/// A RAM flash that outlives the store on it (an app restart).
#[derive(Clone)]
struct SharedFlash(Arc<Mutex<MemFlash>>);

impl SharedFlash {
    fn new() -> Self {
        SharedFlash(Arc::new(Mutex::new(MemFlash::new(32, 4096))))
    }

    fn store(&self) -> Store {
        Store::open(Box::new(self.clone())).unwrap()
    }
}

impl Flash for SharedFlash {
    fn sector_size(&self) -> u32 {
        self.0.lock().unwrap().sector_size()
    }
    fn sectors(&self) -> u32 {
        self.0.lock().unwrap().sectors()
    }
    fn read(&mut self, offset: u32, buf: &mut [u8]) -> std::io::Result<()> {
        self.0.lock().unwrap().read(offset, buf)
    }
    fn write(&mut self, offset: u32, data: &[u8]) -> std::io::Result<()> {
        self.0.lock().unwrap().write(offset, data)
    }
    fn erase(&mut self, sector: u32) -> std::io::Result<()> {
        self.0.lock().unwrap().erase(sector)
    }
}

/// The app on one backend, its simulated NCP and the devices' answers.
struct Rig {
    app: App,
    link: Arc<dyn SimLink>,
    kv: Arc<dyn KvStore>,
    zrhp: Option<hub_ncp::Hub>,
    /// The simulated ZRHP NCP.
    zsim: Option<hub_ncp::sim::SimNcp>,
    ezsp: Option<hub_ezsp::sim::Sim>,
    #[cfg(feature = "znp")]
    znp: Option<hub_znp::sim::Sim>,
    stop: Arc<AtomicBool>,
    pump: Option<JoinHandle<()>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Zrhp,
    Ezsp,
    #[cfg(feature = "znp")]
    Znp,
}

const BOTH: [Kind; 2] = [Kind::Zrhp, Kind::Ezsp];
/// Every backend this build has.
#[cfg(feature = "znp")]
const ALL: &[Kind] = &[Kind::Zrhp, Kind::Ezsp, Kind::Znp];
#[cfg(not(feature = "znp"))]
const ALL: &[Kind] = &BOTH;

/// The ZNP simulator's network ([`hub_znp::sim::SimConfig`] defaults, or
/// another EPID).
#[cfg(feature = "znp")]
fn znp_sim(formed: bool, epid: u8) -> hub_znp::sim::SimConfig {
    let mut c = hub_znp::sim::SimConfig { formed, ..Default::default() };
    c.network.ext_pan_id = [epid; 8];
    c
}

#[cfg(feature = "znp")]
fn znp_with_plug() -> hub_znp::sim::SimConfig {
    let mut c = znp_sim(true, 0xDD);
    c.devices = vec![(PLUG.to_le_bytes(), PLUG_NWK, false)];
    c
}

/// The EZSP simulator's network ([`hub_ezsp::sim::SimConfig`] defaults, or
/// another EPID).
fn ezsp_sim(formed: bool, epid: u8) -> hub_ezsp::sim::SimConfig {
    let mut c = hub_ezsp::sim::SimConfig { ezsp_version: 13, network_formed: formed, key_table_size: 4, ..Default::default() };
    c.network.extended_pan_id = [epid; 8];
    c
}

impl Rig {
    /// `formed`: the NCP runs a network at the start.
    fn new(kind: Kind, formed: bool) -> Rig {
        match kind {
            Kind::Zrhp => Rig::zrhp(formed),
            Kind::Ezsp => Rig::ezsp(ezsp_sim(formed, 0xDD), Store::volatile()),
            #[cfg(feature = "znp")]
            Kind::Znp => Rig::znp(znp_sim(formed, 0xDD), Store::volatile()),
        }
    }

    #[cfg(feature = "znp")]
    fn znp(sim_cfg: hub_znp::sim::SimConfig, store: Store) -> Rig {
        let (sim, transport, clock) = hub_znp::sim::Sim::new(sim_cfg);
        sim.set_pace(Some(1));
        let backend = Backend::znp(transport, clock, hub_znp::coord::ZnpOptions::default(), store);
        let mut rig = Rig::start(backend, Arc::new(Znp { sim: sim.clone(), seen: Mutex::new(0) }), None);
        rig.znp = Some(sim);
        rig
    }

    fn zrhp(formed: bool) -> Rig {
        Rig::zrhp_with(Store::volatile(), formed)
    }

    fn zrhp_with(store: Store, formed: bool) -> Rig {
        Rig::zrhp_prepared(store, formed, |_| {})
    }

    /// ZRHP on a simulated NCP set up by `prepare` before the host connects.
    fn zrhp_prepared(store: Store, formed: bool, prepare: impl FnOnce(&hub_ncp::sim::SimNcp)) -> Rig {
        let r = crate::tests::rig_with(store, prepare);
        if formed {
            r.ncp.form(hub_ncp::FormRequest { channel_mask: 1 << 15, ..hub_ncp::FormRequest::default() }).unwrap();
        }
        // Every request, for the permit-join checks.
        r.sim.with(|s| s.trace = Some(Vec::new()));
        let zsim = r.sim.clone();
        let link = Arc::new(Zrhp { sim: r.sim });
        let mut rig = Rig::start(Backend::zrhp(r.ncp.clone()), link, Some(r.ncp));
        rig.zsim = Some(zsim);
        rig
    }

    /// EZSP on a stick whose stored network (if any) the hub formed before:
    /// a store without a tag nor network records gets the tag of the sim's
    /// network with the stick as its coordinator, as the hub's own install
    /// has it ([`Rig::ezsp_fresh`]: a fresh hub).
    fn ezsp(sim_cfg: hub_ezsp::sim::SimConfig, store: Store) -> Rig {
        Rig::ezsp_with(sim_cfg, store, hub_ezsp::coord::EzspOptions::default())
    }

    /// EZSP on a fresh hub's store as it is: a stick's stored network is
    /// not the hub's (held until the operator decides).
    fn ezsp_fresh(sim_cfg: hub_ezsp::sim::SimConfig, store: Store) -> Rig {
        Rig::ezsp_start(sim_cfg, store, hub_ezsp::coord::EzspOptions::default())
    }

    fn ezsp_with(sim_cfg: hub_ezsp::sim::SimConfig, mut store: Store, opts: hub_ezsp::coord::EzspOptions) -> Rig {
        if sim_cfg.network_formed {
            let n = &sim_cfg.network;
            let id = NetworkIdentity {
                ext_pan_id: n.extended_pan_id,
                key_id: None,
                pan_id: n.pan_id,
                channel: n.radio_channel,
                key_seq: 0,
                coordinator_ieee: sim_cfg.effective_eui64().0,
            };
            crate::NcpNvRecords::own_simulated(&mut store, BackendKind::Ezsp, id).unwrap();
        }
        Rig::ezsp_start(sim_cfg, store, opts)
    }

    fn ezsp_start(sim_cfg: hub_ezsp::sim::SimConfig, store: Store, opts: hub_ezsp::coord::EzspOptions) -> Rig {
        Rig::ezsp_start_cfg(sim_cfg, store, opts, cfg())
    }

    fn ezsp_start_cfg(sim_cfg: hub_ezsp::sim::SimConfig, store: Store, opts: hub_ezsp::coord::EzspOptions, cfg: crate::AppConfig) -> Rig {
        let (sim, transport, clock) = hub_ezsp::sim::Sim::new(sim_cfg, hub_ezsp::sim::Faults::none());
        sim.set_pace(Some(1));
        let backend = Backend::ezsp(transport, clock, opts, store);
        let mut rig = Rig::start_cfg(backend, Arc::new(Ezsp { sim: sim.clone(), seen: Mutex::new(0) }), None, cfg);
        rig.ezsp = Some(sim);
        rig
    }

    fn start(backend: Backend, link: Arc<dyn SimLink>, zrhp: Option<hub_ncp::Hub>) -> Rig {
        Rig::start_cfg(backend, link, zrhp, cfg())
    }

    fn start_cfg(backend: Backend, link: Arc<dyn SimLink>, zrhp: Option<hub_ncp::Hub>, cfg: crate::AppConfig) -> Rig {
        let kv: Arc<dyn KvStore> = backend.kv.clone();
        let app = App::start_backend(backend, cfg, None);
        assert!(app.wait(T, |s| s.endpoint_registered), "the first NCP session");
        Rig {
            app,
            link,
            kv,
            zrhp,
            zsim: None,
            ezsp: None,
            #[cfg(feature = "znp")]
            znp: None,
            stop: Arc::new(AtomicBool::new(false)),
            pump: None,
        }
    }

    /// ZRHP: a new app on the same host core and simulated NCP (a hub
    /// restart that keeps the NCP's state).
    fn restart_zrhp(mut self) -> Rig {
        let (ncp, zsim, link) = (self.zrhp.take().unwrap(), self.zsim.take(), self.link.clone());
        crate::tests::stop(&self.app);
        self.finish();
        let mut rig = Rig::start(Backend::zrhp(ncp.clone()), link, Some(ncp));
        rig.zsim = zsim;
        rig
    }

    /// `devs` answer the hub's requests, as `answered` counts.
    fn devices(&mut self, devs: Vec<SimDevice>, answered: Arc<Mutex<Vec<ApsRequest>>>) {
        self.devices_shared(Arc::new(Mutex::new(devs)), answered);
    }

    /// [`Rig::devices`] that the test changes meanwhile.
    fn devices_shared(&mut self, devs: Arc<Mutex<Vec<SimDevice>>>, answered: Arc<Mutex<Vec<ApsRequest>>>) {
        let (link, stop) = (self.link.clone(), self.stop.clone());
        self.pump = Some(thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                for req in link.requests() {
                    let ApsDst::Nwk(nwk) = req.dst else { continue };
                    let inds = {
                        let mut devs = devs.lock().unwrap();
                        let Some(d) = devs.iter_mut().find(|d| d.nwk == nwk) else { continue };
                        d.answer(&req)
                    };
                    for i in inds {
                        link.indicate(&i);
                    }
                    answered.lock().unwrap().push(req);
                }
                thread::sleep(Duration::from_millis(5));
            }
        }));
    }

    /// The ownership tag's network.
    fn tag(&self) -> Option<NetworkIdentity> {
        kv::with(&*self.kv, |s| s.get(OWNER_KEY).and_then(|t| OwnerTag::decode(&t))).and_then(|t| t.identity)
    }

    fn finish(mut self) {
        self.app.shutdown();
        self.stop.store(true, Ordering::SeqCst);
        if let Some(p) = self.pump.take() {
            p.join().unwrap();
        }
        if let Some(ncp) = &self.zrhp {
            ncp.shutdown();
        }
    }
}

fn wait(what: &str, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < T * 3, "{what}");
        thread::sleep(Duration::from_millis(20));
    }
}

fn state(app: &App, sid: u64, rx: &Receiver<String>, uid: &str) -> J {
    let r = call(app, sid, rx, 50, json!({"type": "entities/states", "uids": [uid]}));
    ok(&r)[0]["state"].clone()
}

fn info(app: &App, sid: u64, rx: &Receiver<String>) -> J {
    ok(&call(app, sid, rx, 60, json!({"type": "network/info"}))).clone()
}

/// The EPID of `network/info` (big-endian hex) as wire bytes.
fn epid_of(info: &J) -> [u8; 8] {
    let h = info["ext_pan_id"].as_str().unwrap();
    let mut b = [0u8; 8];
    for (i, x) in b.iter_mut().enumerate() {
        *x = u8::from_str_radix(&h[14 - 2 * i..16 - 2 * i], 16).unwrap();
    }
    b
}

/// The same APS requests end with the same terminals on every backend
/// (`hub_coord::Terminal`): `Delivered` only for a unicast whose APS ACK
/// came, `Sent` for a unicast without APS ACK, a broadcast and a groupcast
/// (the NCP confirms their transmission only). ZRHP reported `Delivered`
/// for all four, EZSP and ZNP `Sent` for the last three.
#[test]
fn aps_terminals_are_the_same_on_every_backend() {
    use hub_coord::{
        BackendConfig, CoordEvent, Coordinator, EndpointConfig, EventQueue, Request, SessionEvent, Terminal,
    };
    let requests = [
        ("acked unicast", ApsDst::Nwk(PLUG_NWK), true),
        ("unacked unicast", ApsDst::Nwk(PLUG_NWK), false),
        ("broadcast", ApsDst::Nwk(0xFFFD), false),
        ("groupcast", ApsDst::Group(0x2A2A), false),
    ];
    let want = vec![
        ("acked unicast", "Delivered"),
        ("unacked unicast", "Sent"),
        ("broadcast", "Sent"),
        ("groupcast", "Sent"),
    ];
    let endpoint = EndpointConfig {
        ep: 1,
        profile: 0x0104,
        device_id: 0x0005,
        version: 0,
        in_clusters: vec![0x0000],
        out_clusters: vec![0x0006],
    };
    for &kind in ALL {
        // The backend's coordinator on its simulated NCP with a network up,
        // without the app (nor its records' gate on traffic).
        let cfg = BackendConfig { endpoints: vec![endpoint.clone()] };
        let q = Arc::new(EventQueue::new(hub_coord::EVENT_SLOTS, Box::new(|| {})));
        let mut zrhp = None;
        let mut ezsp = None;
        #[cfg(feature = "znp")]
        let mut znp = None;
        let mut coord: Box<dyn Coordinator> = match kind {
            Kind::Zrhp => {
                let r = crate::tests::rig(Store::volatile());
                r.ncp.form(hub_ncp::FormRequest { channel_mask: 1 << 15, ..hub_ncp::FormRequest::default() }).unwrap();
                let c = hub_ncp::coord::ZrhpCoordinator::start(r.ncp.clone(), cfg, q.clone());
                zrhp = Some(r);
                Box::new(c)
            }
            Kind::Ezsp => {
                let (sim, transport, clock) = hub_ezsp::sim::Sim::new(ezsp_sim(true, 0xDD), hub_ezsp::sim::Faults::none());
                sim.set_pace(Some(1));
                ezsp = Some(sim);
                let opts = hub_ezsp::coord::EzspOptions::default();
                Box::new(hub_ezsp::coord::EzspCoordinator::start(transport, clock, opts, cfg, q.clone()).unwrap().0)
            }
            #[cfg(feature = "znp")]
            Kind::Znp => {
                let (sim, transport, clock) = hub_znp::sim::Sim::new(znp_sim(true, 0xDD));
                sim.set_pace(Some(1));
                znp = Some(sim);
                let opts = hub_znp::coord::ZnpOptions::default();
                Box::new(hub_znp::coord::ZnpCoordinator::start(transport, clock, opts, cfg, q.clone()).unwrap().0)
            }
        };
        let mut events = Vec::new();
        let drain = |events: &mut Vec<CoordEvent>| {
            q.drain(usize::MAX, |e| events.push(e));
        };
        wait(&format!("{kind:?}: the NCP session"), || {
            drain(&mut events);
            events.iter().any(|e| matches!(e, CoordEvent::Session(s) if matches!(**s, SessionEvent::Up { .. })))
        });
        let mut got = Vec::new();
        for (what, dst, ack) in requests {
            let req = Request::Aps(ApsRequest {
                dst,
                dst_ep: 1,
                src_ep: 1,
                profile: 0x0104,
                cluster: 0x0006,
                payload: vec![0x01, 0x01, 0x02],
                options: TxOptions { ack, ..TxOptions::default() },
            });
            // A backend still bringing its network up refuses: once more.
            let t0 = Instant::now();
            let t = loop {
                let id = coord.submit(req.clone(), None).unwrap();
                let mut t = None;
                wait(&format!("{kind:?}: the terminal of the {what}"), || {
                    drain(&mut events);
                    t = events.iter().find_map(|e| match e {
                        CoordEvent::Done { id: i, t } if *i == id => Some(t.clone()),
                        _ => None,
                    });
                    t.is_some()
                });
                match t.unwrap() {
                    Terminal::Refused(_) | Terminal::Unknown(_) if t0.elapsed() < T => {
                        thread::sleep(Duration::from_millis(100));
                    }
                    t => break t,
                }
            };
            let name = match t {
                Terminal::Delivered => "Delivered",
                Terminal::Sent => "Sent",
                t => panic!("{kind:?}: the {what} ended {t:?}"),
            };
            got.push((what, name));
        }
        assert_eq!(got, want, "{kind:?}");
        drop(coord);
        if let Some(r) = zrhp {
            r.ncp.shutdown();
        }
        drop(ezsp);
        #[cfg(feature = "znp")]
        drop(znp);
    }
}

#[test]
fn join_interview_command_and_report() {
    for &kind in ALL {
        let mut rig = Rig::new(kind, true);
        let answered = Arc::new(Mutex::new(Vec::new()));
        rig.devices(vec![plug()], answered.clone());
        let (sid, rx) = session(&rig.app);
        rig.link.join(PLUG, PLUG_NWK);
        // Interviewed, resolved and read.
        wait(&format!("{kind:?}: the plug's state"), || state(&rig.app, sid, &rx, SWITCH) == json!(false));
        let dev = call(&rig.app, sid, &rx, 2, json!({"type": "devices/get", "device": "zb:5a52530000000001"}));
        assert_eq!(ok(&dev)["interview"], "complete", "{kind:?}: {dev}");
        assert_eq!(ok(&dev)["model"], "SIM-PLUG", "{kind:?}");
        // A command reaches the device.
        let c = call(&rig.app, sid, &rx, 3, json!({"type": "entities/command", "uid": SWITCH, "command": "turn_on"}));
        ok(&c);
        wait(&format!("{kind:?}: On reached the plug"), || {
            answered.lock().unwrap().iter().any(|r| r.cluster == 0x0006 && r.payload.get(2) == Some(&0x01))
        });
        // The device's report sets the state.
        let report = plug().report(1, 0x0006, None, &[(0x0000, TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(true))))]);
        rig.link.indicate(&report);
        wait(&format!("{kind:?}: reported on"), || state(&rig.app, sid, &rx, SWITCH) == json!(true));
        let report = plug().report(1, 0x0006, None, &[(0x0000, TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(false))))]);
        rig.link.indicate(&report);
        wait(&format!("{kind:?}: reported off"), || state(&rig.app, sid, &rx, SWITCH) == json!(false));
        assert!(rig.app.status().aps.accepted > 0);
        // A leave of which the backend does not know whether the device
        // rejoins (its parent's report): kept, unavailable with its reason,
        // until heard again.
        rig.link.leave_reported(PLUG, PLUG_NWK);
        #[cfg(feature = "znp")]
        if kind == Kind::Znp {
            // Z-Stack always knows (`left.rs`).
            rig.finish();
            continue;
        }
        let get = || ok(&call(&rig.app, sid, &rx, 5, json!({"type": "devices/get", "device": "zb:5a52530000000001"}))).clone();
        wait(&format!("{kind:?}: the plug left"), || get()["available"] == false);
        assert_eq!(get()["unavailable_reason"], "left");
        rig.link.indicate(&report);
        wait(&format!("{kind:?}: the plug back"), || get()["available"] == true);
        assert_eq!(get().get("unavailable_reason"), None);
        rig.finish();
    }
}

/// The network log (API 1.4) on both backends: an admitted join, a join
/// refused while joining is closed, a secured rejoin under a new address,
/// a Device_annce and a leave come as `device_network` events and in
/// `network/events`; the device record counts them and says why and since
/// when the device is unavailable.
#[test]
fn joins_refusals_rejoins_announcements_and_leaves_are_logged() {
    const STRANGER: u64 = 0x5A52_5300_0000_00FF;
    for kind in BOTH {
        let mut rig = Rig::new(kind, true);
        let answered = Arc::new(Mutex::new(Vec::new()));
        let devs = Arc::new(Mutex::new(vec![plug()]));
        rig.devices_shared(devs.clone(), answered.clone());
        let (sid, rx) = session(&rig.app);
        let (esid, erx) = session(&rig.app);
        ok(&call(&rig.app, esid, &erx, 1, json!({"type": "subscribe", "topics": ["network"]})));
        let get = || ok(&call(&rig.app, sid, &rx, 2, json!({"type": "devices/get", "device": "zb:5a52530000000001"}))).clone();
        let log = || ok(&call(&rig.app, sid, &rx, 3, json!({"type": "network/events"}))).as_array().unwrap().clone();

        rig.link.join(PLUG, PLUG_NWK);
        wait(&format!("{kind:?}: the plug's state"), || state(&rig.app, sid, &rx, SWITCH) == json!(false));
        rig.link.join_as(STRANGER, 0x5AFF, 0, true);
        devs.lock().unwrap()[0].nwk = 0x5A11;
        rig.link.join_as(PLUG, 0x5A11, 1, false);
        let annce = hub_devices::zdo::device_annce(1, 0x5A11, PLUG, 0x8E);
        rig.link.indicate(&plug().ind(0, 0, 0x0013, annce));
        // The plug, under its new address.
        let mut p = plug();
        p.nwk = 0x5A11;
        wait(&format!("{kind:?}: announced"), || log().len() == 4);
        // What the rejoin asks the plug (its configuration checked, #343)
        // is answered before it leaves.
        wait(&format!("{kind:?}: quiet"), || {
            let n = answered.lock().unwrap().len();
            thread::sleep(Duration::from_millis(300));
            answered.lock().unwrap().len() == n
        });
        rig.link.leave_reported(PLUG, 0x5A11);
        wait(&format!("{kind:?}: five entries"), || log().len() == 5);

        let l = log();
        let pick = |e: &J| (e["event"].clone(), e["decision"].clone(), e["how"].clone(), e["reason"].clone(), e["device"].clone());
        let dev = json!("zb:5a52530000000001");
        let none = J::Null;
        assert_eq!(
            l.iter().map(pick).collect::<Vec<_>>(),
            [
                (json!("joined"), json!("admitted"), json!("association"), none.clone(), dev.clone()),
                (json!("joined"), json!("denied"), json!("association"), json!("permit_closed"), json!("zb:5a525300000000ff")),
                (json!("rejoined"), json!("admitted"), json!("secured"), none.clone(), dev.clone()),
                (json!("announced"), none.clone(), none.clone(), none.clone(), dev.clone()),
                (json!("left"), none.clone(), none.clone(), json!("self"), dev.clone()),
            ],
            "{kind:?}: {l:?}"
        );
        assert_eq!((l[2]["nwk"].as_u64(), l[2]["prev_nwk"].as_u64()), (Some(0x5A11), Some(u64::from(PLUG_NWK))), "{kind:?}");
        assert!(l.iter().all(|e| e["time"].as_f64().is_some() && e["topic"] == "device_network"), "{kind:?}");
        // Each as an event of topic `network`, in the same order.
        let mut seen = Vec::new();
        while seen.len() < 5 {
            let f: J = serde_json::from_str(&erx.recv_timeout(T).unwrap()).unwrap();
            if f["event"]["topic"] == "device_network" {
                seen.push(f["event"]["event"].clone());
            }
        }
        assert_eq!(seen, ["joined", "joined", "rejoined", "announced", "left"], "{kind:?}");

        let d = get();
        assert_eq!((&d["rejoins"], &d["announces"], &d["leaves"]), (&json!(1), &json!(1), &json!(1)), "{kind:?}: {d}");
        assert_eq!((&d["logical_type"], &d["rx_on_when_idle"]), (&json!("router"), &json!(true)), "{kind:?}: {d}");
        assert_eq!((&d["available"], &d["unavailable_reason"]), (&json!(false), &json!("left")), "{kind:?}: {d}");
        assert!(d["unavailable_since"].as_f64().is_some(), "{kind:?}: {d}");
        rig.link.indicate(&p.report(1, 0x0006, None, &[(0x0000, TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(true))))]));
        wait(&format!("{kind:?}: back"), || get()["available"] == true);
        assert_eq!(get().get("unavailable_since"), None, "{kind:?}");
        rig.finish();
    }
}

/// ZNP: Z-Stack's trust center reports a join and a rejoin alike
/// (`ZDO_TC_DEV_IND`). With joining closed nothing can associate: the
/// backend reports a rejoin, logged as one (`rejoined`, `secured`) and
/// counted for a known device; with joining open, a join (`association`).
#[cfg(feature = "znp")]
#[test]
fn znp_an_admission_while_joining_is_closed_is_a_rejoin() {
    const NEWCOMER: u64 = 0x5A52_5300_0000_0022;
    let mut rig = Rig::new(Kind::Znp, true);
    let answered = Arc::new(Mutex::new(Vec::new()));
    let devs = Arc::new(Mutex::new(vec![plug()]));
    rig.devices_shared(devs.clone(), answered);
    let (sid, rx) = session(&rig.app);
    let get = || ok(&call(&rig.app, sid, &rx, 2, json!({"type": "devices/get", "device": "zb:5a52530000000001"}))).clone();
    let log = || ok(&call(&rig.app, sid, &rx, 3, json!({"type": "network/events"}))).as_array().unwrap().clone();

    // A device the hub does not know yet (it was in the network before).
    rig.link.join(PLUG, PLUG_NWK);
    wait("the plug's state", || state(&rig.app, sid, &rx, SWITCH) == json!(false));
    // It rejoins under a new address, then announces itself.
    devs.lock().unwrap()[0].nwk = 0x5A11;
    rig.link.join_as(PLUG, 0x5A11, 1, false);
    wait("the rejoin and the announcement", || log().len() == 3);
    // Joining open: a new device joins.
    ok(&call(&rig.app, sid, &rx, 4, json!({"type": "network/permit_join", "duration_s": 60})));
    rig.link.join(NEWCOMER, 0x5A22);
    wait("the join", || log().len() == 4);

    let l = log();
    let pick = |e: &J| (e["event"].clone(), e["how"].clone(), e["device"].clone());
    let plug_id = json!("zb:5a52530000000001");
    assert_eq!(
        l.iter().map(pick).collect::<Vec<_>>(),
        [
            (json!("rejoined"), json!("secured"), plug_id.clone()),
            (json!("rejoined"), json!("secured"), plug_id.clone()),
            (json!("announced"), J::Null, plug_id.clone()),
            (json!("joined"), json!("association"), json!("zb:5a52530000000022")),
        ],
        "{l:?}"
    );
    assert_eq!((l[1]["nwk"].as_u64(), l[1]["prev_nwk"].as_u64()), (Some(0x5A11), Some(u64::from(PLUG_NWK))));
    assert_eq!(get()["rejoins"], json!(1));
    rig.finish();
}

/// A child the ZRHP NCP dropped after a timeout (`EVT_DEVICE_LEFT` reason
/// 4, flags 0: a router child not heard directly for a minute, which
/// routes through others; an end device past its End Device Timeout) has
/// not left: the network log says `aged_out`, the device stays available
/// under the usual availability rules. A leave is still one.
#[test]
fn a_child_that_aged_out_of_the_ncp_has_not_left() {
    use zigbee_zrhp::msg::network::EvtDeviceLeft;
    let mut rig = Rig::zrhp(true);
    let answered = Arc::new(Mutex::new(Vec::new()));
    rig.devices(vec![plug()], answered);
    let (sid, rx) = session(&rig.app);
    let get = || ok(&call(&rig.app, sid, &rx, 2, json!({"type": "devices/get", "device": "zb:5a52530000000001"}))).clone();
    let log = || ok(&call(&rig.app, sid, &rx, 3, json!({"type": "network/events"}))).as_array().unwrap().clone();
    rig.link.join(PLUG, PLUG_NWK);
    wait("the plug's state", || state(&rig.app, sid, &rx, SWITCH) == json!(false));

    let ev = EvtDeviceLeft { nwk: PLUG_NWK, ieee: zigbee_zrhp::types::Ieee::from_u64(PLUG), flags: 0, reason: 4 };
    rig.zsim.as_ref().unwrap().inject_event(zigbee_zrhp::msg::ids::EVT_DEVICE_LEFT, hub_ncp::driver::encode_body(&ev).unwrap());
    wait("aged out", || log().iter().any(|e| e["event"] == "aged_out"));
    let e = log().into_iter().find(|e| e["event"] == "aged_out").unwrap();
    assert_eq!((&e["device"], e.get("reason"), e.get("rejoin")), (&json!("zb:5a52530000000001"), None, None), "{e}");
    let d = get();
    assert_eq!((&d["available"], d.get("unavailable_reason"), d.get("leaves")), (&json!(true), None, None), "{d}");

    rig.link.leave_reported(PLUG, PLUG_NWK);
    wait("the plug left", || get()["unavailable_reason"] == "left");
    rig.finish();
}

/// A device whose interview ended partial (its Simple descriptor failed)
/// is interviewed on from there when it announces itself: the Device_annce
/// reaches the engine through either NCP.
#[test]
fn a_partial_interview_resumes_on_the_devices_announcement() {
    use hub_devices::zdo::cluster::{NODE_DESC_REQ, SIMPLE_DESC_REQ};
    for &kind in ALL {
        let mut rig = Rig::new(kind, true);
        let answered = Arc::new(Mutex::new(Vec::new()));
        let mut p = plug();
        p.zdo_failing.insert(SIMPLE_DESC_REQ);
        let devs = Arc::new(Mutex::new(vec![p]));
        rig.devices_shared(devs.clone(), answered.clone());
        let (sid, rx) = session(&rig.app);
        let interview =
            || call(&rig.app, sid, &rx, 2, json!({"type": "devices/get", "device": "zb:5a52530000000001"}))["result"]["interview"].clone();
        rig.link.join(PLUG, PLUG_NWK);
        wait(&format!("{kind:?}: interview partial"), || interview() == "partial");
        // What failed, and since when (API 1.4).
        let dev = ok(&call(&rig.app, sid, &rx, 3, json!({"type": "devices/get", "device": "zb:5a52530000000001"}))).clone();
        assert_eq!(dev["interview_failed"], json!(["simple_descriptor_0"]), "{kind:?}: {dev}");
        assert!(dev["interview_since"].as_f64().is_some(), "{kind:?}: {dev}");
        let diag = ok(&call(&rig.app, sid, &rx, 4, json!({"type": "devices/diagnostics", "device": "zb:5a52530000000001"}))).clone();
        assert_eq!((&diag["interview_failed"], &diag["interview_step"]), (&json!(["simple_descriptor_0"]), &json!("done")), "{kind:?}");

        devs.lock().unwrap()[0].zdo_failing.clear();
        answered.lock().unwrap().clear();
        let annce = hub_devices::zdo::device_annce(1, PLUG_NWK, PLUG, 0x8E);
        rig.link.indicate(&plug().ind(0, 0, 0x0013, annce));
        wait(&format!("{kind:?}: the plug's state"), || state(&rig.app, sid, &rx, SWITCH) == json!(false));
        assert_eq!(interview(), "complete", "{kind:?}");
        let dev = ok(&call(&rig.app, sid, &rx, 5, json!({"type": "devices/get", "device": "zb:5a52530000000001"}))).clone();
        assert_eq!((dev.get("interview_failed"), dev.get("interview_since")), (None, None), "{kind:?}: {dev}");
        let zdo: Vec<u16> = answered.lock().unwrap().iter().filter(|r| r.profile == 0).map(|r| r.cluster).collect();
        assert!(zdo.contains(&SIMPLE_DESC_REQ) && !zdo.contains(&NODE_DESC_REQ), "{kind:?}: {zdo:04x?}");

        // A requested interview: the record says so at once.
        let (esid, erx) = session(&rig.app);
        ok(&call(&rig.app, esid, &erx, 1, json!({"type": "subscribe", "topics": ["devices"]})));
        ok(&call(&rig.app, sid, &rx, 6, json!({"type": "devices/reinterview", "device": "zb:5a52530000000001"})));
        loop {
            let f: J = serde_json::from_str(&erx.recv_timeout(T).unwrap()).unwrap();
            if f["event"]["topic"] == "device_updated" && f["event"]["device"]["interview"] == "in_progress" {
                break;
            }
        }
        rig.finish();
    }
}

/// A sleepy sensor's Device_annce, which the ZRHP NCP forwards as an APS
/// indication (ZDO 0x0013), counts as the device awake: what was queued
/// for it after a hub restart (a binding table read) goes out at once, as
/// on any other frame from it. Before, it waited for the next frame (here:
/// the answer to the identity re-read, which this sensor does not give;
/// on hardware, within an hour of the last read, nothing).
#[test]
fn a_sleepy_devices_announcement_sends_what_waits_for_it() {
    const SENSOR: u64 = 0x5A52_5300_0000_0002;
    const SENSOR_NWK: u16 = 0x5A02;
    const ID: &str = "zb:5a52530000000002";
    let sensor = || {
        SimDevice::new(SENSOR, SENSOR_NWK, LogicalType::EndDevice, false, 0x1234)
            .endpoint(1, 0x0104, 0x0302, &[0x0000, 0x0001, 0x0402], &[])
            .basic("zigbee-rs", "SIM-TH", 3)
            .attr(1, 0x0402, 0x0000, TypedValue::int(ZclType::I16, 2137))
    };
    let mut rig = Rig::zrhp(true);
    let answered = Arc::new(Mutex::new(Vec::new()));
    let devs = Arc::new(Mutex::new(vec![sensor()]));
    rig.devices_shared(devs.clone(), answered.clone());
    let (sid, rx) = session(&rig.app);
    rig.link.join(SENSOR, SENSOR_NWK);
    wait("interviewed", || state(&rig.app, sid, &rx, &format!("{ID}:1:temperature")) == json!(21.37));

    // Restarted: the sensor sleeps, a read of its binding table waits. It
    // will not answer the identity re-read its announcement brings (an
    // answer would be a frame from it).
    devs.lock().unwrap()[0].silent_attrs.insert((0x0000, 0x0006));
    let mut rig = rig.restart_zrhp();
    rig.devices_shared(devs.clone(), answered.clone());
    let (sid, rx) = session(&rig.app);
    wait("restored", || rig.app.status().restored == 1);
    answered.lock().unwrap().clear();
    let reading = || ok(&call(&rig.app, sid, &rx, 4, json!({"type": "bindings/list", "device": ID})))[0]["reading"].clone();
    let read = call(&rig.app, sid, &rx, 3, json!({"type": "bindings/read", "device": ID}));
    // Said at once (API 1.4).
    assert_eq!(ok(&read)["queued"], true, "{read}");
    thread::sleep(Duration::from_millis(300));
    assert_eq!(reading(), json!(true), "queued while it sleeps");
    assert!(!answered.lock().unwrap().iter().any(|r| r.profile == 0 && r.cluster == 0x0033));

    let annce = hub_devices::zdo::device_annce(1, SENSOR_NWK, SENSOR, 0x80);
    rig.link.indicate(&sensor().ind(0, 0, 0x0013, annce));
    wait("the binding table read", || reading() == json!(false));
    let list = call(&rig.app, sid, &rx, 5, json!({"type": "bindings/list", "device": ID}));
    assert_eq!(ok(&list)[0].get("queued"), None, "{list}");
    assert!(answered.lock().unwrap().iter().any(|r| r.profile == 0 && r.cluster == 0x0033));
    rig.finish();
}

const SLEEPY_SENSOR: u64 = 0x5A52_5300_0000_0003;
const SLEEPY_SENSOR_NWK: u16 = 0x5A03;
const SLEEPY_SENSOR_ID: &str = "zb:5a52530000000003";

fn sleepy_sensor() -> SimDevice {
    SimDevice::new(SLEEPY_SENSOR, SLEEPY_SENSOR_NWK, LogicalType::EndDevice, false, 0x1234)
        .endpoint(1, 0x0104, 0x0302, &[0x0000, 0x0003, 0x0402], &[])
        .basic("zigbee-rs", "SIM-TH", 3)
        .attr(1, 0x0402, 0x0000, TypedValue::int(ZclType::I16, 2137))
}

/// An Identify to the sleepy sensor, as the device simulator saw it.
fn identify_to_sensor(r: &ApsRequest) -> bool {
    r.profile == 0x0104 && r.cluster == 0x0003 && r.dst == ApsDst::Nwk(SLEEPY_SENSOR_NWK)
}

/// The stick's `sendUnicast` of an Identify to the sleepy sensor.
fn identify_command(c: &Command) -> bool {
    matches!(c, Command::SendUnicast { index_or_destination, aps, .. } if *index_or_destination == SLEEPY_SENSOR_NWK && aps.cluster_id == 0x0003)
}

/// The sleepy sensor joined and interviewed, then the hub restarted (on
/// EZSP the stick knows the sensor as its sleepy child): asleep, it answers
/// nothing unasked (not the identity re-read its announcement would bring),
/// and an Identify pressed for it is `queued`, not sent. The hub's store is
/// `flash` on EZSP.
fn queued_identify_for_a_sleeping_sensor(kind: Kind, flash: &SharedFlash) -> (Rig, Arc<Mutex<Vec<ApsRequest>>>) {
    let mut rig = match kind {
        Kind::Zrhp => Rig::zrhp_prepared(Store::volatile(), true, |n| n.with(|s| s.child_polls = true)),
        _ => Rig::ezsp(ezsp_sim(true, 0xDD), flash.store()),
    };
    let answered = Arc::new(Mutex::new(Vec::new()));
    let devs = Arc::new(Mutex::new(vec![sleepy_sensor()]));
    rig.devices_shared(devs.clone(), answered.clone());
    let (sid, rx) = session(&rig.app);
    rig.link.join(SLEEPY_SENSOR, SLEEPY_SENSOR_NWK);
    wait("interviewed", || state(&rig.app, sid, &rx, &format!("{SLEEPY_SENSOR_ID}:1:temperature")) == json!(21.37));

    devs.lock().unwrap()[0].silent_attrs.insert((0x0000, 0x0006));
    let mut rig = match kind {
        Kind::Zrhp => rig.restart_zrhp(),
        _ => {
            let mut stick = rig.ezsp.as_ref().unwrap().ncp(|n| n.config().clone());
            rig.finish();
            stick.children = vec![hub_ezsp::ezsp::types::ChildData {
                eui64: Eui64::from_u64(SLEEPY_SENSOR),
                node_type: hub_ezsp::ezsp::types::NodeType::SLEEPY_END_DEVICE,
                id: SLEEPY_SENSOR_NWK,
                timeout: 8,
                ..Default::default()
            }];
            Rig::ezsp_fresh(stick, flash.store())
        }
    };
    rig.devices_shared(devs, answered.clone());
    let (sid, rx) = session(&rig.app);
    wait(&format!("{kind:?}: restored"), || rig.app.status().restored == 1);
    answered.lock().unwrap().clear();
    let c = call(&rig.app, sid, &rx, 3, json!({"type": "entities/command", "uid": format!("{SLEEPY_SENSOR_ID}:1:identify"), "command": "press"}));
    assert_eq!(ok(&c)["status"], "queued", "{kind:?}: {c}");
    thread::sleep(Duration::from_millis(300));
    assert!(!answered.lock().unwrap().iter().any(identify_to_sensor), "{kind:?}: queued while it sleeps");
    (rig, answered)
}

/// Issue #259: a command for a sleepy device that sends nothing (no
/// reports) waits in the hub until the device polls: on ZRHP the NCP's
/// `EVT_CHILD_POLL`, on EZSP its `pollHandler` (`POLL_HANDLER_CALLBACK`)
/// once its polls come within the stick's hold (the first one measures),
/// where the stick then holds the frame for the device's next poll.
#[test]
fn a_sleepy_devices_poll_sends_its_queued_identify() {
    for kind in [Kind::Zrhp, Kind::Ezsp] {
        let (rig, answered) = queued_identify_for_a_sleeping_sensor(kind, &SharedFlash::new());
        rig.link.poll(SLEEPY_SENSOR_NWK, SLEEPY_SENSOR);
        if kind == Kind::Ezsp {
            thread::sleep(Duration::from_millis(300));
            rig.link.poll(SLEEPY_SENSOR_NWK, SLEEPY_SENSOR);
            // Released by the poll; the stick holds it for the next one.
            let sim = rig.ezsp.clone().unwrap();
            wait("held by the stick", || {
                sim.ncp(|n| n.sent().iter().any(|m| identify_command(&m.command)) && !n.delivered().iter().any(|m| identify_command(&m.command)))
            });
            assert!(!answered.lock().unwrap().iter().any(identify_to_sensor), "not on the air before the next poll");
            rig.link.poll(SLEEPY_SENSOR_NWK, SLEEPY_SENSOR);
        }
        wait(&format!("{kind:?}: Identify delivered"), || answered.lock().unwrap().iter().any(identify_to_sensor));
        let sent = answered.lock().unwrap().iter().filter(|r| identify_to_sensor(r)).count();
        assert_eq!(sent, 1, "{kind:?}: once");
        rig.finish();
    }
}

const IAS_MOTION: u64 = 0x5A52_5300_0000_0004;
const IAS_MOTION_NWK: u16 = 0x5A04;
const IAS_MOTION_ID: &str = "zb:5a52530000000004";

/// A sleepy IAS motion sensor that waits for an unsolicited Zone Enroll
/// Response (it sends no Zone Enroll Request), as the OSRAM SMART+ Motion
/// Sensor.
fn ias_motion() -> SimDevice {
    SimDevice::new(IAS_MOTION, IAS_MOTION_NWK, LogicalType::EndDevice, false, 0x104E)
        .endpoint(1, 0x0104, 0x0402, &[0x0000, 0x0001, 0x0003, 0x0500], &[0x0019])
        .basic("zigbee-rs", "SIM-IAS-MOTION", 3)
        .attr(1, 0x0500, 0x0000, TypedValue::uint(ZclType::ENUM8, 0))
        .attr(1, 0x0500, 0x0001, TypedValue::uint(ZclType::ENUM16, 0x000D))
        .attr(1, 0x0500, 0x0002, TypedValue::uint(ZclType::MAP16, 0))
}

/// The sensor's broadcast `Match_Desc_req` (HA profile) for the output
/// cluster `cluster`.
fn match_desc_req(tsn: u8, cluster: u16) -> ApsIndication {
    let mut p = vec![tsn, 0xFD, 0xFF, 0x04, 0x01, 0x00, 0x01];
    p.extend_from_slice(&cluster.to_le_bytes());
    let mut i = ias_motion().ind(0, 0, 0x0006, p);
    i.dst_ep = 0;
    i.broadcast = true;
    i
}

/// An IAS zone looks for its CIE (`Match_Desc_req` for an IAS Zone client)
/// and for a manufacturer cluster, as the OSRAM SMART+ Motion Sensor does
/// until it is enrolled (it leaves the network when it is not soon after
/// joining). On every backend the NCP's ZDO server answers the first with
/// the hub endpoint (the CIE lookup only: no endpoint has the other), the
/// hub enrolls the zone without being asked, the interview completes and
/// the zone's alarm becomes the motion entity's state.
#[test]
fn an_ias_zone_finds_the_hub_and_is_enrolled() {
    for &kind in ALL {
        let mut rig = Rig::new(kind, true);
        let answered = Arc::new(Mutex::new(Vec::new()));
        let devs = Arc::new(Mutex::new(vec![ias_motion()]));
        rig.devices_shared(devs.clone(), answered.clone());
        let (sid, rx) = session(&rig.app);
        rig.link.join(IAS_MOTION, IAS_MOTION_NWK);
        rig.link.indicate(&match_desc_req(0x10, 0xFC46));
        rig.link.indicate(&match_desc_req(0x11, 0x0500));
        let match_rsp = |r: &ApsRequest| r.profile == 0 && r.cluster == 0x8006 && r.dst == ApsDst::Nwk(IAS_MOTION_NWK);
        wait(&format!("{kind:?}: Match_Desc_rsp"), || answered.lock().unwrap().iter().any(match_rsp));
        let rsps: Vec<Vec<u8>> = answered.lock().unwrap().iter().filter(|r| match_rsp(r)).map(|r| r.payload.clone()).collect();
        // TSN, SUCCESS, the coordinator, one endpoint: the hub's.
        assert_eq!(rsps, vec![vec![0x11, 0x00, 0x00, 0x00, 0x01, 0x01]], "{kind:?}");
        let enrolled = || devs.lock().unwrap()[0].attrs.get(&(1, 0x0500, 0x0000, None)) == Some(&TypedValue::uint(ZclType::ENUM8, 1));
        wait(&format!("{kind:?}: enrolled"), enrolled);
        let get = || ok(&call(&rig.app, sid, &rx, 2, json!({"type": "devices/get", "device": IAS_MOTION_ID}))).clone();
        wait(&format!("{kind:?}: interviewed"), || get()["interview"] == "complete");
        // Zone Status Change Notification: Alarm1 (ZoneStatus reads it too).
        devs.lock().unwrap()[0].attrs.insert((1, 0x0500, 0x0002, None), TypedValue::uint(ZclType::MAP16, 1));
        let n = ias_motion().zcl(1, 0x0500, hub_devices::zcl::FrameType::Cluster, None, 0x40, 0x00, vec![0x01, 0x00, 0x00, 0x01, 0x00, 0x00]);
        rig.link.indicate(&n);
        let uid = format!("{IAS_MOTION_ID}:1:motion");
        wait(&format!("{kind:?}: motion"), || state(&rig.app, sid, &rx, &uid) == json!(true));
        rig.finish();
    }
}

const KEYPAD: u64 = 0x5A52_5300_0000_0006;
const KEYPAD_NWK: u16 = 0x5A06;

/// A keypad (IAS zone, IAS ACE client) whose receiver stays on.
fn keypad() -> SimDevice {
    SimDevice::new(KEYPAD, KEYPAD_NWK, LogicalType::EndDevice, true, 0x104E)
        .endpoint(1, 0x0104, 0x0401, &[0x0000, 0x0001, 0x0003, 0x0500], &[0x0019, 0x0501])
        .basic("zigbee-rs", "SIM-KEYPAD", 3)
        .attr(1, 0x0500, 0x0000, TypedValue::uint(ZclType::ENUM8, 0))
        .attr(1, 0x0500, 0x0001, TypedValue::uint(ZclType::ENUM16, 0x021D))
        .attr(1, 0x0500, 0x0002, TypedValue::uint(ZclType::MAP16, 0))
}

/// #344 on every backend: off, the hub refuses a keypad's Get Panel
/// Status (UNSUP_COMMAND); enabled over the API it answers it with the
/// request's TSN, a keypad's Arm gets its Arm Response, and the keypad
/// hears the state change (Panel Status Changed), also when the API arms.
#[cfg(not(feature = "no-ias-ace"))]
#[test]
fn a_keypad_talks_to_the_hubs_alarm_panel() {
    for &kind in ALL {
        let mut rig = Rig::new(kind, true);
        let answered = Arc::new(Mutex::new(Vec::new()));
        rig.devices(vec![keypad()], answered.clone());
        let (sid, rx) = session(&rig.app);
        rig.link.join(KEYPAD, KEYPAD_NWK);
        let get = || call(&rig.app, sid, &rx, 2, json!({"type": "devices/get", "device": "zb:5a52530000000006"}));
        wait(&format!("{kind:?}: interviewed"), || get()["result"]["interview"] == "complete");
        // Client to server, Default Response disabled.
        let ace = |tsn: u8, cmd: u8, p: &[u8]| {
            let mut f = vec![0x11, tsn, cmd];
            f.extend_from_slice(p);
            keypad().ind(1, 0x0104, 0x0501, f)
        };
        let frames = || -> Vec<Vec<u8>> {
            answered.lock().unwrap().iter().filter(|r| r.cluster == 0x0501).map(|r| r.payload.clone()).collect()
        };
        rig.link.indicate(&ace(0x51, 0x07, &[]));
        wait(&format!("{kind:?}: refused"), || frames().contains(&vec![0x18, 0x51, 0x0B, 0x07, 0x81]));
        let r = call(&rig.app, sid, &rx, 3, json!({"type": "alarm/config", "code": "1234", "enabled": true}));
        assert_eq!(ok(&r)["code_set"], true, "{kind:?}");
        rig.link.indicate(&ace(0x52, 0x07, &[]));
        wait(&format!("{kind:?}: panel status"), || frames().contains(&vec![0x19, 0x52, 0x05, 0x00, 0x00, 0x01, 0x00]));
        // Arm away (no code needed to arm): its response, then the change.
        rig.link.indicate(&ace(0x53, 0x00, &[0x03, 0x00, 0x00]));
        wait(&format!("{kind:?}: armed"), || {
            let f = frames();
            let rsp = f.iter().position(|p| p == &vec![0x19, 0x53, 0x00, 0x03]);
            let chg = f.iter().position(|p| p.get(2) == Some(&0x04) && p[3..] == [0x03, 0x00, 0x01, 0x00]);
            matches!((rsp, chg), (Some(a), Some(b)) if a < b)
        });
        assert!(!frames().iter().any(|p| p.get(1) == Some(&0x53) && p.get(2) == Some(&0x0B)), "{kind:?}: no Default Response");
        let r = call(&rig.app, sid, &rx, 4, json!({"type": "alarm/set", "state": "disarmed"}));
        assert_eq!(ok(&r)["state"], "disarmed", "{kind:?}");
        wait(&format!("{kind:?}: disarmed"), || frames().iter().any(|p| p.get(2) == Some(&0x04) && p[3..] == [0x00, 0x00, 0x01, 0x00]));
        rig.finish();
    }
}

const TUYA_PLUG: u64 = 0xA4C1_3800_0000_0005;
const TUYA_PLUG_NWK: u16 = 0x5A05;

/// A Tuya TS0601 on mains power with cluster 0xEF00 only.
fn tuya_plug() -> SimDevice {
    SimDevice::new(TUYA_PLUG, TUYA_PLUG_NWK, LogicalType::Router, true, 0x1002)
        .endpoint(1, 0x0104, 0x0051, &[0x0000, 0x0004, 0x0005, 0xEF00], &[0x000A, 0x0019])
        .basic("_TZE200_zrhtest1", "TS0601", 1)
}

/// #347 on every backend: a TS0601 dataReport that asks for a Default
/// Response (the disable bit clear) gets one, SUCCESS for command 0x02 with
/// its TSN, and only one when the frame comes again within 2 s; a
/// dataReport that does not ask gets none.
#[test]
fn a_tuya_frame_that_asks_gets_one_default_response() {
    for &kind in ALL {
        let mut rig = Rig::new(kind, true);
        let answered = Arc::new(Mutex::new(Vec::new()));
        rig.devices(vec![tuya_plug()], answered.clone());
        let (sid, rx) = session(&rig.app);
        rig.link.join(TUYA_PLUG, TUYA_PLUG_NWK);
        let get = || call(&rig.app, sid, &rx, 2, json!({"type": "devices/get", "device": "zb:a4c1380000000005"}));
        wait(&format!("{kind:?}: interviewed"), || get()["result"]["interview"] == "complete");
        let settle = |what: &str| {
            wait(&format!("{kind:?}: {what}"), || {
                let n = answered.lock().unwrap().len();
                thread::sleep(Duration::from_millis(500));
                answered.lock().unwrap().len() == n
            });
        };
        settle("configured");
        answered.lock().unwrap().clear();
        // Server to client, DDR clear, TSN 0x61, dataReport, seq 1, no DPs.
        let report = tuya_plug().ind(1, 0x0104, 0xEF00, vec![0x09, 0x61, 0x02, 0x00, 0x01]);
        rig.link.indicate(&report);
        rig.link.indicate(&report);
        let drs = || -> Vec<Vec<u8>> {
            answered.lock().unwrap().iter().filter(|r| r.cluster == 0xEF00).map(|r| r.payload.clone()).collect()
        };
        wait(&format!("{kind:?}: the Default Response"), || !drs().is_empty());
        settle("nothing more");
        assert_eq!(drs(), [vec![0x10, 0x61, 0x0B, 0x02, 0x00]], "{kind:?}");
        answered.lock().unwrap().clear();
        let mut silent = report.clone();
        silent.payload = vec![0x19, 0x62, 0x02, 0x00, 0x02];
        rig.link.indicate(&silent);
        thread::sleep(Duration::from_millis(500));
        assert!(drs().is_empty(), "{kind:?}: no Default Response asked for");
        rig.finish();
    }
}

#[cfg(not(feature = "no-config-recheck"))]
/// #343 on every backend: an enrolled zone reset without a leave the hub
/// saw (not enrolled, no CIE address) rejoins secured at its address: the
/// hub reads its ZoneState and CIE address and enrolls it again; a rejoin
/// of a zone that kept them writes nothing.
#[test]
fn a_zone_reset_unseen_is_enrolled_again_when_it_rejoins() {
    for &kind in ALL {
        let mut rig = Rig::new(kind, true);
        let answered = Arc::new(Mutex::new(Vec::new()));
        let devs = Arc::new(Mutex::new(vec![ias_motion()]));
        rig.devices_shared(devs.clone(), answered.clone());
        let (sid, rx) = session(&rig.app);
        rig.link.join(IAS_MOTION, IAS_MOTION_NWK);
        let enrolled = || devs.lock().unwrap()[0].attrs.get(&(1, 0x0500, 0x0000, None)) == Some(&TypedValue::uint(ZclType::ENUM8, 1));
        wait(&format!("{kind:?}: enrolled"), enrolled);
        let get = || ok(&call(&rig.app, sid, &rx, 2, json!({"type": "devices/get", "device": IAS_MOTION_ID}))).clone();
        wait(&format!("{kind:?}: interviewed"), || get()["interview"] == "complete");
        let cie_write = |r: &ApsRequest| r.cluster == 0x0500 && r.payload.get(2) == Some(&0x02);
        let writes = || answered.lock().unwrap().iter().filter(|r| cie_write(r)).count();
        // A rejoin of the zone as it is: checked, nothing written.
        let before = writes();
        let check = |r: &ApsRequest| r.cluster == 0x0500 && r.payload.get(2) == Some(&0x00) && r.payload[0] & 0x03 == 0;
        let checks = || answered.lock().unwrap().iter().filter(|r| check(r)).count();
        let c0 = checks();
        rig.link.join_as(IAS_MOTION, IAS_MOTION_NWK, 1, false);
        wait(&format!("{kind:?}: checked"), || checks() > c0);
        thread::sleep(Duration::from_millis(500));
        assert_eq!(writes(), before, "{kind:?}: a zone that kept its enrollment");
        // Reset meanwhile: enrolled again.
        {
            let mut d = devs.lock().unwrap();
            d[0].attrs.remove(&(1, 0x0500, 0x0010, None));
            d[0].attrs.insert((1, 0x0500, 0x0000, None), TypedValue::uint(ZclType::ENUM8, 0));
        }
        let c1 = checks();
        rig.link.join_as(IAS_MOTION, IAS_MOTION_NWK, 1, false);
        let t = Instant::now();
        while !(enrolled() && writes() > before) {
            assert!(t.elapsed() < T * 3, "{kind:?}: enrolled again");
            thread::sleep(Duration::from_millis(50));
        }
        assert!(checks() > c1);
        rig.finish();
    }
}

/// Moves the simulated EZSP NCP's virtual clock on by `ms` in 200 ms steps,
/// each once the hub's EZSP host caught up with the last (it waited for
/// input again: it read what the NCP sent meanwhile), so that it sees each
/// callback within a step of when it came however slow the machine.
fn ezsp_after(sim: &hub_ezsp::sim::Sim, ms: u64) {
    let mut left = ms;
    while left > 0 {
        let step = left.min(200);
        sim.advance(step);
        left -= step;
        let from = sim.host_waits();
        let t = Instant::now();
        while sim.host_waits() == from {
            assert!(t.elapsed() < T, "the hub's EZSP host never waited for input");
            thread::sleep(Duration::from_micros(100));
        }
    }
}

/// Review of #260: a sleepy device that polls every 5 minutes on EZSP. What
/// the hub released at such a poll would be dropped by the stick after its
/// 30 s hold and count as one of the command's tries (it failed after 3
/// polls). Its polls are not reported: the queued Identify waits, and goes
/// out after the device's next report, at the poll that follows it.
#[test]
fn a_slow_pollers_queued_identify_goes_out_after_its_next_report() {
    let (rig, answered) = queued_identify_for_a_sleeping_sensor(Kind::Ezsp, &SharedFlash::new());
    let sim = rig.ezsp.clone().unwrap();
    rig.link.poll(SLEEPY_SENSOR_NWK, SLEEPY_SENSOR);
    for _ in 0..4 {
        ezsp_after(&sim, 5 * 60_000);
        rig.link.poll(SLEEPY_SENSOR_NWK, SLEEPY_SENSOR);
    }
    // A reported poll would have released it 2 s later.
    ezsp_after(&sim, 3_000);
    assert!(!sim.ncp(|n| n.sent().iter().any(|m| identify_command(&m.command))), "nothing released at its polls");

    // Its report: awake, the Identify goes to the stick, out at its poll.
    let report = sleepy_sensor().report(1, 0x0402, None, &[(0x0000, TypedValue::int(ZclType::I16, 2140))]);
    rig.link.indicate(&report);
    wait("released by the report", || sim.ncp(|n| n.sent().iter().any(|m| identify_command(&m.command))));
    rig.link.poll(SLEEPY_SENSOR_NWK, SLEEPY_SENSOR);
    wait("Identify delivered", || answered.lock().unwrap().iter().any(identify_to_sensor));
    assert_eq!(answered.lock().unwrap().iter().filter(|r| identify_to_sensor(r)).count(), 1, "once");
    rig.finish();
}

/// A sleeping device whose removal waits for it (one that does not wake
/// up, or keeps leaving) is removed with `force` while it waits: gone at
/// once with what was queued for it, the leave request (rejoin false) goes
/// out at its next poll, the coordinator purges it (ZRHP:
/// `NWK_REMOVE_DEVICE`, flags bit2). The NCP still lists it as a child (a
/// ZRHP NCP before zigbee-rs #113; an EZSP stick until the child leaves or
/// ages out): a hub restart does not import it again.
#[test]
fn a_sleeping_devices_waiting_removal_can_be_forced() {
    for kind in BOTH {
        let flash = SharedFlash::new();
        let (rig, answered) = queued_identify_for_a_sleeping_sensor(kind, &flash);
        if let Some(zsim) = &rig.zsim {
            zsim.add_sleepy_child(SLEEPY_SENSOR.to_le_bytes(), SLEEPY_SENSOR_NWK);
        }
        let (sid, rx) = session(&rig.app);
        let leaves = || answered.lock().unwrap().iter().filter(|r| r.profile == 0 && r.cluster == 0x0034).cloned().collect::<Vec<_>>();
        let rm = call(&rig.app, sid, &rx, 10, json!({"type": "devices/remove", "device": SLEEPY_SENSOR_ID, "wait": false}));
        assert_eq!(ok(&rm)["status"], "removing", "{kind:?}: {rm}");
        thread::sleep(Duration::from_millis(300));
        assert!(leaves().is_empty(), "{kind:?}: queued while it sleeps");

        let rm = call(&rig.app, sid, &rx, 11, json!({"type": "devices/remove", "device": SLEEPY_SENSOR_ID, "force": true}));
        assert_eq!(ok(&rm)["status"], "removed", "{kind:?}: {rm}");
        assert_eq!(devices_list(&rig.app, sid, &rx), Vec::<String>::new(), "{kind:?}");
        wait(&format!("{kind:?}: the leave request at its poll"), || {
            rig.link.poll(SLEEPY_SENSOR_NWK, SLEEPY_SENSOR);
            thread::sleep(Duration::from_millis(100));
            !leaves().is_empty()
        });
        let l = leaves();
        assert_eq!(l.len(), 1, "{kind:?}: once");
        assert_eq!(l[0].payload[1..10], [&SLEEPY_SENSOR.to_le_bytes()[..], &[0x00]].concat()[..], "{kind:?}: rejoin false");
        assert!(!answered.lock().unwrap().iter().any(identify_to_sensor), "{kind:?}: the queued Identify dropped");
        if let Some(zsim) = &rig.zsim {
            use zigbee_zrhp::msg::ids;
            let removes = || zsim.state().trace.unwrap().into_iter().filter(|(id, _)| *id == ids::NWK_REMOVE_DEVICE).map(|(_, p)| p).collect::<Vec<_>>();
            wait("NWK_REMOVE_DEVICE", || !removes().is_empty());
            assert_eq!(removes(), [[&SLEEPY_SENSOR_NWK.to_le_bytes()[..], &SLEEPY_SENSOR.to_le_bytes(), &[0x04]].concat()]);
        }
        let kv = rig.kv.clone();
        wait(&format!("{kind:?}: remembered"), || kv::with(&*kv, |s| s.get(crate::removed::KEY)).is_some());

        let rig = match kind {
            Kind::Zrhp => rig.restart_zrhp(),
            _ => {
                let stick = rig.ezsp.as_ref().unwrap().ncp(|n| n.config().clone());
                assert_eq!(stick.children.len(), 1, "still the stick's child");
                rig.finish();
                Rig::ezsp_fresh(stick, flash.store())
            }
        };
        let (sid, rx) = session(&rig.app);
        wait(&format!("{kind:?}: skipped after the restart"), || rig.app.status().removed_skipped >= 1);
        assert_eq!(devices_list(&rig.app, sid, &rx), Vec::<String>::new(), "{kind:?}");
        assert_eq!(rig.app.status().imported, 0, "{kind:?}");
        rig.finish();
    }
}

/// ZRHP sends a device's requests one at a time: those waiting behind the
/// one before have no response timeout (it runs from the delivery, as for
/// a sleepy device), so 30 reads queued for a mains device at 300 ms per
/// frame, the last ones sent after the 8 s timeout, reach it once each.
#[test]
fn queued_requests_to_a_mains_device_are_not_sent_twice() {
    let mut rig = Rig::zrhp(true);
    let answered = Arc::new(Mutex::new(Vec::new()));
    rig.devices(vec![plug()], answered.clone());
    let (sid, rx) = session(&rig.app);
    rig.link.join(PLUG, PLUG_NWK);
    wait("the plug's state", || state(&rig.app, sid, &rx, SWITCH) == json!(false));
    wait("configured (nothing more to the plug)", || {
        let n = answered.lock().unwrap().len();
        thread::sleep(Duration::from_millis(500));
        answered.lock().unwrap().len() == n
    });
    answered.lock().unwrap().clear();
    rig.zsim.as_ref().unwrap().with(|s| s.aps_confirm_delay = Duration::from_millis(300));
    for id in 0..30 {
        ok(&call(&rig.app, sid, &rx, 100 + id, json!({"type": "entities/refresh", "uid": SWITCH})));
    }
    let reads = || answered.lock().unwrap().iter().filter(|r| r.cluster == 0x0006 && r.payload.get(2) == Some(&0x00)).count();
    wait("30 reads", || reads() >= 30);
    // A read sent again would follow the last one.
    thread::sleep(Duration::from_secs(1));
    assert_eq!((reads(), answered.lock().unwrap().len()), (30, 30));
    rig.finish();
}

/// A remote's button press (On/Off Toggle, client to server), to the hub
/// endpoint or to `group`.
fn press(d: &SimDevice, group: Option<u16>) -> ApsIndication {
    let mut i = d.ind(1, 0x0104, 0x0006, vec![0x11, 0x42, 0x02]);
    if group.is_some() {
        i.group = group;
        i.src_ieee = None;
    }
    i
}

/// The next `entity_event` of `uid` (its `event_type`) on a session
/// subscribed to `events`.
fn next_event(rx: &Receiver<String>, uid: &str) -> String {
    let t = Instant::now();
    loop {
        assert!(t.elapsed() < T * 3, "no event of {uid}");
        let Ok(f) = rx.recv_timeout(T) else { continue };
        let f: J = serde_json::from_str(&f).unwrap();
        if f["event"]["topic"] == "entity_event" && f["event"]["uid"] == uid {
            return f["event"]["event_type"].as_str().unwrap_or_default().to_string();
        }
    }
}

/// `NWK_GROUP_MEMBERSHIP` adds of the hub endpoint to `group` the ZRHP NCP got.
fn zrhp_joins(rig: &Rig, group: u16) -> usize {
    rig.zsim.as_ref().unwrap().with(|s| {
        s.log.iter().filter(|(id, p)| *id == zigbee_zrhp::msg::ids::NWK_GROUP_MEMBERSHIP && p[0] == 1 && p[1..3] == group.to_le_bytes()).count()
    })
}

/// Remotes whose presses reach the hub only when configure bound them, on
/// either NCP: a SONOFF SNZB-01's On/Off and a TRADFRI remote's on
/// firmware 2.3.080 are bound to the hub endpoint (and listed with their
/// bindings); one on 2.3.014 (zhc `ikeaConfigureRemote`: a group only) is
/// bound to group 901, which the hub endpoint joins on the NCP, so its
/// groupcasts fire its events (the NCP drops a groupcast to a group the
/// hub endpoint is not in). A restarted hub joins the groups again.
#[test]
fn remotes_are_bound_so_that_their_presses_reach_the_hub() {
    use hub_devices::zdo::BindDst;
    let ikea = |ieee: u64, nwk: u16, sw: &str| {
        SimDevice::new(ieee, nwk, LogicalType::EndDevice, false, 0x117C)
            .endpoint(1, 0x0104, 0x0820, &[0x0000, 0x0001, 0x0003, 0x1000], &[0x0003, 0x0004, 0x0005, 0x0006, 0x0008, 0x0019])
            .basic("IKEA of Sweden", "TRADFRI remote control", 3)
            .attr(1, 0x0000, 0x4000, TypedValue::new(ZclType::CHAR_STR, ZclValue::String(sw.into())))
    };
    let snzb = SimDevice::new(0x5A52_5300_0000_0011, 0x5A11, LogicalType::EndDevice, false, 0)
        .endpoint(1, 0x0104, 0x0000, &[0x0000, 0x0003, 0x0001], &[0x0006, 0x0003])
        .basic("eWeLink", "WB01", 3);
    let old = ikea(0x5A52_5300_0000_0012, 0x5A12, "2.3.014");
    let new = ikea(0x5A52_5300_0000_0013, 0x5A13, "2.3.080");
    for &kind in ALL {
        let flash = SharedFlash::new();
        let mut rig = match kind {
            Kind::Zrhp => Rig::zrhp(true),
            Kind::Ezsp => Rig::ezsp(ezsp_sim(true, 0xDD), flash.store()),
            #[cfg(feature = "znp")]
            Kind::Znp => Rig::znp(znp_sim(true, 0xDD), flash.store()),
        };
        let devs = Arc::new(Mutex::new(vec![snzb.clone(), old.clone(), new.clone()]));
        rig.devices_shared(devs.clone(), Arc::new(Mutex::new(Vec::new())));
        let (sid, rx) = session(&rig.app);
        let (esid, erx) = session(&rig.app);
        ok(&call(&rig.app, esid, &erx, 1, json!({"type": "subscribe", "topics": ["events"]})));
        let bound = |ieee: u64, f: &dyn Fn(&BindDst) -> bool| {
            devs.lock().unwrap().iter().find(|d| d.ieee == ieee).unwrap().bind_table.iter().any(|b| b.0 == 1 && b.1 == 6 && f(&b.2))
        };
        let to_hub = |d: &BindDst| matches!(d, BindDst::Ieee(_, 1));
        for d in [&snzb, &new] {
            rig.link.join(d.ieee, d.nwk);
            let id = format!("zb:{:016x}", d.ieee);
            let hub = json!({"endpoint": 1, "cluster": 6, "target": {"hub": true, "endpoint": 1}});
            wait(&format!("{kind:?}: {id} bound to the hub, listed"), || {
                ok(&call(&rig.app, sid, &rx, 2, json!({"type": "bindings/list", "device": id})))[0]["table"][0] == hub
            });
            assert!(bound(d.ieee, &to_hub), "{kind:?}");
            rig.link.indicate(&press(d, None));
            assert_eq!(next_event(&erx, &format!("{id}:1:action")), "toggle", "{kind:?}");
        }
        assert!(!rig.link.groups().contains(&901), "{kind:?}");

        rig.link.join(old.ieee, old.nwk);
        wait(&format!("{kind:?}: bound to group 901"), || bound(old.ieee, &|d| *d == BindDst::Group(901)));
        let groups = rig.link.groups();
        assert!(groups.contains(&0) && groups.contains(&901), "{kind:?}: {groups:?}");
        assert!(!bound(old.ieee, &to_hub), "{kind:?}: no binds to the hub on group-only firmware");
        rig.link.indicate(&press(&old, Some(901)));
        assert_eq!(next_event(&erx, "zb:5a52530000000012:1:action"), "toggle", "{kind:?}");

        // Restarted: the ZRHP NCP is asked again, the EZSP NCP's multicast
        // table (a new one) gets both groups.
        let rig = match kind {
            Kind::Zrhp => {
                let n = zrhp_joins(&rig, 901);
                let rig = rig.restart_zrhp();
                wait("ZRHP: group 901 joined again", || zrhp_joins(&rig, 901) > n);
                rig
            }
            Kind::Ezsp => {
                rig.finish();
                let rig = Rig::ezsp(ezsp_sim(true, 0xDD), flash.store());
                wait("EZSP: groups 0 and 901 joined again", || {
                    let g = rig.link.groups();
                    g.contains(&0) && g.contains(&901)
                });
                rig
            }
            // A new stick (an empty group table) behind the restarted hub.
            #[cfg(feature = "znp")]
            Kind::Znp => {
                rig.finish();
                let rig = Rig::znp(znp_sim(true, 0xDD), flash.store());
                wait("ZNP: groups 0 and 901 joined again", || {
                    let g = rig.link.groups();
                    g.contains(&0) && g.contains(&901)
                });
                rig
            }
        };
        rig.finish();
    }
}

/// `network/diagnostics` says `null` for what the radio does not tell: its
/// uptime (only ZRHP does) and its free APS slots (Z-Stack).
#[test]
fn diagnostics_say_null_for_what_the_radio_does_not_tell() {
    for &kind in ALL {
        let rig = Rig::new(kind, true);
        let (sid, rx) = session(&rig.app);
        wait(&format!("{kind:?}: network up"), || rig.app.status().network_up);
        let d = call(&rig.app, sid, &rx, 1, json!({"type": "network/diagnostics"}));
        let ncp = ok(&d)["ncp"].as_object().unwrap();
        let known = |k: &str| {
            assert!(ncp.contains_key(k), "{kind:?}: {k} is missing");
            ncp[k].is_u64()
        };
        let got = (known("uptime_s"), known("free_aps_slots"));
        let want = match kind {
            Kind::Zrhp => (true, true),
            Kind::Ezsp => (false, true),
            #[cfg(feature = "znp")]
            Kind::Znp => (false, false),
        };
        assert_eq!(got, want, "{kind:?}: {ncp:?}");
        rig.finish();
    }
}

#[test]
fn groups_and_permit_join() {
    for &kind in ALL {
        let rig = Rig::new(kind, true);
        let (sid, rx) = session(&rig.app);
        // What a status LED shows.
        wait(&format!("{kind:?}: session and network up in the app status"), || {
            let s = rig.app.status();
            s.session_up && s.network_up && s.permit_join_s == 0
        });
        let g = call(&rig.app, sid, &rx, 1, json!({"type": "groups/create", "name": "Kitchen"}));
        let group = ok(&g)["id"].as_u64().unwrap() as u16;
        wait(&format!("{kind:?}: the hub endpoint in group {group}"), || rig.link.groups().contains(&group));
        ok(&call(&rig.app, sid, &rx, 2, json!({"type": "groups/delete", "group": group})));
        wait(&format!("{kind:?}: out of group {group}"), || !rig.link.groups().contains(&group));

        ok(&call(&rig.app, sid, &rx, 3, json!({"type": "network/permit_join", "duration_s": 60})));
        wait(&format!("{kind:?}: joining open on the NCP"), || rig.link.permit_open());
        wait(&format!("{kind:?}: joining open in network/info"), || info(&rig.app, sid, &rx)["permit_join_s"].as_u64() > Some(0));
        wait(&format!("{kind:?}: joining open in the app status"), || rig.app.status().permit_join_s > 0);
        ok(&call(&rig.app, sid, &rx, 4, json!({"type": "network/permit_join", "duration_s": 0})));
        wait(&format!("{kind:?}: joining closed"), || !rig.link.permit_open());
        wait(&format!("{kind:?}: joining closed in the app status"), || rig.app.status().permit_join_s == 0);
        rig.finish();
    }
}

/// `hub/info` `maintenance` lists only what the backend runs (API 1.11:
/// the web UI hides the rest): Green Power on the zigbee-rs NCP only, the
/// beacon scan where the NCP has one (not Z-Stack's ZNP); `network/info`
/// names the backend whose protocol version `ncp.protocol` is.
#[test]
fn maintenance_lists_what_the_backend_runs() {
    for &kind in ALL {
        let rig = Rig::new(kind, true);
        let (sid, rx) = session(&rig.app);
        let mut maintenance = Vec::new();
        wait(&format!("{kind:?}: maintenance in hub/info"), || {
            let hub = call(&rig.app, sid, &rx, 1, json!({"type": "hub/info"}));
            maintenance = ok(&hub)["maintenance"].as_array().cloned().unwrap_or_default();
            maintenance.contains(&json!("diagnostics"))
        });
        let sink = kind == Kind::Zrhp || cfg!(feature = "host-gp");
        assert_eq!(maintenance.contains(&json!("green_power")), sink, "{kind:?}: {maintenance:?}");
        assert_eq!(maintenance.contains(&json!("active_scan")), matches!(kind, Kind::Zrhp | Kind::Ezsp), "{kind:?}: {maintenance:?}");
        // `network/info` `ncp.backend` names whose `protocol` it is.
        let info = call(&rig.app, sid, &rx, 2, json!({"type": "network/info"}));
        let want = format!("{kind:?}").to_lowercase();
        assert_eq!(ok(&info)["ncp"]["backend"].as_str(), Some(want.as_str()), "{kind:?}: {info}");
        rig.finish();
    }
}

/// Install codes (`docs/install-codes.md`) through the API, on every
/// backend: `hub/info` lists them, a CSA QR text's code reaches the trust
/// center as its derived key (ZRHP: `SEC_SET_INSTALL_KEY`), joining opens
/// to install codes only, the code is listed and removed again; a bad CRC
/// is refused.
#[test]
fn install_codes_through_the_api() {
    for &kind in ALL {
        let rig = Rig::new(kind, true);
        let (sid, rx) = session(&rig.app);
        let maintenance = maintenance(&rig.app, sid, &rx);
        assert!(maintenance.contains(&json!("install_codes")), "{kind:?}: {maintenance:?}");
        assert!(maintenance.contains(&json!("install_code_only")), "{kind:?}");
        let add = call(&rig.app, sid, &rx, 2, json!({"type": "network/install_code/add", "code": IC_QR, "ttl_s": 600}));
        let r = ok(&add);
        assert_eq!((r["device"].as_str(), r["format"].as_str(), r["code_bytes"].as_u64()), (Some("zb:0017880108a1b2c3"), Some("csa_qr"), Some(16)), "{kind:?}");
        let bad = call(&rig.app, sid, &rx, 4, json!({"type": "network/install_code/add", "ieee": "0017880108A1B2C3", "code": "83FED3407A939723A5C639B26916D505C3B4"}));
        assert_eq!(bad["error"]["code"], "invalid_value", "{bad}");
        let list = call(&rig.app, sid, &rx, 5, json!({"type": "network/install_code/list"}));
        let codes = ok(&list)["codes"].as_array().unwrap().clone();
        assert_eq!(codes.len(), 1);
        assert_eq!(codes[0]["device"], "zb:0017880108a1b2c3");
        assert!(!list.to_string().to_lowercase().contains("66b69009"), "no key in answers");
        ok(&call(&rig.app, sid, &rx, 6, ic_only()));
        wait(&format!("{kind:?}: joining open"), || rig.link.permit_open());
        assert_eq!(rig.link.install_keys(), vec![(IC_DEV, IC_KEY)], "{kind:?}");
        let removed = call(&rig.app, sid, &rx, 7, json!({"type": "network/install_code/remove", "device": "zb:0017880108a1b2c3"}));
        assert_eq!(ok(&removed)["removed"], true);
        assert_eq!(rig.link.install_keys(), vec![], "{kind:?}");
        let list = call(&rig.app, sid, &rx, 8, json!({"type": "network/install_code/list"}));
        assert_eq!(ok(&list)["codes"], json!([]));
        ok(&call(&rig.app, sid, &rx, 9, json!({"type": "network/permit_join", "duration_s": 0})));
        rig.finish();
    }
}

/// The CSA QR text of the AN1089 install code 83FED3…C3B5 for a made-up
/// device, the code's link key and the device.
const IC_QR: &str = "Z:0017880108A1B2C3$I:83FED3407A939723A5C639B26916D505C3B5%G$M:1";
const IC_KEY: [u8; 16] = [0x66, 0xB6, 0x90, 0x09, 0x81, 0xE1, 0xEE, 0x3C, 0xA4, 0x20, 0x6B, 0x6B, 0x86, 0x1C, 0x02, 0xBB];
const IC_DEV: u64 = 0x0017_8801_08A1_B2C3;
const IC_NWK: u16 = 0x5A31;

/// `network/permit_join` for 60 s, to install codes only.
fn ic_only() -> J {
    json!({"type": "network/permit_join", "duration_s": 60, "install_code_only": true})
}

/// `hub/info` `maintenance` once the session has made it (with the NCP's
/// features: `diagnostics` and the rest).
fn maintenance(app: &App, sid: u64, rx: &Receiver<String>) -> Vec<J> {
    let mut m = Vec::new();
    wait("maintenance in hub/info", || {
        let hub = call(app, sid, rx, 1, json!({"type": "hub/info"}));
        m = ok(&hub)["maintenance"].as_array().cloned().unwrap_or_default();
        m.contains(&json!("diagnostics"))
    });
    m
}

/// `(duration_s, flags)` of the `NWK_PERMIT_JOIN`s the simulated ZRHP NCP
/// took (its trace).
fn zrhp_permits(sim: &hub_ncp::sim::SimNcp) -> Vec<(u8, u8)> {
    sim.with(|s| {
        s.trace.iter().flatten().filter(|(id, _)| *id == zigbee_zrhp::msg::ids::NWK_PERMIT_JOIN).map(|(_, p)| (p[0], p[3])).collect()
    })
}

/// `(ieee, ttl_s)` of the `SEC_SET_INSTALL_KEY`s the simulated ZRHP NCP
/// took.
fn zrhp_install_keys_sent(sim: &hub_ncp::sim::SimNcp) -> Vec<(u64, u32)> {
    use zigbee_zrhp::codec::{Reader, Wire};
    sim.state()
        .log
        .iter()
        .filter(|(id, _)| *id == hub_ncp::install_key::SEC_SET_INSTALL_KEY)
        .map(|(_, p)| {
            let r = hub_ncp::install_key::SecSetInstallKey::read(&mut Reader::new(p)).unwrap();
            (r.ieee.to_u64(), r.ttl_s)
        })
        .collect()
}

/// ZRHP (zigbee-rs NCP with capability bit 27): joining open to install
/// codes only goes out as `NWK_PERMIT_JOIN` flags bit 1, so the trust
/// center admits the device with its code (the network key under its
/// key) and refuses another one (logged as a refused join); the code is
/// `admitted`; an NCP restart drops the NCP's table and the hub replays
/// the code and the window, still to install codes only; the device's
/// Device_annce uses the code up and removes the NCP's entry; closing
/// ends the policy; without a code waiting the window is refused.
#[test]
fn zrhp_install_codes_survive_an_ncp_restart_until_the_device_announces() {
    const STRANGER: u64 = 0x5A52_5300_0000_00FE;
    let rig = Rig::new(Kind::Zrhp, true);
    let sim = rig.zsim.clone().unwrap();
    let hub = rig.zrhp.clone().unwrap();
    let (sid, rx) = session(&rig.app);
    let only = call(&rig.app, sid, &rx, 2, ic_only());
    assert_eq!(only["error"]["code"], "invalid_value", "no code waits: {only}");
    assert!(only["error"]["message"].as_str().unwrap().contains("no install code"), "{only}");
    assert!(zrhp_permits(&sim).is_empty(), "nothing sent");
    ok(&call(&rig.app, sid, &rx, 3, json!({"type": "network/install_code/add", "code": IC_QR, "ttl_s": 600})));
    assert_eq!(zrhp_install_keys_sent(&sim), [(IC_DEV, 600)]);
    ok(&call(&rig.app, sid, &rx, 4, ic_only()));
    assert_eq!(zrhp_permits(&sim), [(60, 0x03)]);
    assert_eq!(sim.tc_admits(IC_DEV, IC_KEY), Some(true));
    assert_eq!(sim.tc_admits(IC_DEV, *b"ZigBeeAlliance09"), Some(false));
    assert_eq!(sim.tc_admits(STRANGER, *b"ZigBeeAlliance09"), None);

    // The stranger is refused, the device admitted with its code.
    let log = || ok(&call(&rig.app, sid, &rx, 5, json!({"type": "network/events"}))).as_array().unwrap().clone();
    assert!(!sim.associate(STRANGER, 0x5AFE));
    assert!(sim.associate(IC_DEV, IC_NWK));
    wait("both joins in the network log", || log().len() >= 2);
    let l = log();
    let stranger = l.iter().find(|e| e["device"] == "zb:5a525300000000fe").unwrap();
    assert_eq!((&stranger["decision"], &stranger["reason"]), (&json!("denied"), &json!("refused")), "{l:?}");
    let list = || ok(&call(&rig.app, sid, &rx, 6, json!({"type": "network/install_code/list"})))["codes"].clone();
    wait("admitted", || list()[0]["admitted"] == true);

    // The NCP restarts: the code and the window come back.
    let resumes = hub.status().resumes;
    sim.reboot();
    assert!(hub.wait_status(T, |s| s.resumes > resumes));
    assert_eq!(sim.install_keys(), [(IC_DEV, IC_KEY)], "replayed");
    let (ieee, ttl) = *zrhp_install_keys_sent(&sim).last().unwrap();
    assert!(ieee == IC_DEV && (580..=600).contains(&ttl), "{ttl}");
    let (secs, flags) = *zrhp_permits(&sim).last().unwrap();
    assert!((50..=60).contains(&secs) && flags == 0x03, "{:?}", zrhp_permits(&sim));
    assert_eq!(sim.tc_admits(STRANGER, *b"ZigBeeAlliance09"), None, "still install codes only");
    assert_eq!(list()[0]["admitted"], true);

    // Its Device_annce: the code is used up, the NCP's entry goes.
    let dev = SimDevice::new(IC_DEV, IC_NWK, LogicalType::EndDevice, false, 0x1234);
    rig.link.indicate(&dev.ind(0, 0, 0x0013, hub_devices::zdo::device_annce(1, IC_NWK, IC_DEV, 0x80)));
    wait("used up", || list() == json!([]));
    wait("the NCP's entry removed", || sim.install_keys().is_empty());
    assert_eq!(zrhp_install_keys_sent(&sim).last(), Some(&(IC_DEV, 0)));

    // Closing ends the policy; a removed code leaves the NCP too.
    ok(&call(&rig.app, sid, &rx, 7, json!({"type": "network/permit_join", "duration_s": 0})));
    assert_eq!(zrhp_permits(&sim).last(), Some(&(0, 0x01)));
    assert!(!sim.with(|s| s.codes_only));
    ok(&call(&rig.app, sid, &rx, 8, json!({"type": "network/install_code/add", "code": IC_QR})));
    assert_eq!(sim.install_keys().len(), 1);
    let removed = call(&rig.app, sid, &rx, 9, json!({"type": "network/install_code/remove", "ieee": "00:17:88:01:08:A1:B2:C3"}));
    assert_eq!(ok(&removed)["removed"], true);
    assert!(sim.install_keys().is_empty());
    rig.finish();
}

/// A zigbee-rs NCP without capability bit 27 (an image before install
/// keys): `hub/info` has neither `install_codes` nor `install_code_only`,
/// the requests answer `unsupported`, and no `NWK_PERMIT_JOIN` with flags
/// bit 1 goes out (the NCP would ignore it and admit every device).
#[test]
fn zrhp_without_install_keys_answers_unsupported() {
    let rig = Rig::zrhp_prepared(Store::volatile(), true, |s| s.with(|s| s.install_codes = false));
    let sim = rig.zsim.clone().unwrap();
    let (sid, rx) = session(&rig.app);
    let m = maintenance(&rig.app, sid, &rx);
    assert!(!m.contains(&json!("install_codes")) && !m.contains(&json!("install_code_only")), "{m:?}");
    let add = call(&rig.app, sid, &rx, 2, json!({"type": "network/install_code/add", "code": IC_QR}));
    assert_eq!(add["error"]["code"], "unsupported", "{add}");
    assert!(add["error"]["message"].as_str().unwrap().contains("capability bit 27"), "{add}");
    let list = call(&rig.app, sid, &rx, 3, json!({"type": "network/install_code/list"}));
    assert_eq!(list["error"]["code"], "unsupported", "{list}");
    let pj = call(&rig.app, sid, &rx, 4, ic_only());
    assert_eq!(pj["error"]["code"], "unsupported", "{pj}");
    assert!(!rig.link.permit_open());
    assert!(zrhp_permits(&sim).is_empty());
    assert!(zrhp_install_keys_sent(&sim).is_empty());
    rig.finish();
}

#[test]
fn form_where_there_is_no_network_then_reset() {
    for &kind in ALL {
        let rig = Rig::new(kind, false);
        let (sid, rx) = session(&rig.app);
        let i = info(&rig.app, sid, &rx);
        assert_eq!((&i["ownership"], &i["state"]), (&json!("no_network"), &json!("none")), "{kind:?}: {i}");
        assert_eq!(rig.tag(), None, "{kind:?}: no network, no tag");
        let f = call(&rig.app, sid, &rx, 1, json!({"type": "network/form", "channel": 20}));
        let formed = ok(&f)["network"].clone();
        assert_eq!(formed["channel"], 20, "{kind:?}: {f}");
        wait(&format!("{kind:?}: the formed network owned"), || {
            let i = info(&rig.app, sid, &rx);
            i["state"] == "up" && i["ownership"] == "owned" && i["registry"]["state"] == "owned"
        });
        let i = info(&rig.app, sid, &rx);
        assert_eq!(i["ext_pan_id"], formed["ext_pan_id"]);
        assert_eq!(rig.tag().map(|t| t.ext_pan_id), Some(epid_of(&i)), "{kind:?}: tagged");
        // Forming again: refused, the NCP has a network.
        let again = call(&rig.app, sid, &rx, 2, json!({"type": "network/form"}));
        assert_eq!(again["error"]["code"], "invalid_value", "{kind:?}: {again}");

        // A reset replaces it, and the records follow the new network.
        let r = call(&rig.app, sid, &rx, 3, json!({"type": "network/reset", "confirm": "RESET", "channel": 25, "skip_backup": true}));
        let new = ok(&r)["network"].clone();
        assert_ne!(new["ext_pan_id"], formed["ext_pan_id"], "{kind:?}");
        wait(&format!("{kind:?}: the new network owned"), || {
            let i = info(&rig.app, sid, &rx);
            i["ext_pan_id"] == new["ext_pan_id"] && i["ownership"] == "owned" && i["registry"]["state"] == "owned"
        });
        assert_eq!(rig.tag().map(|t| t.ext_pan_id), Some(epid_of(&info(&rig.app, sid, &rx))), "{kind:?}: tag rewritten");
        // Device traffic goes to the new network.
        ok(&call(&rig.app, sid, &rx, 4, json!({"type": "network/permit_join", "duration_s": 30})));
        wait(&format!("{kind:?}: joining open"), || rig.link.permit_open());
        rig.finish();
    }
}

/// EZSP (`NcpNv`): the records are verified against the NCP's network at
/// every start; another network's are foreign, and no device traffic
/// reaches the NCP until the operator adopts or clears them.
#[test]
fn ncp_held_networks_are_verified_against_the_records() {
    let flash = SharedFlash::new();
    let rule = json!({"type": "automations/create", "rule": {"id": "r1", "triggers": [], "actions": [{"type": "notify", "message": "x"}]}});
    let rules = |app: &App, sid, rx: &Receiver<String>| -> Vec<String> {
        let l = call(app, sid, rx, 70, json!({"type": "automations/list"}));
        ok(&l)["rules"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap().to_string()).collect()
    };

    // A fresh hub: tagged at the first network, a rule stored.
    let rig = Rig::ezsp(ezsp_sim(true, 0xDD), flash.store());
    let (sid, rx) = session(&rig.app);
    wait("owned", || info(&rig.app, sid, &rx)["registry"]["state"] == "owned");
    assert_eq!(rig.tag().map(|t| t.ext_pan_id), Some([0xDD; 8]));
    ok(&call(&rig.app, sid, &rx, 1, rule.clone()));
    rig.finish();

    // The same network again: unverified at the start, then the hub's.
    let rig = Rig::ezsp(ezsp_sim(true, 0xDD), flash.store());
    let (sid, rx) = session(&rig.app);
    wait("owned again", || info(&rig.app, sid, &rx)["registry"]["state"] == "owned");
    assert_eq!(rules(&rig.app, sid, &rx), ["r1"]);
    assert_eq!(info(&rig.app, sid, &rx)["ownership"], "owned");
    rig.finish();

    // Another network on the hub's stick (reset elsewhere): held down, the
    // records unverified, no device traffic.
    let mut rig = Rig::ezsp(ezsp_sim(true, 0xEE), flash.store());
    let answered = Arc::new(Mutex::new(Vec::new()));
    rig.devices(vec![plug()], answered.clone());
    let (sid, rx) = session(&rig.app);
    wait("held", || info(&rig.app, sid, &rx)["held"]["channel"] == 15);
    let i = info(&rig.app, sid, &rx);
    assert_eq!((&i["state"], &i["ownership"], &i["registry"]["state"]), (&json!("none"), &json!("unknown"), &json!("unverified")), "{i}");
    assert!(!rig.ezsp.as_ref().unwrap().ncp(|n| n.network_up()), "not on air");
    let pj = call(&rig.app, sid, &rx, 2, json!({"type": "network/permit_join", "duration_s": 30}));
    assert_eq!(pj["success"], false, "device traffic is held: {pj}");
    let refused = call(&rig.app, sid, &rx, 3, rule.clone());
    assert_eq!(refused["error"]["code"], "registry_read_only", "{refused}");
    rig.link.join(PLUG, PLUG_NWK);
    thread::sleep(Duration::from_millis(500));
    assert!(answered.lock().unwrap().is_empty(), "no device traffic while held");
    // Cleared, then adopted: the records are the NCP network's, traffic flows.
    let c = call(&rig.app, sid, &rx, 4, json!({"type": "network/registry/clear", "confirm": true}));
    assert_eq!(ok(&c)["registry"]["state"], "owned", "{c}");
    assert!(rules(&rig.app, sid, &rx).is_empty());
    assert_eq!(info(&rig.app, sid, &rx)["state"], "none", "the records' clear brings nothing up");
    ok(&call(&rig.app, sid, &rx, 41, json!({"type": "network/adopt", "confirm": "ADOPT"})));
    assert_eq!(rig.tag().map(|t| t.ext_pan_id), Some([0xEE; 8]));
    assert_eq!(info(&rig.app, sid, &rx)["ownership"], "owned");
    ok(&call(&rig.app, sid, &rx, 5, json!({"type": "network/permit_join", "duration_s": 30})));
    wait("joining open", || rig.link.permit_open());
    rig.link.join(PLUG, PLUG_NWK);
    wait("the plug interviewed", || state(&rig.app, sid, &rx, SWITCH) == json!(false));
    rig.finish();

    // Back on the first network: held, adopted by the operator.
    let rig = Rig::ezsp(ezsp_sim(true, 0xDD), flash.store());
    let (sid, rx) = session(&rig.app);
    wait("held", || info(&rig.app, sid, &rx)["held"].is_object());
    let a = call(&rig.app, sid, &rx, 6, json!({"type": "network/adopt", "confirm": "ADOPT"}));
    assert_eq!(ok(&a)["network"]["ext_pan_id"], "dddddddddddddddd", "{a}");
    assert_eq!(info(&rig.app, sid, &rx)["registry"]["state"], "owned");
    assert_eq!(rig.tag().map(|t| (t.ext_pan_id, t.key_id.is_some())), Some(([0xDD; 8], true)));
    assert!(rig.app.wait(T, |s| s.devices == 1), "the plug's record kept");
    rig.finish();

    // The same network with another key (the stick formed again with the
    // same EPID): up, and foreign.
    let mut rekeyed = ezsp_sim(true, 0xDD);
    rekeyed.network_key = [0x5E; 16];
    let rig = Rig::ezsp(rekeyed, flash.store());
    let (sid, rx) = session(&rig.app);
    wait("foreign", || info(&rig.app, sid, &rx)["registry"]["state"] == "foreign");
    assert_eq!(info(&rig.app, sid, &rx)["registry"]["why"], "another network key");
    rig.finish();

    // Records of another backend (a ZRHP image's tag): foreign whatever the network.
    let mut s = flash.store();
    let zrhp = OwnerTag::new(BackendKind::Zrhp, None).encode();
    s.kv_put(OWNER_KEY, zrhp.as_bytes()).unwrap();
    drop(s);
    let rig = Rig::ezsp(ezsp_sim(true, 0xDD), flash.store());
    let (sid, rx) = session(&rig.app);
    wait("foreign", || info(&rig.app, sid, &rx)["registry"]["backend"] == "zrhp");
    rig.finish();
}

/// EZSP: a store without the ownership tag is never taken silently. A ZRHP
/// image's stored network makes its records another backend's (tagged as
/// ZRHP's migration does); records of unknown origin stay hidden and
/// unwritable, with no device traffic, until the operator adopts them.
#[test]
fn untagged_records_wait_for_the_operator() {
    use hub_store::{Change, Meta, NetworkRecord};
    let flash = SharedFlash::new();
    let rule = json!({"type": "automations/create", "rule": {"id": "r1", "triggers": [], "actions": [{"type": "notify", "message": "x"}]}});
    let rules = |app: &App, sid, rx: &Receiver<String>| -> usize {
        let l = call(app, sid, rx, 70, json!({"type": "automations/list"}));
        ok(&l)["rules"].as_array().unwrap().len()
    };
    let rig = Rig::ezsp(ezsp_sim(true, 0xDD), flash.store());
    let (sid, rx) = session(&rig.app);
    wait("owned", || info(&rig.app, sid, &rx)["registry"]["state"] == "owned");
    ok(&call(&rig.app, sid, &rx, 1, rule.clone()));
    rig.finish();
    let untag = || {
        let mut s = flash.store();
        s.kv_delete(OWNER_KEY).unwrap();
        s
    };

    // (b) No tag, no stored network: unknown origin.
    drop(untag());
    let rig = Rig::ezsp(ezsp_sim(true, 0xDD), flash.store());
    let (sid, rx) = session(&rig.app);
    let i = info(&rig.app, sid, &rx);
    assert_eq!(i["registry"]["state"], "unverified", "{i}");
    thread::sleep(Duration::from_millis(300));
    assert_eq!(info(&rig.app, sid, &rx)["registry"]["state"], "unverified", "the NCP's network decides nothing");
    assert_eq!(rules(&rig.app, sid, &rx), 0, "hidden");
    assert_eq!(call(&rig.app, sid, &rx, 2, rule.clone())["error"]["code"], "registry_read_only");
    let pj = call(&rig.app, sid, &rx, 3, json!({"type": "network/permit_join", "duration_s": 30}));
    assert_eq!(pj["success"], false, "no device traffic: {pj}");
    assert!(rig.tag().is_none(), "nothing written");
    assert_eq!(info(&rig.app, sid, &rx)["state"], "none", "the stick's network held down");
    let a = call(&rig.app, sid, &rx, 4, json!({"type": "network/registry/adopt", "confirm": true}));
    assert_eq!(ok(&a)["registry"]["state"], "owned", "{a}");
    assert_eq!(rules(&rig.app, sid, &rx), 1, "loaded once adopted");
    // The records are the hub's; the stick's network is the operator's decision.
    assert_eq!(info(&rig.app, sid, &rx)["state"], "none");
    ok(&call(&rig.app, sid, &rx, 41, json!({"type": "network/adopt", "confirm": "ADOPT"})));
    assert_eq!(rig.tag().map(|t| t.ext_pan_id), Some([0xDD; 8]));
    assert_eq!(rules(&rig.app, sid, &rx), 1);
    ok(&call(&rig.app, sid, &rx, 5, json!({"type": "network/permit_join", "duration_s": 30})));
    rig.finish();

    // (a) No tag, a ZRHP image's stored network: that image's records.
    let mut s = untag();
    s.commit(Change::Meta(Meta { ncp_ieee: [0x5A, 0x51, 0, 0, 0, 0, 1, 2], ..Meta::default() })).unwrap();
    let n = NetworkRecord {
        pan_id: 0x1A2B,
        ext_pan_id: [0xDD; 8],
        channel: 15,
        channel_mask: 1 << 15,
        network_key: [0x42; 16],
        key_seq: 0,
        nwk_update_id: 0,
        tx_power: 8,
        nwk_manager: 0,
    };
    s.commit(Change::Network(n)).unwrap();
    drop(s);
    let rig = Rig::ezsp(ezsp_sim(true, 0xDD), flash.store());
    let (sid, rx) = session(&rig.app);
    let i = info(&rig.app, sid, &rx);
    assert_eq!((&i["registry"]["state"], &i["registry"]["backend"]), (&json!("foreign"), &json!("zrhp")), "{i}");
    assert_eq!(kv::with(&*rig.kv, |s| s.get(OWNER_KEY).and_then(|t| OwnerTag::decode(&t))).unwrap().backend, "zrhp");
    assert_eq!(rules(&rig.app, sid, &rx), 0);
    assert_eq!(info(&rig.app, sid, &rx)["state"], "none", "held");
    ok(&call(&rig.app, sid, &rx, 6, json!({"type": "network/adopt", "confirm": "ADOPT"})));
    assert_eq!(info(&rig.app, sid, &rx)["registry"]["state"], "owned");
    wait("the rules loaded", || rules(&rig.app, sid, &rx) == 1);
    assert_eq!(info(&rig.app, sid, &rx)["ownership"], "owned");
    rig.finish();
}

/// `network/form` takes the records, so only the hub's own (or none):
/// foreign or unverified records need adopt/clear or a `network/reset`
/// ("RESET"). A blank EmberZNet NCP over a ZRHP image's records is exactly
/// a ZRHP → EZSP migration; a blank ZRHP NCP over an EZSP image's records
/// the reverse.
#[test]
fn form_needs_records_that_are_the_hubs() {
    use hub_store::{Change, Meta, NetworkRecord};
    let refused = |rig: &Rig, what: &str| {
        let (sid, rx) = session(&rig.app);
        let before = kv::with(&*rig.kv, |s| s.get(OWNER_KEY));
        let f = call(&rig.app, sid, &rx, 1, json!({"type": "network/form"}));
        assert_eq!(f["error"]["code"], "registry_read_only", "{what}: {f}");
        thread::sleep(Duration::from_millis(200));
        assert_eq!(info(&rig.app, sid, &rx)["state"], "none", "{what}: nothing formed");
        assert_eq!(kv::with(&*rig.kv, |s| s.get(OWNER_KEY)), before, "{what}: tag kept");
        (sid, rx)
    };

    // EZSP over a ZRHP image's store (its stored network, untagged).
    let mut s = Store::volatile();
    s.commit(Change::Meta(Meta { ncp_ieee: [0x5A, 0x51, 0, 0, 0, 0, 1, 2], ..Meta::default() })).unwrap();
    let n = NetworkRecord {
        pan_id: 0x1A2B,
        ext_pan_id: [0x31; 8],
        channel: 15,
        channel_mask: 1 << 15,
        network_key: [0x42; 16],
        key_seq: 0,
        nwk_update_id: 0,
        tx_power: 8,
        nwk_manager: 0,
    };
    s.commit(Change::Network(n)).unwrap();
    s.kv_put("dev/zb:1", b"{}").unwrap();
    let rig = Rig::ezsp(ezsp_sim(false, 0xDD), s);
    let (sid, rx) = refused(&rig, "ZRHP records, blank EZSP NCP");
    assert_eq!(info(&rig.app, sid, &rx)["registry"]["backend"], "zrhp");
    // An explicit reset takes them.
    let r = call(&rig.app, sid, &rx, 2, json!({"type": "network/reset", "confirm": "RESET", "skip_backup": true}));
    ok(&r);
    wait("owned after the reset", || info(&rig.app, sid, &rx)["registry"]["state"] == "owned");
    rig.finish();

    // EZSP over records of unknown origin.
    let mut s = Store::volatile();
    s.kv_put("auto/r1", b"{}").unwrap();
    let rig = Rig::ezsp(ezsp_sim(false, 0xDD), s);
    refused(&rig, "untagged records, blank EZSP NCP");
    rig.finish();

    // EZSP: the NCP loses the hub's network mid-run (erased, swapped).
    let rig = Rig::ezsp(ezsp_sim(true, 0xDD), Store::volatile());
    let (sid, rx) = session(&rig.app);
    wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
    rig.ezsp.as_ref().unwrap().ncp(|n| {
        n.config_mut().network_formed = false;
        n.spontaneous_reset(hub_ezsp::ResetCode::WATCHDOG);
    });
    wait("no network", || info(&rig.app, sid, &rx)["ownership"] == "no_network");
    let (sid, rx) = refused(&rig, "the hub's network, lost by the NCP");
    assert_eq!(rig.tag().map(|t| t.ext_pan_id), Some([0xDD; 8]));
    ok(&call(&rig.app, sid, &rx, 2, json!({"type": "network/reset", "confirm": "RESET", "skip_backup": true})));
    rig.finish();

    // ZRHP over an EZSP image's records.
    let mut s = Store::volatile();
    s.kv_put(OWNER_KEY, OwnerTag::new(BackendKind::Ezsp, None).encode().as_bytes()).unwrap();
    s.kv_put("dev/zb:1", b"{}").unwrap();
    let rig = Rig::zrhp_with(s, false);
    refused(&rig, "EZSP records, blank ZRHP NCP");
    rig.finish();
}

/// A stick moved from another coordinator (here: holding another hub's
/// network with two children), on a fresh hub: its stored network is
/// neither brought up (no `networkInit`) nor adopted, nothing is formed
/// over it, `hub/system` and `network/info` say what it holds (channel,
/// children; no keys); the operator's `network/reset` makes a network the
/// hub's, which the next start brings up.
#[test]
fn a_stick_with_a_foreign_network_stays_down_until_the_operator_decides() {
    use hub_ezsp::ezsp::command::id;
    let flash = SharedFlash::new();
    let mut c = ezsp_sim(true, 0xDD);
    c.token_interface = true;
    c.children = (1..=2u16)
        .map(|i| hub_ezsp::ezsp::types::ChildData {
            eui64: hub_ezsp::ezsp::types::Eui64::from_u64(0x1000 + u64::from(i)),
            node_type: hub_ezsp::ezsp::types::NodeType::SLEEPY_END_DEVICE,
            id: 0x100 + i,
            ..Default::default()
        })
        .collect();
    let rig = Rig::ezsp_fresh(c, flash.store());
    let sim = rig.ezsp.clone().unwrap();
    let (sid, rx) = session(&rig.app);
    wait("held", || info(&rig.app, sid, &rx)["held"].is_object());
    let i = info(&rig.app, sid, &rx);
    assert_eq!((i["state"].as_str(), i["ownership"].as_str()), (Some("none"), Some("unknown")), "{i}");
    let h = &i["held"];
    assert_eq!((h["stored"].as_str(), h["channel"].as_u64(), h["children"].as_u64()), (Some("network"), Some(15), Some(2)), "{i}");
    assert_eq!(h["pan_id"].as_u64(), Some(0x1A62), "{i}");
    assert!(h["reason"].as_str().is_some_and(|r| r.contains("owns no network")), "{i}");
    assert!(!sim.ncp(|n| n.commands().contains(&id::NETWORK_INIT)), "no networkInit");
    assert!(!sim.ncp(|n| n.network_up()));
    assert_eq!(rig.tag(), None, "not adopted");
    no_keys(&i, [0x4B; 16]);
    let f = call(&rig.app, sid, &rx, 1, json!({"type": "network/form"}));
    assert_eq!(f["success"], false, "{f}");
    assert!(sim.ncp(|n| n.config().network_formed && n.config().network.extended_pan_id == [0xDD; 8]), "untouched");
    let sys = call(&rig.app, sid, &rx, 2, json!({"type": "hub/system"}));
    let sys = ok(&sys);
    assert!(sys["ncp"]["network_held"].as_str().is_some_and(|w| w.contains("network/adopt")), "{sys}");
    assert_eq!(sys["ncp"]["held_network"], *h, "{sys}");
    // The operator's reset leaves (nothing up: nothing on air, no backup of
    // a network that is not the hub's) and forms.
    // A held network is not up, so it cannot be backed up: replaced only
    // with skip_backup and the token of the network shown (network/info).
    let tok = |i: &J| i["token"].as_str().unwrap().to_string();
    let w = tok(&info(&rig.app, sid, &rx));
    let r = call(&rig.app, sid, &rx, 3, json!({"type": "network/reset", "confirm": "RESET", "token": w}));
    assert_eq!(r["error"]["code"], "stored_network_not_up", "{r}");
    let r = call(&rig.app, sid, &rx, 3, json!({"type": "network/reset", "confirm": "RESET", "skip_backup": true, "token": null}));
    assert_eq!(r["error"]["code"], "token_required", "{r}");
    let r = call(&rig.app, sid, &rx, 3, json!({"type": "network/reset", "confirm": "RESET", "skip_backup": true, "token": "00"}));
    assert_eq!(r["error"]["code"], "network_changed", "another token: {r}");
    assert!(!sim.ncp(|n| n.commands().contains(&id::LEAVE_NETWORK)), "left unconfirmed");
    // Another session of the stick (a restart): the token was this one's.
    sim.ncp(|n| n.spontaneous_reset(hub_ezsp::ash::ResetCode::WATCHDOG));
    wait("a new session's token", || {
        let r = call(&rig.app, sid, &rx, 3, json!({"type": "network/reset", "confirm": "RESET", "skip_backup": true, "token": w}));
        assert!(r["success"] != true, "the old session's token replaced it: {r}");
        r["error"]["code"] == "network_changed" && info(&rig.app, sid, &rx)["token"].as_str().is_some_and(|t| t != w)
    });
    assert!(!sim.ncp(|n| n.commands().contains(&id::LEAVE_NETWORK)), "left with another session's token");
    let w = tok(&info(&rig.app, sid, &rx));
    let r = call(&rig.app, sid, &rx, 3, json!({"type": "network/reset", "confirm": "RESET", "skip_backup": true, "token": w}));
    let formed = ok(&r)["network"].clone();
    assert!(ok(&r)["previous_backup"].is_null(), "{r}");
    assert!(sim.ncp(|n| n.commands().contains(&id::LEAVE_NETWORK)));
    wait("the formed network owned", || {
        let i = info(&rig.app, sid, &rx);
        i["ext_pan_id"] == formed["ext_pan_id"] && i["ownership"] == "owned" && i.get("held").is_none()
    });
    assert!(ok(&call(&rig.app, sid, &rx, 4, json!({"type": "hub/system"})))["ncp"].get("network_held").is_none());
    let stick = sim.ncp(|n| n.config().clone());
    rig.finish();

    // The hub restarts on the same stick: its own network comes up.
    let rig = Rig::ezsp_fresh(stick.clone(), flash.store());
    let (sid, rx) = session(&rig.app);
    wait("owned again", || info(&rig.app, sid, &rx)["ownership"] == "owned");
    assert!(rig.ezsp.as_ref().unwrap().ncp(|n| n.commands().contains(&id::NETWORK_INIT)));
    // The token confirmed for the held network is stale for this one,
    // which runs (and for this start of the hub): refused, nothing changed.
    let r = call(&rig.app, sid, &rx, 5, json!({"type": "network/reset", "confirm": "RESET", "skip_backup": true, "token": w}));
    assert_eq!(r["error"]["code"], "network_changed", "a stale confirmation: {r}");
    assert!(info(&rig.app, sid, &rx)["ownership"] == "owned", "nothing changed");
    rig.finish();

    // Another stick with another network: held. The token of the first
    // stick's held network, from another start of the hub, confirms
    // nothing here, however alike the two held networks look.
    let mut other = ezsp_sim(true, 0xEE);
    other.eui64 = hub_ezsp::ezsp::types::Eui64([0x77; 8]);
    let rig = Rig::ezsp_fresh(other, flash.store());
    let (sid, rx) = session(&rig.app);
    wait("held", || info(&rig.app, sid, &rx)["held"].is_object());
    assert!(!rig.ezsp.as_ref().unwrap().ncp(|n| n.network_up()));
    let r = call(&rig.app, sid, &rx, 5, json!({"type": "network/reset", "confirm": "RESET", "skip_backup": true, "token": w}));
    assert_eq!(r["error"]["code"], "network_changed", "another hub start's token: {r}");
    assert!(!rig.ezsp.as_ref().unwrap().ncp(|n| n.commands().contains(&id::LEAVE_NETWORK)), "left with another start's token");
    rig.finish();

    // A blank stick on a fresh hub: nothing held, `network/form` forms.
    let rig = Rig::ezsp_fresh(ezsp_sim(false, 0xDD), Store::volatile());
    let (sid, rx) = session(&rig.app);
    wait("no network", || info(&rig.app, sid, &rx)["ownership"] == "no_network");
    assert!(info(&rig.app, sid, &rx).get("held").is_none());
    ok(&call(&rig.app, sid, &rx, 5, json!({"type": "network/form", "channel": 15})));
    rig.finish();
}

/// The operator adopts a held stick's network (`network/adopt`, confirm
/// "ADOPT"): brought up in the same session, the records the hub's with
/// the stick as coordinator, its devices imported; a restart brings it up
/// without asking. Refused without the confirm, or with nothing held.
#[test]
fn network_adopt_takes_a_held_sticks_network() {
    use hub_ezsp::ezsp::command::id;
    let flash = SharedFlash::new();
    let rig = Rig::ezsp_fresh(ezsp_with_plug(), flash.store());
    let sim = rig.ezsp.clone().unwrap();
    let (sid, rx) = session(&rig.app);
    wait("held", || info(&rig.app, sid, &rx)["held"].is_object());
    for (n, bad) in [json!({"type": "network/adopt"}), json!({"type": "network/adopt", "confirm": "yes"}), json!({"type": "network/adopt", "confirm": true})]
        .into_iter()
        .enumerate()
    {
        let r = call(&rig.app, sid, &rx, 1 + n as u64, bad);
        assert_eq!(r["error"]["code"], "invalid_value", "{r}");
    }
    assert!(!sim.ncp(|n| n.network_up()), "nothing without the confirm");
    let r = call(&rig.app, sid, &rx, 10, json!({"type": "network/adopt", "confirm": "ADOPT"}));
    let a = ok(&r);
    assert_eq!((a["network"]["ext_pan_id"].as_str(), a["network"]["channel"].as_u64()), (Some("dddddddddddddddd"), Some(15)), "{a}");
    assert!(a["previous_backup"].is_null(), "{a}");
    no_keys(&r, [0x4B; 16]);
    assert!(sim.ncp(|n| n.network_up()));
    let i = info(&rig.app, sid, &rx);
    assert_eq!((i["state"].as_str(), i["ownership"].as_str()), (Some("up"), Some("owned")), "{i}");
    assert!(i.get("held").is_none(), "{i}");
    let sys = call(&rig.app, sid, &rx, 12, json!({"type": "hub/system"}));
    assert!(ok(&sys)["ncp"].get("network_held").is_none() && ok(&sys)["ncp"].get("held_network").is_none(), "{sys}");
    let tag = rig.tag().unwrap();
    assert_eq!((tag.ext_pan_id, tag.coordinator_ieee), ([0xDD; 8], sim.ncp(|n| n.config().effective_eui64().0)));
    wait("the plug imported", || devices_list(&rig.app, sid, &rx).len() == 1);
    let again = call(&rig.app, sid, &rx, 11, json!({"type": "network/adopt", "confirm": "ADOPT"}));
    assert_eq!(again["error"]["code"], "invalid_state", "nothing held now: {again}");
    let stick = sim.ncp(|n| n.config().clone());
    rig.finish();

    let rig = Rig::ezsp_fresh(stick, flash.store());
    let (sid, rx) = session(&rig.app);
    wait("owned after a restart", || info(&rig.app, sid, &rx)["ownership"] == "owned");
    assert!(rig.ezsp.as_ref().unwrap().ncp(|n| n.commands().contains(&id::NETWORK_INIT)));
    rig.finish();
}

fn network_inits(sim: &hub_ezsp::sim::Sim) -> usize {
    sim.ncp(|n| n.commands().iter().filter(|c| **c == hub_ezsp::ezsp::command::id::NETWORK_INIT).count())
}

/// The held notice of `hub/system` (`ncp.network_held`).
fn network_held(app: &App, sid: u64, rx: &Receiver<String>) -> Option<String> {
    let sys = call(app, sid, rx, 70, json!({"type": "hub/system"}));
    ok(&sys)["ncp"]["network_held"].as_str().map(str::to_string)
}

/// An adopted stick on which another network is stored later (another
/// tool formed it), then reset: the records' tag names the adopted
/// network, so its next session holds the other one; it never comes up,
/// the records stay the adopted network's and the held notice is back.
#[test]
fn an_adopted_stick_that_stores_another_network_stays_held() {
    let rig = Rig::ezsp_fresh(ezsp_sim(true, 0xDD), Store::volatile());
    let sim = rig.ezsp.clone().unwrap();
    let (sid, rx) = session(&rig.app);
    wait("held", || info(&rig.app, sid, &rx)["held"].is_object());
    ok(&call(&rig.app, sid, &rx, 1, json!({"type": "network/adopt", "confirm": "ADOPT"})));
    wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
    assert_eq!(network_inits(&sim), 1);
    sim.ncp(|n| {
        n.config_mut().network.extended_pan_id = [0xEE; 8];
        n.config_mut().network.pan_id = 0x2B3C;
        n.spontaneous_reset(hub_ezsp::ResetCode::WATCHDOG);
    });
    wait("held again", || info(&rig.app, sid, &rx)["held"].is_object());
    let i = info(&rig.app, sid, &rx);
    assert_eq!((i["state"].as_str(), i["ownership"].as_str()), (Some("none"), Some("unknown")), "{i}");
    assert_eq!(i["held"]["pan_id"].as_u64(), Some(0x2B3C), "{i}");
    assert!(i["held"]["reason"].as_str().is_some_and(|r| r.contains("another network")), "{i}");
    assert_eq!(i["registry"]["state"], "owned", "{i}");
    assert!(network_held(&rig.app, sid, &rx).is_some_and(|w| w.contains("another network")));
    assert!(!sim.ncp(|n| n.network_up()), "the other network never up");
    assert_eq!(network_inits(&sim), 1, "no networkInit after the reset");
    assert_eq!(rig.tag().map(|t| t.ext_pan_id), Some([0xDD; 8]), "the tag kept");
    rig.finish();
}

/// `network/adopt` whose NETWORK_UP never comes: an error, the stick's
/// session restarts with its network held (taken down, no `networkInit`),
/// nothing tagged; the retry brings it up and makes it the hub's.
#[test]
fn an_adopt_without_network_up_fails_and_may_be_retried() {
    let mut c = ezsp_sim(true, 0xDD);
    c.network_up_lost = true;
    let opts = hub_ezsp::coord::EzspOptions { network_up_timeout: Duration::from_millis(500), ..Default::default() };
    let rig = Rig::ezsp_start(c, Store::volatile(), opts);
    let sim = rig.ezsp.clone().unwrap();
    let (sid, rx) = session(&rig.app);
    wait("held", || info(&rig.app, sid, &rx)["held"].is_object());
    let r = call(&rig.app, sid, &rx, 1, json!({"type": "network/adopt", "confirm": "ADOPT"}));
    assert_eq!(r["success"], false, "{r}");
    assert_eq!(r["error"]["code"], "timeout", "{r}");
    wait("held after the restart", || {
        let i = info(&rig.app, sid, &rx);
        i["held"].is_object() && i["session"] == "ready" && !sim.ncp(|n| n.network_up())
    });
    assert_eq!(network_inits(&sim), 1, "only the adopt's networkInit");
    assert_eq!(rig.tag(), None, "nothing adopted");
    assert!(network_held(&rig.app, sid, &rx).is_some());
    sim.ncp(|n| n.config_mut().network_up_lost = false);
    ok(&call(&rig.app, sid, &rx, 2, json!({"type": "network/adopt", "confirm": "ADOPT"})));
    wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
    assert!(sim.ncp(|n| n.network_up()));
    assert_eq!(rig.tag().map(|t| t.ext_pan_id), Some([0xDD; 8]));
    assert!(network_held(&rig.app, sid, &rx).is_none());
    rig.finish();
}

/// `network/adopt` whose ownership record cannot be saved (the store
/// refuses writes): an error, the network taken down (the session
/// restarts with it held), and held again after a hub restart; once the
/// store writes again, the adopt works.
#[test]
fn an_adopt_whose_record_is_not_saved_fails_and_stays_held() {
    let flash = SharedFlash::new();
    let rig = Rig::ezsp_fresh(ezsp_sim(true, 0xDD), flash.store());
    let sim = rig.ezsp.clone().unwrap();
    let (sid, rx) = session(&rig.app);
    wait("held", || info(&rig.app, sid, &rx)["held"].is_object());
    flash.0.lock().unwrap().budget = Some(0);
    let r = call(&rig.app, sid, &rx, 1, json!({"type": "network/adopt", "confirm": "ADOPT"}));
    assert_eq!(r["success"], false, "{r}");
    assert!(r["error"]["message"].as_str().is_some_and(|m| m.contains("not saved")), "{r}");
    wait("held after the restart", || {
        let i = info(&rig.app, sid, &rx);
        i["held"].is_object() && i["session"] == "ready" && !sim.ncp(|n| n.network_up())
    });
    assert_eq!(network_inits(&sim), 1, "only the adopt's networkInit");
    assert_eq!(rig.tag(), None);
    flash.0.lock().unwrap().budget = None;
    let stick = sim.ncp(|n| n.config().clone());
    rig.finish();

    let rig = Rig::ezsp_fresh(stick, flash.store());
    let sim = rig.ezsp.clone().unwrap();
    let (sid, rx) = session(&rig.app);
    wait("held after a hub restart", || info(&rig.app, sid, &rx)["held"].is_object());
    assert_eq!(network_inits(&sim), 0);
    ok(&call(&rig.app, sid, &rx, 2, json!({"type": "network/adopt", "confirm": "ADOPT"})));
    wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
    rig.finish();
}

/// `network/restore` onto a held stick (a fresh hub): the stick's network
/// is never brought up nor backed up (it is not the hub's), the backup's
/// network is restored, owned, and up after a restart.
#[test]
fn a_restore_onto_a_held_stick_replaces_its_network() {
    use hub_ezsp::ezsp::command::id;
    let src = Rig::ezsp(ezsp_sim(true, 0xDD), Store::volatile());
    let (sid, rx) = session(&src.app);
    wait("owned", || info(&src.app, sid, &rx)["ownership"] == "owned");
    let backup = ok(&call(&src.app, sid, &rx, 1, json!({"type": "network/backup"}))).clone();
    src.finish();

    let flash = SharedFlash::new();
    let mut ee = ezsp_sim(true, 0xEE);
    ee.token_interface = true;
    ee.eui64 = hub_ezsp::ezsp::types::Eui64([0x77; 8]);
    let rig = Rig::ezsp_fresh(ee, flash.store());
    let sim = rig.ezsp.clone().unwrap();
    let (sid, rx) = session(&rig.app);
    wait("held", || info(&rig.app, sid, &rx)["held"].is_object());
    let r = call(&rig.app, sid, &rx, 2, json!({"type": "network/restore", "backup": backup, "allow_ieee_change": true}));
    assert!(ok(&r)["previous_backup"].is_null(), "{r}");
    wait("the restored network owned", || {
        let i = info(&rig.app, sid, &rx);
        i["ext_pan_id"] == "dddddddddddddddd" && i["ownership"] == "owned" && i.get("held").is_none()
    });
    let sys = call(&rig.app, sid, &rx, 3, json!({"type": "hub/system"}));
    assert!(ok(&sys)["ncp"].get("network_held").is_none() && ok(&sys)["ncp"].get("held_network").is_none(), "{sys}");
    let commands = sim.ncp(|n| n.commands().to_vec());
    let form = commands.iter().position(|c| *c == id::FORM_NETWORK).expect("formNetwork");
    assert!(!commands[..form].contains(&id::NETWORK_INIT), "the stick's network never brought up");
    let stick = sim.ncp(|n| n.config().clone());
    rig.finish();
    let rig = Rig::ezsp_fresh(stick, flash.store());
    let (sid, rx) = session(&rig.app);
    wait("owned after a restart", || info(&rig.app, sid, &rx)["ownership"] == "owned");
    rig.finish();
}

/// An install from before the guard whose ownership tag does not name the
/// stick (`coordinator` unknown, in the persisted `v` 1 format): the
/// stick's matching network comes up and the stick is written into the
/// tag; a stick with another network is held.
#[test]
fn an_older_tag_brings_its_own_network_up_and_learns_the_stick() {
    let old = br#"{"v":1,"backend":"ezsp","epid":"dddddddddddddddd","key_id":null,"pan_id":6754,"channel":15,"key_seq":0,"coordinator":"0000000000000000"}"#;
    let with_old_tag = |flash: &SharedFlash| {
        let mut s = flash.store();
        s.kv_put(OWNER_KEY, old).unwrap();
        s.kv_put("auto/r1", br#"{"id":"r1","triggers":[],"actions":[{"type":"notify","message":"x"}]}"#).unwrap();
    };
    let flash = SharedFlash::new();
    with_old_tag(&flash);
    let rig = Rig::ezsp_fresh(ezsp_sim(true, 0xDD), flash.store());
    let (sid, rx) = session(&rig.app);
    wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
    let stick = rig.ezsp.as_ref().unwrap().ncp(|n| n.config().effective_eui64().0);
    assert_eq!(rig.tag().map(|t| (t.coordinator_ieee, t.key_id.is_some())), Some((stick, true)), "backfilled");
    rig.finish();

    let flash = SharedFlash::new();
    with_old_tag(&flash);
    let rig = Rig::ezsp_fresh(ezsp_sim(true, 0xEE), flash.store());
    let (sid, rx) = session(&rig.app);
    wait("held", || info(&rig.app, sid, &rx)["held"].is_object());
    assert!(info(&rig.app, sid, &rx)["held"]["reason"].as_str().is_some_and(|r| r.contains("another network")));
    assert!(!rig.ezsp.as_ref().unwrap().ncp(|n| n.network_up()));
    assert_eq!(kv::with(&*rig.kv, |s| s.get(OWNER_KEY)).as_deref(), Some(&old[..]), "the tag kept");
    rig.finish();
}

/// EZSP first setup, interrupted: records the hub made before its first
/// network (a rule) and the tag of a form that failed are the hub's own
/// after a restart, so `network/form` still takes them.
#[test]
fn first_setup_survives_restarts() {
    use hub_ezsp::coord::EzspOptions;
    use hub_ezsp::ezsp::command::id;
    let flash = SharedFlash::new();
    let rules = |app: &App, sid, rx: &Receiver<String>| -> usize {
        let l = call(app, sid, rx, 70, json!({"type": "automations/list"}));
        ok(&l)["rules"].as_array().unwrap().len()
    };
    // A blank NCP: a rule before the first network.
    let rig = Rig::ezsp(ezsp_sim(false, 0xDD), flash.store());
    let (sid, rx) = session(&rig.app);
    let rule = json!({"type": "automations/create", "rule": {"id": "r1", "triggers": [], "actions": [{"type": "notify", "message": "x"}]}});
    ok(&call(&rig.app, sid, &rx, 1, rule));
    assert_eq!(rig.tag(), None, "no network yet");
    rig.finish();

    // Restarted: the rule is the hub's; a form the NCP never answers fails.
    let host = hub_ezsp::HostConfig { command_timeout: Duration::from_millis(500), ..Default::default() };
    let rig = Rig::ezsp_with(ezsp_sim(false, 0xDD), flash.store(), EzspOptions { host, ..Default::default() });
    let (sid, rx) = session(&rig.app);
    let i = info(&rig.app, sid, &rx);
    assert_eq!(i["registry"]["state"], "owned", "{i}");
    assert_eq!(rules(&rig.app, sid, &rx), 1);
    rig.ezsp.as_ref().unwrap().ncp(|n| n.stall(Some(id::FORM_NETWORK)));
    let f = call(&rig.app, sid, &rx, 2, json!({"type": "network/form"}));
    assert_eq!(f["success"], false, "{f}");
    assert_eq!(rig.tag().map(|t| (t.channel, t.key_id)), Some((0, None)), "the network being formed");
    rig.finish();

    // Restarted again, the NCP still blank: the hub forms its network.
    let rig = Rig::ezsp(ezsp_sim(false, 0xDD), flash.store());
    let (sid, rx) = session(&rig.app);
    assert_eq!(info(&rig.app, sid, &rx)["registry"]["state"], "owned");
    let f = call(&rig.app, sid, &rx, 3, json!({"type": "network/form"}));
    let formed = ok(&f)["network"].clone();
    wait("the formed network owned", || {
        let i = info(&rig.app, sid, &rx);
        i["ext_pan_id"] == formed["ext_pan_id"] && i["ownership"] == "owned" && i["registry"]["state"] == "owned"
    });
    assert_eq!(rules(&rig.app, sid, &rx), 1);
    rig.finish();
}

/// EZSP: right after the app starts (a hub restart, Home Assistant
/// reconnecting at once), device traffic waits for the first session's
/// ownership decision instead of being refused, for a few seconds; when
/// the NCP does not come up within them the request is refused, not left
/// hanging.
#[test]
fn device_traffic_waits_for_the_first_sessions_decision() {
    let flash = SharedFlash::new();
    let rig = Rig::ezsp(ezsp_sim(true, 0xDD), flash.store());
    let (sid, rx) = session(&rig.app);
    wait("owned", || info(&rig.app, sid, &rx)["registry"]["state"] == "owned");
    rig.finish();
    let start = |boot_ms| {
        let mut c = ezsp_sim(true, 0xDD);
        c.boot_ms = boot_ms;
        let (sim, transport, clock) = hub_ezsp::sim::Sim::new(c, hub_ezsp::sim::Faults::none());
        sim.set_pace(Some(1));
        let backend = Backend::ezsp(transport, clock, hub_ezsp::coord::EzspOptions::default(), flash.store());
        (App::start_backend(backend, cfg(), None), Ezsp { sim, seen: Mutex::new(0) })
    };
    let permit_join = json!({"type": "network/permit_join", "duration_s": 30});

    // The NCP boots for a second: the request waits for the decision.
    let (app, ncp) = start(1000);
    let (sid, rx) = session(&app);
    let i = info(&app, sid, &rx);
    assert_ne!(i["session"], "ready", "before the first session: {i}");
    ok(&call(&app, sid, &rx, 1, permit_join.clone()));
    assert_eq!(info(&app, sid, &rx)["registry"]["state"], "owned");
    assert!(ncp.permit_open(), "sent once the network was the hub's");
    app.shutdown();

    // No NCP session within the hold: refused.
    let (app, ncp) = start(60_000);
    let (sid, rx) = session(&app);
    let t = Instant::now();
    let r = call(&app, sid, &rx, 2, permit_join);
    assert_eq!(r["error"]["code"], "busy", "{r}");
    assert!(t.elapsed() >= Duration::from_secs(2), "held first: {:?}", t.elapsed());
    assert!(!ncp.permit_open());
    app.shutdown();
}

/// The app's transport refuses device traffic at once while the NCP's
/// network is not the records' (`CoordTransport::submit`), and the engine
/// ends those requests after the input (`ZigbeeTransport::DEFER_REFUSALS`):
/// a client's request and an automation's request actions still get the
/// refusal as their result, and a removal whose leave request is refused
/// answers `remove_failed`, not `removing`.
#[test]
fn requests_refused_at_once_answer_after_the_input() {
    let mut rig = Rig::ezsp(ezsp_sim(true, 0xDD), Store::volatile());
    rig.devices(vec![plug()], Arc::new(Mutex::new(Vec::new())));
    let (sid, rx) = session(&rig.app);
    wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
    rig.link.join(PLUG, PLUG_NWK);
    wait("the plug interviewed", || state(&rig.app, sid, &rx, SWITCH) == json!(false));
    rig.ezsp.as_ref().unwrap().ncp(|n| {
        n.config_mut().network_formed = false;
        n.spontaneous_reset(hub_ezsp::ResetCode::WATCHDOG);
    });
    wait("no network", || info(&rig.app, sid, &rx)["ownership"] == "no_network");
    // Joining is refused before the transport: there is no network (API 1.15).
    let permit_join = json!({"type": "network/permit_join", "duration_s": 30});
    let r = call(&rig.app, sid, &rx, 1, permit_join);
    assert_eq!((&r["error"]["code"], &r["error"]["reason"]), (&json!("network_not_up"), &json!("no_network")), "{r}");
    // Closing goes to the transport, which refuses it at once.
    let command = json!({"type": "network/permit_join", "duration_s": 0});
    let r = call(&rig.app, sid, &rx, 5, command.clone());
    assert_eq!(r["error"]["code"], "busy", "{r}");
    assert!(r["error"]["message"].as_str().unwrap().contains("not verified"), "{r}");
    let action = json!({"type": "request", "request": command});
    let rule = json!({"id": "pj", "actions": [action, action]});
    ok(&call(&rig.app, sid, &rx, 2, json!({"type": "automations/create", "rule": rule})));
    let c = call(&rig.app, sid, &rx, 3, json!({"type": "automations/run", "automation": "pj"}));
    for a in ok(&c)["trace"]["actions"].as_array().unwrap() {
        assert_eq!((&a["result"], &a["error"]["code"]), (&json!("error"), &json!("busy")), "{c}");
    }
    assert_eq!(c["result"]["trace"]["actions"].as_array().map(Vec::len), Some(2), "{c}");
    let r = call(&rig.app, sid, &rx, 4, json!({"type": "devices/remove", "device": format!("zb:{PLUG:016x}")}));
    assert_eq!(r["error"]["code"], "remove_failed", "{r}");
    rig.finish();
}

/// EZSP: a request queued behind a control request on the NCP does not go
/// out after an NCP reset into another network (whose ownership is decided
/// first; here it is foreign): the backend shares the records' traffic
/// flag.
#[test]
fn queued_requests_do_not_reach_the_network_after_an_ncp_reset() {
    use hub_ezsp::ezsp::command::id;
    let mut rig = Rig::ezsp(ezsp_sim(true, 0xDD), Store::volatile());
    let answered = Arc::new(Mutex::new(Vec::new()));
    rig.devices(vec![plug()], answered.clone());
    let (sid, rx) = session(&rig.app);
    rig.link.join(PLUG, PLUG_NWK);
    wait("the plug's state", || state(&rig.app, sid, &rx, SWITCH) == json!(false));
    let sim = rig.ezsp.clone().unwrap();
    let on_off = |cmd: u8| {
        sim.ncp(|n| {
            n.sent().iter().filter(|m| {
                matches!(&m.command, Command::SendUnicast { index_or_destination, aps, message, .. }
                    if *index_or_destination == PLUG_NWK && aps.cluster_id == 6
                        && message.first().is_some_and(|fc| fc & 0x03 == 0x01) && message.get(2) == Some(&cmd))
            }).count()
        })
    };
    // A group membership the NCP does not answer (a barrier), and a
    // command behind it; the results come with the outcomes.
    sim.ncp(|n| n.stall(Some(id::SET_MULTICAST_TABLE_ENTRY)));
    let text = |v: J| rig.app.text(sid, v.to_string());
    text(json!({"id": 1, "type": "groups/create", "name": "Kitchen"}));
    wait("the barrier on the NCP", || sim.ncp(|n| n.commands().contains(&id::SET_MULTICAST_TABLE_ENTRY)));
    text(json!({"id": 2, "type": "entities/command", "uid": SWITCH, "command": "turn_off"}));
    thread::sleep(Duration::from_millis(300));
    assert_eq!(on_off(0), 0, "Off waits behind the barrier");
    // The NCP restarts into another network (the same EPID with another
    // key: brought up, then foreign; another EPID is held down).
    sim.ncp(|n| {
        n.stall(None);
        n.config_mut().network_key = [0x5E; 16];
        n.spontaneous_reset(hub_ezsp::ResetCode::WATCHDOG);
    });
    wait("foreign", || info(&rig.app, sid, &rx)["registry"]["state"] == "foreign");
    thread::sleep(Duration::from_millis(500));
    assert_eq!(on_off(0), 0, "the queued Off did not go to the other network");
    rig.finish();
}

/// EZSP: the hub endpoint is a member of no more groups than the NCP's
/// multicast table took (`network/info` `capacity`); groups without it
/// are not limited.
#[test]
fn the_hub_endpoint_joins_as_many_groups_as_the_ncp_table_holds() {
    use hub_ezsp::ezsp::ConfigId;
    // An NCP image whose memory holds no more than 2 multicast entries, and
    // the one kept for the hub's own Green Power sink.
    let entries = 2 + u8::from(cfg!(feature = "host-gp"));
    let mut sim = ezsp_sim(true, 0xDD);
    sim.config_values = vec![(ConfigId::MULTICAST_TABLE_SIZE, entries.into())];
    sim.multicast_table_size = entries.into();
    sim.table_memory = Some(0);
    let rig = Rig::ezsp(sim, Store::volatile());
    let (sid, rx) = session(&rig.app);
    wait("session and network up", || rig.app.status().network_up);
    assert_eq!(info(&rig.app, sid, &rx)["capacity"]["hub_groups"], 2);
    for (i, name) in ["A", "B"].into_iter().enumerate() {
        ok(&call(&rig.app, sid, &rx, i as u64 + 1, json!({"type": "groups/create", "name": name})));
    }
    let c = call(&rig.app, sid, &rx, 3, json!({"type": "groups/create", "name": "C"}));
    assert_eq!(c["error"]["code"], "no_space", "{c}");
    ok(&call(&rig.app, sid, &rx, 4, json!({"type": "groups/create", "name": "C", "hub_member": false})));
    wait("the hub endpoint in two groups", || rig.link.groups().len() == 2);
    rig.finish();
}

/// EZSP: SONOFF's EmberZNet 7.4.5 NCP appends a byte to
/// `incomingMessageHandler` of a device that joined in its session; the
/// device's responses still reach the engine and its interview completes
/// (it ended `partial`, with nothing learned, while such frames were
/// refused).
#[test]
fn an_ncp_that_appends_bytes_to_incoming_messages_still_interviews() {
    let mut sim = ezsp_sim(true, 0xDD);
    sim.incoming_trailer = vec![0x02];
    let mut rig = Rig::ezsp(sim, Store::volatile());
    let answered = Arc::new(Mutex::new(Vec::new()));
    rig.devices(vec![plug()], answered);
    let (sid, rx) = session(&rig.app);
    rig.link.join(PLUG, PLUG_NWK);
    wait("the plug's state", || state(&rig.app, sid, &rx, SWITCH) == json!(false));
    let dev = call(&rig.app, sid, &rx, 2, json!({"type": "devices/get", "device": "zb:5a52530000000001"}));
    assert_eq!(ok(&dev)["interview"], "complete", "{dev}");
    assert_eq!(ok(&dev)["model"], "SIM-PLUG");
    rig.finish();
}

/// The factory IEEE of the dongle a network moves to.
const NEW_DONGLE: u64 = 0x000B_57FF_FE65_4321;

/// EZSP: a backup of the hub's network (bellows' and Z2M's form) restores
/// onto a new dongle. The coordinator IEEE goes to the new NCP's one-time
/// token only with `confirm_ieee_write_once`; refused, nothing changes.
/// Restored, the frame counters are the backup's plus the margin, the
/// records are tagged with the restored network and device traffic flows.
#[test]
fn ezsp_backup_restores_onto_a_new_dongle() {
    let mut src = ezsp_sim(true, 0xDD);
    src.network_key = [0x6E; 16];
    src.nwk_frame_counter = 50_000;
    src.network.nwk_update_id = 2;
    src.key_table_size = 4;
    src.key_table = vec![Some((Eui64::from_u64(PLUG), [0x5A; 16], Default::default()))];
    let rig = Rig::ezsp(src, Store::volatile());
    let (sid, rx) = session(&rig.app);
    wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
    let b = call(&rig.app, sid, &rx, 1, json!({"type": "network/backup"}));
    let backup = ok(&b).clone();
    assert_eq!(backup["metadata"]["internal"]["ezspVersion"], 13, "{backup}");
    assert_eq!(backup["metadata"]["internal"]["zigbee_rs"]["provisioned_link_keys"], json!([format!("{PLUG:016x}")]), "EmberZNet does not tell whose key it is");
    assert_eq!(backup["coordinator_ieee"], "000b57fffe123456");
    assert_eq!(backup["network_key"]["key"], "6e".repeat(16));
    assert_eq!(backup["network_key"]["frame_counter"], 50_000);
    assert_eq!(backup["stack_specific"]["ezsp"]["hashed_tclk"], "3c".repeat(16));
    assert_eq!(backup["metadata"]["internal"]["network"]["tc_link_key"]["key"], "5a6967426565416c6c69616e63653039");
    rig.finish();

    let mut dst = ezsp_sim(false, 0xDD);
    dst.eui64 = Eui64::from_u64(NEW_DONGLE);
    let rig = Rig::ezsp(dst, Store::volatile());
    let sim = rig.ezsp.clone().unwrap();
    let (sid, rx) = session(&rig.app);
    let coordinator = |rig: &Rig| ok(&call(&rig.app, sid, &rx, 70, json!({"type": "hub/info"})))["coordinator_ieee"].clone();
    assert_eq!(coordinator(&rig), "000b57fffe654321", "the new dongle's own IEEE");
    let r = call(&rig.app, sid, &rx, 2, json!({"type": "network/restore", "backup": backup}));
    assert_eq!(r["error"]["code"], "invalid_value", "{r}");
    let why = r["error"]["message"].as_str().unwrap();
    assert!(why.contains("confirm_ieee_write_once") && why.contains("only once"), "{why}");
    assert!(sim.ncp(|n| !n.config().network_formed && n.config().custom_eui64.is_none()), "nothing written");
    assert_eq!(rig.tag(), None, "the records untouched");

    let r = call(&rig.app, sid, &rx, 3, json!({"type": "network/restore", "backup": backup, "confirm_ieee_write_once": true}));
    let rep = ok(&r);
    assert_eq!((&rep["pan_id"], &rep["channel"]), (&json!(0x1A62), &json!(15)), "{rep}");
    assert_eq!(rep["nwk_fc_start"], 65_536, "the backup's counter plus 10 000 on the NCP's 4096 boundary, then 4096 more (the second reset)");
    assert!(rep["notes"].as_array().unwrap().iter().any(|n| n["note"] == "ieee_written_once"), "{rep}");
    let n = sim.ncp(|n| n.config().clone());
    assert_eq!(n.custom_eui64, Some(Eui64::from_u64(0x000B_57FF_FE12_3456)));
    assert_eq!((n.network_key, n.nwk_frame_counter, n.tc_link_key), ([0x6E; 16], 65_536, [0x3C; 16]));
    wait("the restored network owned", || {
        let i = info(&rig.app, sid, &rx);
        i["ownership"] == "owned" && i["registry"]["state"] == "owned"
    });
    let t = rig.tag().unwrap();
    assert_eq!((t.ext_pan_id, t.coordinator_ieee), ([0xDD; 8], 0x000B_57FF_FE12_3456u64.to_le_bytes()), "tag rewritten");
    // Binds and the IAS CIE address name the coordinator the devices know.
    assert_eq!(coordinator(&rig), "000b57fffe123456", "the restored IEEE in hub/info");
    assert!(t.key_id.is_some());
    ok(&call(&rig.app, sid, &rx, 4, json!({"type": "network/permit_join", "duration_s": 30})));
    wait("joining open", || rig.link.permit_open());
    rig.finish();
}

/// ZNP: a backup of the hub's network (zigpy-znp's and Z2M's form: the
/// TCLK seed in `stack_specific.zstack`, `znpVersion`) restores onto a
/// new stick: its NV takes the coordinator IEEE (`ieee_rewritten`), the
/// network, the key, the seed and the device's link key; the frame
/// counter starts past the backup's; the records are tagged with the
/// restored network.
/// ZNP: `network/restore` without `force` is admitted on a blank stick;
/// the stick's network comes up while the job reads (its check): the job
/// refuses on the network it was not admitted on (`network_changed`), no
/// NV cleared, nothing restored; a request decided anew needs `force`.
#[cfg(feature = "znp")]
#[test]
fn znp_a_restore_admitted_on_a_blank_stick_refuses_a_network_that_came_up() {
    znp_restore_refuses_a_network_that_came_up_at(hub_znp::command::id::SYS_NV_LENGTH);
}

/// The same while the job reads the lengths of the NV items it clears
/// (`SYS_OSAL_NV_LENGTH`): all read before the network is compared.
#[cfg(feature = "znp")]
#[test]
fn znp_a_restore_reads_the_cleared_items_lengths_before_the_network() {
    znp_restore_refuses_a_network_that_came_up_at(hub_znp::command::id::SYS_OSAL_NV_LENGTH);
}

#[cfg(feature = "znp")]
fn znp_restore_refuses_a_network_that_came_up_at(read: u8) {
    use hub_znp::command::Callback;
    let src = Rig::znp(znp_sim(true, 0xDD), Store::volatile());
    let (sid, rx) = session(&src.app);
    wait("owned", || info(&src.app, sid, &rx)["ownership"] == "owned");
    let backup = ok(&call(&src.app, sid, &rx, 1, json!({"type": "network/backup"}))).clone();
    src.finish();

    let rig = Rig::znp(znp_sim(false, 0xEE), Store::volatile());
    let sim = rig.znp.clone().unwrap();
    let (sid, rx) = session(&rig.app);
    wait("no network", || info(&rig.app, sid, &rx)["ownership"] == "no_network");
    let cleared = |sim: &hub_znp::sim::Sim| sim.ncp(|n| n.requests().iter().filter(|r| **r == (0x01, 0x12)).count());
    let before = cleared(&sim);
    sim.ncp(|n| {
        n.callbacks_before_answer_to((0x01, read), vec![Callback::StateChange { state: hub_znp::types::dev_state::ZB_COORD }])
    });
    let r = call(&rig.app, sid, &rx, 2, json!({"type": "network/restore", "backup": backup}));
    assert_eq!(r["error"]["code"], "network_changed", "{r}");
    assert_eq!(cleared(&sim), before, "the NV was cleared");
    assert_ne!(sim.ncp(|n| n.network().ext_pan_id), [0xDD; 8], "restored");
    rig.finish();
}

#[cfg(feature = "znp")]
#[test]
fn znp_backup_restores_onto_a_new_stick() {
    use hub_znp::types::nv;
    let mut src = znp_sim(true, 0xDD);
    src.network.key = [0x6E; 16];
    src.network.nwk_frame_counter = 50_000;
    src.network.update_id = 2;
    let seed = src.tclk_seed;
    let mut rig = Rig::znp(src, Store::volatile());
    let answered = Arc::new(Mutex::new(Vec::new()));
    rig.devices(vec![plug()], answered);
    let (sid, rx) = session(&rig.app);
    rig.link.join(PLUG, PLUG_NWK);
    wait("the plug's state", || state(&rig.app, sid, &rx, SWITCH) == json!(false));
    let b = call(&rig.app, sid, &rx, 1, json!({"type": "network/backup"}));
    let backup = ok(&b).clone();
    assert_eq!(backup["metadata"]["internal"]["znpVersion"], 1, "{backup}");
    assert_eq!(backup["coordinator_ieee"], "00124b00a1b2c3d4");
    assert_eq!((&backup["pan_id"], &backup["extended_pan_id"], &backup["nwk_update_id"]), (&json!("1a62"), &json!("dd".repeat(8)), &json!(2)));
    assert_eq!(backup["network_key"]["key"], "6e".repeat(16));
    assert!(backup["network_key"]["frame_counter"].as_u64().unwrap() >= 50_000, "{backup}");
    let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
    assert_eq!(backup["stack_specific"]["zstack"]["tclk_seed"], hex(&seed));
    let dev = backup["devices"].as_array().unwrap().iter().find(|d| d["ieee_address"] == "5a52530000000001").cloned().unwrap();
    assert_eq!(dev["nwk_address"], "5a01", "{dev}");
    let key = dev["link_key"]["key"].as_str().unwrap().to_string();
    assert_eq!(key, hex(&hub_znp::security::hashed_key(&PLUG.to_le_bytes(), &seed, 0)), "the hashed key, unhashed");
    rig.finish();

    // A new stick with its own IEEE and no network.
    let mut dst = znp_sim(false, 0xDD);
    dst.ieee = 0x0012_4B00_0102_0304u64.to_le_bytes();
    dst.tclk_seed = [0x11; 16];
    let rig = Rig::znp(dst, Store::volatile());
    let sim = rig.znp.clone().unwrap();
    let (sid, rx) = session(&rig.app);
    let coordinator = |rig: &Rig| ok(&call(&rig.app, sid, &rx, 70, json!({"type": "hub/info"})))["coordinator_ieee"].clone();
    assert_eq!(coordinator(&rig), "00124b0001020304", "the new stick's own IEEE");
    let r = call(&rig.app, sid, &rx, 3, json!({"type": "network/restore", "backup": backup}));
    let rep = ok(&r).clone();
    assert_eq!((&rep["pan_id"], &rep["channel"]), (&json!(0x1A62), &json!(15)), "{rep}");
    assert!(rep["notes"].as_array().unwrap().iter().any(|n| n["note"] == "ieee_rewritten"), "{rep}");
    let start = rep["nwk_fc_start"].as_u64().unwrap();
    assert!(start > 50_000, "{rep}");
    sim.ncp(|n| {
        assert_eq!(n.osal(nv::EXTADDR).cloned(), Some(hex_le("00124b00a1b2c3d4")));
        let net = n.network();
        assert_eq!((net.ext_pan_id, net.key, net.update_id), ([0xDD; 8], [0x6E; 16], 2));
        assert_eq!(u64::from(n.frame_counter()), start);
        let d = n.devices();
        assert!(d.iter().any(|e| e.ieee == PLUG.to_le_bytes() && e.nwk == PLUG_NWK), "{d:?}");
    });
    wait("the restored network owned", || {
        let i = info(&rig.app, sid, &rx);
        i["ownership"] == "owned" && i["registry"]["state"] == "owned"
    });
    let t = rig.tag().unwrap();
    assert_eq!((t.ext_pan_id, t.coordinator_ieee), ([0xDD; 8], 0x0012_4B00_A1B2_C3D4u64.to_le_bytes()), "tag rewritten");
    assert_eq!(coordinator(&rig), "00124b00a1b2c3d4", "the restored IEEE in hub/info");
    // The device's key is the backup's, whatever seed the stick keeps.
    let again = ok(&call(&rig.app, sid, &rx, 4, json!({"type": "network/backup"}))).clone();
    let dev = again["devices"].as_array().unwrap().iter().find(|d| d["ieee_address"] == "5a52530000000001").cloned().unwrap();
    assert_eq!(dev["link_key"]["key"], key, "{dev}");
    ok(&call(&rig.app, sid, &rx, 5, json!({"type": "network/permit_join", "duration_s": 30})));
    wait("joining open", || rig.link.permit_open());
    rig.finish();
}

/// Big-endian IEEE hex to wire order.
#[cfg(feature = "znp")]
fn hex_le(s: &str) -> Vec<u8> {
    u64::from_str_radix(s, 16).unwrap().to_le_bytes().to_vec()
}

/// ZNP: the stick restarts by itself (`SYS_RESET_IND`): the backend
/// starts its session again from the network in its NV, registers the hub
/// endpoint again and device traffic flows. Restarted into another
/// network, what was queued behind a stalled request does not go out.
#[cfg(feature = "znp")]
#[test]
fn znp_a_stick_reset_resumes_its_network_and_drops_traffic_for_another() {
    use hub_znp::command::id::ZDO_EXT_ADD_GROUP;
    use hub_znp::frame::subsystem::ZDO;
    let mut rig = Rig::znp(znp_sim(true, 0xDD), Store::volatile());
    let answered = Arc::new(Mutex::new(Vec::new()));
    rig.devices(vec![plug()], answered.clone());
    let (sid, rx) = session(&rig.app);
    rig.link.join(PLUG, PLUG_NWK);
    wait("the plug's state", || state(&rig.app, sid, &rx, SWITCH) == json!(false));
    let sim = rig.znp.clone().unwrap();
    let on_off = |cmd: u8| {
        sim.ncp(|n| {
            n.sent()
                .iter()
                .filter(|d| d.nwk == PLUG_NWK && d.cluster == 6 && d.data.first().is_some_and(|fc| fc & 0x03 == 0x01) && d.data.get(2) == Some(&cmd))
                .count()
        })
    };

    // The session start's own reset.
    let resets = sim.ncp(|n| n.resets());
    sim.ncp(|n| n.spontaneous_reset());
    wait("the session again", || sim.ncp(|n| n.resets() > resets && n.running() && n.endpoints().contains(&1) && n.msg_cb()));
    wait("owned again", || info(&rig.app, sid, &rx)["ownership"] == "owned" && rig.app.status().network_up);
    ok(&call(&rig.app, sid, &rx, 1, json!({"type": "entities/command", "uid": SWITCH, "command": "turn_on"})));
    wait("On after the reset", || on_off(1) == 1);
    wait("the plug on", || state(&rig.app, sid, &rx, SWITCH) == json!(true));

    // A group membership the stick does not answer (a barrier), and a
    // command behind it.
    sim.ncp(|n| n.stall(Some((ZDO, ZDO_EXT_ADD_GROUP))));
    let text = |v: J| rig.app.text(sid, v.to_string());
    text(json!({"id": 2, "type": "groups/create", "name": "Kitchen"}));
    wait("the barrier on the stick", || sim.ncp(|n| n.requests().contains(&(ZDO, ZDO_EXT_ADD_GROUP))));
    text(json!({"id": 3, "type": "entities/command", "uid": SWITCH, "command": "turn_off"}));
    thread::sleep(Duration::from_millis(300));
    assert_eq!(on_off(0), 0, "Off waits behind the barrier");
    sim.ncp(|n| {
        n.stall(None);
        n.set_network(hub_znp::sim::SimNetwork { ext_pan_id: [0xEE; 8], ..Default::default() });
        n.spontaneous_reset();
    });
    wait("foreign", || info(&rig.app, sid, &rx)["registry"]["state"] == "foreign");
    thread::sleep(Duration::from_millis(500));
    assert_eq!(on_off(0), 0, "the queued Off did not go to the other network");
    rig.finish();
}

/// EZSP: an older backup restored over its own running network through the
/// API (the app leaves the network before the backend restores it): the
/// frame counters start from the network's newer ones, not the backup's.
#[test]
fn ezsp_an_older_backup_of_the_running_network_keeps_its_newer_counters() {
    let mut src = ezsp_sim(true, 0xDD);
    src.nwk_frame_counter = 50_000;
    let rig = Rig::ezsp(src, Store::volatile());
    let sim = rig.ezsp.clone().unwrap();
    let (sid, rx) = session(&rig.app);
    wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
    let backup = ok(&call(&rig.app, sid, &rx, 1, json!({"type": "network/backup"}))).clone();
    sim.ncp(|n| n.config_mut().nwk_frame_counter = 120_000);
    let r = call(&rig.app, sid, &rx, 2, json!({"type": "network/restore", "backup": backup, "force": true}));
    let rep = ok(&r);
    assert_eq!(rep["nwk_fc_start"], 135_168, "{rep}");
    assert!(rep["notes"].as_array().unwrap().iter().any(|n| n["note"] == "floor_raised"), "{rep}");
    assert_eq!(sim.ncp(|n| n.config().nwk_frame_counter), 135_168);
    rig.finish();
}

/// `flash` as a hub before 0.5.0 left it once full: a snapshot that began
/// in the last sector, no room anywhere.
fn full_since_an_old_release(flash: &mut MemFlash) {
    let size = flash.sector_size() as usize;
    let record = |ty: u8, payload: &[u8]| {
        let head = [&(payload.len() as u16).to_le_bytes()[..], &[ty]].concat();
        let crc = hub_store::crc::crc32c(&[&head, payload].concat());
        [&head[..], &[0], payload, &crc.to_le_bytes()].concat()
    };
    let header = |i: usize| flash.bytes()[i * size..][..8].try_into().unwrap();
    let headers: Vec<[u8; 8]> = (0..flash.sectors() as usize).map(header).collect();
    let used = |h: &[u8; 8]| h.starts_with(b"ZHJ1");
    let mut seq = headers.iter().filter(|h| used(h)).map(|h| u32::from_le_bytes(h[4..].try_into().unwrap())).max().unwrap();
    let last = headers.iter().rposition(|h| !used(h)).unwrap();
    for i in (0..headers.len()).filter(|i| !used(&headers[*i])) {
        seq += 1;
        let mut b = [&b"ZHJ1"[..], &seq.to_le_bytes(), &[0xFF; 4]].concat();
        b.extend(hub_store::crc::crc32c(&b).to_le_bytes());
        if i == last {
            b.extend(record(0x01, &7u32.to_le_bytes()));
        }
        let room = size - b.len() - 8;
        b.extend(record(0x7E, &vec![0; room]));
        flash.erase(i as u32).unwrap();
        flash.write((i * size) as u32, &b).unwrap();
    }
}

/// A store that takes no more writes says so with the way out; a backup
/// can still be made, and a restore is refused before the radio is
/// touched.
#[test]
fn a_store_without_room_since_an_old_release_says_so() {
    let flash = SharedFlash::new();
    let rig = Rig::ezsp(ezsp_sim(true, 0xDD), flash.store());
    let (sid, rx) = session(&rig.app);
    wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
    rig.finish();
    full_since_an_old_release(&mut flash.0.lock().unwrap());

    let rig = Rig::ezsp_fresh(ezsp_sim(true, 0xDD), flash.store());
    let sim = rig.ezsp.clone().unwrap();
    let (sid, rx) = session(&rig.app);
    wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
    let store = ok(&call(&rig.app, sid, &rx, 1, json!({"type": "hub/system"})))["store"].clone();
    assert_eq!((&store["state"], &store["error"]), (&json!("error"), &json!(crate::backend::STORE_READ_ONLY)), "{store}");
    let mut backup = ok(&call(&rig.app, sid, &rx, 2, json!({"type": "network/backup"}))).clone();
    assert_eq!(backup["extended_pan_id"], "dddddddddddddddd", "{backup}");
    backup["extended_pan_id"] = json!("eeeeeeeeeeeeeeee");
    let restore = json!({"type": "network/restore", "backup": backup, "force": true, "confirm": true});
    let r = call(&rig.app, sid, &rx, 3, restore);
    assert_eq!(r["success"], false, "{r}");
    let why = r["error"]["message"].as_str().unwrap();
    assert!(why.contains("nothing was changed") && why.contains(crate::backend::STORE_READ_ONLY) && !why.contains("skip_backup"), "{r}");
    let (up, net) = sim.ncp(|n| (n.config().network_formed, n.config().network.extended_pan_id));
    assert_eq!((up, net), (true, [0xDD; 8]));
    rig.finish();
}

/// EZSP (`NcpNv`): a restore over a network the NCP stores needs `force`,
/// over records of another network `confirm` (they are re-tagged);
/// refused, neither the NCP nor the records change. Confirmed, the records
/// are tagged with the restored network.
#[test]
fn ezsp_restore_over_another_network_needs_force() {
    // The backup of network DD, by a coordinator with the sims' IEEE.
    let src = Rig::ezsp(ezsp_sim(true, 0xDD), Store::volatile());
    let (sid, rx) = session(&src.app);
    wait("owned", || info(&src.app, sid, &rx)["ownership"] == "owned");
    let backup = ok(&call(&src.app, sid, &rx, 1, json!({"type": "network/backup"}))).clone();
    src.finish();

    // The NCP runs network EE, the records are its.
    let flash = SharedFlash::new();
    let rig = Rig::ezsp(ezsp_sim(true, 0xEE), flash.store());
    let sim = rig.ezsp.clone().unwrap();
    let (sid, rx) = session(&rig.app);
    wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
    let r = call(&rig.app, sid, &rx, 2, json!({"type": "network/restore", "backup": backup}));
    assert!(r["error"]["message"].as_str().unwrap().contains("set force "), "{r}");
    // The NCP's network may go, but the records are network EE's: a
    // distinct refusal, its own confirmation.
    let r = call(&rig.app, sid, &rx, 3, json!({"type": "network/restore", "backup": backup, "force": true}));
    assert_eq!(r["error"]["code"], "registry_read_only", "{r}");
    assert!(r["error"]["message"].as_str().unwrap().contains("set confirm "), "{r}");
    assert_eq!(rig.tag().map(|t| t.ext_pan_id), Some([0xEE; 8]));
    assert_eq!(sim.ncp(|n| n.config().network.extended_pan_id), [0xEE; 8]);
    let r = call(&rig.app, sid, &rx, 3, json!({"type": "network/restore", "backup": backup, "force": true, "confirm": true}));
    assert_eq!(ok(&r)["previous_network_backed_up"], true, "{r}");
    assert_eq!(r["result"]["previous_backup"]["ext_pan_id"], "eeeeeeeeeeeeeeee", "the replaced network's backup, summarised");
    wait("the restored network owned", || {
        let i = info(&rig.app, sid, &rx);
        epid_of(&i) == [0xDD; 8] && i["ownership"] == "owned" && i["registry"]["state"] == "owned"
    });
    assert_eq!(rig.tag().map(|t| t.ext_pan_id), Some([0xDD; 8]));
    rig.finish();

    // The NCP lost its network, the records are still network EE's.
    let mut s = flash.store();
    let ee = NetworkIdentity {
        ext_pan_id: [0xEE; 8],
        key_id: None,
        pan_id: 0x1A62,
        channel: 15,
        key_seq: 0,
        coordinator_ieee: [0; 8],
    };
    s.kv_put(OWNER_KEY, OwnerTag::new(BackendKind::Ezsp, Some(ee)).encode().as_bytes()).unwrap();
    drop(s);
    let rig = Rig::ezsp(ezsp_sim(false, 0xEE), flash.store());
    let (sid, rx) = session(&rig.app);
    assert_eq!(info(&rig.app, sid, &rx)["ownership"], "no_network");
    let r = call(&rig.app, sid, &rx, 4, json!({"type": "network/restore", "backup": backup}));
    let why = r["error"]["message"].as_str().unwrap_or_default();
    assert_eq!(r["error"]["code"], "registry_read_only", "{r}");
    assert!(why.contains("re-tags") && why.contains("set confirm ") && !why.contains("force"), "{r}");
    assert_eq!(rig.tag().map(|t| t.ext_pan_id), Some([0xEE; 8]), "the tag kept");
    ok(&call(&rig.app, sid, &rx, 5, json!({"type": "network/restore", "backup": backup, "confirm": true})));
    wait("the restored network owned", || info(&rig.app, sid, &rx)["registry"]["state"] == "owned");
    assert_eq!(rig.tag().map(|t| t.ext_pan_id), Some([0xDD; 8]));
    rig.finish();
}

/// #535: a restore of another network leaves the hub's devices without an
/// address: they stay with their names, but no backup of that network
/// names them. The former network restored, all is as before.
#[test]
fn devices_of_the_former_network_have_no_address_in_the_restored_one() {
    let src = Rig::ezsp(ezsp_sim(true, 0xDD), Store::volatile());
    let (sid, rx) = session(&src.app);
    wait("owned", || info(&src.app, sid, &rx)["ownership"] == "owned");
    let other = ok(&call(&src.app, sid, &rx, 1, json!({"type": "network/backup"}))).clone();
    src.finish();

    let flash = SharedFlash::new();
    let mut rig = Rig::ezsp(ezsp_sim(true, 0xEE), flash.store());
    let answered = Arc::new(Mutex::new(Vec::new()));
    rig.devices(vec![plug()], answered.clone());
    let (sid, rx) = session(&rig.app);
    wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
    rig.link.join(PLUG, PLUG_NWK);
    wait("the plug interviewed", || state(&rig.app, sid, &rx, SWITCH) == json!(false));
    ok(&call(&rig.app, sid, &rx, 1, json!({"type": "devices/update", "device": "zb:5a52530000000001", "name": "Kettle"})));
    let plug = || {
        let d = ok(&call(&rig.app, sid, &rx, 2, json!({"type": "devices/get", "device": "zb:5a52530000000001"}))).clone();
        assert_eq!(d["name"], "Kettle", "{d}");
        d["nwk"].clone()
    };
    let backup = || ok(&call(&rig.app, sid, &rx, 3, json!({"type": "network/backup"}))).clone();
    let named = |b: &J| b["devices"].as_array().unwrap().iter().any(|d| d["ieee_address"] == "5a52530000000001");
    let restore = |b: &J, epid: u8| {
        ok(&call(&rig.app, sid, &rx, 4, json!({"type": "network/restore", "backup": b, "force": true, "confirm": true})));
        wait("the restored network owned", || {
            let i = info(&rig.app, sid, &rx);
            epid_of(&i) == [epid; 8] && i["registry"]["state"] == "owned"
        });
    };
    let on = || call(&rig.app, sid, &rx, 5, json!({"type": "entities/command", "uid": SWITCH, "command": "turn_on"}));
    let mine = backup();
    assert!(named(&mine), "{mine}");

    restore(&other, 0xDD);
    wait("the plug's address forgotten", || plug().is_null());
    assert!(!named(&backup()), "not a device of the restored network");
    let sent = answered.lock().unwrap().len();
    assert_eq!(on()["success"], false);
    assert_eq!(answered.lock().unwrap().len(), sent, "nothing sent to its old address");

    restore(&mine, 0xEE);
    wait("the plug's address back", || plug() == json!(PLUG_NWK));
    assert!(named(&backup()));
    ok(&on());
    wait("On reached the plug", || answered.lock().unwrap()[sent..].iter().any(|r| r.cluster == 0x0006));

    // An older backup of this very network does not name it: it stays.
    let mut old = mine.clone();
    old["devices"] = json!([]);
    restore(&old, 0xEE);
    assert_eq!(plug(), json!(PLUG_NWK));
    assert!(named(&backup()));

    // A reset forms a new network, also under the same ID.
    ok(&call(&rig.app, sid, &rx, 6, json!({"type": "network/reset", "confirm": "RESET", "ext_pan_id": "ee".repeat(8)})));
    assert!(plug().is_null());
    rig.finish();

    // Stored: a restart changes nothing. Then it is heard again.
    let mut rig = Rig::ezsp(ezsp_sim(true, 0xEE), flash.store());
    rig.devices(vec![self::plug()], answered.clone());
    let (sid, rx) = session(&rig.app);
    wait("loaded", || devices_list(&rig.app, sid, &rx).len() == 1);
    let nwk = || ok(&call(&rig.app, sid, &rx, 7, json!({"type": "devices/get", "device": "zb:5a52530000000001"})))["nwk"].clone();
    assert!(nwk().is_null());
    rig.link.join(PLUG, PLUG_NWK);
    wait("the plug's address", || nwk() == json!(PLUG_NWK));
    rig.finish();
}

/// The radio's tables, or the host's records of them, still name devices of
/// the network a restore replaced: its neighbor (a router) and its child.
/// Neither the inventory after the restore, nor one of a later session, nor
/// a restart gives them an address or puts them into a backup.
#[test]
fn a_radio_that_names_devices_of_the_former_network_gives_them_no_address() {
    const CHILD: u64 = 0x5A52_5300_0000_0041;
    const CHILD_NWK: u16 = 0x5A41;
    let child = || {
        SimDevice::new(CHILD, CHILD_NWK, LogicalType::EndDevice, true, 0x1234)
            .endpoint(1, 0x0104, 0x0051, &[0x0000, 0x0003, 0x0006], &[])
            .basic("zigbee-rs", "SIM-CHILD", 1)
            .attr(1, 0x0006, 0x0000, TypedValue::new(ZclType::BOOL, ZclValue::Bool(Some(false))))
    };
    let ids = [(PLUG, PLUG_NWK), (CHILD, CHILD_NWK)];
    let mut found = Vec::new();
    for &kind in ALL {
        let flash = SharedFlash::new();
        let mut rig = match kind {
            Kind::Zrhp => Rig::zrhp_with(flash.store(), true),
            Kind::Ezsp => Rig::ezsp(ezsp_sim(true, 0xDD), flash.store()),
            #[cfg(feature = "znp")]
            Kind::Znp => Rig::znp(znp_sim(true, 0xDD), flash.store()),
        };
        rig.devices(vec![plug(), child()], Arc::new(Mutex::new(Vec::new())));
        let (sid, rx) = session(&rig.app);
        wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
        for (ieee, nwk) in ids {
            rig.link.join(ieee, nwk);
            wait(&format!("{kind:?}: interviewed"), || state(&rig.app, sid, &rx, &format!("zb:{ieee:016x}:1:switch")) == json!(false));
        }
        match kind {
            Kind::Zrhp => {
                let sim = rig.zsim.as_ref().unwrap();
                sim.add_sleepy_child(CHILD.to_le_bytes(), CHILD_NWK);
                sim.with(|s| s.neighbors = Some(vec![(PLUG.to_le_bytes(), PLUG_NWK, 1, 2), (CHILD.to_le_bytes(), CHILD_NWK, 2, 1)]));
            }
            Kind::Ezsp => rig.ezsp.as_ref().unwrap().ncp(|n| {
                let c = n.config_mut();
                c.neighbors = vec![plug_neighbor()];
                c.children = vec![hub_ezsp::ezsp::types::ChildData {
                    eui64: Eui64::from_u64(CHILD),
                    node_type: hub_ezsp::ezsp::types::NodeType::END_DEVICE,
                    id: CHILD_NWK,
                    ..Default::default()
                }];
            }),
            #[cfg(feature = "znp")]
            Kind::Znp => rig.znp.as_ref().unwrap().ncp(|n| n.add_device(CHILD.to_le_bytes(), CHILD_NWK, true, None)),
        }
        let addresses = |rig: &Rig, sid, rx: &Receiver<String>| {
            ids.map(|(i, _)| ok(&call(&rig.app, sid, rx, 2, json!({"type": "devices/get", "device": format!("zb:{i:016x}")})))["nwk"].clone())
        };
        let backup = |rig: &Rig, sid, rx: &Receiver<String>| ok(&call(&rig.app, sid, rx, 3, json!({"type": "network/backup"}))).clone();
        let named = |b: &J| {
            let l = b["devices"].as_array().unwrap();
            ids.map(|(i, _)| l.iter().any(|d| d["ieee_address"] == format!("{i:016x}")))
        };
        // Not only right after: the inventory comes a moment later.
        let mut gone = |rig: &Rig, sid, rx: &Receiver<String>, when: &str| {
            thread::sleep(Duration::from_millis(1500));
            let (nwk, listed) = (addresses(rig, sid, rx), named(&backup(rig, sid, rx)));
            if nwk != [J::Null, J::Null] || listed != [false; 2] {
                found.push(format!("{kind:?} {when}: addresses {nwk:?}, in the backup {listed:?}"));
            }
        };
        let restore = |rig: &Rig, b: &J| {
            ok(&call_long(&rig.app, sid, &rx, 4, json!({"type": "network/restore", "backup": b, "force": true, "confirm": true})));
            wait("owned again", || info(&rig.app, sid, &rx)["registry"]["state"] == "owned");
        };
        let mine = backup(&rig, sid, &rx);
        assert_eq!(named(&mine), [true; 2], "{kind:?}: {mine}");
        let mut other = mine.clone();
        other["extended_pan_id"] = json!("ee".repeat(8));
        other["devices"] = json!([]);
        restore(&rig, &other);
        gone(&rig, sid, &rx, "after the restore");
        rig.power_cycle();
        wait(&format!("{kind:?}: a session again"), || {
            let i = info(&rig.app, sid, &rx);
            i["session"] == "ready" && i["state"] == "up"
        });
        gone(&rig, sid, &rx, "after another session's inventory");
        restore(&rig, &mine);
        assert_eq!(addresses(&rig, sid, &rx), ids.map(|(_, n)| json!(n)), "{kind:?}: back in their own network");
        assert_eq!(named(&backup(&rig, sid, &rx)), [true; 2], "{kind:?}");
        // The plug is in both networks: there it has the backup's address.
        let mut both = other.clone();
        both["devices"] = json!([{"ieee_address": format!("{PLUG:016x}"), "nwk_address": "1a2b", "is_child": false}]);
        restore(&rig, &both);
        thread::sleep(Duration::from_millis(1500));
        assert_eq!(addresses(&rig, sid, &rx), [json!(0x1A2B), J::Null], "{kind:?}: in both networks");
        let listed = backup(&rig, sid, &rx);
        assert_eq!((listed["devices"][0]["nwk_address"].as_str(), listed["devices"].as_array().unwrap().len()), (Some("1a2b"), 1), "{kind:?}: {listed}");
        restore(&rig, &mine);
        restore(&rig, &other);
        // The app starts again on a radio that still names them.
        let rig = match kind {
            Kind::Zrhp => rig.restart_zrhp(),
            Kind::Ezsp => {
                let stick = rig.ezsp.as_ref().unwrap().ncp(|n| n.config().clone());
                rig.finish();
                assert!(!stick.neighbors.is_empty());
                Rig::ezsp_fresh(stick, flash.store())
            }
            // The simulator's memory ends with it.
            #[cfg(feature = "znp")]
            Kind::Znp => rig,
        };
        let (sid, rx) = session(&rig.app);
        wait(&format!("{kind:?}: owned"), || info(&rig.app, sid, &rx)["ownership"] == "owned");
        gone(&rig, sid, &rx, "after a restart");
        rig.finish();
    }
    assert!(found.is_empty(), "{found:#?}");
}

/// The addresses follow the network a retry ends in, not the records' tag,
/// which the failed attempt has changed already.
#[test]
fn zrhp_a_retried_restore_knows_the_addresses() {
    retried_restore(Kind::Zrhp);
}

#[test]
fn ezsp_a_retried_restore_knows_the_addresses() {
    retried_restore(Kind::Ezsp);
}

fn retried_restore(kind: Kind) {
    let mut rig = Rig::new(kind, true);
    rig.devices(vec![plug()], Arc::new(Mutex::new(Vec::new())));
    let (sid, rx) = session(&rig.app);
    wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
    rig.link.join(PLUG, PLUG_NWK);
    wait("the plug interviewed", || state(&rig.app, sid, &rx, SWITCH) == json!(false));
    let mine = ok(&call(&rig.app, sid, &rx, 1, json!({"type": "network/backup"}))).clone();
    let mut other = mine.clone();
    other["extended_pan_id"] = json!("ee".repeat(8));
    other["devices"] = json!([]);
    let nwk = || ok(&call(&rig.app, sid, &rx, 2, json!({"type": "devices/get", "device": "zb:5a52530000000001"})))["nwk"].clone();
    let request = |b: &J| json!({"type": "network/restore", "backup": b, "force": true, "confirm": true, "skip_backup": true});
    let pending = || info(&rig.app, sid, &rx).get("restore_pending").is_some();
    let restore = |b: &J| {
        let mut r = J::Null;
        for _ in 0..20 {
            r = call_long(&rig.app, sid, &rx, 3, request(b));
            if r["success"] == true {
                break;
            }
            thread::sleep(Duration::from_millis(500));
        }
        ok(&r);
        wait("the restored network owned", || info(&rig.app, sid, &rx)["registry"]["state"] == "owned");
        assert!(!pending());
    };
    let fail = |b: &J| {
        if let Some(sim) = &rig.zsim {
            sim.with(|s| s.refusals = vec![(zigbee_zrhp::msg::ids::BKP_RESTORE_COMMIT, zigbee_zrhp::types::Status::Busy)]);
            assert_eq!(call(&rig.app, sid, &rx, 4, request(b))["success"], false);
            sim.with(|s| s.refusals.clear());
        } else {
            // At a command, not after a number of them: the hub's other
            // commands (a device being configured) would count, too.
            let stall = |id| rig.ezsp.as_ref().unwrap().ncp(|n| n.stall(id));
            stall(Some(hub_ezsp::ezsp::command::id::FORM_NETWORK));
            assert_eq!(call_long(&rig.app, sid, &rx, 4, request(b))["success"], false);
            stall(None);
            rig.power_cycle();
            wait("a session again", || info(&rig.app, sid, &rx)["session"] == "ready");
        }
        assert!(pending(), "{kind:?}");
    };
    restore(&mine);
    assert_eq!(nwk(), json!(PLUG_NWK));

    // Failed, then back to the network it had.
    fail(&other);
    restore(&mine);
    assert_eq!(nwk(), json!(PLUG_NWK), "{kind:?}: never in another network");
    // Failed twice, then done.
    fail(&other);
    fail(&other);
    restore(&other);
    assert!(nwk().is_null(), "{kind:?}: another network");
    // And back the same way.
    fail(&mine);
    restore(&mine);
    assert_eq!(nwk(), json!(PLUG_NWK), "{kind:?}: its own again");
    rig.finish();
}

/// EZSP: the network a restore replaces is backed up first; when the
/// records are foreign (closed: the stick's network has another key than
/// theirs) it is not the last backup, but it is kept as the replaced
/// network's (hub-scoped), and the answer only summarises it: no key
/// leaves with it.
#[test]
fn ezsp_restore_over_foreign_records_returns_the_replaced_networks_backup() {
    let src = Rig::ezsp(ezsp_sim(true, 0xDD), Store::volatile());
    let (sid, rx) = session(&src.app);
    wait("owned", || info(&src.app, sid, &rx)["ownership"] == "owned");
    let backup = ok(&call(&src.app, sid, &rx, 1, json!({"type": "network/backup"}))).clone();
    src.finish();

    let mut ee = ezsp_sim(true, 0xEE);
    ee.network_key = [0x5E; 16];
    let rig = Rig::ezsp(ee.clone(), rekeyed(&ee));
    let (sid, rx) = session(&rig.app);
    wait("foreign", || info(&rig.app, sid, &rx)["registry"]["state"] == "foreign");
    let r = call(&rig.app, sid, &rx, 2, json!({"type": "network/restore", "backup": backup, "force": true, "confirm": true}));
    let rep = ok(&r);
    assert_eq!(rep["previous_network_backed_up"], true, "{rep}");
    let prev = &rep["previous_backup"];
    assert_eq!((prev["ext_pan_id"].as_str(), prev["kept"].as_str()), (Some("eeeeeeeeeeeeeeee"), Some("network/backup/replaced")), "{rep}");
    assert_eq!((prev["pan_id"].as_u64(), prev["channel"].as_u64()), (Some(0x1A62), Some(15)), "{rep}");
    no_keys(&r, [0x5E; 16]);
    wait("the restored network owned", || info(&rig.app, sid, &rx)["registry"]["state"] == "owned");
    let last = call(&rig.app, sid, &rx, 3, json!({"type": "network/backup/last"}));
    assert_ne!(ok(&last)["backup"]["extended_pan_id"], "eeeeeeeeeeeeeeee", "the closed records kept nothing of it");
    let kept = call(&rig.app, sid, &rx, 4, json!({"type": "network/backup/replaced", "ext_pan_id": prev["ext_pan_id"]}));
    assert_eq!(ok(&kept)["backup"]["network_key"]["key"], "5e".repeat(16), "kept, whatever the gate");
    rig.finish();
}

/// A store whose records are foreign to `sim`'s network although it comes
/// up: the hub's tag of that network (its EPID, PAN ID, channel, the stick
/// as coordinator) with another network key.
fn rekeyed(sim: &hub_ezsp::sim::SimConfig) -> Store {
    let mut s = Store::volatile();
    s.kv_put(OWNER_KEY, &rekeyed_tag(sim)).unwrap();
    s
}

/// [`rekeyed`]'s tag.
fn rekeyed_tag(sim: &hub_ezsp::sim::SimConfig) -> Vec<u8> {
    let n = &sim.network;
    let id = NetworkIdentity {
        ext_pan_id: n.extended_pan_id,
        key_id: Some(NetworkIdentity::key_id_for(&[0x11; 16])),
        pan_id: n.pan_id,
        channel: n.radio_channel,
        key_seq: 0,
        coordinator_ieee: sim.effective_eui64().0,
    };
    OwnerTag::new(BackendKind::Ezsp, Some(id)).encode().into_bytes()
}

/// No key in an answer: not the network key `key`, nor any `"key"` field.
fn no_keys(frame: &J, key: [u8; 16]) {
    let t = frame.to_string();
    let hex: String = key.iter().map(|b| format!("{b:02x}")).collect();
    assert!(!t.contains(&hex) && !t.contains("\"key\""), "keys in an answer: {t}");
}

/// The network of EE up over foreign, closed records (theirs with another
/// key), and the backup of network DD (the sims' IEEE).
fn foreign_ee(max_tx_power: Option<i8>) -> (Rig, J) {
    let src = Rig::ezsp(ezsp_sim(true, 0xDD), Store::volatile());
    let (sid, rx) = session(&src.app);
    wait("owned", || info(&src.app, sid, &rx)["ownership"] == "owned");
    let backup = ok(&call(&src.app, sid, &rx, 1, json!({"type": "network/backup"}))).clone();
    src.finish();
    let mut ee = ezsp_sim(true, 0xEE);
    ee.network_key = [0x5E; 16];
    ee.max_tx_power = max_tx_power;
    let rig = Rig::ezsp(ee.clone(), rekeyed(&ee));
    (rig, backup)
}

/// A restore or reset that fails after leaving the network (the NCP forms
/// at no TX power) over closed records: the replaced network's backup is in
/// the error frame and kept (`network/backup/replaced`), for another
/// session too.
#[test]
fn ezsp_a_replacement_that_fails_after_the_leave_keeps_the_replaced_network() {
    for what in ["restore", "reset"] {
        let (rig, backup) = foreign_ee(Some(-30));
        let sim = rig.ezsp.clone().unwrap();
        let (sid, rx) = session(&rig.app);
        wait("foreign", || info(&rig.app, sid, &rx)["registry"]["state"] == "foreign");
        let req = if what == "restore" {
            json!({"type": "network/restore", "backup": backup, "force": true, "confirm": true})
        } else {
            json!({"type": "network/reset", "confirm": "RESET", "channel": 15})
        };
        let r = call(&rig.app, sid, &rx, 2, req);
        assert_eq!(r["success"], false, "{what}: {r}");
        assert_eq!(r["previous_backup"]["ext_pan_id"], "eeeeeeeeeeeeeeee", "{what}: summarised in the error frame");
        assert_eq!(r["previous_backup"]["kept"], "network/backup/replaced", "{what}");
        no_keys(&r, [0x5E; 16]);
        assert!(sim.ncp(|n| !n.config().network_formed), "{what}: the network was left");
        let (sid2, rx2) = session(&rig.app);
        let kept = call(&rig.app, sid2, &rx2, 3, json!({"type": "network/backup/replaced"}));
        assert_eq!(ok(&kept)["backup"]["extended_pan_id"], "eeeeeeeeeeeeeeee", "{what}: kept");
        assert_eq!(ok(&kept)["backup"]["network_key"]["key"], "5e".repeat(16), "{what}: kept");
        rig.finish();
    }
}

/// The session that started a restore is gone (a page reload) before the
/// answer: the replaced network's backup is not lost with it.
#[test]
fn ezsp_the_replaced_networks_backup_survives_the_requesting_session() {
    let (rig, backup) = foreign_ee(None);
    let (sid, rx) = session(&rig.app);
    wait("foreign", || info(&rig.app, sid, &rx)["registry"]["state"] == "foreign");
    let req = json!({"id": 2, "type": "network/restore", "backup": backup, "force": true, "confirm": true});
    rig.app.text(sid, req.to_string());
    rig.app.disconnect(sid);
    drop(rx);
    let (sid, rx) = session(&rig.app);
    wait("the restored network owned", || {
        let i = info(&rig.app, sid, &rx);
        i["ext_pan_id"] == "dddddddddddddddd" && i["registry"]["state"] == "owned"
    });
    let kept = call(&rig.app, sid, &rx, 3, json!({"type": "network/backup/replaced"}));
    assert_eq!(ok(&kept)["backup"]["extended_pan_id"], "eeeeeeeeeeeeeeee", "{kept}");
    assert_eq!(ok(&kept)["backup"]["network_key"]["key"], "5e".repeat(16));
    rig.finish();
}

/// Network DD restored over EE (foreign records), then restored again
/// while the NCP runs DD (the retry after a restore that failed late, the
/// NCP back with DD): the half-restored DD is not another network to
/// keep, and EE's kept backup stays.
#[test]
fn ezsp_a_retry_over_the_restored_network_keeps_the_replaced_one() {
    let (rig, backup) = foreign_ee(None);
    let (sid, rx) = session(&rig.app);
    wait("foreign", || info(&rig.app, sid, &rx)["registry"]["state"] == "foreign");
    let first = call(&rig.app, sid, &rx, 2, json!({"type": "network/restore", "backup": backup, "force": true, "confirm": true}));
    assert_eq!(ok(&first)["previous_network_backed_up"], true, "{first}");
    wait("the restored network owned", || info(&rig.app, sid, &rx)["registry"]["state"] == "owned");
    let again = call(&rig.app, sid, &rx, 3, json!({"type": "network/restore", "backup": backup, "force": true}));
    assert_eq!(ok(&again)["previous_backup"]["ext_pan_id"], "dddddddddddddddd", "{again}");
    assert_eq!(ok(&again)["previous_backup"]["kept"], "network/backup/last", "{again}");
    assert_eq!(ok(&again)["previous_network_backed_up"], true, "as the last backup: {again}");
    wait("the restored network owned", || info(&rig.app, sid, &rx)["registry"]["state"] == "owned");
    let kept = call(&rig.app, sid, &rx, 4, json!({"type": "network/backup/replaced"}));
    assert_eq!(ok(&kept)["replaced"], json!(["eeeeeeeeeeeeeeee"]), "{kept}");
    assert_eq!(ok(&kept)["backup"]["network_key"]["key"], "5e".repeat(16));
    rig.finish();
}

/// An automatic backup without the network key (the NCP's key export
/// locked) neither replaces a kept one nor lets the network go: refused,
/// unless `skip_backup`.
#[test]
fn ezsp_an_incomplete_automatic_backup_is_refused() {
    let (rig, backup) = foreign_ee(None);
    let sim = rig.ezsp.clone().unwrap();
    let (sid, rx) = session(&rig.app);
    wait("foreign", || info(&rig.app, sid, &rx)["registry"]["state"] == "foreign");
    ok(&call(&rig.app, sid, &rx, 2, json!({"type": "network/restore", "backup": backup, "force": true, "confirm": true})));
    wait("the restored network owned", || info(&rig.app, sid, &rx)["registry"]["state"] == "owned");
    sim.ncp(|n| n.config_mut().key_exportable = false);
    let reset = json!({"type": "network/reset", "confirm": "RESET", "channel": 15});
    let r = call(&rig.app, sid, &rx, 3, reset.clone());
    assert_eq!(r["error"]["code"], "backup_incomplete", "{r}");
    assert!(sim.ncp(|n| n.config().network_formed && n.config().network.extended_pan_id == [0xDD; 8]), "nothing changed");
    let kept = call(&rig.app, sid, &rx, 4, json!({"type": "network/backup/replaced"}));
    assert_eq!(ok(&kept)["replaced"], json!(["eeeeeeeeeeeeeeee"]), "{kept}");
    assert_eq!(ok(&kept)["backup"]["network_key"]["key"], "5e".repeat(16));
    let mut skip = reset;
    skip["skip_backup"] = json!(true);
    ok(&call(&rig.app, sid, &rx, 5, skip));
    rig.finish();
}

/// Every network a reset replaces keeps its backup, the last
/// REPLACED_KEPT of them, newest first; `ext_pan_id` picks one.
#[test]
fn ezsp_replaced_networks_keep_their_backups() {
    let rig = Rig::ezsp(ezsp_sim(true, 0xEE), Store::volatile());
    let (sid, rx) = session(&rig.app);
    wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
    for (i, e) in ["11", "22", "33", "44"].into_iter().enumerate() {
        let r = call(&rig.app, sid, &rx, 2 + i as u64, json!({"type": "network/reset", "confirm": "RESET", "channel": 15, "ext_pan_id": e.repeat(8)}));
        assert_eq!(ok(&r)["network"]["ext_pan_id"], e.repeat(8), "{r}");
        wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
    }
    let kept = call(&rig.app, sid, &rx, 10, json!({"type": "network/backup/replaced"}));
    assert_eq!(ok(&kept)["replaced"], json!(["3".repeat(16), "2".repeat(16), "1".repeat(16)]), "EE's went first: {kept}");
    assert_eq!(ok(&kept)["backup"]["extended_pan_id"], "3".repeat(16));
    let one = call(&rig.app, sid, &rx, 11, json!({"type": "network/backup/replaced", "ext_pan_id": "1".repeat(16)}));
    assert_eq!(ok(&one)["backup"]["extended_pan_id"], "1".repeat(16), "{one}");
    let gone = call(&rig.app, sid, &rx, 12, json!({"type": "network/backup/replaced", "ext_pan_id": "EE".repeat(8)}));
    assert_eq!(gone["error"]["code"], "not_found", "{gone}");
    rig.finish();
}

/// The NCP runs network DD with another key than the backup of DD
/// (`[0x5E; 16]`), over the hub's own records or foreign ones (closed:
/// theirs with a third key); `key_exportable` as the NCP's.
fn dd_rekeyed(foreign: bool, key_exportable: bool) -> (Rig, J) {
    let src = Rig::ezsp(ezsp_sim(true, 0xDD), Store::volatile());
    let (sid, rx) = session(&src.app);
    wait("owned", || info(&src.app, sid, &rx)["ownership"] == "owned");
    let backup = ok(&call(&src.app, sid, &rx, 1, json!({"type": "network/backup"}))).clone();
    src.finish();
    let mut dd = ezsp_sim(true, 0xDD);
    dd.network_key = [0x5E; 16];
    dd.key_exportable = key_exportable;
    let s = if foreign { rekeyed(&dd) } else { Store::volatile() };
    (Rig::ezsp(dd, s), backup)
}

/// A restore of DD over the NCP's network DD with another key: another
/// network, kept as a replaced one (over closed records, which keep no
/// last backup, and over the hub's own), not skipped as a retry.
#[test]
fn ezsp_the_same_extended_pan_id_with_another_key_is_kept() {
    for foreign in [true, false] {
        let (rig, backup) = dd_rekeyed(foreign, true);
        let (sid, rx) = session(&rig.app);
        let state = if foreign { "foreign" } else { "owned" };
        wait(state, || info(&rig.app, sid, &rx)["registry"]["state"] == state);
        let r = call(&rig.app, sid, &rx, 2, json!({"type": "network/restore", "backup": backup, "force": true, "confirm": true}));
        assert_eq!(ok(&r)["previous_network_backed_up"], true, "{r}");
        wait("the restored network owned", || info(&rig.app, sid, &rx)["registry"]["state"] == "owned");
        let kept = call(&rig.app, sid, &rx, 3, json!({"type": "network/backup/replaced"}));
        assert_eq!(ok(&kept)["replaced"], json!(["d".repeat(16)]), "foreign {foreign}: {kept}");
        assert_eq!(ok(&kept)["backup"]["network_key"]["key"], "5e".repeat(16), "the replaced key");
        rig.finish();
    }
}

/// The same network DD, its key not exportable (closed records cannot
/// arise then: without the key only the EPID decides, and another EPID is
/// held down): the automatic backup is incomplete and refused, also when
/// the backup to restore has the same extended PAN ID.
#[test]
fn ezsp_an_incomplete_backup_of_the_same_extended_pan_id_is_refused() {
    let (rig, backup) = dd_rekeyed(false, false);
    let sim = rig.ezsp.clone().unwrap();
    let (sid, rx) = session(&rig.app);
    wait("owned", || info(&rig.app, sid, &rx)["registry"]["state"] == "owned");
    let r = call(&rig.app, sid, &rx, 2, json!({"type": "network/restore", "backup": backup, "force": true, "confirm": true}));
    assert_eq!(r["error"]["code"], "backup_incomplete", "{r}");
    assert!(sim.ncp(|n| n.config().network_formed && n.config().network_key == [0x5E; 16]), "nothing changed");
    rig.finish();
}

// Migration from Zigbee2MQTT or ZHA, on both backends.
#[path = "tests_import.rs"]
mod import;

mod mute;

/// The plug as the NCP keeps it after its removal: a router neighbor (it
/// ignored its leave, or its entry has not aged out yet); ZRHP: also in the
/// `DEVICE` table, until `TBL_INVALIDATE`.
fn plug_neighbor() -> hub_ezsp::ezsp::NeighborTableEntry {
    hub_ezsp::ezsp::NeighborTableEntry {
        short_id: PLUG_NWK,
        long_id: Eui64::from_u64(PLUG),
        average_lqi: 200,
        ..Default::default()
    }
}

fn ezsp_with_plug() -> hub_ezsp::sim::SimConfig {
    let mut c = ezsp_sim(true, 0xDD);
    c.neighbors = vec![plug_neighbor()];
    c
}

/// The read of a restored device's state is lost with a radio reset: the
/// hub asks again in the new session (a new request; the retry of the lost
/// one, after its timeout, has the old sequence number).
#[test]
fn unknown_states_are_read_again_after_a_radio_reset() {
    let flash = SharedFlash::new();
    let mut rig = Rig::ezsp(ezsp_sim(true, 0xDD), flash.store());
    rig.devices(vec![plug()], Arc::new(Mutex::new(Vec::new())));
    let (sid, rx) = session(&rig.app);
    rig.link.join(PLUG, PLUG_NWK);
    wait("the plug's state", || state(&rig.app, sid, &rx, SWITCH) == json!(false));
    rig.finish();

    // Nobody answers this time.
    let rig = Rig::ezsp(ezsp_sim(true, 0xDD), flash.store());
    let tsns = std::cell::RefCell::new(std::collections::BTreeSet::new());
    let reads = || {
        let read = |r: &ApsRequest| r.profile != 0 && r.cluster == 0x0006 && r.payload.get(2) == Some(&0x00);
        tsns.borrow_mut().extend(rig.link.requests().iter().filter(|r| read(r)).map(|r| r.payload[1]));
        tsns.borrow().len()
    };
    wait("read after the start", || reads() == 1);
    rig.link.reset_ncp();
    wait("read again after the reset", || reads() == 2);
    rig.finish();
}

fn devices_list(app: &App, sid: u64, rx: &Receiver<String>) -> Vec<String> {
    let l = call(app, sid, rx, 80, json!({"type": "devices/list"}));
    ok(&l).as_array().unwrap().iter().map(|d| d["id"].as_str().unwrap().to_string()).collect()
}

/// A removed device stays removed while the NCP's tables still list it:
/// neither a new NCP session nor a hub restart imports it again. The NCP
/// purges what it can (ZRHP: `TBL_INVALIDATE` and the host store's device
/// record, `NWK_REMOVE_DEVICE` with flags bit2, removal through the parent,
/// answered `UNSUPPORTED_COMMAND` as by the zigbee-rs NCP; EZSP: an APS
/// Remove-Device to the router), whether the device confirmed its leave
/// or was removed with `force` (the leave request sent without waiting).
/// It rejoins secured with the network key it holds while joining is
/// closed: asked to leave again, still removed. Paired again (joining
/// open) it is back as any device, and stays after a restart.
#[test]
fn a_removed_device_is_not_imported_again_until_it_joins() {
    for &kind in ALL {
        for force in [true, false] {
            removed_device_stays_removed(kind, force);
        }
    }
}

fn removed_device_stays_removed(kind: Kind, force: bool) {
    use zigbee_zrhp::msg::ids;
    let what = format!("{kind:?} force {force}");
    let flash = SharedFlash::new();
    let plug_id = "zb:5a52530000000001";
    let mut rig = match kind {
        Kind::Zrhp => Rig::zrhp(true),
        Kind::Ezsp => Rig::ezsp(ezsp_sim(true, 0xDD), flash.store()),
        #[cfg(feature = "znp")]
        Kind::Znp => Rig::znp(znp_sim(true, 0xDD), flash.store()),
    };
    let answered = Arc::new(Mutex::new(Vec::new()));
    rig.devices(vec![plug()], answered.clone());
    let (sid, rx) = session(&rig.app);
    rig.link.join(PLUG, PLUG_NWK);
    wait(&format!("{what}: the plug interviewed"), || state(&rig.app, sid, &rx, SWITCH) == json!(false));
    match kind {
        Kind::Zrhp => {
            let ncp = rig.zrhp.as_ref().unwrap();
            assert!(ncp.store_state().devices.contains_key(&PLUG.to_le_bytes()), "{what}: the joined device's record");
            rig.zsim.as_ref().unwrap().with(|s| {
                s.neighbors = Some(vec![(PLUG.to_le_bytes(), PLUG_NWK, 1, 2)]);
                s.table_devices = vec![(PLUG.to_le_bytes(), PLUG_NWK, None)];
                s.unsupported.push(ids::NWK_REMOVE_DEVICE);
            });
        }
        Kind::Ezsp => rig.ezsp.as_ref().unwrap().ncp(|n| n.config_mut().neighbors = vec![plug_neighbor()]),
        // The join put it into the address manager already.
        #[cfg(feature = "znp")]
        Kind::Znp => {}
    }

    ok(&call(&rig.app, sid, &rx, 1, json!({"type": "devices/remove", "device": plug_id, "force": force})));
    assert_eq!(devices_list(&rig.app, sid, &rx), Vec::<String>::new(), "{what}");
    match kind {
        Kind::Zrhp => {
            let (ncp, zsim) = (rig.zrhp.clone().unwrap(), rig.zsim.clone().unwrap());
            wait(&format!("{what}: TBL_INVALIDATE"), || zsim.state().log.iter().any(|(id, _)| *id == ids::TBL_INVALIDATE));
            let invalidated = zsim.state().log.into_iter().find(|(id, _)| *id == ids::TBL_INVALIDATE).unwrap().1;
            assert_eq!(invalidated, [&[5u8, 1][..], &PLUG.to_le_bytes()].concat(), "{what}: DEVICE table, by IEEE");
            let remove = zsim.state().trace.unwrap().into_iter().find(|(id, _)| *id == ids::NWK_REMOVE_DEVICE).unwrap().1;
            assert_eq!(remove, [&PLUG_NWK.to_le_bytes()[..], &PLUG.to_le_bytes(), &[0x04]].concat(), "{what}: through its parent, no rejoin");
            assert!(zsim.state().table_devices.is_empty(), "{what}");
            wait(&format!("{what}: the host store's record"), || !ncp.store_state().devices.contains_key(&PLUG.to_le_bytes()));
        }
        Kind::Ezsp => {
            let sim = rig.ezsp.clone().unwrap();
            wait(&format!("{what}: Remove-Device"), || !sim.ncp(|n| n.removals().is_empty()));
            let eui = Eui64::from_u64(PLUG);
            assert_eq!(sim.ncp(|n| n.removals().to_vec()), [(PLUG_NWK, eui, eui)], "{what}");
        }
        // Its link key goes (its parent is the coordinator: no APS
        // Remove-Device through another router).
        #[cfg(feature = "znp")]
        Kind::Znp => {
            let sim = rig.znp.clone().unwrap();
            wait(&format!("{what}: the link key removed"), || !sim.ncp(|n| n.removals().is_empty()));
            assert_eq!(sim.ncp(|n| n.removals().to_vec()), [(PLUG.to_le_bytes(), 0xFFFF)], "{what}");
        }
    }
    let leave = || answered.lock().unwrap().iter().any(|r| r.profile == 0 && r.cluster == 0x0034);
    wait(&format!("{what}: Mgmt_Leave_req"), leave);
    let kv = rig.kv.clone();
    let stored = move || kv::with(&*kv, |s| s.get(crate::removed::KEY));
    wait(&format!("{what}: remembered"), || stored().is_some());

    // A new NCP session: the NCP lists the plug, the hub does not take it.
    match kind {
        Kind::Zrhp => rig.zsim.as_ref().unwrap().reboot(),
        Kind::Ezsp => rig.ezsp.as_ref().unwrap().ncp(|n| n.spontaneous_reset(hub_ezsp::ResetCode::WATCHDOG)),
        #[cfg(feature = "znp")]
        Kind::Znp => rig.znp.as_ref().unwrap().ncp(|n| n.spontaneous_reset()),
    }
    wait(&format!("{what}: skipped after the NCP reset"), || rig.app.status().removed_skipped >= 1);
    assert_eq!(devices_list(&rig.app, sid, &rx), Vec::<String>::new(), "{what}");

    // A hub restart, the NCP unchanged: still not imported.
    let mut rig = match kind {
        Kind::Zrhp => rig.restart_zrhp(),
        Kind::Ezsp => {
            rig.finish();
            Rig::ezsp(ezsp_with_plug(), flash.store())
        }
        #[cfg(feature = "znp")]
        Kind::Znp => {
            rig.finish();
            Rig::znp(znp_with_plug(), flash.store())
        }
    };
    let (sid, rx) = session(&rig.app);
    wait(&format!("{what}: skipped after the restart"), || rig.app.status().removed_skipped >= 1);
    assert_eq!(devices_list(&rig.app, sid, &rx), Vec::<String>::new(), "{what}");
    assert_eq!(rig.app.status().imported, 0, "{what}");

    // It rejoins (secured, with the network key it holds) while joining is
    // closed: asked to leave again, the coordinator removes it again, it
    // stays removed; a network event says so.
    let answered = Arc::new(Mutex::new(Vec::new()));
    rig.devices(vec![plug()], answered.clone());
    ok(&call(&rig.app, sid, &rx, 7, json!({"type": "subscribe", "topics": ["network"]})));
    rig.link.join_as(PLUG, PLUG_NWK, 1, false);
    let leave = || answered.lock().unwrap().iter().filter(|r| r.profile == 0 && r.cluster == 0x0034).count();
    wait(&format!("{what}: asked to leave again"), || leave() == 1);
    let back = loop {
        let f: J = serde_json::from_str(&rx.recv_timeout(T).unwrap()).unwrap();
        if f["type"] == "event" && f["event"]["topic"] == "removed_device_back" {
            break f["event"].clone();
        }
    };
    // Z-Stack's trust center reports the rejoin as it reports a join; with
    // joining closed the ZNP backend says rejoin.
    assert_eq!((back["device"].as_str(), back["via"].as_str()), (Some(plug_id), Some("rejoin")), "{what}: {back}");
    match kind {
        Kind::Zrhp => {
            let zsim = rig.zsim.clone().unwrap();
            wait(&format!("{what}: purged again"), || zsim.state().log.iter().filter(|(id, _)| *id == ids::TBL_INVALIDATE).count() >= 2);
        }
        Kind::Ezsp => {
            // The NCP of the restarted hub.
            let sim = rig.ezsp.clone().unwrap();
            wait(&format!("{what}: Remove-Device again"), || !sim.ncp(|n| n.removals().is_empty()));
        }
        #[cfg(feature = "znp")]
        Kind::Znp => {
            let sim = rig.znp.clone().unwrap();
            wait(&format!("{what}: the link key removed again"), || !sim.ncp(|n| n.removals().is_empty()));
        }
    }
    // Its announcement too (at most one leave request a minute).
    rig.link.indicate(&plug().ind(0, 0, 0x0013, hub_devices::zdo::device_annce(2, PLUG_NWK, PLUG, 0x8E)));
    thread::sleep(Duration::from_millis(300));
    assert_eq!(devices_list(&rig.app, sid, &rx), Vec::<String>::new(), "{what}: still removed");
    assert_eq!(leave(), 1, "{what}");
    assert!(stored().is_some(), "{what}: still remembered");

    // Paired again (joining open): back, interviewed, and no longer
    // remembered.
    ok(&call(&rig.app, sid, &rx, 8, json!({"type": "network/permit_join", "duration_s": 60})));
    rig.link.join(PLUG, PLUG_NWK);
    wait(&format!("{what}: the plug back"), || state(&rig.app, sid, &rx, SWITCH) == json!(false));
    let kv = rig.kv.clone();
    wait(&format!("{what}: forgotten as removed"), || kv::with(&*kv, |s| s.get(crate::removed::KEY).is_none()));
    crate::tests::stop(&rig.app);

    // Restarted once more: restored as any device.
    let rig = match kind {
        Kind::Zrhp => rig.restart_zrhp(),
        Kind::Ezsp => {
            rig.finish();
            Rig::ezsp(ezsp_with_plug(), flash.store())
        }
        #[cfg(feature = "znp")]
        Kind::Znp => {
            rig.finish();
            Rig::znp(znp_with_plug(), flash.store())
        }
    };
    let (sid, rx) = session(&rig.app);
    wait(&format!("{what}: restored"), || rig.app.status().restored == 1);
    assert_eq!(devices_list(&rig.app, sid, &rx), [plug_id], "{what}");
    rig.finish();
}

/// `devices/remove` waits for the device's answer (ZDO Mgmt_Leave_rsp);
/// without one the device stays, `remove_failed` with the reason, until
/// `force` removes it at once. A device paired again after a forced
/// removal is adopted, not asked to leave: a new join the trust center
/// admitted (also while the host core counts joining closed, e.g. opened
/// on one router), or a secured rejoin while joining is open or just
/// closed.
#[test]
fn removal_waits_for_the_device_and_a_device_paired_again_is_adopted() {
    for &kind in ALL {
        let what = format!("{kind:?}");
        let plug_id = "zb:5a52530000000001";
        let mut rig = Rig::new(kind, true);
        let answered = Arc::new(Mutex::new(Vec::new()));
        let mut p = plug();
        p.zdo_silent.insert(0x0034);
        let devs = Arc::new(Mutex::new(vec![p]));
        rig.devices_shared(devs.clone(), answered.clone());
        let (sid, rx) = session(&rig.app);
        let get = || call(&rig.app, sid, &rx, 2, json!({"type": "devices/get", "device": plug_id}));
        let leaves = || answered.lock().unwrap().iter().filter(|r| r.profile == 0 && r.cluster == 0x0034).count();
        rig.link.join(PLUG, PLUG_NWK);
        wait(&format!("{what}: interviewed"), || state(&rig.app, sid, &rx, SWITCH) == json!(false));

        // No answer within 15 s: kept, the request fails.
        let t = Instant::now();
        rig.app.text(sid, json!({"id": 3, "type": "devices/remove", "device": plug_id}).to_string());
        let r = loop {
            let f: J = serde_json::from_str(&rx.recv_timeout(T * 3).unwrap()).unwrap();
            if f["type"] == "result" && f["id"] == 3 {
                break f;
            }
        };
        assert!(t.elapsed() >= Duration::from_secs(14), "{what}: answered after {:?}", t.elapsed());
        assert_eq!((&r["success"], &r["error"]["code"]), (&json!(false), &json!("remove_failed")), "{what}: {r}");
        let d = ok(&get()).clone();
        assert_eq!((&d["removal"], &d["removal_reason"]), (&json!("remove_failed"), &json!("no_response")), "{what}: {d}");
        let rm = ok(&call(&rig.app, sid, &rx, 4, json!({"type": "devices/remove", "device": plug_id, "force": true}))).clone();
        assert_eq!(rm["status"], "removed", "{what}");
        assert_eq!(get()["error"]["code"], "not_found", "{what}");

        // Paired again with joining closed on the hub: a new join, adopted.
        wait(&format!("{what}: the forced leave request"), || leaves() == 3);
        devs.lock().unwrap()[0].zdo_silent.clear();
        match kind {
            // Z-Stack reports a join and a rejoin alike: the ZNP backend
            // takes this one for a join because it came through the router
            // the backend opened joining on (the hub's own window, which
            // the host core counts, stays closed).
            #[cfg(feature = "znp")]
            Kind::Znp => {
                devs.lock().unwrap().push(repeater());
                rig.link.join(REPEATER, REPEATER_NWK);
                let target = format!("zb:{REPEATER:016x}");
                let listed = || call(&rig.app, sid, &rx, 7, json!({"type": "devices/get", "device": target}))["success"] == true;
                wait(&format!("{what}: the router listed"), listed);
                ok(&call(&rig.app, sid, &rx, 8, json!({"type": "network/permit_join", "duration_s": 60, "target": target})));
                assert_eq!(rig.app.status().permit_join_s, 0, "{what}");
                rig.znp.as_ref().unwrap().ncp(|n| znp_admit(n, PLUG, PLUG_NWK, REPEATER_NWK, false));
            }
            _ => rig.link.join(PLUG, PLUG_NWK),
        }
        wait(&format!("{what}: adopted"), || get()["result"]["interview"] == "complete");
        assert_eq!(leaves(), 3, "{what}: not asked to leave");

        // Removed again (it answers now), then joining opens and closes: a
        // secured rejoin just after is still a pairing.
        let rm = ok(&call(&rig.app, sid, &rx, 5, json!({"type": "devices/remove", "device": plug_id}))).clone();
        assert_eq!(rm["status"], "removed", "{what}");
        ok(&call(&rig.app, sid, &rx, 6, json!({"type": "network/permit_join", "duration_s": 1})));
        wait(&format!("{what}: joining closed"), || rig.app.status().permit_join_s == 0);
        thread::sleep(Duration::from_millis(1_200));
        let n = leaves();
        rig.link.join_as(PLUG, PLUG_NWK, 1, false);
        wait(&format!("{what}: adopted after a rejoin"), || get()["success"] == true);
        thread::sleep(Duration::from_millis(300));
        assert_eq!(leaves(), n, "{what}: not asked to leave");
        rig.finish();
    }
}

/// With the zigbee-rs NCP the interview of a new device starts when the
/// NCP reports it authorized (`EVT_DEVICE_AUTHORIZED`, NCP 0.1.5 at its
/// first announcement), not at its join.
#[test]
fn zrhp_a_new_device_is_interviewed_once_the_ncp_authorizes_it() {
    use zigbee_zrhp::msg::network::EvtDeviceAuthorized;
    let mut rig = Rig::zrhp(true);
    let zsim = rig.zsim.clone().unwrap();
    zsim.with(|s| s.authorize = false);
    let answered = Arc::new(Mutex::new(Vec::new()));
    rig.devices(vec![plug()], answered.clone());
    let (sid, rx) = session(&rig.app);
    let joined = Instant::now();
    rig.link.join(PLUG, PLUG_NWK);
    wait("listed", || call(&rig.app, sid, &rx, 2, json!({"type": "devices/get", "device": "zb:5a52530000000001"}))["success"] == true);
    thread::sleep(Duration::from_millis(1_500));
    assert!(answered.lock().unwrap().is_empty(), "nothing sent before the authorization");
    let ev = EvtDeviceAuthorized { nwk: PLUG_NWK, ieee: zigbee_zrhp::types::Ieee::from_u64(PLUG), result: 0, link_key_type: 0 };
    zsim.inject_event(zigbee_zrhp::msg::ids::EVT_DEVICE_AUTHORIZED, hub_ncp::driver::encode_body(&ev).unwrap());
    // The hub's fallback starts the interview 5 s after it took the join,
    // which came after `joined`: a request before then is the
    // authorization's, however long each step took.
    wait("the interview's first request", || !answered.lock().unwrap().is_empty());
    assert!(joined.elapsed() < Duration::from_secs(5), "at the authorization, not at the fallback: {:?}", joined.elapsed());
    wait("interviewed", || state(&rig.app, sid, &rx, SWITCH) == json!(false));
    rig.finish();
}

// ---- the Dongle-M's NCP replaced: backend probes and the switch ----

/// A byte port shared by the probes (and, between them, a simulated NCP's
/// line): the EZSP probe's transport, the ZRHP probe's halves.
struct Line2<R, W>(Arc<Mutex<R>>, Arc<Mutex<W>>);

impl<R, W> Clone for Line2<R, W> {
    fn clone(&self) -> Self {
        Line2(self.0.clone(), self.1.clone())
    }
}

trait ReadBytes: Send {
    fn read_bytes(&mut self, buf: &mut [u8], timeout: Duration) -> std::io::Result<usize>;
}
trait WriteBytes: Send {
    fn write_bytes(&mut self, data: &[u8]) -> std::io::Result<()>;
}

impl ReadBytes for hub_ncp::transport::pipe::Rx {
    fn read_bytes(&mut self, buf: &mut [u8], timeout: Duration) -> std::io::Result<usize> {
        hub_ncp::transport::PortRx::read(self, buf, timeout)
    }
}
impl WriteBytes for hub_ncp::transport::pipe::Tx {
    fn write_bytes(&mut self, data: &[u8]) -> std::io::Result<()> {
        hub_ncp::transport::PortTx::write_all(self, data)
    }
}
impl WriteBytes for Arc<Mutex<hub_ezsp::sim::SimTransport>> {
    fn write_bytes(&mut self, data: &[u8]) -> std::io::Result<()> {
        hub_ezsp::Transport::write_all(&mut *self.lock().unwrap(), data)
    }
}
impl ReadBytes for Arc<Mutex<hub_ezsp::sim::SimTransport>> {
    fn read_bytes(&mut self, buf: &mut [u8], timeout: Duration) -> std::io::Result<usize> {
        // Short slices: the writer gets the transport between them.
        let t0 = Instant::now();
        loop {
            let n = hub_ezsp::Transport::read(&mut *self.lock().unwrap(), buf, Duration::from_millis(5))?;
            if n > 0 || t0.elapsed() >= timeout {
                return Ok(n);
            }
            thread::sleep(Duration::from_millis(1));
        }
    }
}

impl<R: ReadBytes, W: WriteBytes> hub_ncp::transport::PortRx for Line2<R, W> {
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> std::io::Result<usize> {
        self.0.lock().unwrap().read_bytes(buf, timeout)
    }
}
impl<R: ReadBytes, W: WriteBytes> hub_ncp::transport::PortTx for Line2<R, W> {
    fn write_all(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.1.lock().unwrap().write_bytes(data)
    }
    fn set_line(&mut self, _: hub_ncp::transport::Line) -> std::io::Result<()> {
        Ok(())
    }
}
impl<R: ReadBytes, W: WriteBytes> hub_ezsp::Transport for Line2<R, W> {
    fn write_all(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.1.lock().unwrap().write_bytes(data)
    }
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> std::io::Result<usize> {
        self.0.lock().unwrap().read_bytes(buf, timeout)
    }
}

#[cfg(feature = "znp")]
impl<R: ReadBytes, W: WriteBytes> hub_znp::Transport for Line2<R, W> {
    fn write_all(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.1.lock().unwrap().write_bytes(data)
    }
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> std::io::Result<usize> {
        self.0.lock().unwrap().read_bytes(buf, timeout)
    }
}
#[cfg(feature = "znp")]
impl WriteBytes for Arc<Mutex<hub_znp::sim::SimTransport>> {
    fn write_bytes(&mut self, data: &[u8]) -> std::io::Result<()> {
        hub_znp::Transport::write_all(&mut *self.lock().unwrap(), data)
    }
}
#[cfg(feature = "znp")]
impl ReadBytes for Arc<Mutex<hub_znp::sim::SimTransport>> {
    fn read_bytes(&mut self, buf: &mut [u8], timeout: Duration) -> std::io::Result<usize> {
        let t0 = Instant::now();
        loop {
            let n = hub_znp::Transport::read(&mut *self.lock().unwrap(), buf, Duration::from_millis(5))?;
            if n > 0 || t0.elapsed() >= timeout {
                return Ok(n);
            }
            thread::sleep(Duration::from_millis(1));
        }
    }
}

fn quick() -> crate::backend::select::ProbeTimes {
    crate::backend::select::ProbeTimes {
        ezsp_rstack_ms: 600,
        ezsp_reset_retries: 0,
        zrhp_per_line: Duration::from_millis(1500),
        ..Default::default()
    }
}

/// Each probe finds its own simulated NCP, and a probe of the other
/// protocol first leaves it as it was: the ZRHP NCP gets no request but
/// the session's own, the EmberZNet NCP keeps its network and answers the
/// EZSP probe after the ZRHP one.
#[test]
fn backend_probes_find_their_ncp_and_leave_the_other_unchanged() {
    use crate::backend::select::{Found, probe_ezsp, probe_zrhp};
    let lines = vec![hub_ncp::transport::Line::BR_FALLBACK, hub_ncp::transport::Line::BR_DEFAULT];

    // The zigbee-rs NCP.
    let (host, ncp_end) = hub_ncp::transport::pipe::pair();
    let zsim = hub_ncp::sim::SimNcp::start(ncp_end);
    let (rx, tx) = host.split();
    let port = Line2(Arc::new(Mutex::new(rx)), Arc::new(Mutex::new(tx)));
    let e = probe_ezsp(port.clone(), hub_ezsp::SystemClock::default(), quick()).unwrap_err();
    assert!(e.contains("no EZSP answer"), "{e}");
    let found = probe_zrhp(port.clone(), port.clone(), lines.clone(), 0x5EED_0001, quick()).unwrap();
    let Found::Zrhp { fw, build_id, ieee, .. } = &found else { panic!("{found:?}") };
    assert_eq!((fw.as_str(), *build_id), ("sim-ncp 0.1.0", [0x51; 8]));
    assert_eq!(*ieee, Some([0x5A, 0x51, 0, 0, 0, 0, 1, 2]));
    let asked: Vec<u16> = zsim.with(|s| s.log.iter().map(|(id, _)| *id).collect());
    assert!(asked.iter().all(|id| *id < 0x0100), "SYSTEM requests only: {asked:04X?}");
    // Asked again (the backend's session later): it answers as before.
    assert_eq!(probe_zrhp(port.clone(), port, lines.clone(), 0x5EED_0002, quick()).unwrap(), found);
    zsim.stop();

    // SONOFF's EmberZNet NCP.
    let (sim, transport, clock) = hub_ezsp::sim::Sim::new(ezsp_sim(true, 0xDD), hub_ezsp::sim::Faults::none());
    sim.set_pace(Some(1));
    let shared = Arc::new(Mutex::new(transport));
    let port = Line2(Arc::new(Mutex::new(shared.clone())), Arc::new(Mutex::new(shared)));
    assert_eq!(probe_zrhp(port.clone(), port.clone(), lines, 0x5EED_0003, quick()).unwrap_err(), "no ZRHP session");
    let found = probe_ezsp(port, clock, quick()).unwrap();
    let Found::Ezsp { version, eui64 } = &found else { panic!("{found:?}") };
    assert!(version.starts_with("EZSP 13"), "{version}");
    assert_eq!(*eui64, Some(0x000B_57FF_FE12_3456u64.to_le_bytes()));
    assert!(sim.ncp(|n| n.config().network_formed && n.config().network.extended_pan_id == [0xDD; 8]), "the network kept");
}

/// `auto` on a host that asks for TI radios too (the Linux daemon): on
/// each of the three simulated NCPs every probe runs in `auto`'s order
/// (EZSP, ZRHP, Z-Stack) until one answers, and the right backend is
/// picked; the probes of the other protocols changed nothing there. A
/// Z-Stack stick keeps its network and is neither reset nor written to
/// (pings, `SYS_VERSION`, `SYS_GET_EXTADDR` only, the skip byte aside); the
/// EmberZNet NCP and the zigbee-rs NCP answer as before after the ZNP
/// probe.
#[cfg(feature = "znp")]
#[test]
fn auto_picks_each_ncp_and_the_other_probes_leave_it_unchanged() {
    use crate::backend::select::{Found, Probe, Prober, Setting, detect, probe_ezsp, probe_zrhp, probe_znp};
    struct Probes<P> {
        port: P,
        line: hub_ncp::transport::Line,
    }
    impl<P> Prober for Probes<P>
    where
        P: hub_ezsp::Transport + hub_znp::Transport + hub_ncp::transport::PortRx + hub_ncp::transport::PortTx + Clone + 'static,
    {
        fn probe(&mut self, p: Probe) -> Result<Found, String> {
            match p {
                Probe::Ezsp => probe_ezsp(self.port.clone(), hub_ezsp::SystemClock::default(), quick()),
                Probe::Zrhp => probe_zrhp(self.port.clone(), self.port.clone(), vec![self.line], 0x5EED_0030, quick()),
                Probe::Znp => probe_znp(self.port.clone(), hub_znp::SystemClock::default(), quick()),
                Probe::Bootloader => Err("not asked".into()),
            }
        }
        fn reset_to_app(&mut self) {}
        fn znp(&self) -> bool {
            true
        }
    }
    let asked = |d: &crate::backend::select::Detection| d.tried.iter().map(|(p, _)| *p).collect::<Vec<_>>();

    // A TI Z-Stack stick: EZSP and ZRHP asked first, then Z-Stack.
    let (sim, transport, _clock) = hub_znp::sim::Sim::new(znp_sim(true, 0xDD));
    sim.set_pace(Some(1));
    let shared = Arc::new(Mutex::new(transport));
    let port = Line2(Arc::new(Mutex::new(shared.clone())), Arc::new(Mutex::new(shared)));
    let nv = sim.ncp(|n| n.osal(hub_znp::types::nv::NIB).cloned());
    let d = detect(Setting::Auto, None, false, &mut Probes { port: port.clone(), line: hub_ncp::transport::Line::BR_DEFAULT });
    assert_eq!((d.backend, asked(&d)), (BackendKind::Znp, vec![Probe::Ezsp, Probe::Zrhp, Probe::Znp]));
    let Some(Found::Znp { product: 1, revision: Some(20250321), ieee: Some(ieee), .. }) = d.found else { panic!("{:?}", d.found) };
    assert_eq!(ieee, [0xD4, 0xC3, 0xB2, 0xA1, 0x00, 0x4B, 0x12, 0x00]);
    sim.ncp(|n| {
        assert_eq!((n.resets(), n.formed(), n.osal(hub_znp::types::nv::NIB).cloned()), (0, true, nv), "not reset, NV as it was");
        let ids: Vec<(u8, u8)> = n.requests().to_vec();
        assert!(ids.iter().all(|r| [(1, 0x01), (1, 0x02), (1, 0x04)].contains(r)), "reads only: {ids:02X?}");
    });

    // SONOFF's EmberZNet NCP: found first; asked by Z-Stack before (its
    // hint), it still answers EZSP and keeps its network.
    let (sim, transport, _clock) = hub_ezsp::sim::Sim::new(ezsp_sim(true, 0xDD), hub_ezsp::sim::Faults::none());
    sim.set_pace(Some(1));
    let shared = Arc::new(Mutex::new(transport));
    let port = Line2(Arc::new(Mutex::new(shared.clone())), Arc::new(Mutex::new(shared)));
    let mut probes = Probes { port, line: hub_ncp::transport::Line::BR_DEFAULT };
    let d = detect(Setting::Auto, Some(BackendKind::Znp), false, &mut probes);
    assert_eq!((d.backend, asked(&d)), (BackendKind::Ezsp, vec![Probe::Znp, Probe::Ezsp]));
    assert!(d.tried[0].1.as_deref().is_some_and(|e| e.contains("SYS_PING")), "{:?}", d.tried);
    assert!(sim.ncp(|n| n.config().network_formed && n.config().network.extended_pan_id == [0xDD; 8]), "the network kept");

    // The zigbee-rs NCP: the same, with SYSTEM requests only.
    let (host, ncp_end) = hub_ncp::transport::pipe::pair();
    let zsim = hub_ncp::sim::SimNcp::start(ncp_end);
    let (rx, tx) = host.split();
    let port = Line2(Arc::new(Mutex::new(rx)), Arc::new(Mutex::new(tx)));
    let mut probes = Probes { port, line: hub_ncp::transport::Line::BR_DEFAULT };
    let d = detect(Setting::Auto, Some(BackendKind::Znp), false, &mut probes);
    assert_eq!((d.backend, asked(&d)), (BackendKind::Zrhp, vec![Probe::Znp, Probe::Ezsp, Probe::Zrhp]));
    let asked: Vec<u16> = zsim.with(|s| s.log.iter().map(|(id, _)| *id).collect());
    assert!(asked.iter().all(|id| *id < 0x0100), "SYSTEM requests only: {asked:04X?}");
    zsim.stop();
}

/// `auto` over TCP (`radio::probe`, `hub/radio/set`): an EmberZNet NCP
/// behind a serial-over-TCP bridge answers the EZSP probe (its own named
/// thread, the result back through a slot) after the ZRHP one found
/// nothing, and keeps its network; one connection for both probes.
#[cfg(feature = "remote-radio")]
#[test]
fn the_radio_probe_finds_an_ezsp_ncp_behind_a_bridge() {
    use crate::backend::select::Found;
    let (sim, transport, _clock) = hub_ezsp::sim::Sim::new(ezsp_sim(true, 0xDD), hub_ezsp::sim::Faults::none());
    sim.set_pace(Some(1));
    let bridge = hub_link::bridge::Bridge::start(hub_link::bridge::EzspSim(transport));
    let found = crate::radio::probe(&bridge.addr(), None, 0x5EED_0004, Duration::from_secs(2)).unwrap();
    let Found::Ezsp { version, eui64 } = &found else { panic!("{found:?}") };
    assert!(version.starts_with("EZSP 13"), "{version}");
    assert_eq!(*eui64, Some(0x000B_57FF_FE12_3456u64.to_le_bytes()));
    assert!(sim.ncp(|n| n.config().network_formed && n.config().network.extended_pan_id == [0xDD; 8]), "the network kept");
    assert_eq!(bridge.clients(), 1);
}

/// A ZRHP frame with an `FE` in it leaves Z-Stack's MT receiver taking
/// the next LEN + 3 bytes as one frame (no search inside it): the ZNP
/// probe's 256 skip bytes end that frame, and the pings after them are
/// answered.
#[cfg(feature = "znp")]
#[test]
fn the_znp_probe_ends_a_frame_another_probe_left_open() {
    use crate::backend::select::{Found, probe_znp};
    let (sim, mut transport, clock) = hub_znp::sim::Sim::new(znp_sim(true, 0xDD));
    hub_znp::Transport::write_all(&mut transport, &[0x00, 0xFE, 0xFF, 0x42, 0x07]).unwrap();
    let found = probe_znp(transport, clock, quick()).unwrap();
    assert!(matches!(found, Found::Znp { product: 1, .. }), "{found:?}");
    assert_eq!(sim.ncp(|n| n.resets()), 0);
}

/// `auto` over TCP with the ZNP backend built in: a TI Z-Stack stick
/// behind a bridge (an SLZB-06 with Z-Stack firmware) answers the Z-Stack
/// probe after ZRHP and EZSP found nothing, is not reset and keeps its
/// network; one connection for all three.
#[cfg(all(feature = "remote-radio", feature = "znp"))]
#[test]
fn the_radio_probe_finds_a_znp_ncp_behind_a_bridge() {
    use crate::backend::select::Found;
    let (sim, transport, _clock) = hub_znp::sim::Sim::new(znp_sim(true, 0xDD));
    sim.set_pace(Some(1));
    let bridge = hub_link::bridge::Bridge::start(hub_link::bridge::ZnpSim(transport));
    let found = crate::radio::probe(&bridge.addr(), None, 0x5EED_0005, Duration::from_secs(2)).unwrap();
    let Found::Znp { product: 1, ieee: Some(ieee), .. } = &found else { panic!("{found:?}") };
    assert_eq!(*ieee, [0xD4, 0xC3, 0xB2, 0xA1, 0x00, 0x4B, 0x12, 0x00]);
    assert_eq!(found.backend(), Some(BackendKind::Znp));
    assert!(sim.ncp(|n| n.resets() == 0 && n.formed()), "not reset, the network kept");
    assert_eq!(bridge.clients(), 1);
    assert!(crate::radio::remote_backends().contains(&BackendKind::Znp));
}

/// ZNP over TCP: while the link is down another host (Zigbee2MQTT on the
/// same bridge) forms another network on the stick and registers its own
/// endpoint 1. After the reconnect the hub does not take that network for
/// its session's: the records are foreign (read-only, no device traffic)
/// and the ownership tag keeps the hub's network.
#[cfg(all(feature = "remote-radio", feature = "znp"))]
#[test]
fn znp_over_tcp_a_network_another_host_formed_meanwhile_is_foreign() {
    let (sim, transport, _clock) = hub_znp::sim::Sim::new(znp_sim(true, 0xDD));
    sim.set_pace(Some(1));
    let bridge = hub_link::bridge::Bridge::start(hub_link::bridge::ZnpSim(transport));
    let link = hub_link::TcpLink::start(hub_link::TcpConfig {
        retry_min: Duration::from_millis(50),
        retry_max: Duration::from_millis(250),
        ..hub_link::TcpConfig::new(bridge.addr())
    })
    .unwrap();
    let report = Arc::new(Mutex::new(hub_znp::coord::LinkReport::default()));
    hub_link::znp::attach(&link, &report);
    let opts = hub_znp::coord::ZnpOptions { retry_min: Duration::from_millis(200), link: Some(report.clone()), remote: Some(Arc::new(link.clone())), ..Default::default() };
    let backend = Backend::znp(link.port(), hub_znp::SystemClock::default(), opts, Store::volatile()).remote(link.clone());
    let mut rig = Rig::start(backend, Arc::new(Znp { sim: sim.clone(), seen: Mutex::new(0) }), None);
    rig.znp = Some(sim.clone());
    let rule = json!({"type": "automations/create", "rule": {"id": "r1", "triggers": [], "actions": [{"type": "notify", "message": "x"}]}});
    let (sid, rx) = session(&rig.app);
    wait("owned", || info(&rig.app, sid, &rx)["registry"]["state"] == "owned");
    ok(&call(&rig.app, sid, &rx, 1, rule.clone()));

    bridge.outage(Duration::from_secs(1));
    wait("the drop", || link.status().state == hub_link::LinkState::Disconnected);
    let other = hub_znp::sim::SimNetwork { pan_id: 0x2B2B, ext_pan_id: [0xEE; 8], channel: 20, channel_mask: 1 << 20, key: [0x77; 16], ..Default::default() };
    sim.ncp(|n| n.another_host_runs(other, 1));
    wait("foreign", || info(&rig.app, sid, &rx)["registry"]["state"] == "foreign");
    let i = info(&rig.app, sid, &rx);
    assert_eq!((&i["ownership"], &i["registry"]["why"]), (&json!("mismatch"), &json!("another extended PAN ID")), "{i}");
    assert_eq!(report.lock().unwrap().sessions, 2, "a new session");
    let refused = call(&rig.app, sid, &rx, 2, rule.clone());
    assert_eq!(refused["error"]["code"], "registry_read_only", "{refused}");
    let pj = call(&rig.app, sid, &rx, 3, json!({"type": "network/permit_join", "duration_s": 30}));
    assert_eq!(pj["success"], false, "device traffic is held: {pj}");
    assert_eq!(rig.tag().map(|t| t.ext_pan_id), Some([0xDD; 8]), "the tag kept");
    assert!(sim.ncp(|n| n.formed() && n.network() == other), "the other network left as it is");
    rig.finish();
    link.shutdown();
}

/// The SONOFF Dongle-M's MG24 gets the zigbee-rs NCP (EZSP → ZRHP): the
/// backup kept before the flash (`network/backup` with `keep`) survives
/// the backend change (hub-scoped), the new backend finds the records
/// another backend's (foreign), the kept network goes onto the empty NCP
/// under the same coordinator IEEE (the same chip), and the device works
/// on without pairing again, name and all.
#[test]
fn the_network_and_its_devices_move_from_the_ezsp_ncp_to_the_zrhp_ncp() {
    use crate::backend::select::{AfterSwitch, after_switch};
    // The ZRHP simulator's IEEE: the chip's own EUI-64 under both firmwares.
    const CHIP_EUI64: [u8; 8] = [0x5A, 0x51, 0, 0, 0, 0, 1, 2];
    let flash = SharedFlash::new();
    let mut c = ezsp_sim(true, 0xDD);
    c.eui64 = Eui64(CHIP_EUI64);
    c.nwk_frame_counter = 70_000;
    // As the hub forms an EmberZNet network without a TX power set.
    c.network.radio_tx_power = 0;
    let mut rig = Rig::ezsp(c, flash.store());
    rig.devices(vec![plug()], Arc::new(Mutex::new(Vec::new())));
    let (sid, rx) = session(&rig.app);
    wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
    rig.link.join(PLUG, PLUG_NWK);
    wait("the plug interviewed", || state(&rig.app, sid, &rx, SWITCH) == json!(false));
    ok(&call(&rig.app, sid, &rx, 1, json!({"type": "devices/update", "device": "zb:5a52530000000001", "name": "Kettle"})));
    let r = call(&rig.app, sid, &rx, 2, json!({"type": "network/backup", "keep": true, "keys": false}));
    assert!(r["error"]["message"].as_str().unwrap().contains("keys true"), "{r}");
    let backup = ok(&call(&rig.app, sid, &rx, 3, json!({"type": "network/backup", "keep": true}))).clone();
    assert_eq!(backup["coordinator_ieee"], "020100000000515a");
    rig.finish();

    // The new firmware: the same store, an NCP without a network.
    let mut rig = Rig::zrhp_with(flash.store(), false);
    let answered = Arc::new(Mutex::new(Vec::new()));
    rig.devices(vec![plug()], answered.clone());
    let (sid, rx) = session(&rig.app);
    let i = info(&rig.app, sid, &rx);
    assert_eq!((&i["state"], &i["registry"]["state"], &i["registry"]["backend"]), (&json!("none"), &json!("foreign"), &json!("ezsp")), "{i}");
    let kept = ok(&call(&rig.app, sid, &rx, 4, json!({"type": "network/backup/replaced", "ext_pan_id": "dddddddddddddddd"})))["backup"].clone();
    assert_eq!(kept, backup, "kept through the backend change");
    assert_eq!(after_switch(&i, &kept), AfterSwitch::Restore);
    let r = call(&rig.app, sid, &rx, 5, json!({"type": "network/restore", "backup": kept, "confirm": true}));
    let rep = ok(&r);
    assert!(rep["nwk_fc_start"].as_u64().unwrap() >= 80_000, "the backup's counter plus the margin: {rep}");
    // EmberZNet's hashed link key root goes to the zigbee-rs NCP, which
    // derives the devices' link keys from it as EmberZNet did.
    let root = backup["stack_specific"]["ezsp"]["hashed_tclk"].as_str().unwrap().to_string();
    let stream = rig.zsim.as_ref().unwrap().with(|s| s.restored.clone()).unwrap();
    let roots: Vec<String> = zigbee_zrhp::records::RawRecords::new(&stream)
        .flatten()
        .filter_map(|(_, tlv)| match zigbee_zrhp::codec::Reader::new(tlv).read() {
            Ok(zigbee_zrhp::records::Record::EzspHashedTclk(k)) => Some(k.iter().map(|b| format!("{b:02x}")).collect()),
            _ => None,
        })
        .collect();
    assert_eq!(roots, [root], "the root record restored");
    // No TX power was set: the EmberZNet network's 0 dBm is not applied,
    // the zigbee-rs NCP keeps its own (0x7F), and none is set afterwards.
    assert_eq!(backup["metadata"]["internal"]["tx_power"], 0);
    assert_eq!(restored_tx_power(&rig), [0x7F]);
    assert_eq!(rig.zrhp.as_ref().unwrap().stored_tx_power(), None);
    wait("the restored network owned", || {
        let i = info(&rig.app, sid, &rx);
        i["ownership"] == "owned" && i["registry"]["state"] == "owned" && i["ext_pan_id"] == "dddddddddddddddd"
    });
    assert_eq!(after_switch(&info(&rig.app, sid, &rx), &kept), AfterSwitch::Done);
    wait("the registry loaded", || devices_list(&rig.app, sid, &rx).len() == 1);
    let dev = ok(&call(&rig.app, sid, &rx, 6, json!({"type": "devices/get", "device": "zb:5a52530000000001"}))).clone();
    assert_eq!((&dev["name"], &dev["interview"]), (&json!("Kettle"), &json!("complete")), "{dev}");
    ok(&call(&rig.app, sid, &rx, 7, json!({"type": "entities/command", "uid": SWITCH, "command": "turn_on"})));
    wait("On reached the plug through the ZRHP NCP", || {
        answered.lock().unwrap().iter().any(|r| r.cluster == 0x0006 && r.payload.get(2) == Some(&0x01))
    });
    rig.finish();
}

/// Issue #376: a sleepy sensor polls the EmberZNet NCP, whose child table
/// lacks it (as SONOFF's EmberZNet 9.1.0 exported one): after a hub
/// restart the NCP knows it only by its link key, without a short address.
/// The backup kept before the switch to the zigbee-rs NCP takes its address
/// from the registry and, with no router in the network, makes it the
/// coordinator's child; the zigbee-rs NCP then serves its polls, and an
/// Identify queued for it goes out at its next poll.
#[test]
fn a_sleepy_child_the_ezsp_ncp_did_not_list_keeps_polling_after_the_switch_to_zrhp() {
    let (rig, sid, rx, zsim, answered) = sleepy_child_switched_to_zrhp();
    answered.lock().unwrap().clear();
    let c = call(&rig.app, sid, &rx, 4, json!({"type": "entities/command", "uid": format!("{SLEEPY_SENSOR_ID}:1:identify"), "command": "press"}));
    assert_eq!(ok(&c)["status"], "queued", "{c}");
    thread::sleep(Duration::from_millis(300));
    assert!(!answered.lock().unwrap().iter().any(identify_to_sensor), "queued while it sleeps");
    // At each poll the hub releases what waits for the sensor, one frame
    // at a time (the next once the NCP confirmed the one before: at the
    // next poll). The hub's read of the restored devices' unknown states,
    // made once the restore loaded them, may have queued its temperature
    // before the Identify: then the Identify goes out at the poll after.
    let to_sensor = || answered.lock().unwrap().iter().filter(|r| r.dst == ApsDst::Nwk(SLEEPY_SENSOR_NWK)).count();
    for poll in 1..=2 {
        zsim.child_poll(SLEEPY_SENSOR_NWK);
        // The poll's frame went to the NCP, which holds it for the next one.
        wait(&format!("a frame released at poll {poll}"), || {
            to_sensor() >= poll && zsim.with(|s| s.indirect.iter().any(|f| f.0 == SLEEPY_SENSOR_NWK))
        });
        if answered.lock().unwrap().iter().any(identify_to_sensor) {
            break;
        }
    }
    let sent: Vec<_> = answered.lock().unwrap().iter().map(|r| (r.cluster, r.payload.clone())).collect();
    assert!(answered.lock().unwrap().iter().any(identify_to_sensor), "Identify delivered at its poll (or the next): {sent:x?}");
    rig.finish();
}

/// After the switch to the zigbee-rs NCP the hub starts on records it
/// cannot open yet (the empty NCP runs no network); the restore of the
/// network kept before the switch opens and loads them once the hub has
/// read the (then none) restored devices' unknown states. The restored
/// sleepy sensor's temperature is read all the same, at its next poll, as
/// after a restart.
#[test]
fn the_restored_states_are_read_after_the_switch_to_zrhp() {
    let (rig, _sid, _rx, zsim, answered) = sleepy_child_switched_to_zrhp();
    answered.lock().unwrap().clear();
    let read = |r: &ApsRequest| {
        r.dst == ApsDst::Nwk(SLEEPY_SENSOR_NWK) && r.cluster == 0x0402 && r.payload.get(2) == Some(&0x00)
    };
    wait("its temperature read at a poll", || {
        zsim.child_poll(SLEEPY_SENSOR_NWK);
        answered.lock().unwrap().iter().any(read)
    });
    rig.finish();
}

/// [`a_sleepy_child_the_ezsp_ncp_did_not_list_keeps_polling_after_the_switch_to_zrhp`]
/// up to the switch: the sleepy sensor, interviewed on EZSP, restored onto
/// the zigbee-rs NCP as its sleepy child, the registry loaded; asleep, it
/// answers no identity re-read. The rig, the session, the NCP simulator
/// and the requests the devices saw.
fn sleepy_child_switched_to_zrhp() -> (Rig, u64, Receiver<String>, hub_ncp::sim::SimNcp, Arc<Mutex<Vec<ApsRequest>>>) {
    use hub_ezsp::ezsp::types::{ApsKeyMetadata, key_bitmask};
    const CHIP_EUI64: [u8; 8] = [0x5A, 0x51, 0, 0, 0, 0, 1, 2];
    let flash = SharedFlash::new();
    let mut c = ezsp_sim(true, 0xDD);
    c.eui64 = Eui64(CHIP_EUI64);
    let mut rig = Rig::ezsp(c, flash.store());
    let answered = Arc::new(Mutex::new(Vec::new()));
    let devs = Arc::new(Mutex::new(vec![sleepy_sensor()]));
    rig.devices_shared(devs.clone(), answered.clone());
    let (sid, rx) = session(&rig.app);
    wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
    rig.link.join(SLEEPY_SENSOR, SLEEPY_SENSOR_NWK);
    wait("interviewed", || state(&rig.app, sid, &rx, &format!("{SLEEPY_SENSOR_ID}:1:temperature")) == json!(21.37));
    let mut stick = rig.ezsp.as_ref().unwrap().ncp(|n| n.config().clone());
    rig.finish();
    assert!(stick.children.is_empty(), "not in the stick's child table");
    stick.key_table_size = 2;
    let metadata = ApsKeyMetadata {
        bitmask: key_bitmask::IS_AUTHORIZED | key_bitmask::HAS_PARTNER_EUI64,
        outgoing_frame_counter: 33,
        incoming_frame_counter: 44,
        ttl_in_seconds: 0,
    };
    stick.key_table = vec![Some((Eui64::from_u64(SLEEPY_SENSOR), [0x5C; 16], metadata))];
    let mut rig = Rig::ezsp_fresh(stick, flash.store());
    rig.devices_shared(devs.clone(), answered.clone());
    let (sid, rx) = session(&rig.app);
    wait("restored", || rig.app.status().restored == 1);
    let backup = ok(&call(&rig.app, sid, &rx, 1, json!({"type": "network/backup", "keep": true}))).clone();
    let d = &backup["devices"][0];
    assert_eq!((&d["ieee_address"], &d["nwk_address"], &d["is_child"]), (&json!("5a52530000000003"), &json!("5a03"), &json!(true)), "{backup}");
    assert_eq!(d["link_key"]["key"], "5c".repeat(16));
    rig.finish();

    // The zigbee-rs NCP, empty; it reports its children's polls.
    let mut rig = Rig::zrhp_prepared(flash.store(), false, |n| n.with(|s| s.child_polls = true));
    devs.lock().unwrap()[0].silent_attrs.insert((0x0000, 0x0006));
    rig.devices_shared(devs, answered.clone());
    let (sid, rx) = session(&rig.app);
    let kept = ok(&call(&rig.app, sid, &rx, 2, json!({"type": "network/backup/replaced", "ext_pan_id": "dddddddddddddddd"})))["backup"].clone();
    ok(&call(&rig.app, sid, &rx, 3, json!({"type": "network/restore", "backup": kept, "confirm": true})));
    let zsim = rig.zsim.clone().unwrap();
    assert_eq!(zsim.with(|s| s.sleepy.clone()), [(SLEEPY_SENSOR.to_le_bytes(), SLEEPY_SENSOR_NWK)], "restored as its sleepy child");
    wait("the restored network owned", || info(&rig.app, sid, &rx)["registry"]["state"] == "owned");
    wait("the registry loaded", || devices_list(&rig.app, sid, &rx).len() == 1);
    (rig, sid, rx, zsim, answered)
}

/// `tx_power` of the NETWORK records of the simulated ZRHP NCP's last restore.
fn restored_tx_power(rig: &Rig) -> Vec<i8> {
    let stream = rig.zsim.as_ref().unwrap().with(|s| s.restored.clone()).unwrap();
    zigbee_zrhp::records::RawRecords::new(&stream)
        .flatten()
        .filter_map(|(_, tlv)| match zigbee_zrhp::codec::Reader::new(tlv).read() {
            Ok(zigbee_zrhp::records::Record::Network(n)) => Some(n.tx_power),
            _ => None,
        })
        .collect()
}

/// The TX power the operator set goes with a backup of the hub: restored
/// on another hub, the NCP gets it and that hub keeps it (re-applied after
/// every NCP restart).
#[test]
fn the_operators_tx_power_goes_with_the_backup() {
    let rig = Rig::zrhp(true);
    let (sid, rx) = session(&rig.app);
    wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
    ok(&call(&rig.app, sid, &rx, 1, json!({"type": "network/set_tx_power", "dbm": -3})));
    let backup = ok(&call(&rig.app, sid, &rx, 2, json!({"type": "network/backup"}))).clone();
    assert_eq!(backup["metadata"]["internal"]["zigbee_rs"]["tx_power"], -3);
    rig.finish();

    let rig = Rig::zrhp(false);
    let (sid, rx) = session(&rig.app);
    ok(&call(&rig.app, sid, &rx, 3, json!({"type": "network/restore", "backup": backup, "confirm": true})));
    assert_eq!(restored_tx_power(&rig), [-3]);
    assert_eq!(rig.zrhp.as_ref().unwrap().stored_tx_power(), Some(-3));
    assert_eq!(rig.zsim.as_ref().unwrap().state().tx_power, -3);
    rig.finish();
}

/// The result of a request: `Ok(result)` or `Err("code: message")`, as the
/// NCP updater's in-process session sees it.
fn outcome(r: &J) -> Result<J, String> {
    if r["success"] == true { Ok(r["result"].clone()) } else { Err(format!("{}: {}", r["error"]["code"], r["error"]["message"])) }
}

/// Before an NCP flash, a network the EmberZNet NCP stores but did not
/// bring up (`networkInit` failed otherwise than NOT_JOINED: formed, down)
/// counts as held: it is backed up first, and as that backup fails (the
/// export needs the network up) the flash is refused unless `force`;
/// never flashed over silently.
#[test]
fn a_formed_network_that_is_down_is_backed_up_or_the_flash_refused() {
    use crate::backend::select::{BeforeFlash, backed_up, before_flash};
    let mut c = ezsp_sim(true, 0xDD);
    c.network_init_fails = true;
    let rig = Rig::ezsp(c, Store::volatile());
    let (sid, rx) = session(&rig.app);
    wait("session", || info(&rig.app, sid, &rx)["session"] == "ready");
    let i = info(&rig.app, sid, &rx);
    assert_eq!(i["state"], "formed_down", "{i}");
    assert_eq!(before_flash(Some(&i), false, false), BeforeFlash::Backup { required: true });
    let r = outcome(&call(&rig.app, sid, &rx, 1, json!({"type": "network/backup", "keep": true})));
    let why = backed_up(true, r.clone()).unwrap_err();
    assert!(why.contains("nothing was changed") && why.contains("send force"), "{why}");
    assert_eq!(backed_up(false, r), Ok(None), "force: flashed without it");
    rig.finish();
}

/// The way back (ZRHP → SONOFF's EmberZNet): the network kept before the
/// NV clear goes onto the empty EmberZNet NCP (the chip's EUI-64 under
/// both firmwares), the zigbee-rs backend's records become its, and the
/// device works on through EZSP without pairing again.
#[test]
fn the_way_back_restores_the_zrhp_network_onto_emberznet() {
    use crate::backend::select::{AfterSwitch, after_switch};
    const CHIP_EUI64: [u8; 8] = [0x5A, 0x51, 0, 0, 0, 0, 1, 2];
    let flash = SharedFlash::new();
    let mut rig = Rig::zrhp_with(flash.store(), true);
    rig.devices(vec![plug()], Arc::new(Mutex::new(Vec::new())));
    let (sid, rx) = session(&rig.app);
    wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
    rig.link.join(PLUG, PLUG_NWK);
    wait("the plug interviewed", || state(&rig.app, sid, &rx, SWITCH) == json!(false));
    ok(&call(&rig.app, sid, &rx, 1, json!({"type": "devices/update", "device": "zb:5a52530000000001", "name": "Kettle"})));
    let backup = ok(&call(&rig.app, sid, &rx, 2, json!({"type": "network/backup", "keep": true}))).clone();
    let epid = backup["extended_pan_id"].as_str().unwrap().to_string();
    rig.finish();

    // SONOFF's firmware after the NV clear: EmberZNet without a network.
    let mut c = ezsp_sim(false, 0x00);
    c.eui64 = Eui64(CHIP_EUI64);
    let mut rig = Rig::ezsp(c, flash.store());
    let answered = Arc::new(Mutex::new(Vec::new()));
    rig.devices(vec![plug()], answered.clone());
    let (sid, rx) = session(&rig.app);
    wait("the records foreign", || info(&rig.app, sid, &rx)["registry"]["state"] == "foreign");
    let i = info(&rig.app, sid, &rx);
    let kept = ok(&call(&rig.app, sid, &rx, 3, json!({"type": "network/backup/replaced", "ext_pan_id": epid})))["backup"].clone();
    assert_eq!(after_switch(&i, &kept), AfterSwitch::Restore, "{i}");
    let r = call(&rig.app, sid, &rx, 4, json!({"type": "network/restore", "backup": kept, "confirm": true}));
    ok(&r);
    let sim = rig.ezsp.clone().unwrap();
    assert!(sim.ncp(|n| n.config().custom_eui64.is_none()), "the same IEEE: no token written");
    wait("the restored network owned", || {
        let i = info(&rig.app, sid, &rx);
        i["ownership"] == "owned" && i["registry"]["state"] == "owned" && i["ext_pan_id"] == epid.as_str()
    });
    wait("the registry loaded", || devices_list(&rig.app, sid, &rx).len() == 1);
    let dev = ok(&call(&rig.app, sid, &rx, 5, json!({"type": "devices/get", "device": "zb:5a52530000000001"}))).clone();
    assert_eq!(dev["name"], "Kettle", "{dev}");
    ok(&call(&rig.app, sid, &rx, 6, json!({"type": "entities/command", "uid": SWITCH, "command": "turn_on"})));
    wait("On reached the plug through the EmberZNet NCP", || {
        answered.lock().unwrap().iter().any(|r| r.cluster == 0x0006 && r.payload.get(2) == Some(&0x01))
    });
    rig.finish();
}

/// A port that counts its use, for the probes' lifetime.
#[derive(Clone)]
struct Counted<P> {
    port: P,
    uses: Arc<std::sync::atomic::AtomicUsize>,
}

impl<P: hub_ncp::transport::PortRx> hub_ncp::transport::PortRx for Counted<P> {
    fn read(&mut self, buf: &mut [u8], timeout: Duration) -> std::io::Result<usize> {
        self.uses.fetch_add(1, Ordering::SeqCst);
        self.port.read(buf, timeout)
    }
}

impl<P: hub_ncp::transport::PortTx> hub_ncp::transport::PortTx for Counted<P> {
    fn write_all(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.uses.fetch_add(1, Ordering::SeqCst);
        self.port.write_all(data)
    }
    fn set_line(&mut self, line: hub_ncp::transport::Line) -> std::io::Result<()> {
        self.port.set_line(line)
    }
}

/// The ZRHP probe's driver threads have ended when it returns, whether a
/// ZRHP NCP answered or not: nothing reads or writes the port afterwards
/// (it is the next probe's, or the backend's).
#[test]
fn the_zrhp_probe_leaves_no_thread_on_the_port() {
    use crate::backend::select::probe_zrhp;
    let lines = vec![hub_ncp::transport::Line::BR_FALLBACK];
    for ncp in [true, false] {
        let (host, ncp_end) = hub_ncp::transport::pipe::pair();
        let zsim = ncp.then(|| hub_ncp::sim::SimNcp::start(ncp_end));
        let (rx, tx) = host.split();
        let uses = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let rx = Counted { port: rx, uses: uses.clone() };
        let tx = Counted { port: tx, uses: uses.clone() };
        let found = probe_zrhp(rx, tx, lines.clone(), 0x5EED_0010, quick());
        assert_eq!(found.is_ok(), ncp, "{found:?}");
        let after = uses.load(Ordering::SeqCst);
        assert!(after > 0);
        thread::sleep(Duration::from_millis(400));
        assert_eq!(uses.load(Ordering::SeqCst), after, "the port used after the probe returned (ncp {ncp})");
        if let Some(z) = zsim {
            z.stop();
        }
    }
}

/// The Dongle-M's boot (`ncp::detect_now`, then the backend): a zigbee-rs
/// NCP that runs and answers is not reset, so the records it kept since
/// its own reset (its first boot after a flash: the NV erased, the crystal
/// tuning) reach the hub's log once the backend's session grants LOG
/// credit (the probe grants none). Reset at the hub's start, as before and
/// still for an EmberZNet NCP seen last, the records are gone.
#[test]
fn a_running_zrhp_ncps_boot_log_survives_the_hubs_start() {
    use crate::backend::select::{Found, Probe, Prober, Setting, detect, probe_zrhp};
    use hub_ncp::transport::{Line, pipe};

    type Port = Line2<pipe::Rx, pipe::Tx>;
    struct SimProber {
        port: Port,
        sim: hub_ncp::sim::SimNcp,
        resets: usize,
    }
    impl Prober for SimProber {
        fn probe(&mut self, p: Probe) -> Result<Found, String> {
            match p {
                Probe::Zrhp => probe_zrhp(self.port.clone(), self.port.clone(), vec![Line::BR_DEFAULT], 0x5EED_0020, quick()),
                _ => Err("no answer".into()),
            }
        }
        fn reset_to_app(&mut self) {
            self.resets += 1;
            self.sim.reboot();
        }
    }

    // The hub counts the NCP's records its logger writes.
    hub_ncp::sim::install_logger();
    for hint in [BackendKind::Zrhp, BackendKind::Ezsp] {
        let (host, ncp_end) = pipe::pair();
        let sim = hub_ncp::sim::SimNcp::start(ncp_end);
        for text in ["foreign NVM3 found: NV erased", "CTUNE 0x78 from MFG_CTUNE"] {
            sim.log_record(3, text);
        }
        // Queued on the NCP's LOG endpoint (its loop takes them in 2 ms).
        thread::sleep(Duration::from_millis(100));
        let (rx, tx) = host.split();
        let port = Line2(Arc::new(Mutex::new(rx)), Arc::new(Mutex::new(tx)));
        let mut prober = SimProber { port: port.clone(), sim: sim.clone(), resets: 0 };
        let d = detect(Setting::Auto, Some(hint), false, &mut prober);
        assert_eq!(d.backend, BackendKind::Zrhp, "{hint:?}");
        let mut cfg = hub_ncp::lifecycle::HubConfig::default();
        cfg.driver.lines = vec![Line::BR_DEFAULT];
        let hub = hub_ncp::Hub::start(cfg, port.clone(), port, None, Store::volatile(), crate::tests::rng());
        assert!(hub.wait_ready(T), "{hint:?}");
        if hint == BackendKind::Zrhp {
            assert_eq!(prober.resets, 0);
            wait("the NCP's boot records in the hub's log", || hub.ncp_log().forwarded == 2);
        } else {
            assert_eq!(prober.resets, 1);
            thread::sleep(Duration::from_millis(1500));
            assert_eq!(hub.ncp_log().forwarded, 0, "lost with the reset");
        }
        hub.shutdown();
        sim.stop();
    }
}

/// A router beside the coordinator, and a sensor behind a second router
/// and it.
const RELAY: u16 = 0x5A31;
const RELAY2: u16 = 0x5A32;
const SENSOR: u16 = 0x5A33;

/// A frame of a device the hub does not know.
fn heard(nwk: u16) -> ApsIndication {
    ApsIndication {
        src_nwk: nwk,
        src_ieee: Some(0x5A52_5300_0000_0000 | u64::from(nwk)),
        src_ep: 1,
        dst_ep: 1,
        group: None,
        profile: 0x0104,
        cluster: 0x0006,
        payload: vec![0x18, 0x01, 0x0B, 0x00, 0x00],
        lqi: 150,
        rssi: -70,
        last_hop: None,
        broadcast: false,
    }
}

/// The passive map on every backend (`network/paths`): Route Records
/// (EmberZNet `incomingRouteRecordHandler`, Z-Stack `ZDO_SRC_RTG_IND`, ZRHP
/// `EVT_ROUTE_RECORD` from an NCP with capability bit 26 whose concentrator
/// runs) and the last hop of every frame (Z-Stack, ZRHP; not EmberZNet).
/// Without Route Records (an older zigbee-rs NCP, or one whose concentrator
/// is off, as on the compact images) a device behind routers shows its
/// last hop only, and the map's note says so.
#[test]
fn route_records_and_relayed_frames_make_the_passive_map() {
    // (kind, the NCP can report records, its concentrator runs)
    let mut runs: Vec<(Kind, bool, bool)> = ALL.iter().map(|k| (*k, true, true)).collect();
    runs.push((Kind::Zrhp, false, true));
    runs.push((Kind::Zrhp, true, false));
    for (kind, can_report, concentrator) in runs {
        let records = can_report && concentrator;
        let rig = Rig::new(kind, true);
        if let Some(s) = &rig.zsim {
            // Set before a (re)negotiation: the hub reads both with the
            // session.
            s.with(|s| {
                s.route_records = can_report;
                s.concentrator_mode = if concentrator { 2 } else { 0 };
            });
            let ncp = rig.zrhp.as_ref().unwrap();
            let resumes = ncp.status().resumes;
            s.reboot();
            wait(&format!("{kind:?}: resumed"), || ncp.status().resumes > resumes);
        }
        let (sid, rx) = session(&rig.app);
        rig.link.route(RELAY, heard(RELAY).src_ieee.unwrap(), &[]);
        rig.link.route(SENSOR, heard(SENSOR).src_ieee.unwrap(), &[RELAY2, RELAY]);
        rig.link.indicate(&heard(RELAY));
        rig.link.indicate(&heard(SENSOR));
        let map = || ok(&call(&rig.app, sid, &rx, 7, json!({"type": "network/paths"}))).clone();
        let path = |m: &J, nwk: u16| m["paths"].as_array().unwrap().iter().find(|p| p["nwk"] == nwk).cloned().unwrap_or_default();
        wait(&format!("{kind:?}: both heard"), || {
            let m = map();
            [RELAY, SENSOR].iter().all(|n| path(&m, *n)["frames"].as_u64() >= Some(1))
        });
        let m = map();
        let (relay, sensor) = (path(&m, RELAY), path(&m, SENSOR));
        assert_eq!(relay["path"], json!([RELAY, 0]), "{kind:?}: {m}");
        if records {
            assert_eq!((&sensor["path"], &sensor["exact"]), (&json!([SENSOR, RELAY2, RELAY, 0]), &json!(true)), "{kind:?}: {m}");
            assert_eq!(sensor["relays"], json!([RELAY2, RELAY]));
        } else {
            assert_eq!((&sensor["path"], &sensor["exact"], &sensor["relays"]), (&json!([SENSOR, RELAY, 0]), &json!(false), &J::Null), "{m}");
        }
        if kind == Kind::Zrhp {
            let no_records = m["notes"].as_array().unwrap().iter().any(|n| n.as_str().is_some_and(|n| n.contains("sends no Route Records")));
            assert_eq!(no_records, !records, "can report {can_report}, concentrator {concentrator}: {m}");
        }
        let last_hop = if kind == Kind::Ezsp { J::Null } else { json!(RELAY) };
        assert_eq!(sensor["last_hop"], last_hop, "{kind:?}: EmberZNet names no last hop");
        // Links as the receiver reports the sender; the coordinator's side
        // is measured.
        let links = m["links"].as_array().unwrap();
        let link = |s: u16, t: u16| links.iter().find(|l| l["source"] == s && l["target"] == t).cloned();
        let into = link(0, RELAY).unwrap();
        assert_eq!((&into["origin"], &into["devices"]), (&json!("passive"), &json!(2)), "{kind:?}: {into}");
        assert!(into["lqi"].is_u64() && relay["lqi"] == into["lqi"], "{kind:?}: {m}");
        assert_eq!(link(RELAY2, SENSOR).is_some(), records, "{kind:?}");
        let node = |nwk: u16| m["nodes"].as_array().unwrap().iter().find(|n| n["nwk"] == nwk).cloned().unwrap();
        assert_eq!((&node(RELAY)["type"], &node(0)["type"]), (&json!("router"), &json!("coordinator")), "it relays");
        assert_eq!(m["capacity"], 256);
        rig.finish();
    }
}

/// A device the hub knows announcing a new address (an address conflict
/// resolved without a rejoin) leaves no ghost of its old address in the
/// passive map, also where the NCP names no source IEEE (EmberZNet).
#[test]
fn an_announced_new_address_drops_the_old_path() {
    for &kind in ALL {
        let mut rig = Rig::new(kind, true);
        rig.devices(vec![plug()], Arc::new(Mutex::new(Vec::new())));
        let (sid, rx) = session(&rig.app);
        rig.link.join(PLUG, PLUG_NWK);
        wait(&format!("{kind:?}: interviewed"), || state(&rig.app, sid, &rx, SWITCH) == json!(false));
        let nwks = || -> Vec<u64> {
            let m = ok(&call(&rig.app, sid, &rx, 7, json!({"type": "network/paths"}))).clone();
            m["paths"].as_array().unwrap().iter().map(|p| p["nwk"].as_u64().unwrap()).collect()
        };
        assert!(nwks().contains(&u64::from(PLUG_NWK)), "{kind:?}");
        let mut moved = plug();
        moved.nwk = 0x5A77;
        rig.link.indicate(&moved.ind(0, 0, 0x0013, hub_devices::zdo::device_annce(1, 0x5A77, PLUG, 0x8E)));
        wait(&format!("{kind:?}: the old address goes"), || {
            let n = nwks();
            !n.contains(&u64::from(PLUG_NWK)) && n.contains(&0x5A77)
        });
        rig.finish();
    }
}

/// A unicast frame of the plug at link quality `lqi`, `rssi`.
fn plug_frame(lqi: u8, rssi: i8) -> ApsIndication {
    ApsIndication { src_ieee: Some(PLUG), lqi, rssi, ..heard(PLUG_NWK) }
}

/// The link health on every backend (`network/health`, `devices/health`):
/// the LQI and RSSI of a device's frames hour by hour (Z-Stack reports no
/// RSSI), its route changes (Route Records; last hops where the NCP names
/// them), its rejoins with their kind, and the weak-link flag with the
/// reasons they make; the reply pages and its counters.
#[test]
fn link_health_on_every_backend() {
    for &kind in ALL {
        let mut rig = Rig::new(kind, true);
        rig.devices(vec![plug()], Arc::new(Mutex::new(Vec::new())));
        let (sid, rx) = session(&rig.app);
        rig.link.join(PLUG, PLUG_NWK);
        wait(&format!("{kind:?}: interviewed"), || state(&rig.app, sid, &rx, SWITCH) == json!(false));
        let dev = |id: u64| ok(&call(&rig.app, sid, &rx, id, json!({"type": "devices/health", "device": "zb:5a52530000000001"}))).clone();
        // Its route changes: behind a relay, back next to the coordinator,
        // behind it again, next to the coordinator again.
        rig.link.route(PLUG_NWK, PLUG, &[]);
        rig.link.indicate(&plug_frame(200, -50));
        wait(&format!("{kind:?}: heard"), || dev(2)["route"]["path"] == json!([PLUG_NWK, 0]));
        // The interview's requests were confirmed (counted once a second).
        wait(&format!("{kind:?}: deliveries"), || dev(2)["totals"]["sent"].as_u64() > Some(0));
        for (k, relays) in [&[RELAY][..], &[], &[RELAY], &[]].into_iter().enumerate() {
            rig.link.route(PLUG_NWK, PLUG, relays);
            rig.link.indicate(&plug_frame(200, -50));
            wait(&format!("{kind:?}: route change {k}"), || dev(3)["route_changes"].as_u64() == Some(k as u64 + 1));
        }
        // A weak link: frames at LQI 30, RSSI −100, from next to the
        // coordinator (its own link).
        let before = dev(4)["frames"].as_u64().unwrap();
        // (A frame at a time: the EZSP simulator's link drops callbacks
        // beyond its window.)
        for k in 1..=60 {
            rig.link.indicate(&plug_frame(30, -100));
            wait(&format!("{kind:?}: weak frame {k}"), || dev(5)["frames"].as_u64() >= Some(before + k));
        }
        // Rejoins (Z-Stack reported its join as one already: joining was
        // closed).
        let r0 = dev(6)["rejoins"].as_u64().unwrap();
        for k in 1..=3 {
            rig.link.join_as(PLUG, PLUG_NWK, 1, false);
            rig.link.indicate(&plug_frame(30, -100));
            wait(&format!("{kind:?}: rejoin {k}"), || dev(6)["rejoins"].as_u64() >= Some(r0 + k));
        }
        // A rejoin forgets the path until it is heard again (EmberZNet: its
        // next Route Record): the same one, no change. Waited for by the
        // path, not by a frame count: the device's answers to what the hub
        // sent it after the rejoin are frames too.
        rig.link.route(PLUG_NWK, PLUG, &[]);
        wait(&format!("{kind:?}: the path again"), || dev(7)["route"]["path"] == json!([PLUG_NWK, 0]));
        let before = dev(7)["frames"].as_u64().unwrap();
        rig.link.indicate(&plug_frame(30, -100));
        wait(&format!("{kind:?}: heard again"), || dev(7)["frames"].as_u64() > Some(before));
        let d = dev(7);
        let mut want = vec!["low_lqi", "low_rssi", "route_changes", "rejoins"];
        #[cfg(feature = "znp")]
        if kind == Kind::Znp {
            // Z-Stack reports no RSSI.
            want.retain(|r| *r != "low_rssi");
            assert_eq!((d.get("rssi"), d["hours"][23].get("rssi")), (None, None), "{d}");
        }
        assert_eq!((&d["weak_link"], &d["reasons"]), (&json!(true), &json!(want)), "{kind:?}: {d}");
        assert!(d["lqi"].as_u64().unwrap() < 80 && d["lqi_min"] == 30, "{kind:?}: {d}");
        assert_eq!((&d["route"]["path"], &d["route_changes"], &d["last_rejoin"]["how"]), (&json!([PLUG_NWK, 0]), &json!(4), &json!("secured")), "{kind:?}: {d}");
        if cfg!(feature = "health-extras") {
            let hours = d["hours"].as_array().unwrap();
            assert_eq!((hours.len(), &d["hours"][23]["rejoins"], &d["hours"][0]), (24, &json!(r0 + 3), &J::Null), "{kind:?}: the hour now, none before");
        }
        // The network: one weak link, a page of one device.
        let n = ok(&call(&rig.app, sid, &rx, 8, json!({"type": "network/health"}))).clone();
        assert_eq!((&n["total"], &n["next"], &n["network"]["weak_links"], &n["network"]["routers"]), (&json!(1), &J::Null, &json!(1), &json!(1)), "{kind:?}: {n}");
        assert_eq!(n["devices"][0]["device"], "zb:5a52530000000001");
        assert!(n["reasons"].as_array().unwrap().iter().any(|r| r["code"] == "weak_links") && n["score"].as_u64() < Some(100), "{n}");
        assert!(ok(&call(&rig.app, sid, &rx, 9, json!({"type": "hub/info"})))["maintenance"].as_array().unwrap().contains(&json!("health")));
        // A refresh reads the NCP's counters (and tables) first (without
        // the extras: none to read, the answer at once).
        let n = ok(&call(&rig.app, sid, &rx, 10, json!({"type": "network/health", "refresh": true}))).clone();
        if cfg!(feature = "health-extras") {
            assert!(n["counters"]["items"].as_array().unwrap().iter().any(|c| c["key"] == "hub_delivered"), "{kind:?}: {n}");
            assert!(n["network"]["tables"].is_object(), "{kind:?}: {n}");
        } else {
            assert!(n.get("counters").is_none() && n["network"].get("tables").is_none() && n["total"] == 1, "{kind:?}: {n}");
        }
        let bad = call(&rig.app, sid, &rx, 11, json!({"type": "devices/health", "device": "zb:0000000000000099"}));
        assert_eq!(bad["error"]["code"], "not_found");
        rig.finish();
    }
}

const AQARA: u64 = 0x54EF_4410_0000_0001;
const AQARA_NWK: u16 = 0x5A0B;

fn aqara_plug() -> SimDevice {
    SimDevice::new(AQARA, AQARA_NWK, LogicalType::Router, true, 0x115F)
        .endpoint(1, 0x0104, 0x0051, &[0x0000, 0x0003, 0x0006], &[])
        .basic("LUMI", "lumi.plug.maeu01", 1)
}

fn mfr_code(app: &App, sid: u64, rx: &Receiver<String>) -> J {
    ok(&call(app, sid, rx, 70, json!({"type": "network/manufacturer_code"}))).clone()
}

fn mfr_set(app: &App, sid: u64, rx: &Receiver<String>, ty: &str, body: J) -> J {
    let mut b = body;
    b["type"] = format!("network/manufacturer_code{ty}").into();
    ok(&call(app, sid, rx, 71, b)).clone()
}

/// The join workarounds (`docs/coordinator-boundary.md` §2.8) on every
/// backend: the normal code from the start; while joining is open each
/// join sets the joiner's code (a built-in rule for the Aqara plug, an
/// operator's rule for another vendor) or the normal one (a rule the
/// operator disabled); after joining closed a device still interviewed
/// holds its code; `fixed` is set again after an NCP reset; disabled, the
/// normal code; the settings are stored. ZNP cannot set it and says so.
#[test]
fn join_workarounds_set_the_coordinator_manufacturer_code() {
    for &kind in ALL {
        let mut rig = Rig::new(kind, true);
        rig.devices(vec![aqara_plug(), plug()], Arc::new(Mutex::new(Vec::new())));
        let (sid, rx) = session(&rig.app);
        let get = |d: &str| call(&rig.app, sid, &rx, 72, json!({"type": "devices/get", "device": d}))["result"].clone();
        let state = || mfr_code(&rig.app, sid, &rx);
        ok(&call(&rig.app, sid, &rx, 2, json!({"type": "network/permit_join", "duration_s": 60})));
        if rig.link.manufacturer_code().is_none() {
            wait(&format!("{kind:?}: unsupported"), || state()["supported"] == false);
            rig.link.join(AQARA, AQARA_NWK);
            wait(&format!("{kind:?}: interviewed all the same"), || get("zb:54ef441000000001")["interview"] == "complete");
            assert_eq!(state()["code"], J::Null);
            rig.finish();
            continue;
        }
        let normal = if kind == Kind::Ezsp { 0x1049 } else { 0x0000 };
        let hex = |c: u16| json!(format!("0x{c:04X}"));
        let code = |c: u16| rig.link.manufacturer_code() == Some(c);
        wait(&format!("{kind:?}: the normal code at the start"), || code(normal) && state()["code"] == hex(normal));
        assert_eq!(state()["rules"].as_array().unwrap().len(), 3, "the built-in rules");

        // A built-in rule: LUMI's code for the Aqara plug's join.
        rig.link.join(AQARA, AQARA_NWK);
        wait(&format!("{kind:?}: 0x115F for the LUMI join"), || code(0x115F));
        wait(&format!("{kind:?}: interviewed"), || get("zb:54ef441000000001")["interview"] == "complete");
        wait(&format!("{kind:?}: interviewed, held"), || state()["held_by"][0]["interviewed"] == true);
        let m = state();
        assert_eq!((&m["code"], &m["normal"], &m["enabled"]), (&hex(0x115F), &hex(normal), &json!(true)), "{kind:?}: {m}");
        assert_eq!((&m["active"]["reason"], &m["active"]["device"]), (&json!("join"), &json!("zb:54ef441000000001")), "{m}");
        assert_eq!(m["active"]["rule"]["source"], "builtin");
        let sys = ok(&call(&rig.app, sid, &rx, 73, json!({"type": "hub/system"}))).clone();
        assert_eq!(sys["app"]["manufacturer_code"]["code"], hex(0x115F), "{kind:?}");
        let info = ok(&call(&rig.app, sid, &rx, 74, json!({"type": "hub/info"}))).clone();
        assert!(info["maintenance"].as_array().unwrap().contains(&json!("manufacturer_code")), "{kind:?}");

        // An operator's rule for another vendor; the next join decides.
        let plug_rule = json!({"match": "5a:52:53", "code": "0x1234"});
        let m = mfr_set(&rig.app, sid, &rx, "/set", json!({"rules": [plug_rule]}));
        assert_eq!(m["rules"].as_array().unwrap().iter().filter(|r| r["source"] == "user").count(), 1);
        rig.link.join(PLUG, PLUG_NWK);
        wait(&format!("{kind:?}: the operator's code for the plug"), || code(0x1234));
        assert_eq!(state()["active"]["rule"]["source"], "user");
        // A rule the operator disabled: the normal code for that joiner.
        let off = json!({"match": "zb:54ef441000000001", "code": 4447, "enabled": false});
        mfr_set(&rig.app, sid, &rx, "/set", json!({"rules": [plug_rule, off]}));
        rig.link.join_as(AQARA, AQARA_NWK, 1, false);
        wait(&format!("{kind:?}: no code for a disabled rule"), || code(normal) && state()["active"]["reason"] == "join_unmatched");
        // Joining closes while the plug is interviewed: its code again.
        ok(&call(&rig.app, sid, &rx, 3, json!({"type": "network/permit_join", "duration_s": 0})));
        let p = state();
        assert!(p["held_by"].as_array().unwrap().iter().any(|h| h["device"] == "zb:5a52530000000001"), "{p}");

        // Fixed: set again in the NCP's next session.
        mfr_set(&rig.app, sid, &rx, "/set", json!({"fixed": "0x115F"}));
        wait(&format!("{kind:?}: fixed"), || code(0x115F) && state()["active"]["reason"] == "fixed");
        let switches = state()["switches"].as_u64().unwrap();
        rig.link.reset_ncp();
        wait(&format!("{kind:?}: 0x115F again after the NCP reset"), || {
            state()["switches"].as_u64().unwrap() > switches && code(0x115F)
        });
        // Off: the normal code, no holds; kept in the store.
        let m = mfr_set(&rig.app, sid, &rx, "/set", json!({"enabled": false, "fixed": null}));
        assert_eq!(m["held_by"], json!([]));
        wait(&format!("{kind:?}: the normal code again"), || code(normal));
        let stored = crate::mfrcode::Settings::from_record(&kv::get(&*rig.kv, crate::mfrcode::KEY).unwrap());
        assert_eq!((stored.enabled, stored.fixed, stored.rules.len()), (false, None, 2));
        let e = call(&rig.app, sid, &rx, 75, json!({"type": "network/manufacturer_code/set", "rules": [{"match": "54:ef", "code": 1}]}));
        assert_eq!(e["error"]["code"], "invalid_value");
        let many: Vec<J> = (0..17).map(|i| json!({"match": format!("00:11:22:{i:02x}"), "code": 1})).collect();
        let e = call(&rig.app, sid, &rx, 76, json!({"type": "network/manufacturer_code/set", "rules": many}));
        assert_eq!(e["error"]["code"], "no_space");
        let m = mfr_set(&rig.app, sid, &rx, "/set", json!({"rules": []}));
        assert_eq!(m["rules"].as_array().unwrap().len(), 3, "the built-in ones again");
        rig.finish();
    }
}

/// Another vendor's Device_annce while a LUMI device joins (the plug
/// joined, then the Aqara plug, then the plug announces itself again)
/// leaves the LUMI code: an announcement only holds a code of a device
/// with a rule. The operator's rules are one a prefix: the last wins.
#[test]
fn join_workarounds_another_vendors_announcement_keeps_the_code_and_rules_are_one_a_prefix() {
    for kind in BOTH {
        let mut rig = Rig::new(kind, true);
        rig.devices(vec![aqara_plug(), plug()], Arc::new(Mutex::new(Vec::new())));
        let (sid, rx) = session(&rig.app);
        let state = || mfr_code(&rig.app, sid, &rx);
        let log = || ok(&call(&rig.app, sid, &rx, 3, json!({"type": "network/events"}))).as_array().unwrap().clone();
        let code = |c: u16| rig.link.manufacturer_code() == Some(c);
        let normal = if kind == Kind::Ezsp { 0x1049 } else { 0x0000 };
        ok(&call(&rig.app, sid, &rx, 2, json!({"type": "network/permit_join", "duration_s": 60})));
        wait(&format!("{kind:?}: the normal code"), || code(normal));
        rig.link.join(PLUG, PLUG_NWK);
        rig.link.join(AQARA, AQARA_NWK);
        wait(&format!("{kind:?}: 0x115F for the LUMI join"), || {
            code(0x115F) && state()["active"]["device"] == "zb:54ef441000000001"
        });
        let annce = hub_devices::zdo::device_annce(1, PLUG_NWK, PLUG, 0x8E);
        rig.link.indicate(&plug().ind(0, 0, 0x0013, annce));
        wait(&format!("{kind:?}: announced"), || log().iter().any(|e| e["event"] == "announced"));
        let m = state();
        assert_eq!((&m["active"]["reason"], &m["active"]["device"]), (&json!("join"), &json!("zb:54ef441000000001")), "{kind:?}: {m}");
        assert_eq!(m["desired"], "0x115F", "{kind:?}: {m}");
        assert!(code(0x115F), "{kind:?}");

        let m = mfr_set(&rig.app, sid, &rx, "/set", json!({"rules": [
            {"match": "5a:52:53", "code": "0x1234"}, {"match": "54:ef:44", "code": "0x115F"}, {"match": "5A-52-53", "code": 4661}
        ]}));
        let mut user: Vec<_> = m["rules"].as_array().unwrap().iter().filter(|r| r["source"] == "user").map(|r| (r["match"].to_string(), r["code"].to_string())).collect();
        user.sort();
        assert_eq!(user, [("\"54:ef:44\"".into(), "\"0x115F\"".into()), ("\"5a:52:53\"".into(), "\"0x1235\"".into())], "{kind:?}: {m}");
        let stored = crate::mfrcode::Settings::from_record(&kv::get(&*rig.kv, crate::mfrcode::KEY).unwrap());
        assert_eq!(stored.rules.iter().map(|r| r.code).collect::<Vec<_>>(), [0x1235, 0x115F], "{kind:?}: in place, the last wins");
        rig.finish();
    }
}

/// A code wanted while the request for another is in flight (the Aqara
/// plug's `0x115F`, then another vendor's join) goes out with that
/// request's outcome, not with the next tick (up to 1 s later): each time
/// the normal code follows `0x115F` within a fraction of the tick.
#[test]
fn zrhp_a_code_wanted_during_a_set_goes_out_with_its_outcome() {
    use zigbee_zrhp::msg::ids::NWK_SET_MANUFACTURER_CODE as SET;
    let rig = Rig::new(Kind::Zrhp, true);
    let sim = rig.zsim.clone().unwrap();
    let (sid, rx) = session(&rig.app);
    ok(&call(&rig.app, sid, &rx, 2, json!({"type": "network/permit_join", "duration_s": 60})));
    let applied = || sim.with(|s| s.log.iter().filter(|(id, _)| *id == SET).map(|(_, p)| u16::from_le_bytes([p[0], p[1]])).collect::<Vec<_>>());
    let sent = || sim.with(|s| s.requests.iter().filter(|(id, _)| *id == SET).count());
    wait("the normal code", || applied() == [0x0000]);
    for round in 0..6 {
        let (n, before) = (applied().len(), sent());
        // Both joins reach the hub together; the NCP answers the request
        // for 0x115F late: the plug's join wants the normal code while it
        // is in flight.
        sim.with(|s| s.hold = Some(SET));
        rig.link.join(AQARA, AQARA_NWK);
        rig.link.join(PLUG, PLUG_NWK);
        wait("0x115F on the wire", || sent() > before);
        thread::sleep(Duration::from_millis(100));
        sim.with(|s| s.hold = None);
        let t = Instant::now();
        while applied().len() < n + 1 {
            assert!(t.elapsed() < T * 3, "0x115F applied");
            thread::sleep(Duration::from_millis(1));
        }
        let at = Instant::now();
        while applied().len() < n + 2 {
            assert!(at.elapsed() < T * 3, "round {round}: the normal code again: {:?} {}", applied(), mfr_code(&rig.app, sid, &rx));
            thread::sleep(Duration::from_millis(1));
        }
        let gap = at.elapsed();
        assert_eq!(applied()[n..], [0x115F, 0x0000], "round {round}");
        assert!(gap < Duration::from_millis(400), "round {round}: the normal code {gap:?} after 0x115F");
    }
    rig.finish();
}

/// A hub restart while a LUMI device held `0x115F` (the zigbee-rs NCP keeps
/// it, ZRHP resumes its session): the normal code again. An older NCP
/// refuses the request: reported unsupported.
#[test]
fn zrhp_a_hub_restart_restores_the_normal_code_and_an_older_ncp_says_unsupported() {
    let rig = Rig::new(Kind::Zrhp, true);
    let (sid, rx) = session(&rig.app);
    ok(&call(&rig.app, sid, &rx, 2, json!({"type": "network/permit_join", "duration_s": 60})));
    rig.link.join(AQARA, AQARA_NWK);
    wait("0x115F", || rig.link.manufacturer_code() == Some(0x115F));
    let rig = rig.restart_zrhp();
    wait("the normal code after the restart", || rig.link.manufacturer_code() == Some(0x0000));
    rig.finish();

    let rig = Rig::zrhp_prepared(Store::volatile(), true, |s| s.with(|s| s.manufacturer_code = None));
    let (sid, rx) = session(&rig.app);
    wait("an older NCP", || mfr_code(&rig.app, sid, &rx)["supported"] == false);
    let m = mfr_code(&rig.app, sid, &rx);
    assert!(m["last_error"].as_str().unwrap().starts_with("unsupported by the NCP"), "{m}");
    let info = ok(&call(&rig.app, sid, &rx, 3, json!({"type": "hub/info"}))).clone();
    assert!(info["maintenance"].as_array().unwrap().contains(&json!("manufacturer_code")), "the capability is the backend's");
    rig.finish();
}

/// The radio of a rig: the commands it received so far, a cut after `n`
/// more (its stack stuck), and a power cycle (unstuck, restarted with what
/// it stored; a cut that has not come yet does not come any more).
impl Rig {
    fn radio_commands(&self) -> usize {
        if let Some(s) = &self.ezsp {
            return s.ncp(|n| n.commands().len());
        }
        #[cfg(feature = "znp")]
        if let Some(s) = &self.znp {
            return s.ncp(|n| n.requests().len());
        }
        self.zsim.as_ref().unwrap().with(|s| s.requests.len())
    }

    fn cut_after(&self, n: u32) {
        if let Some(s) = &self.ezsp {
            return s.ncp(|c| c.mute_after(Some(n)));
        }
        #[cfg(feature = "znp")]
        if let Some(s) = &self.znp {
            return s.ncp(|c| c.mute_after(Some(n)));
        }
        self.zsim
            .as_ref()
            .unwrap()
            .with(|s| s.stuck_after = Some(n));
    }

    fn power_cycle(&self) {
        if let Some(s) = &self.ezsp {
            return s.ncp(|c| {
                c.mute(false);
                c.mute_after(None);
                c.spontaneous_reset(hub_ezsp::ash::ResetCode::POWER_ON);
            });
        }
        #[cfg(feature = "znp")]
        if let Some(s) = &self.znp {
            return s.ncp(|c| {
                c.mute(false);
                c.mute_after(None);
                c.spontaneous_reset();
            });
        }
        let s = self.zsim.as_ref().unwrap();
        let hub = self.zrhp.as_ref().unwrap();
        let (boots, generation) = (s.state().boots, hub.session_generation());
        s.with(|s| (s.stuck, s.stuck_after) = (false, None));
        s.reboot();
        wait("the NCP rebooted", || s.state().boots != boots);
        wait("a new link session", || {
            hub.wait_ready(T) && hub.session_generation() != generation
        });
    }
}

/// [`call`] for a request that may take minutes (a restore on a stuck
/// radio ends with its timeouts).
fn call_long(app: &App, sid: u64, rx: &Receiver<String>, id: u64, mut body: J) -> J {
    body["id"] = id.into();
    app.text(sid, body.to_string());
    loop {
        let f: J =
            serde_json::from_str(&rx.recv_timeout(Duration::from_secs(300)).unwrap()).unwrap();
        if f["type"] == "result" && f["id"] == id {
            return f;
        }
    }
}

/// A radio that does not confirm the commit of a restore: the answer is that
/// it is not known, never that nothing was changed, and it stays pending;
/// the retry ends it.
#[test]
fn a_restore_the_radio_does_not_confirm_stays_pending() {
    let rig = Rig::new(Kind::Zrhp, true);
    let (sid, rx) = session(&rig.app);
    wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
    let mut backup = ok(&call(&rig.app, sid, &rx, 1, json!({"type": "network/backup"}))).clone();
    backup["extended_pan_id"] = json!("ee".repeat(8));
    let restore = json!({"type": "network/restore", "backup": backup, "force": true, "confirm": true});
    let sim = rig.zsim.clone().unwrap();
    sim.with(|s| s.refusals = vec![(zigbee_zrhp::msg::ids::BKP_RESTORE_COMMIT, zigbee_zrhp::types::Status::Busy)]);
    let r = call(&rig.app, sid, &rx, 2, restore.clone());
    let text = r["error"]["message"].as_str().unwrap_or_else(|| panic!("{r}"));
    assert_eq!(r["error"]["code"], "in_doubt", "{r}");
    assert!(text.contains("did not confirm") && !text.contains("nothing was changed"), "{text}");
    assert_eq!(info(&rig.app, sid, &rx)["restore_pending"]["kind"], "restore");
    sim.with(|s| s.refusals.clear());
    ok(&call(&rig.app, sid, &rx, 3, restore));
    assert!(info(&rig.app, sid, &rx).get("restore_pending").is_none());
    rig.finish();
}

/// A restore staged in parts belongs to its session: another one is told to
/// wait and does not add to it, and it goes with the session.
#[test]
fn a_staged_restore_belongs_to_its_session() {
    let rig = Rig::new(Kind::Zrhp, true);
    let (sid, rx) = session(&rig.app);
    wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
    let backup = ok(&call(&rig.app, sid, &rx, 1, json!({"type": "network/backup"}))).clone();
    let (other, orx) = session(&rig.app);
    let first = json!({"type": "network/restore", "backup": backup, "force": true, "confirm_fewer_keys": true, "more": true});
    ok(&call(&rig.app, sid, &rx, 2, first.clone()));
    let part = json!({"type": "network/restore", "devices": []});
    for q in [&part, &first] {
        assert_eq!(call(&rig.app, other, &orx, 3, q.clone())["error"]["code"], "busy");
    }
    rig.app.disconnect(sid);
    let r = call(&rig.app, other, &orx, 4, part.clone());
    assert!(r["error"]["message"].as_str().unwrap().contains("no restore staged"), "{r}");
    ok(&call(&rig.app, other, &orx, 5, first));
    // As an import's (3 s here).
    thread::sleep(Duration::from_secs(5));
    let r = call(&rig.app, other, &orx, 6, part);
    assert!(r["error"]["message"].as_str().unwrap().contains("no restore staged"), "{r}");
    rig.finish();
}

/// The network kept before a radio update goes back by itself only when every
/// link key has room; else the message says how many have, and the operator's
/// request goes on.
#[test]
fn the_restore_after_a_radio_update_asks_before_it_loses_keys() {
    use crate::backend::select::restore_kept;
    let flash = SharedFlash::new();
    let key = |s: &mut hub_ncp::sim::SimState| {
        s.table_devices = vec![(PLUG.to_le_bytes(), PLUG_NWK, None)];
        s.link_keys = vec![(PLUG.to_le_bytes(), [0x42; 16])];
    };
    let rig = Rig::zrhp_with(flash.store(), true);
    rig.zsim.as_ref().unwrap().with(key);
    let (sid, rx) = session(&rig.app);
    wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
    let kept = ok(&call(&rig.app, sid, &rx, 1, json!({"type": "network/backup", "keep": true}))).clone();
    rig.finish();
    let rig = Rig::zrhp_prepared(flash.store(), false, |ncp| ncp.with(|s| s.restore_link_keys = Some(0)));
    let state = json!({"backup_epid": kept["extended_pan_id"]});
    let run = |fewer_keys| restore_kept(Some(rig.app.clone()), &state, "radio", fewer_keys);
    let refused = run(false).unwrap_err();
    assert!(refused.contains("only 0 of the backup's 1 devices") && refused.contains("set confirm_fewer_keys "), "{refused}");
    assert_eq!(rig.zsim.as_ref().unwrap().state().network_state, 0, "nothing was changed");
    assert!(run(true).unwrap().contains("restored onto the radio"));
    assert_eq!(run(false).unwrap(), "the radio runs the kept network already");
    rig.finish();
}

/// A restore cut at each step of its radio part (the radio's stack stuck,
/// then power-cycled with what it stored): the hub keeps the
/// restore-in-progress marker and reports it, and the retry restores the
/// radio again, whatever its identity says, with frame counters above the
/// interrupted attempt's; then the marker is gone.
#[test]
fn zrhp_an_interrupted_restore_is_restored_again_by_its_retry() {
    interrupted_restore(Kind::Zrhp);
}

#[test]
fn ezsp_an_interrupted_restore_is_restored_again_by_its_retry() {
    interrupted_restore(Kind::Ezsp);
}

#[cfg(feature = "znp")]
#[test]
fn znp_an_interrupted_restore_is_restored_again_by_its_retry() {
    interrupted_restore(Kind::Znp);
}

fn interrupted_restore(kind: Kind) {
    {
        // The backup: the sim's network, as another network (EPID EE).
        let rig = Rig::new(kind, true);
        let (sid, rx) = session(&rig.app);
        wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
        let mut backup = ok(&call(
            &rig.app,
            sid,
            &rx,
            1,
            json!({"type": "network/backup"}),
        ))
        .clone();
        rig.finish();
        backup["extended_pan_id"] = json!("ee".repeat(8));
        let backup_fc = backup["network_key"]["frame_counter"].as_u64().unwrap();
        let restore = json!({"type": "network/restore", "backup": backup, "force": true, "confirm": true, "skip_backup": true});

        // The commands of a whole restore.
        let rig = Rig::new(kind, true);
        let (sid, rx) = session(&rig.app);
        wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
        let before = rig.radio_commands();
        let whole = ok(&call_long(&rig.app, sid, &rx, 2, restore.clone())).clone();
        let steps = (rig.radio_commands() - before) as u32;
        assert!(
            info(&rig.app, sid, &rx).get("restore_pending").is_none(),
            "{kind:?}"
        );
        rig.finish();

        // About eight cuts spread over the radio's part, its last command
        // included; a cut after the restore's end changes nothing.
        let mut cuts: Vec<u32> = (0..steps).step_by((steps as usize / 8).max(1)).collect();
        cuts.push(steps - 1);
        cuts.dedup();
        // One the restore ends before: it must not hit the radio after its
        // power cycle.
        cuts.push(steps + 1);
        for k in cuts {
            let rig = Rig::new(kind, true);
            let (sid, rx) = session(&rig.app);
            wait("owned", || info(&rig.app, sid, &rx)["ownership"] == "owned");
            let t0 = Instant::now();
            rig.cut_after(k);
            let r = call_long(&rig.app, sid, &rx, 3, restore.clone());
            if r["success"] == true {
                // The cut came after the radio's part.
                rig.power_cycle();
                wait("a session again", || {
                    info(&rig.app, sid, &rx)["session"] == "ready"
                });
                assert!(
                    info(&rig.app, sid, &rx).get("restore_pending").is_none(),
                    "{kind:?} cut after {k}"
                );
                rig.finish();
                continue;
            }
            eprintln!(
                "{kind:?} cut after {k} of {steps}: failed in {:?}: {}",
                t0.elapsed(),
                r["error"]["message"]
            );
            rig.power_cycle();
            wait("a session again", || {
                info(&rig.app, sid, &rx)["session"] == "ready"
            });
            let i = info(&rig.app, sid, &rx);
            let sys = ok(&call(&rig.app, sid, &rx, 4, json!({"type": "hub/system"}))).clone();
            let pending = i.get("restore_pending").is_some();
            if !pending {
                // Cut in the checks before the marker: nothing changed.
                assert_eq!(
                    i["ext_pan_id"],
                    "dd".repeat(8),
                    "{kind:?} cut after {k}: {i}"
                );
                assert!(sys.get("restore_pending").is_none(), "{kind:?}: {sys}");
            } else {
                assert_eq!(
                    i["restore_pending"]["kind"], "restore",
                    "{kind:?} cut after {k}: {i}"
                );
                assert_eq!(
                    sys["restore_pending"]["ext_pan_id"],
                    "ee".repeat(8),
                    "{kind:?}: {sys}"
                );
            }
            // The operator retries until the radio's new session takes it.
            let mut r = J::Null;
            for attempt in 0..20 {
                r = call_long(&rig.app, sid, &rx, 5 + attempt, restore.clone());
                if r["success"] == true {
                    break;
                }
                eprintln!(
                    "{kind:?} cut after {k}: retry {attempt}: {}",
                    r["error"]["message"]
                );
                thread::sleep(Duration::from_secs(1));
            }
            let rep = ok(&r);
            let start = rep["nwk_fc_start"].as_u64().unwrap();
            // After a cut past the marker the retry starts above anything
            // the interrupted attempt may have used.
            let whole_start = whole["nwk_fc_start"].as_u64().unwrap();
            let (aps, whole_aps) = (rep["aps_fc_start"].as_u64().unwrap(), whole["aps_fc_start"].as_u64().unwrap());
            let above = !pending || (start >= backup_fc + 20_000 && start > whole_start && aps > whole_aps);
            assert!(
                above && start >= whole_start,
                "{kind:?} cut after {k}: the retry starts above the interrupted attempt (NWK {start}, whole {whole_start}; APS {aps}, whole {whole_aps}): {rep}"
            );
            wait("the restored network owned", || {
                let i = info(&rig.app, sid, &rx);
                i["ownership"] == "owned" && i["state"] == "up"
            });
            let i = info(&rig.app, sid, &rx);
            assert!(
                i.get("restore_pending").is_none(),
                "{kind:?} cut after {k}: {i}"
            );
            assert_eq!(i["ext_pan_id"], "ee".repeat(8), "{kind:?}: {i}");
            rig.finish();
        }
    }
}
