//! The EZSP backend against the simulated NCP on a paced virtual clock
//! (the worker runs on its own thread): session start, the request
//! contract (outcomes, ordering, barriers, busy, session loss), events and
//! administration. Contract checks are backend-neutral
//! (`hub_coord::testkit::log`); the contract suite runs in [`conformance`].

use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use hub_coord::{
    ApsDst, ApsRequest, BackendConfig, BackendKind, CoordError, CoordEvent, Coordinator,
    EVENT_SLOTS, EndpointConfig, EventQueue, FormParams, JoinKind, Kind, NetChange, NetState,
    NetworkAdmin, NetworkIdentity, NetworkOwnership, OwnershipModel, Progress, Reply, Request,
    RequestId, SessionEvent, SessionState, Terminal, TxOptions,
};

mod backup;
mod conformance;

use super::*;
use crate::ash::ResetCode;
use crate::ezsp::command::{Callback, Command, id};
use crate::sim::{Delivery, Faults, LinkFault, Sim, SimConfig, SimNcp};
use hub_coord::testkit::log::{check, down, position, progress, terminal, up};

/// Real-time limit of every wait.
const T: Duration = Duration::from_secs(30);
/// Virtual milliseconds per real millisecond.
const PACE: u64 = 10;
const ZA09: [u8; 16] = *b"ZigBeeAlliance09";

fn opts() -> EzspOptions {
    EzspOptions {
        host: HostConfig {
            command_timeout: Duration::from_secs(2),
            ..HostConfig::default()
        },
        confirm_timeout: Duration::from_secs(20),
        network_up_timeout: Duration::from_secs(2),
        retry_min: Duration::from_millis(200),
        ..EzspOptions::default()
    }
}

/// An EZSP 13 NCP whose image has `n` APS unicast slots, and options that
/// ask for no more (the hub never lowers a table of the NCP's own).
fn aps_slots(n: u16) -> (SimConfig, EzspOptions) {
    let mut cfg = sim(13);
    cfg.config_values = vec![(ConfigId::APS_UNICAST_MESSAGE_COUNT, n)];
    let mut o = opts();
    o.config
        .retain(|(id, _)| *id != ConfigId::APS_UNICAST_MESSAGE_COUNT);
    (cfg, o)
}

fn sim(version: u8) -> SimConfig {
    SimConfig {
        ezsp_version: version,
        ..SimConfig::default()
    }
}

fn hub_endpoint() -> EndpointConfig {
    EndpointConfig {
        ep: 1,
        profile: 0x0104,
        device_id: 0x0005,
        version: 1,
        in_clusters: vec![0x0000, 0x0003, 0x0006],
        out_clusters: vec![0x0003, 0x0006, 0x0019],
    }
}

fn aps(dst: ApsDst, ack: bool) -> Request {
    Request::Aps(ApsRequest {
        dst,
        dst_ep: 1,
        src_ep: 1,
        profile: 0x0104,
        cluster: 6,
        payload: vec![0x01, 0x07, 0x01],
        options: TxOptions {
            ack,
            extended_timeout: false,
        },
    })
}

fn unicast(nwk: u16) -> Request {
    aps(ApsDst::Nwk(nwk), true)
}

struct Rig {
    sim: Sim,
    coord: Option<EzspCoordinator>,
    admin: EzspAdmin,
    q: Arc<EventQueue>,
    log: Vec<CoordEvent>,
    ids: Vec<RequestId>,
}

impl Rig {
    fn new(cfg: SimConfig) -> Rig {
        Rig::with(cfg, opts(), Faults::none(), EVENT_SLOTS)
    }

    fn with(cfg: SimConfig, opts: EzspOptions, faults: Faults, slots: usize) -> Rig {
        let (sim, transport, clock) = Sim::new(cfg, faults);
        sim.set_pace(Some(PACE));
        let q = Arc::new(EventQueue::new(slots, Box::new(|| {})));
        let backend = BackendConfig {
            endpoints: vec![hub_endpoint()],
        };
        let (coord, admin) =
            EzspCoordinator::start(transport, clock, opts, backend, q.clone()).unwrap();
        Rig {
            sim,
            coord: Some(coord),
            admin,
            q,
            log: Vec::new(),
            ids: Vec::new(),
        }
    }

    fn coord(&mut self) -> &mut EzspCoordinator {
        self.coord.as_mut().unwrap()
    }

    fn drain(&mut self) {
        let log = &mut self.log;
        self.q.drain(usize::MAX, |e| log.push(e));
    }

    /// Collects events until `stop` holds for the log.
    fn until(&mut self, what: &str, stop: impl Fn(&[CoordEvent]) -> bool) {
        let t = Instant::now();
        loop {
            self.drain();
            if stop(&self.log) {
                return;
            }
            assert!(t.elapsed() < T, "{what}: {:#?}", self.log);
            thread::sleep(Duration::from_millis(2));
        }
    }

    /// The next `Up` after the events seen so far; its epoch.
    fn next_up(&mut self) -> u32 {
        let from = self.log.len();
        self.until("session up", |l| l[from..].iter().any(|e| up(e).is_some()));
        self.log[from..].iter().find_map(up).unwrap()
    }

    fn submit(&mut self, req: Request) -> RequestId {
        let id = self.coord().submit(req, None).unwrap();
        self.ids.push(id);
        id
    }

    fn outcome(&mut self, id: RequestId) -> Terminal {
        self.until("terminal", |l| terminal(l, id).is_some());
        terminal(&self.log, id).unwrap().1.clone()
    }

    /// Moves virtual time on by `ms` in steps of at most 200 ms, each once
    /// the host caught up with the last ([`Self::settle`]): it sees every
    /// callback within a step of when it came, its commands never time out
    /// (2 s), however slow the machine. The events are drained meanwhile (a
    /// full queue would hold the callbacks back).
    fn after(&mut self, ms: u64) {
        let mut left = ms;
        while left > 0 {
            let step = left.min(200);
            self.sim.advance(step);
            left -= step;
            self.settle();
            self.drain();
        }
    }

    /// Waits until one more of the host's reads found nothing due: it read
    /// all the NCP sent until now, and handled what it read before (at the
    /// latest, as the read the clock moved past returned).
    fn settle(&self) {
        let from = self.sim.host_waits();
        let t = Instant::now();
        while self.sim.host_waits() == from {
            assert!(t.elapsed() < T, "the host never waited for input");
            thread::sleep(Duration::from_micros(100));
        }
    }

    /// Waits until `pred` holds for the simulated NCP.
    fn sim_until(&self, what: &str, pred: impl Fn(&SimNcp) -> bool) {
        let t = Instant::now();
        while !self.sim.ncp(|n| pred(n)) {
            assert!(t.elapsed() < T, "{what}");
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn commands(&self) -> Vec<u16> {
        self.sim.ncp(|n| n.commands().to_vec())
    }

    fn sent(&self) -> Vec<Command> {
        self.sim
            .ncp(|n| n.sent().iter().map(|m| m.command.clone()).collect())
    }

    fn inject(&self, f: impl FnOnce(&SimNcp) -> Callback) {
        self.sim.ncp(|n| {
            let cb = f(n);
            n.callback(cb)
        });
    }

    /// Stops the backend; the log must satisfy the request contract.
    fn finish(mut self) -> Vec<CoordEvent> {
        self.coord.take().unwrap().shutdown();
        self.drain();
        check(&self.log, &self.ids).unwrap_or_else(|e| panic!("{e}: {:#?}", self.log));
        self.log
    }
}

fn index_of(commands: &[u16], frame: u16) -> usize {
    commands.iter().position(|c| *c == frame).unwrap()
}

fn last_index_of(commands: &[u16], frame: u16) -> usize {
    commands.iter().rposition(|c| *c == frame).unwrap()
}

fn incoming(n: &SimNcp, from: u16, profile: u16, cluster: u16, payload: &[u8]) -> Callback {
    let aps = ApsFrame {
        profile_id: profile,
        cluster_id: cluster,
        source_endpoint: if profile == 0 { 0 } else { 1 },
        destination_endpoint: if profile == 0 { 0 } else { 1 },
        options: ApsOptions::NONE,
        group_id: 0,
        sequence: 1,
    };
    n.incoming_message(IncomingMessageType::UNICAST, aps, from, payload)
}

fn tc_join(nwk: u16, ieee: u64, status: DeviceUpdate, decision: JoinDecision) -> Callback {
    Callback::TrustCenterJoin {
        new_node_id: nwk,
        new_node_eui64: Eui64::from_u64(ieee),
        status,
        policy_decision: decision,
        parent_of_new_node_id: 0,
    }
}

// ------------------------------------------------------------ session

/// EZSP 13 (EmberZNet 7.4, the SONOFF Dongle Max image): reset, version
/// (twice: the host asks for 19 first), configuration before policies,
/// endpoints after both, networkInit last; then ownership with the key
/// ID, `Up` and the network state.
#[test]
fn ezsp_13_session_starts_in_order_and_reports_identity_and_capabilities() {
    let cfg = sim(13);
    let (epid, key, eui) = (cfg.network.extended_pan_id, cfg.network_key, cfg.eui64);
    let mut rig = Rig::new(cfg);
    assert_eq!(rig.next_up(), 1);
    rig.until("network up", |l| {
        l.contains(&CoordEvent::NetworkState(NetChange::Up))
    });
    let at = |f: &dyn Fn(&CoordEvent) -> bool| position(&rig.log, f).unwrap();
    let owned = at(&|e| matches!(e, CoordEvent::Ownership(_)));
    assert!(owned < at(&|e| up(e).is_some()), "{:#?}", rig.log);
    assert!(at(&|e| up(e).is_some()) < at(&|e| matches!(e, CoordEvent::NetworkState(_))));
    let CoordEvent::Ownership(o) = &rig.log[owned] else {
        unreachable!()
    };
    let NetworkOwnership::Observed(identity) = **o else {
        panic!("{o:?}")
    };
    assert_eq!(identity.ext_pan_id, epid);
    assert_eq!(identity.key_id, Some(NetworkIdentity::key_id_for(&key)));
    assert_eq!((identity.pan_id, identity.channel), (0x1A62, 15));
    assert_eq!(identity.coordinator_ieee, eui.0);

    let c = rig.commands();
    assert_eq!(&c[..2], &[id::VERSION, id::VERSION]);
    let last_config = last_index_of(&c, id::SET_CONFIGURATION_VALUE);
    assert!(index_of(&c, id::SET_CONFIGURATION_VALUE) < index_of(&c, id::SET_POLICY));
    assert!(last_config < index_of(&c, id::SET_POLICY));
    assert!(last_index_of(&c, id::SET_POLICY) < index_of(&c, id::ADD_ENDPOINT));
    assert!(index_of(&c, id::ADD_ENDPOINT) < index_of(&c, id::NETWORK_INIT));
    rig.sim.ncp(|n| {
        assert_eq!(n.configuration(ConfigId::STACK_PROFILE), Some(2));
        assert_eq!(n.configuration(ConfigId::SECURITY_LEVEL), Some(5));
        assert_eq!(
            n.configuration(ConfigId::SOURCE_ROUTE_TABLE_SIZE),
            Some(200)
        );
        assert_eq!(n.configuration(ConfigId::APPLICATION_ZDO_FLAGS), Some(1));
        assert_eq!(n.policy(PolicyId::TRUST_CENTER_POLICY), Some(0x02));
        assert_eq!(n.policy(PolicyId::TC_KEY_REQUEST_POLICY), Some(0x51));
        assert_eq!(n.policy(PolicyId::APP_KEY_REQUEST_POLICY), Some(0x60));
        assert_eq!(
            n.policy(PolicyId::MESSAGE_CONTENTS_IN_CALLBACK_POLICY),
            Some(0x40)
        );
        assert_eq!(n.endpoints().len(), 1);
        assert_eq!(
            n.endpoints()[0].input_clusters,
            vec![0x0000, 0x0003, 0x0006]
        );
        assert!(matches!(
            n.concentrator(),
            Some(Command::SetConcentrator {
                on: true,
                concentrator_type: concentrator::HIGH_RAM,
                ..
            })
        ));
    });

    let st = rig.coord().status();
    assert_eq!((st.session, st.epoch), (SessionState::Ready, Some(1)));
    assert_eq!(st.network_state, NetState::Up);
    assert_eq!(st.ownership, NetworkOwnership::Observed(identity));
    let ncp = st.ncp.unwrap();
    assert_eq!(ncp.fw, "EmberZNet 8.2.3.0 build 397");
    assert_eq!(ncp.protocol, (13, 0));
    assert_eq!(
        (ncp.board.as_str(), ncp.product.as_str()),
        ("SIM-MG24", "hub-ezsp sim")
    );
    assert_eq!((ncp.baud, ncp.flow_control), (115_200, false));
    let caps = st.caps.unwrap();
    assert_eq!(caps.backend, BackendKind::Ezsp);
    assert_eq!(caps.ownership, OwnershipModel::NcpNv);
    assert_eq!((caps.max_in_flight, caps.max_asdu), (32, 82));
    assert_eq!(caps.tables.multicast, Some(16));
    assert_eq!(caps.tables.source_routes, Some(200));
    assert!(caps.backup.export && caps.backup.export_keys && caps.backup.restore);
    assert!(!caps.gp.sink && caps.fw_update.is_none());
    rig.finish();
}

#[test]
fn every_verified_version_comes_up_and_delivers() {
    for v in [8, 9, 10, 11, 12, 13, 14, 16, 17, 18, 19] {
        let mut rig = Rig::new(sim(v));
        rig.next_up();
        let id = rig.submit(unicast(0x1234));
        assert_eq!(rig.outcome(id), Terminal::Delivered, "EZSP {v}");
        rig.finish();
    }
}

const SLEEPY: u64 = 0x0015_8D00_00C5_0001;
const SLEEPY_NWK: u16 = 0x2222;

/// An NCP with one sleepy child, [`SLEEPY`] at [`SLEEPY_NWK`].
fn with_sleepy_child(v: u8) -> SimConfig {
    SimConfig {
        children: vec![ChildData {
            eui64: Eui64::from_u64(SLEEPY),
            node_type: NodeType::SLEEPY_END_DEVICE,
            id: SLEEPY_NWK,
            timeout: 8,
            ..ChildData::default()
        }],
        ..sim(v)
    }
}

/// An acknowledged unicast to a sleepy device, as the hub sends it.
fn to_sleepy() -> Request {
    let Request::Aps(mut a) = unicast(SLEEPY_NWK) else {
        unreachable!()
    };
    a.options.extended_timeout = true;
    Request::Aps(a)
}

fn polls(log: &[CoordEvent]) -> Vec<(Option<u64>, u16, bool)> {
    log.iter()
        .filter_map(|e| match e {
            CoordEvent::ChildPoll {
                ieee,
                nwk,
                frame_pending,
            } => Some((*ieee, *nwk, *frame_pending)),
            _ => None,
        })
        .collect()
}

/// Issue #259: in every EZSP version the session sets
/// `POLL_HANDLER_POLICY` = `POLL_HANDLER_CALLBACK` and the longest
/// indirect hold (30 s); a sleepy child's poll becomes `ChildPoll` (its
/// IEEE once the backend knows it, `frame_pending` from `transmitExpected`
/// from EZSP 11): without a frame for the child 2 s after the poll (the
/// child's first poll only measures its interval), polls meanwhile and in
/// the second after coalesced; with one at once. A unicast to the child
/// waits in the NCP until it polls and is delivered then.
#[test]
fn a_sleepy_child_s_polls_are_reported_and_release_its_frames_in_every_version() {
    for v in [8, 9, 10, 11, 12, 13, 14, 16, 17, 18, 19] {
        let mut rig = Rig::new(with_sleepy_child(v));
        rig.next_up();
        rig.sim.ncp(|n| {
            assert_eq!(n.policy(PolicyId::POLL_HANDLER_POLICY), Some(0x31));
            assert_eq!(
                n.configuration(ConfigId::INDIRECT_TRANSMISSION_TIMEOUT),
                Some(30_000)
            );
        });
        // Known by its short address only: the IEEE is the hub's to find.
        // The first poll measures; the next (1.5 s later) is reported 2 s
        // (virtual) after it.
        rig.sim.ncp(|n| n.child_poll(SLEEPY_NWK));
        rig.after(1_500);
        let t0 = rig.sim.ncp(|n| {
            n.child_poll(SLEEPY_NWK);
            n.now()
        });
        rig.until("a poll", |l| !polls(l).is_empty());
        let late = rig.sim.ncp(|n| n.now()) - t0;
        assert!(late >= 2000, "EZSP {v}: reported {late} ms after the poll");
        assert_eq!(polls(&rig.log), [(None, SLEEPY_NWK, false)], "EZSP {v}");
        rig.inject(|_| Callback::ChildJoin {
            index: 0,
            joining: true,
            child_id: SLEEPY_NWK,
            child_eui64: Eui64::from_u64(SLEEPY),
            child_type: NodeType::SLEEPY_END_DEVICE,
        });
        // Polls while one waits to be reported: one report.
        rig.after(1_500);
        rig.sim.ncp(|n| {
            n.child_poll(SLEEPY_NWK);
            n.child_poll(SLEEPY_NWK);
        });
        rig.until("the second report", |l| polls(l).len() == 2);
        thread::sleep(Duration::from_millis(400));
        rig.drain();
        assert_eq!(
            polls(&rig.log)[1..],
            [(Some(SLEEPY), SLEEPY_NWK, false)],
            "EZSP {v}"
        );

        let id = rig.submit(to_sleepy());
        rig.sim_until("held for the child", |n| n.indirect() == 1);
        assert!(terminal(&rig.log, id).is_none(), "EZSP {v}");
        assert!(rig.sim.ncp(|n| n.delivered().is_empty()), "EZSP {v}");
        rig.sim.ncp(|n| n.child_poll(SLEEPY_NWK));
        assert_eq!(rig.outcome(id), Terminal::Delivered, "EZSP {v}");
        assert_eq!(rig.sim.ncp(|n| n.delivered().len()), 1, "EZSP {v}");
        if v >= 11 {
            // Reported though within a second: the NCP sends the frame.
            assert_eq!(
                polls(&rig.log).last(),
                Some(&(Some(SLEEPY), SLEEPY_NWK, true)),
                "EZSP {v}"
            );
        }
        rig.finish();
    }
}

/// As many children are tracked as the NCP's child table holds (up to
/// 64): 40 sleepy children of a 48-child table, polling every 7.5 s, all
/// have their polls reported from their second on. With fewer slots than
/// children polling, each poll would find its child forgotten and only
/// measure (32 slots: none reported).
#[test]
fn forty_children_polling_every_7_5_s_are_all_reported() {
    let mut cfg = sim(13);
    cfg.config_values = vec![(ConfigId::MAX_END_DEVICE_CHILDREN, 48)];
    let ids: Vec<u16> = (0..40).map(|i| 0x3000 + i).collect();
    cfg.children = ids
        .iter()
        .map(|id| ChildData {
            eui64: Eui64::from_u64(0x0015_8D00_0000_0000 | u64::from(*id)),
            node_type: NodeType::SLEEPY_END_DEVICE,
            id: *id,
            timeout: 8,
            ..ChildData::default()
        })
        .collect();
    let mut rig = Rig::new(cfg);
    rig.next_up();
    assert_eq!(rig.coord().status().caps.unwrap().tables.children, Some(48));
    for round in 0..3 {
        if round > 0 {
            // Each child's next poll 7.5 s after its last (40 x 100 ms).
            rig.after(3_500);
        }
        for id in &ids {
            rig.sim.ncp(|n| n.child_poll(*id));
            rig.after(100);
        }
    }
    rig.after(3_000);
    rig.until("every child's polls", |l| polls(l).len() >= 2 * ids.len());
    thread::sleep(Duration::from_millis(100));
    rig.drain();
    for id in &ids {
        let n = polls(&rig.log)
            .iter()
            .filter(|(_, nwk, _)| nwk == id)
            .count();
        assert_eq!(n, 2, "0x{id:04X}: its 2nd and 3rd polls");
    }
    rig.finish();
}

/// Review of #260: a child whose polls come further apart than the NCP's
/// hold (30 s) plus the 2 s report delay is not reported: what the hub
/// would release at such a poll would be dropped before the next one and
/// count as one of the request's tries, so it waits for a frame from the
/// child instead. A poll right after another (a burst: a retried Data
/// Request) does not count as its interval; a child polling within the
/// hold is reported again.
#[test]
fn a_child_polling_slower_than_the_hold_is_not_reported() {
    let mut rig = Rig::new(with_sleepy_child(13));
    rig.next_up();
    rig.sim.ncp(|n| n.child_poll(SLEEPY_NWK));
    for _ in 0..3 {
        rig.after(300_000);
        rig.sim.ncp(|n| {
            n.child_poll(SLEEPY_NWK);
            n.child_poll(SLEEPY_NWK);
        });
    }
    // Beyond the window by a second: still not.
    rig.after(32_000);
    rig.sim.ncp(|n| n.child_poll(SLEEPY_NWK));
    rig.after(5_000);
    assert!(polls(&rig.log).is_empty(), "{:?}", polls(&rig.log));
    // Within it: reported.
    rig.after(20_000);
    rig.sim.ncp(|n| n.child_poll(SLEEPY_NWK));
    rig.until("a poll within the hold", |l| !polls(l).is_empty());
    assert_eq!(polls(&rig.log), [(None, SLEEPY_NWK, false)]);
    assert_eq!(
        rig.log.iter().filter(|e| up(e).is_some()).count(),
        1,
        "one session throughout"
    );
    rig.finish();
}

/// A sleepy child that does not poll: its frame fails once the NCP's
/// indirect hold (30 s) ends, `NotDelivered`, the `messageSentHandler`
/// deciding, not the backend's deadline (60 s by default, 20 s here: a
/// request to a sleepy device has 3 more holds). Without
/// `extended_timeout`, the deadline comes first.
#[test]
fn a_frame_for_a_sleepy_child_that_does_not_poll_fails_at_the_end_of_the_hold() {
    for v in [9, 13] {
        let mut rig = Rig::new(with_sleepy_child(v));
        rig.next_up();
        let id = rig.submit(to_sleepy());
        rig.sim_until("held for the child", |n| n.indirect() == 1);
        let t = rig.sim.ncp(|n| n.now());
        match rig.outcome(id) {
            Terminal::NotDelivered(CoordError::NoAck(_)) => {}
            t => panic!("EZSP {v}: {t:?}"),
        }
        let held = rig.sim.ncp(|n| n.now()) - t;
        assert!((30_000..40_000).contains(&held), "EZSP {v}: {held} ms");
        assert!(
            rig.sim
                .ncp(|n| n.delivered().is_empty() && n.indirect() == 0)
        );

        let plain = rig.submit(unicast(SLEEPY_NWK));
        assert_eq!(
            rig.outcome(plain),
            Terminal::Unknown(CoordError::Timeout),
            "EZSP {v}"
        );
        rig.finish();
    }
}

/// An NCP that takes no 30 s indirect hold keeps the longest it takes
/// (fitted as a capacity: listed in the link report).
#[test]
fn a_shorter_indirect_hold_is_fitted() {
    let mut cfg = with_sleepy_child(13);
    cfg.indirect_timeout_max = 20_000;
    let link = Arc::new(Mutex::new(LinkReport::default()));
    let mut o = opts();
    o.link = Some(link.clone());
    let mut rig = Rig::with(cfg, o, Faults::none(), EVENT_SLOTS);
    rig.next_up();
    let took = rig
        .sim
        .ncp(|n| n.configuration(ConfigId::INDIRECT_TRANSMISSION_TIMEOUT))
        .unwrap();
    // 30000 down in 8 steps from the NCP's own 7680: 18840 the first <= 20000.
    assert_eq!(took, 18_840);
    let report = || link.lock().unwrap().fitted.clone();
    let t = Instant::now();
    while !report()
        .iter()
        .any(|f| f.id == ConfigId::INDIRECT_TRANSMISSION_TIMEOUT && f.took == took)
    {
        assert!(t.elapsed() < T, "{:?}", report());
        thread::sleep(Duration::from_millis(5));
    }
    rig.finish();
}

/// EZSP 8–12: the key frames before the security manager's (`getKey`,
/// `addTransientLinkKey`), packet buffers set last up to 11; the identity
/// and permit join work as in 13.
#[test]
fn legacy_versions_use_their_own_key_frames() {
    for v in [8, 9, 12, 13] {
        let cfg = sim(v);
        let key = cfg.network_key;
        let mut rig = Rig::new(cfg);
        rig.next_up();
        match rig.coord().status().ownership {
            NetworkOwnership::Observed(id) => {
                assert_eq!(
                    id.key_id,
                    Some(NetworkIdentity::key_id_for(&key)),
                    "EZSP {v}"
                )
            }
            o => panic!("EZSP {v}: {o:?}"),
        }
        assert_eq!(rig.coord().status().ncp.unwrap().protocol, (v, 0));
        let open = rig.submit(Request::PermitJoin {
            duration_s: 60,
            target: None,
            install_codes_only: false,
        });
        assert_eq!(rig.outcome(open), Terminal::Done(Reply::None));
        rig.sim.ncp(|n| {
            assert_eq!(n.transient_keys(), &[(Eui64([0xFF; 8]), ZA09)], "EZSP {v}");
            assert_eq!(
                n.configuration(ConfigId::PACKET_BUFFER_COUNT),
                (v <= 11).then_some(0xFF),
                "EZSP {v}"
            );
        });
        let c = rig.commands();
        let sent = |f: u16| c.contains(&f);
        let legacy = [id::GET_KEY, id::ADD_TRANSIENT_LINK_KEY];
        let sec_man = [
            id::GET_NETWORK_KEY_INFO,
            id::EXPORT_KEY,
            id::IMPORT_TRANSIENT_KEY,
        ];
        if v < 13 {
            assert!(legacy.iter().all(|f| sent(*f)), "EZSP {v}: {c:04X?}");
            assert!(!sec_man.iter().any(|f| sent(*f)), "EZSP {v}: {c:04X?}");
        } else {
            assert!(sec_man.iter().all(|f| sent(*f)), "EZSP {v}: {c:04X?}");
            assert!(!legacy.iter().any(|f| sent(*f)), "EZSP {v}: {c:04X?}");
        }
        rig.finish();
    }
}

/// Secure Vault may keep the network key from being exported: the
/// identity is then EPID-only (design §8.5).
#[test]
fn a_key_the_ncp_does_not_export_leaves_the_identity_epid_only() {
    let mut rig = Rig::new(SimConfig {
        key_exportable: false,
        ..sim(13)
    });
    rig.next_up();
    match rig.coord().status().ownership {
        NetworkOwnership::Observed(id) => assert_eq!(id.key_id, None),
        o => panic!("{o:?}"),
    }
    rig.finish();
}

#[test]
fn an_ncp_without_a_network_reports_none_and_forming_reports_it() {
    let mut rig = Rig::new(SimConfig {
        network_formed: false,
        energy: vec![(20, -50), (25, -85)],
        ..sim(13)
    });
    rig.next_up();
    let st = rig.coord().status();
    assert_eq!(
        (st.network_state, st.ownership),
        (NetState::None, NetworkOwnership::NoNetwork)
    );
    assert!(rig.log.contains(&CoordEvent::Ownership(Box::new(
        NetworkOwnership::NoNetwork
    ))));
    let key = [0x11; 16];
    let p = rig
        .admin
        .form(FormParams {
            channel_mask: (1 << 20) | (1 << 25),
            pan_id: Some(0x4242),
            ext_pan_id: None,
            network_key: Some(key),
            tx_power: 4,
        })
        .unwrap();
    assert_eq!((p.channel, p.pan_id), (25, 0x4242), "the quieter channel");
    rig.until("ownership after forming", |l| {
        l.iter().any(|e| {
            matches!(e, CoordEvent::Ownership(o) if matches!(**o, NetworkOwnership::Observed(_)))
        })
    });
    let forming = position(&rig.log, |e| {
        *e == CoordEvent::NetworkState(NetChange::Forming)
    });
    let up_at = position(&rig.log, |e| *e == CoordEvent::NetworkState(NetChange::Up));
    assert!(forming.unwrap() < up_at.unwrap());
    match rig.coord().status().ownership {
        NetworkOwnership::Observed(id) => {
            assert_eq!(id.key_id, Some(NetworkIdentity::key_id_for(&key)));
            assert_eq!(id.ext_pan_id, p.ext_pan_id);
            assert_ne!(id.ext_pan_id, [0; 8]);
        }
        o => panic!("{o:?}"),
    }
    let sec = rig.sim.ncp(|n| n.security_state()).unwrap();
    // Global TC link key, preconfigured and network key, no frame
    // counter reset, encrypted key required, hashed link keys.
    assert_eq!(sec.bitmask, 0x1B84);
    assert_eq!(sec.network_key, key);
    assert_ne!(sec.preconfigured_key, ZA09, "a random root key");
    assert_eq!(rig.sim.ncp(|n| n.config().network.radio_tx_power), 4);
    assert!(rig.log.iter().any(|e| matches!(
        e,
        CoordEvent::ScanProgress {
            scan: 0,
            total: 2,
            ..
        }
    )));
    // A second form is refused while the network is up.
    let e = rig.admin.form(FormParams::default()).unwrap_err();
    assert!(
        matches!(
            e.meaning(),
            CoordError::Backend {
                kind: Kind::InvalidState,
                ..
            }
        ),
        "{e:?}"
    );
    rig.finish();
}

/// A gate that holds the stored network unless the NCP is `owner` or the
/// network one it saved as adopted (the NCP and the EPID, as the hub's tag
/// names them); the EUI-64s and stored networks it was asked with, what it
/// was told about the networks it held, and the adoptions it saved
/// (`refuse_adopt`: none saved).
#[derive(Debug, Default)]
struct OwnerGate {
    owner: [u8; 8],
    asked: std::sync::Mutex<Vec<[u8; 8]>>,
    stored: std::sync::Mutex<Vec<StoredNetwork>>,
    held: std::sync::Mutex<Vec<StoredNetwork>>,
    adopted: std::sync::Mutex<Vec<NetworkIdentity>>,
    refuse_adopt: std::sync::atomic::AtomicBool,
}

impl OwnerGate {
    fn owner(owner: [u8; 8]) -> Arc<OwnerGate> {
        Arc::new(OwnerGate {
            owner,
            ..OwnerGate::default()
        })
    }
}

impl NetworkGate for OwnerGate {
    fn may_init(&self, ncp_eui64: [u8; 8], stored: &StoredNetwork) -> Result<(), &'static str> {
        self.asked.lock().unwrap().push(ncp_eui64);
        self.stored.lock().unwrap().push(*stored);
        let adopted = self.adopted.lock().unwrap().iter().any(|n| {
            n.coordinator_ieee == ncp_eui64
                && matches!(stored, StoredNetwork::Network(s) if s.ext_pan_id == n.ext_pan_id)
        });
        if ncp_eui64 == self.owner || adopted {
            Ok(())
        } else {
            Err("not the hub's")
        }
    }

    fn held(&self, stored: &StoredNetwork) {
        self.held.lock().unwrap().push(*stored);
    }

    fn adopted(&self, network: &NetworkIdentity) -> Result<(), String> {
        if self.refuse_adopt.load(std::sync::atomic::Ordering::SeqCst) {
            return Err("the store is full".into());
        }
        self.adopted.lock().unwrap().push(*network);
        Ok(())
    }
}

/// The node data token as EmberZNet stores it (`tokTypeStackNodeData`):
/// a network, and none (the token's default).
#[test]
fn the_node_data_token_says_which_network_is_stored() {
    let mut v = vec![0x62, 0x1A, 0x08, 15, 2, 1, 0x00, 0x00];
    v.extend_from_slice(&[0xDD; 8]);
    assert_eq!(
        StoredNetwork::parse(&v),
        StoredNetwork::Network(StoredNode {
            pan_id: 0x1A62,
            ext_pan_id: [0xDD; 8],
            channel: 15,
            node_type: NodeType::COORDINATOR,
            node_id: 0,
            children: None,
        })
    );
    let mut none = vec![0xFF, 0xFF, 0xFF, 0, 0, 0, 0, 0];
    none.extend_from_slice(&[0; 8]);
    assert_eq!(StoredNetwork::parse(&none), StoredNetwork::None);
    assert_eq!(StoredNetwork::parse(&v[..15]), StoredNetwork::Unreadable);
    assert_eq!(StoredNetwork::parse(&[]), StoredNetwork::Unreadable);
}

/// Before `networkInit` the gate learns what the NCP stores
/// (`getValue(TOKEN_STACK_NODE_DATA)`) in each EZSP version's encoding,
/// and for a held network its children where the token interface reads
/// them (EZSP 13+); a blank NCP and one that refuses the value too.
#[test]
fn the_gate_learns_the_stored_network_in_every_ezsp_version() {
    for v in [8, 9, 12, 13, 14, 16, 18, 19] {
        let mut cfg = SimConfig {
            network_formed: true,
            token_interface: v >= 13,
            ..sim(v)
        };
        cfg.network.pan_id = 0x2B3C;
        cfg.network.radio_channel = 20;
        cfg.network.extended_pan_id = [0xAB; 8];
        cfg.children = (1..=3)
            .map(|i| ChildData {
                eui64: Eui64::from_u64(0x10 + i),
                node_type: NodeType::SLEEPY_END_DEVICE,
                id: 0x1000 + i as u16,
                ..ChildData::default()
            })
            .collect();
        let gate = OwnerGate::owner([0xEE; 8]);
        let mut o = opts();
        o.network_gate = Some(gate.clone());
        let mut rig = Rig::with(cfg.clone(), o, Faults::none(), EVENT_SLOTS);
        rig.next_up();
        let stored = StoredNode {
            pan_id: 0x2B3C,
            ext_pan_id: [0xAB; 8],
            channel: 20,
            node_type: NodeType::COORDINATOR,
            node_id: 0,
            children: None,
        };
        assert_eq!(
            *gate.stored.lock().unwrap(),
            [StoredNetwork::Network(stored)],
            "EZSP {v}"
        );
        let children = (v >= 13).then_some(3);
        assert_eq!(
            *gate.held.lock().unwrap(),
            [StoredNetwork::Network(StoredNode { children, ..stored })],
            "EZSP {v}"
        );
        assert!(!rig.commands().contains(&id::NETWORK_INIT), "EZSP {v}");
        rig.finish();

        // A blank NCP: nothing stored; refused: not known.
        for (formed, readable, want) in [
            (false, true, StoredNetwork::None),
            (true, false, StoredNetwork::Unreadable),
        ] {
            let cfg = SimConfig {
                network_formed: formed,
                node_data_readable: readable,
                ..sim(v)
            };
            let gate = OwnerGate::owner([0xEE; 8]);
            let mut o = opts();
            o.network_gate = Some(gate.clone());
            let mut rig = Rig::with(cfg, o, Faults::none(), EVENT_SLOTS);
            rig.next_up();
            assert_eq!(*gate.stored.lock().unwrap(), [want], "EZSP {v}");
            rig.finish();
        }
    }
}

/// The operator adopts a held network (`bring_up_stored`): `networkInit`
/// in the same session, the network reported up once the gate saved its
/// ownership (`NetworkGate::adopted`, before the report); the NCP's later
/// sessions bring it up because the gate then owns it. Without a held
/// network (or on a blank NCP) it is refused.
#[test]
fn the_operator_brings_a_held_network_up() {
    let cfg = SimConfig {
        network_formed: true,
        ..sim(9)
    };
    let stick = cfg.effective_eui64().0;
    let gate = OwnerGate::owner([0xEE; 8]);
    let mut o = opts();
    o.network_gate = Some(gate.clone());
    let mut rig = Rig::with(cfg, o, Faults::none(), EVENT_SLOTS);
    let epoch = rig.next_up();
    assert!(!rig.commands().contains(&id::NETWORK_INIT));
    rig.admin.bring_up_stored().unwrap();
    assert!(rig.sim.ncp(|n| n.network_up()));
    let st = rig.coord().status();
    assert_eq!(st.network_state, NetState::Up);
    assert_eq!(st.epoch, Some(epoch), "the same session");
    assert!(
        matches!(st.ownership, NetworkOwnership::Observed(n) if n.ext_pan_id == [0xDD; 8]),
        "{:?}",
        st.ownership
    );
    let saved: Vec<_> = gate
        .adopted
        .lock()
        .unwrap()
        .iter()
        .map(|n| (n.ext_pan_id, n.coordinator_ieee))
        .collect();
    assert_eq!(saved, [([0xDD; 8], stick)]);
    let e = rig.admin.bring_up_stored().unwrap_err();
    assert!(
        matches!(
            e.meaning(),
            CoordError::Backend {
                kind: Kind::InvalidState,
                ..
            }
        ),
        "{e:?}"
    );
    // An NCP reset: up again, the gate owning it now.
    rig.sim.ncp(|n| n.spontaneous_reset(ResetCode::WATCHDOG));
    rig.next_up();
    assert!(rig.sim.ncp(|n| n.network_up()), "adopted: brought up");
    assert_eq!(gate.asked.lock().unwrap().len(), 2);
    rig.finish();

    // A blank NCP: nothing held, nothing to bring up.
    let cfg = SimConfig {
        network_formed: false,
        ..sim(13)
    };
    let gate = OwnerGate::owner([0xEE; 8]);
    let mut o = opts();
    o.network_gate = Some(gate.clone());
    let mut rig = Rig::with(cfg, o, Faults::none(), EVENT_SLOTS);
    rig.next_up();
    assert_eq!(rig.coord().status().ownership, NetworkOwnership::Unknown);
    assert!(rig.admin.bring_up_stored().is_err());
    rig.finish();
}

fn network_inits(rig: &Rig) -> usize {
    rig.commands()
        .iter()
        .filter(|c| **c == id::NETWORK_INIT)
        .count()
}

/// Nothing in the worker outlives an adoption: once the stick stores
/// another network (another tool formed one on it), its next session asks
/// the gate, which holds it; it never comes up.
#[test]
fn an_adopted_stick_that_stores_another_network_is_held_again() {
    let cfg = SimConfig {
        network_formed: true,
        ..sim(13)
    };
    let gate = OwnerGate::owner([0xEE; 8]);
    let mut o = opts();
    o.network_gate = Some(gate.clone());
    let mut rig = Rig::with(cfg, o, Faults::none(), EVENT_SLOTS);
    rig.next_up();
    rig.admin.bring_up_stored().unwrap();
    assert!(rig.sim.ncp(|n| n.network_up()));
    rig.sim.ncp(|n| {
        n.config_mut().network.extended_pan_id = [0xAB; 8];
        n.config_mut().network.pan_id = 0x2B3C;
        n.spontaneous_reset(ResetCode::WATCHDOG);
    });
    rig.next_up();
    assert!(!rig.sim.ncp(|n| n.network_up()), "another network: held");
    assert_eq!(network_inits(&rig), 1, "only the adopt's networkInit");
    let st = rig.coord().status();
    assert_eq!(
        (st.network_state, st.ownership),
        (NetState::None, NetworkOwnership::Unknown)
    );
    assert!(matches!(
        gate.held.lock().unwrap().last(),
        Some(StoredNetwork::Network(n)) if n.ext_pan_id == [0xAB; 8] && n.pan_id == 0x2B3C
    ));
    rig.finish();
}

/// An adopt that fails once `networkInit` went out (no NETWORK_UP, the
/// ownership not saved) answers an error and ends the session: the NCP's
/// reset takes the network down, the next session asks the gate, which
/// holds it (no `networkInit`); the operator's retry works.
#[test]
fn a_failed_adoption_stays_held_and_may_be_retried() {
    for lost_up in [true, false] {
        let cfg = SimConfig {
            network_formed: true,
            network_up_lost: lost_up,
            ..sim(13)
        };
        let gate = OwnerGate::owner([0xEE; 8]);
        gate.refuse_adopt
            .store(!lost_up, std::sync::atomic::Ordering::SeqCst);
        let mut o = opts();
        o.network_gate = Some(gate.clone());
        let mut rig = Rig::with(cfg, o, Faults::none(), EVENT_SLOTS);
        let epoch = rig.next_up();
        let e = rig.admin.bring_up_stored().unwrap_err();
        if lost_up {
            assert_eq!(e.meaning(), &CoordError::Timeout, "{e:?}");
        } else {
            assert!(e.to_string().contains("not saved"), "{e}");
        }
        assert_ne!(rig.next_up(), epoch, "a new session");
        assert!(!rig.sim.ncp(|n| n.network_up()), "taken down: {lost_up}");
        assert_eq!(network_inits(&rig), 1, "held again: {lost_up}");
        assert_eq!(gate.held.lock().unwrap().len(), 2);
        assert!(gate.adopted.lock().unwrap().is_empty());
        assert_eq!(rig.coord().status().network_state, NetState::None);

        rig.sim.ncp(|n| n.config_mut().network_up_lost = false);
        gate.refuse_adopt
            .store(false, std::sync::atomic::Ordering::SeqCst);
        rig.admin.bring_up_stored().unwrap();
        assert!(rig.sim.ncp(|n| n.network_up()));
        assert_eq!(rig.coord().status().network_state, NetState::Up);
        assert_eq!(gate.adopted.lock().unwrap().len(), 1);
        rig.finish();
    }
}

#[test]
fn a_held_stored_network_is_never_brought_up_and_waits_for_the_operator() {
    let cfg = SimConfig {
        network_formed: true,
        ..sim(13)
    };
    let stick = cfg.eui64.0;
    let gate = OwnerGate::owner([0xEE; 8]);
    let mut o = opts();
    o.network_gate = Some(gate.clone());
    let mut rig = Rig::with(cfg.clone(), o, Faults::none(), EVENT_SLOTS);
    rig.next_up();
    assert_eq!(*gate.asked.lock().unwrap(), [stick]);
    assert!(
        !rig.commands().contains(&id::NETWORK_INIT),
        "no networkInit"
    );
    assert!(!rig.sim.ncp(|n| n.network_up()));
    let st = rig.coord().status();
    assert_eq!(
        (st.network_state, st.ownership),
        (NetState::None, NetworkOwnership::Unknown)
    );
    // Nothing is formed over it, nor restored, without the operator.
    let e = rig.admin.form(FormParams::default()).unwrap_err();
    assert!(
        matches!(
            e.meaning(),
            CoordError::Backend {
                kind: Kind::InvalidState,
                ..
            }
        ),
        "{e:?}"
    );
    assert!(!rig.commands().contains(&id::FORM_NETWORK));
    assert!(
        rig.sim.ncp(|n| n.config().network_formed),
        "stored network untouched"
    );
    // The operator's leave/reset, then form: a new network of the hub's.
    rig.admin.leave_reset(false).unwrap();
    assert_eq!(rig.coord().status().ownership, NetworkOwnership::NoNetwork);
    rig.admin
        .form(FormParams {
            channel_mask: 1 << 15,
            ..FormParams::default()
        })
        .unwrap();
    assert!(rig.sim.ncp(|n| n.network_up()));
    rig.finish();

    // The NCP the hub owns comes up as before.
    let gate = OwnerGate::owner(stick);
    let mut o = opts();
    o.network_gate = Some(gate);
    let mut rig = Rig::with(cfg, o, Faults::none(), EVENT_SLOTS);
    rig.next_up();
    assert!(rig.commands().contains(&id::NETWORK_INIT));
    assert_eq!(rig.coord().status().network_state, NetState::Up);
    rig.finish();
}

/// Reported once, and the state stays `Incompatible` while the worker
/// tries again (every `retry_max`).
#[test]
fn an_incompatible_ncp_is_reported_once_and_aps_refused() {
    let mut o = opts();
    o.retry_max = Duration::from_secs(1);
    let mut rig = Rig::with(sim(7), o, Faults::none(), EVENT_SLOTS);
    let incompatible =
        |e: &CoordEvent| matches!(e, CoordEvent::Session(s) if **s == SessionEvent::Incompatible);
    rig.until("incompatible", |l| l.iter().any(incompatible));
    let versions = |r: &Rig| r.commands().iter().filter(|c| **c == id::VERSION).count();
    let tried = versions(&rig);
    let t = Instant::now();
    while versions(&rig) < tried + 2 {
        assert_eq!(rig.coord().status().session, SessionState::Incompatible);
        assert_eq!(
            rig.coord().submit(unicast(1), None),
            Err(CoordError::LinkDown)
        );
        assert!(t.elapsed() < T);
        thread::sleep(Duration::from_millis(1));
    }
    rig.drain();
    assert_eq!(rig.log.iter().filter(|e| incompatible(e)).count(), 1);
    rig.finish();
}

// ------------------------------------------------------------ requests

#[test]
fn aps_outcomes_follow_the_message_sent_handler() {
    let mut rig = Rig::new(sim(13));
    rig.next_up();
    let acked = rig.submit(unicast(0x1234));
    let unacked = rig.submit(aps(ApsDst::Nwk(0x1234), false));
    let group = rig.submit(aps(ApsDst::Group(0x1001), false));
    let bcast = rig.submit(aps(ApsDst::Nwk(0xFFFD), false));
    assert_eq!(rig.outcome(acked), Terminal::Delivered);
    assert_eq!(rig.outcome(unacked), Terminal::Sent);
    assert_eq!(rig.outcome(group), Terminal::Sent);
    assert_eq!(rig.outcome(bcast), Terminal::Sent);
    for id in [acked, unacked, group, bcast] {
        assert_eq!(
            progress(&rig.log, id).map(|(_, p)| p),
            Some(Progress::Accepted { zcl_tsn: None })
        );
    }
    let sent = rig.sent();
    assert!(
        matches!(&sent[0], Command::SendUnicast { index_or_destination: 0x1234, aps, .. }
        if aps.options.contains(ApsOptions::RETRY) && aps.options.contains(ApsOptions::ENABLE_ROUTE_DISCOVERY))
    );
    assert!(
        matches!(&sent[1], Command::SendUnicast { aps, .. } if !aps.options.contains(ApsOptions::RETRY))
    );
    assert!(matches!(&sent[2], Command::SendMulticast { aps, .. } if aps.group_id == 0x1001));
    assert!(matches!(
        &sent[3],
        Command::SendBroadcast {
            destination: 0xFFFD,
            ..
        }
    ));

    rig.sim
        .ncp(|n| n.config_mut().unicast_delivery = Delivery::Failed);
    let lost = rig.submit(unicast(0x1234));
    match rig.outcome(lost) {
        Terminal::NotDelivered(CoordError::NoAck(code)) => {
            assert_eq!((code.backend, code.value), (BackendKind::Ezsp, 0x66))
        }
        t => panic!("{t:?}"),
    }
    // Network down: the NCP refuses.
    rig.sim
        .ncp(|n| n.config_mut().unicast_delivery = Delivery::Delivered);
    let unknown = rig.submit(aps(ApsDst::Ieee(0x00AB_CDEF_0000_0001), true));
    match rig.outcome(unknown) {
        Terminal::Refused(e) => {
            assert!(matches!(
                e.meaning(),
                CoordError::Backend {
                    kind: Kind::NoRoute,
                    ..
                }
            ))
        }
        t => panic!("{t:?}"),
    }
    rig.finish();
}

/// Design §2.2: a terminal never precedes an indication that the NCP
/// sent before it, and `Accepted` precedes the terminal.
#[test]
fn a_terminal_never_overtakes_an_indication_sent_before_it() {
    let mut rig = Rig::new(sim(13));
    rig.next_up();
    rig.sim.ncp(|n| n.hold_message_sent(true));
    let id = rig.submit(unicast(0x1234));
    rig.sim_until("send", |n| n.held_message_sent() == 1);
    rig.inject(|n| incoming(n, 0x1234, 0x0104, 6, &[0x18, 0x01, 0x0B, 0x01, 0x00]));
    rig.sim.ncp(|n| {
        n.hold_message_sent(false);
        n.release_message_sent(1);
    });
    assert_eq!(rig.outcome(id), Terminal::Delivered);
    let ind = position(
        &rig.log,
        |e| matches!(e, CoordEvent::Indication(i) if i.src_nwk == 0x1234),
    );
    let (accepted, _) = progress(&rig.log, id).unwrap();
    let (done, _) = terminal(&rig.log, id).unwrap();
    assert!(
        accepted < ind.unwrap() && ind.unwrap() < done,
        "{:#?}",
        rig.log
    );
    rig.finish();
}

/// An outcome the response decides (here a refusal) follows the
/// callbacks the NCP sent before that response.
#[test]
fn a_refusal_follows_the_callbacks_sent_before_the_response() {
    let mut rig = Rig::new(sim(13));
    rig.next_up();
    rig.sim.ncp(|n| {
        let cb = incoming(n, 0x0BAD, 0x0104, 6, &[0x01]);
        n.callback_before_next_response(cb);
        n.busy_sends(1);
    });
    let id = rig.submit(unicast(0x1234));
    assert_eq!(rig.outcome(id), Terminal::Refused(CoordError::Busy));
    let ind = position(
        &rig.log,
        |e| matches!(e, CoordEvent::Indication(i) if i.src_nwk == 0x0BAD),
    );
    assert!(
        ind.unwrap() < terminal(&rig.log, id).unwrap().0,
        "{:#?}",
        rig.log
    );
    rig.finish();
}

/// A request to an IEEE address the NCP does not know is refused after
/// the callbacks that came before the lookup's response.
#[test]
fn an_unknown_ieee_is_refused_after_the_callbacks_sent_before_the_lookup() {
    let mut rig = Rig::new(sim(14));
    rig.next_up();
    rig.sim.ncp(|n| {
        let cb = incoming(n, 0x0BAD, 0x0104, 6, &[0x01]);
        n.callback_before_next_response(cb);
    });
    let id = rig.submit(aps(ApsDst::Ieee(0x00AB_CDEF_0000_0002), true));
    assert!(matches!(rig.outcome(id), Terminal::Refused(_)));
    let ind = position(
        &rig.log,
        |e| matches!(e, CoordEvent::Indication(i) if i.src_nwk == 0x0BAD),
    );
    assert!(
        ind.unwrap() < terminal(&rig.log, id).unwrap().0,
        "{:#?}",
        rig.log
    );
    rig.finish();
}

/// A `messageSentHandler` that came before the deadline, while the
/// application was behind, decides the outcome: the deadline is checked
/// only after the callbacks that came before it.
#[test]
fn a_deadline_does_not_overtake_a_message_sent_handler_already_received() {
    let mut rig = Rig::with(sim(13), opts(), Faults::none(), 2);
    rig.next_up();
    rig.sim.ncp(|n| n.hold_message_sent(true));
    let id = rig
        .coord()
        .submit(unicast(0x1234), Some(Duration::from_secs(3)))
        .unwrap();
    rig.ids.push(id);
    rig.sim_until("sent", |n| n.held_message_sent() == 1);
    rig.drain();
    // The application falls behind: its queue (2) fills up.
    for i in 0..8 {
        rig.inject(|n| incoming(n, 0x1234, 0x0104, 6, &[i]));
    }
    rig.sim.ncp(|n| {
        n.hold_message_sent(false);
        n.release_message_sent(1);
    });
    // 6 s of virtual time with nobody draining: past the deadline.
    thread::sleep(Duration::from_millis(600));
    assert_eq!(rig.outcome(id), Terminal::Delivered);
    rig.finish();
}

/// Control requests are barriers; `submit` never waits, even while the
/// worker waits for the NCP; a request cancelled before it was taken ends
/// `Cancelled`.
#[test]
fn control_requests_are_barriers_and_submit_never_waits() {
    let mut rig = Rig::new(sim(13));
    rig.next_up();
    rig.sim
        .ncp(|n| n.stall(Some(id::SET_MULTICAST_TABLE_ENTRY)));
    let t = Instant::now();
    let group = rig.submit(Request::Group {
        endpoint: 1,
        group: 0x1001,
        add: true,
    });
    let first = rig.submit(unicast(0x1234));
    let cancelled = rig.submit(unicast(0x1234));
    rig.coord().cancel(cancelled);
    assert!(t.elapsed() < Duration::from_millis(50), "{:?}", t.elapsed());
    rig.sim_until("group sent", |n| {
        n.commands().contains(&id::SET_MULTICAST_TABLE_ENTRY)
    });
    thread::sleep(Duration::from_millis(50));
    assert!(
        !rig.commands().contains(&id::SEND_UNICAST),
        "nothing passes the barrier"
    );
    // The NCP never answers: the command times out (2 s).
    assert_eq!(rig.outcome(group), Terminal::Unknown(CoordError::Timeout));
    rig.sim.ncp(|n| n.stall(None));
    assert_eq!(rig.outcome(first), Terminal::Delivered);
    assert_eq!(rig.outcome(cancelled), Terminal::Cancelled);
    let c = rig.commands();
    assert!(index_of(&c, id::SET_MULTICAST_TABLE_ENTRY) < index_of(&c, id::SEND_UNICAST));
    let order: Vec<RequestId> = rig
        .log
        .iter()
        .filter_map(|e| match e {
            CoordEvent::Done { id, .. } => Some(*id),
            _ => None,
        })
        .collect();
    assert_eq!(order, [group, cancelled, first]);
    assert_eq!(rig.coord().queued().0, 0);
    rig.finish();
}

/// Tables the NCP's memory does not hold as asked: the most that fits is
/// set (the source route table, last, takes what is left), the
/// capabilities say what the NCP took, and after an NCP reset the next
/// session sets the fitted values at once, without trying again.
#[test]
fn tables_that_do_not_fit_the_ncp_take_what_fits() {
    let mut cfg = sim(13);
    // As SONOFF's image: 26 neighbors, more than the hub asks for (16).
    cfg.config_values = vec![(ConfigId::NEIGHBOR_TABLE_SIZE, 26)];
    // The image's tables take 1832 B; everything asked but the source
    // routes 3000 B: 400 B (50 routes) are left.
    cfg.table_memory = Some(3400);
    let mut rig = Rig::with(cfg, opts(), Faults::none(), EVENT_SLOTS);
    rig.next_up();
    let caps = rig.coord().status().caps.unwrap();
    assert_eq!(
        caps.tables.neighbors,
        Some(26),
        "the NCP's own, not lowered"
    );
    assert_eq!(caps.tables.multicast, Some(16));
    assert_eq!(caps.tables.address_map, Some(16));
    assert_eq!(caps.tables.children, Some(32));
    assert_eq!(caps.max_in_flight, 32);
    assert_eq!(caps.tables.source_routes, Some(50), "200 down to what fits");
    let sets = |c: &[u16]| {
        c.iter()
            .filter(|f| **f == id::SET_CONFIGURATION_VALUE)
            .count()
    };
    let first = sets(&rig.commands());
    // Neighbors (16) and broadcasts (15) are the NCP's own already: not
    // set.
    let asked = DEFAULT_CONFIG.len() - 2;
    // 200, 175, 150, 125, 100 and 75 refused, 50 taken.
    assert_eq!(first, asked + 6);
    rig.sim.ncp(|n| n.spontaneous_reset(ResetCode::WATCHDOG));
    rig.next_up();
    assert_eq!(
        sets(&rig.commands()) - first,
        asked,
        "one command per value"
    );
    assert_eq!(
        rig.sim
            .ncp(|n| n.configuration(ConfigId::SOURCE_ROUTE_TABLE_SIZE)),
        Some(50)
    );
    assert_eq!(
        rig.coord().status().caps.unwrap().tables.source_routes,
        Some(50)
    );
    rig.finish();
}

/// Acknowledged unicasts beyond the NCP's APS unicast slots wait in the
/// queue, in order (design §3.6), instead of being refused by the NCP.
#[test]
fn unicasts_beyond_the_ncp_slots_wait_in_order() {
    let (cfg, o) = aps_slots(2);
    let mut rig = Rig::with(cfg, o, Faults::none(), EVENT_SLOTS);
    rig.next_up();
    assert_eq!(rig.coord().status().caps.unwrap().max_in_flight, 2);
    rig.sim.ncp(|n| n.hold_message_sent(true));
    let ids: Vec<RequestId> = (0..4).map(|_| rig.submit(unicast(0x1234))).collect();
    rig.sim_until("two sent", |n| n.held_message_sent() == 2);
    thread::sleep(Duration::from_millis(50));
    assert_eq!(rig.sent().len(), 2, "the others wait for a slot");
    rig.sim.ncp(|n| n.release_message_sent(1));
    rig.sim_until("third sent", |n| n.sent().len() == 3);
    rig.sim.ncp(|n| {
        n.hold_message_sent(false);
        n.release_message_sent(usize::MAX);
    });
    for id in &ids {
        assert_eq!(rig.outcome(*id), Terminal::Delivered);
    }
    let done: Vec<usize> = ids
        .iter()
        .map(|id| terminal(&rig.log, *id).unwrap().0)
        .collect();
    assert!(done.windows(2).all(|w| w[0] < w[1]), "in order");
    rig.finish();
}

/// NCP buffer exhaustion (MAX_MESSAGE_LIMIT_REACHED) is the plain
/// `Refused(Busy)` the application counts as busy.
#[test]
fn ncp_buffer_exhaustion_is_refused_busy() {
    let mut rig = Rig::new(sim(14));
    rig.next_up();
    rig.sim.ncp(|n| n.busy_sends(1));
    let busy = rig.submit(unicast(0x1234));
    let next = rig.submit(unicast(0x1234));
    assert_eq!(rig.outcome(busy), Terminal::Refused(CoordError::Busy));
    assert_eq!(rig.outcome(next), Terminal::Delivered);
    rig.finish();
}

#[test]
fn requests_beyond_the_command_cap_are_refused() {
    let mut o = opts();
    o.host.command_timeout = Duration::from_secs(60);
    let mut rig = Rig::with(sim(13), o, Faults::none(), EVENT_SLOTS);
    rig.next_up();
    rig.sim
        .ncp(|n| n.stall(Some(id::SET_MULTICAST_TABLE_ENTRY)));
    rig.submit(Request::Group {
        endpoint: 1,
        group: 1,
        add: true,
    });
    rig.sim_until("group sent", |n| {
        n.commands().contains(&id::SET_MULTICAST_TABLE_ENTRY)
    });
    for _ in 0..COMMAND_CAP {
        rig.submit(unicast(0x1234));
    }
    assert_eq!(
        rig.coord().submit(unicast(0x1234), None),
        Err(CoordError::Busy)
    );
    assert_eq!(rig.coord().queued(), (COMMAND_CAP, COMMAND_CAP));
    rig.coord.take().unwrap().shutdown();
}

#[test]
fn gp_requests_are_refused_and_firmware_update_is_not_offered_yet() {
    let mut rig = Rig::new(sim(13));
    rig.next_up();
    let gp = Request::Gp(hub_coord::GpRequest::SinkConfig {
        mode: 1,
        communication_mode: 2,
        group: 0x0B84,
        exit_mode: 2,
        window_s: 180,
        security_level: 0,
        groupcast_radius: 0,
    });
    let e = rig.coord().submit(gp, None).unwrap_err();
    assert_eq!(*e.meaning(), CoordError::Unsupported);
    assert!(rig.admin.firmware().is_none());
    // A GP frame from the NCP goes to the GP path (counted, no event).
    rig.inject(|_| Callback::Unknown {
        frame_id: id::GPEP_INCOMING_MESSAGE_HANDLER,
        params: vec![0; 24],
    });
    let id = rig.submit(unicast(0x1234));
    rig.outcome(id);
    let d = rig.admin.diagnostics(0xFF, false);
    let gp = d
        .host_link
        .iter()
        .find(|c| c.name == Some("gp_frames_ignored"));
    assert_eq!(gp.map(|c| c.value), Some(1));
    assert!(!rig.log.iter().any(|e| matches!(e, CoordEvent::Gp(_))));
    rig.finish();
}

// ------------------------------------------------------------ session loss

/// With a traffic gate (an application that decides network ownership,
/// `NcpNv`): the request queued behind the one on the NCP is not sent in
/// the next session, which may run another network; it ends
/// `Refused(LinkDown)`. The worker closes the gate for each new session's
/// epoch; requests go out once the application opens that epoch, and an
/// opening for an earlier session does not count.
#[test]
fn with_a_traffic_gate_queued_requests_do_not_outlive_the_session() {
    use std::sync::atomic::{AtomicU32, Ordering};
    let gate = Arc::new(AtomicU32::new(0));
    let open = |epoch: u32| {
        gate.compare_exchange(
            traffic_closed(epoch),
            traffic_closed(epoch) | 1,
            Ordering::SeqCst,
            Ordering::SeqCst,
        )
        .is_ok()
    };
    let (cfg, mut o) = aps_slots(1);
    o.traffic = Some(gate.clone());
    let mut rig = Rig::with(cfg, o, Faults::none(), EVENT_SLOTS);
    let first = rig.next_up();
    assert_eq!(
        gate.load(Ordering::SeqCst),
        traffic_closed(first),
        "closed until the application decides"
    );
    assert!(open(first));
    rig.sim.ncp(|n| n.hold_message_sent(true));
    let a = rig.submit(unicast(0x1234));
    let b = rig.submit(unicast(0x5678));
    rig.sim_until("a sent", |n| n.held_message_sent() == 1);
    rig.sim.ncp(|n| {
        n.hold_message_sent(false);
        n.spontaneous_reset(ResetCode::WATCHDOG);
    });
    let b_t = rig.outcome(b);
    assert!(
        matches!(&b_t, Terminal::Refused(e) if *e.meaning() == CoordError::LinkDown),
        "{b_t:?}"
    );
    assert!(matches!(rig.outcome(a), Terminal::Unknown(_)));
    let second = rig.next_up();
    assert_ne!(second, first);
    let to = |dst: u16| move |c: &Command| matches!(c, Command::SendUnicast { index_or_destination, .. } if *index_or_destination == dst);
    // A late decision about the first session opens nothing.
    assert!(!open(first));
    gate.store(traffic_closed(first) | 1, Ordering::SeqCst);
    let c = rig.submit(unicast(0x5678));
    assert!(matches!(rig.outcome(c), Terminal::Refused(_)));
    assert!(!rig.sent().iter().any(to(0x5678)), "{:?}", rig.sent());
    // The decision about this session opens it.
    gate.store(traffic_closed(second), Ordering::SeqCst);
    assert!(open(second));
    let d = rig.submit(unicast(0x5678));
    assert_eq!(rig.outcome(d), Terminal::Delivered);
    rig.finish();
}

/// With `traffic_hold`: a request queued before the application decides
/// about a new session waits for the decision and goes out once the flag
/// opens for that session, for at most the hold; those queued when a
/// session ends still end at once.
#[test]
fn with_a_traffic_hold_requests_wait_for_the_decision_about_a_new_session() {
    use std::sync::atomic::{AtomicU32, Ordering};
    let gate = Arc::new(AtomicU32::new(0));
    let open = |epoch: u32| {
        gate.compare_exchange(
            traffic_closed(epoch),
            traffic_closed(epoch) | 1,
            Ordering::SeqCst,
            Ordering::SeqCst,
        )
        .is_ok()
    };
    let to = |dst: u16| move |c: &Command| matches!(c, Command::SendUnicast { index_or_destination, .. } if *index_or_destination == dst);
    let refused =
        |t: &Terminal| matches!(t, Terminal::Refused(e) if *e.meaning() == CoordError::LinkDown);
    let (cfg, mut o) = aps_slots(1);
    o.traffic = Some(gate.clone());
    o.traffic_hold = Duration::from_secs(5);
    let mut rig = Rig::with(cfg, o, Faults::none(), EVENT_SLOTS);
    // Queued before the first session: held until the decision.
    let a = rig.submit(unicast(0x1234));
    let first = rig.next_up();
    thread::sleep(Duration::from_millis(50));
    rig.drain();
    assert!(terminal(&rig.log, a).is_none(), "held: {:#?}", rig.log);
    assert!(
        !rig.sent().iter().any(to(0x1234)),
        "nothing sent before the decision"
    );
    assert!(open(first));
    assert_eq!(rig.outcome(a), Terminal::Delivered);
    // Queued when the session ends: ended at once.
    rig.sim.ncp(|n| n.hold_message_sent(true));
    let b = rig.submit(unicast(0x1234));
    let c = rig.submit(unicast(0x5678));
    rig.sim_until("b sent", |n| n.held_message_sent() == 1);
    rig.sim.ncp(|n| {
        n.hold_message_sent(false);
        n.spontaneous_reset(ResetCode::WATCHDOG);
    });
    let c_t = rig.outcome(c);
    assert!(refused(&c_t), "{c_t:?}");
    assert!(matches!(rig.outcome(b), Terminal::Unknown(_)));
    rig.next_up();
    // No decision within the hold: refused, never sent.
    let d = rig.submit(unicast(0x5678));
    let d_t = rig.outcome(d);
    assert!(refused(&d_t), "{d_t:?}");
    assert!(!rig.sent().iter().any(to(0x5678)), "{:?}", rig.sent());
    rig.finish();
}

/// Requests the application cancels while they wait for an absent NCP (a
/// traffic hold, the worker resetting it) end `Cancelled` when the hold
/// ends, and leave no cancellation behind, episode after episode.
#[test]
fn cancellations_of_requests_ended_unsent_are_forgotten() {
    let mut cfg = sim(13);
    cfg.boot_ms = 3_600_000;
    let mut o = opts();
    o.host.ash.rstack_timeout_ms = 300;
    o.host.ash.reset_retries = 0;
    o.traffic = Some(Arc::new(std::sync::atomic::AtomicU32::new(0)));
    o.traffic_hold = Duration::from_secs(2);
    let mut rig = Rig::with(cfg, o, Faults::none(), EVENT_SLOTS);
    // Cancelled within the hold.
    let ids: Vec<RequestId> = (0..5).map(|_| rig.submit(unicast(0x1234))).collect();
    for id in &ids {
        rig.coord().cancel(*id);
    }
    for id in ids {
        assert_eq!(rig.outcome(id), Terminal::Cancelled);
    }
    assert_eq!(rig.coord().cancels_kept(), 0);
    // After it: ended at once, or cancelled first.
    for _ in 0..5 {
        let id = rig.submit(unicast(0x1234));
        rig.coord().cancel(id);
        let t = rig.outcome(id);
        assert!(
            matches!(t, Terminal::Cancelled | Terminal::Refused(_)),
            "{t:?}"
        );
        assert_eq!(rig.coord().cancels_kept(), 0);
    }
    rig.finish();
}

/// An NCP reset: `Down`, then the request on the NCP ends
/// `Unknown(DeliveryUnknown)` (EZSP loses it, design §2.2); the queued one
/// goes out after the next `Up`, in a new epoch.
#[test]
fn an_ncp_reset_ends_requests_on_the_ncp_at_down_and_sends_the_queued_after_up() {
    let (cfg, o) = aps_slots(1);
    let mut rig = Rig::with(cfg, o, Faults::none(), EVENT_SLOTS);
    let epoch = rig.next_up();
    rig.sim.ncp(|n| n.hold_message_sent(true));
    let a = rig.submit(unicast(0x1234));
    let b = rig.submit(unicast(0x5678));
    rig.sim_until("a sent", |n| n.held_message_sent() == 1);
    rig.sim.ncp(|n| {
        n.hold_message_sent(false);
        n.spontaneous_reset(ResetCode::WATCHDOG);
    });
    assert_eq!(rig.outcome(b), Terminal::Delivered);
    let down_at = position(&rig.log, down).expect("down");
    let (a_at, a_t) = terminal(&rig.log, a).unwrap();
    assert!(
        matches!(a_t, Terminal::Unknown(e) if *e.meaning() == CoordError::DeliveryUnknown),
        "{a_t:?}"
    );
    assert!(down_at < a_at, "{:#?}", rig.log);
    let up_again = rig
        .log
        .iter()
        .enumerate()
        .skip(down_at)
        .find_map(|(i, e)| up(e).map(|ep| (i, ep)))
        .unwrap();
    assert_ne!(up_again.1, epoch);
    assert!(terminal(&rig.log, b).unwrap().0 > up_again.0);
    // The second session did the whole start again.
    let c = rig.commands();
    assert_eq!(c.iter().filter(|f| **f == id::NETWORK_INIT).count(), 2);
    rig.finish();
}

/// A reset right behind the response: `Accepted`, `Down`, then `Unknown`.
#[test]
fn a_reset_right_after_the_response_ends_the_request_unknown() {
    let mut rig = Rig::new(sim(18));
    rig.next_up();
    rig.sim
        .ncp(|n| n.fail_after_next_response(LinkFault::Reset(ResetCode::POWER_ON)));
    let id = rig.submit(unicast(0x1234));
    let t = rig.outcome(id);
    assert!(
        matches!(&t, Terminal::Unknown(e) if *e.meaning() == CoordError::DeliveryUnknown),
        "{t:?}"
    );
    rig.next_up();
    let (accepted, _) = progress(&rig.log, id).unwrap();
    let down_at = position(&rig.log, down).unwrap();
    assert!(accepted < down_at && down_at < terminal(&rig.log, id).unwrap().0);
    rig.finish();
}

/// The operator's TX power of an earlier run (the hub keeps it) is applied
/// in the first session already.
#[test]
fn a_kept_tx_power_is_applied_from_the_first_session() {
    let o = EzspOptions {
        tx_power: Some(-3),
        ..opts()
    };
    let mut rig = Rig::with(sim(13), o, Faults::none(), EVENT_SLOTS);
    rig.next_up();
    assert_eq!(rig.admin.tx_power_setting(), Some(-3));
    assert_eq!(rig.sim.ncp(|n| n.config().network.radio_tx_power), -3);
    rig.finish();
}

/// `setManufacturerCode` in both layouts (no status up to EZSP 13,
/// `sl_status_t` from 14): the node descriptor's code until the NCP's next
/// reset, which gives the image's back (the hub sets it again).
#[test]
fn the_manufacturer_code_is_set_until_the_next_reset() {
    for v in [13, 18, 19] {
        let mut rig = Rig::new(sim(v));
        rig.next_up();
        assert!(rig.coord().status().caps.unwrap().manufacturer_code);
        let id = rig.submit(Request::ManufacturerCode { code: 0x115F });
        assert_eq!(rig.outcome(id), Terminal::Done(Reply::None), "EZSP {v}");
        assert_eq!(rig.sim.ncp(|n| n.manufacturer_code()), 0x115F);
        rig.sim.ncp(|n| n.spontaneous_reset(ResetCode::WATCHDOG));
        rig.next_up();
        assert_eq!(
            rig.sim.ncp(|n| n.manufacturer_code()),
            crate::sim::SIM_IMAGE_MANUFACTURER_CODE
        );
        rig.finish();
    }
}

/// The multicast table and the endpoints are RAM on the NCP: written again
/// in the next session; so is the operator's TX power.
#[test]
fn groups_endpoints_and_tx_power_are_restored_after_a_reset() {
    let mut rig = Rig::new(sim(13));
    rig.next_up();
    let add = rig.submit(Request::Group {
        endpoint: 1,
        group: 0x1001,
        add: true,
    });
    let again = rig.submit(Request::Group {
        endpoint: 1,
        group: 0x1001,
        add: true,
    });
    assert_eq!(rig.outcome(add), Terminal::Done(Reply::None));
    assert_eq!(rig.outcome(again), Terminal::Done(Reply::None));
    assert_eq!(rig.admin.set_tx_power(5), Ok(5));
    assert_eq!(rig.admin.tx_power_setting(), Some(5));
    let entry = |n: &SimNcp| n.multicast_table().first().copied();
    assert_eq!(
        rig.sim.ncp(|n| entry(n)),
        Some(MulticastTableEntry {
            multicast_id: 0x1001,
            endpoint: 1
        })
    );
    rig.sim.ncp(|n| {
        n.config_mut().network.radio_tx_power = 8;
        n.spontaneous_reset(ResetCode::WATCHDOG);
    });
    rig.next_up();
    rig.sim.ncp(|n| {
        assert_eq!(
            entry(n),
            Some(MulticastTableEntry {
                multicast_id: 0x1001,
                endpoint: 1
            })
        );
        assert_eq!(n.endpoints().len(), 1);
        assert_eq!(n.config().network.radio_tx_power, 5);
    });
    let c = rig.commands();
    assert_eq!(c.iter().filter(|f| **f == id::ADD_ENDPOINT).count(), 2);
    // Removal clears the entry.
    let rm = rig.submit(Request::Group {
        endpoint: 1,
        group: 0x1001,
        add: false,
    });
    assert_eq!(rig.outcome(rm), Terminal::Done(Reply::None));
    assert_eq!(rig.sim.ncp(|n| entry(n)).map(|e| e.endpoint), Some(0));
    rig.finish();
}

/// Right after `setConcentrator`, in every session, the many-to-one route
/// request is rescheduled to go out at once (not `min_time` later).
#[test]
fn the_mtorr_is_sent_at_once_after_set_concentrator_in_every_session() {
    for v in [13, 17] {
        let mut rig = Rig::new(sim(v));
        rig.next_up();
        rig.sim.ncp(|n| {
            assert_eq!(
                n.source_route_discovery(),
                (Some(source_route_discovery::RESCHEDULE), 1),
                "EZSP {v}"
            );
            n.spontaneous_reset(ResetCode::WATCHDOG);
        });
        rig.next_up();
        assert_eq!(
            rig.sim.ncp(|n| n.source_route_discovery()),
            (Some(source_route_discovery::RESCHEDULE), 2)
        );
        let c = rig.commands();
        let pairs: Vec<_> = c
            .windows(2)
            .filter(|w| w[1] == id::SET_SOURCE_ROUTE_DISCOVERY_MODE)
            .map(|w| w[0])
            .collect();
        assert_eq!(pairs, [id::SET_CONCENTRATOR; 2], "EZSP {v}");
        rig.finish();
    }
}

/// A lossy UART (drops, corruption, duplicates, delays): ASH recovers and
/// every request still ends exactly once.
#[test]
fn a_lossy_uart_still_ends_every_request_once() {
    let mut rig = Rig::with(sim(13), opts(), Faults::uniform(7, 30, 300), EVENT_SLOTS);
    rig.next_up();
    let ids: Vec<RequestId> = (0..20u16)
        .map(|i| rig.submit(unicast(0x1000 + i)))
        .collect();
    for id in &ids {
        rig.outcome(*id);
    }
    let lost = rig.sim.pipe_stats();
    assert!(lost.0.dropped + lost.1.dropped + lost.0.corrupted + lost.1.corrupted > 0);
    rig.finish();
}

// ------------------------------------------------------------ events

#[test]
fn joins_rejoins_leaves_and_denials_are_reported() {
    let mut rig = Rig::new(sim(13));
    rig.next_up();
    let dev = 0x0015_8D00_0012_3456;
    rig.inject(|_| {
        tc_join(
            0x4321,
            dev,
            DeviceUpdate::STANDARD_SECURITY_UNSECURED_JOIN,
            JoinDecision::USE_PRECONFIGURED_KEY,
        )
    });
    rig.inject(|_| {
        tc_join(
            0x4322,
            dev,
            DeviceUpdate::STANDARD_SECURITY_SECURED_REJOIN,
            JoinDecision::NO_ACTION,
        )
    });
    rig.inject(|_| {
        tc_join(
            0x4323,
            0x99,
            DeviceUpdate::STANDARD_SECURITY_UNSECURED_JOIN,
            JoinDecision::DENY_JOIN,
        )
    });
    rig.inject(|_| {
        tc_join(
            0x4324,
            0x98,
            DeviceUpdate::DEVICE_LEFT,
            JoinDecision::NO_ACTION,
        )
    });
    // The NCP's events and the application's requests are not ordered
    // with each other: an indication behind the joins marks them handled.
    rig.inject(|n| incoming(n, 0x0001, 0x0104, 6, &[0xEE]));
    rig.until("joins handled", |l| {
        l.iter().any(|e| matches!(e, CoordEvent::Indication(_)))
    });
    // An IEEE-addressed request goes to the address of the last join.
    let id = rig.submit(aps(ApsDst::Ieee(dev), true));
    assert_eq!(rig.outcome(id), Terminal::Delivered);
    let joined: Vec<(u64, u16, JoinKind)> = rig
        .log
        .iter()
        .filter_map(|e| match e {
            CoordEvent::DeviceJoined { ieee, nwk, kind } => Some((*ieee, *nwk, *kind)),
            _ => None,
        })
        .collect();
    assert_eq!(
        joined,
        [
            (dev, 0x4321, JoinKind::Association),
            (dev, 0x4322, JoinKind::SecuredRejoin)
        ]
    );
    assert!(rig.log.contains(&CoordEvent::JoinDenied {
        ieee: 0x99,
        nwk: 0x4323,
        kind: JoinKind::Association
    }));
    let left: Vec<&CoordEvent> = rig
        .log
        .iter()
        .filter(|e| matches!(e, CoordEvent::DeviceLeft { .. }))
        .collect();
    assert_eq!(
        left,
        [&CoordEvent::DeviceLeft {
            ieee: 0x98,
            nwk: 0x4324,
            rejoin: None,
            aged_out: false
        }]
    );
    assert!(matches!(
        rig.sent().last(),
        Some(Command::SendUnicast {
            index_or_destination: 0x4322,
            ..
        })
    ));
    rig.finish();
}

/// Permit join (design §5): the well-known key as a transient key, joins
/// in the trust center policy, the coordinator's permitJoining and a
/// Mgmt_Permit_Joining_req broadcast; closing undoes it, and so does the
/// end of the window.
#[test]
fn permit_join_opens_the_trust_center_and_closes_it_again() {
    let mut rig = Rig::new(sim(13));
    rig.next_up();
    let open = rig.submit(Request::PermitJoin {
        duration_s: 60,
        target: None,
        install_codes_only: false,
    });
    assert_eq!(rig.outcome(open), Terminal::Done(Reply::None));
    rig.sim.ncp(|n| {
        assert_eq!(n.transient_keys(), &[(Eui64([0xFF; 8]), ZA09)]);
        assert_eq!(n.policy(PolicyId::TRUST_CENTER_POLICY), Some(0x03));
    });
    assert!(matches!(
        rig.sent().last(),
        Some(Command::SendBroadcast { destination: 0xFFFC, aps, message, .. })
            if aps.cluster_id == 0x0036 && aps.profile_id == 0 && message[1..] == [60, 1]
    ));
    assert!(
        rig.log
            .contains(&CoordEvent::PermitJoin { remaining_s: 60 })
    );
    assert!((58..=60).contains(&rig.coord().status().permit_join_s));
    let close = rig.submit(Request::PermitJoin {
        duration_s: 0,
        target: None,
        install_codes_only: false,
    });
    assert_eq!(rig.outcome(close), Terminal::Done(Reply::None));
    rig.sim.ncp(|n| {
        assert!(n.transient_keys().is_empty());
        assert_eq!(n.policy(PolicyId::TRUST_CENTER_POLICY), Some(0x02));
    });
    assert_eq!(rig.coord().status().permit_join_s, 0);

    // One router only: no local permitJoining, the request goes to it.
    let permits = |r: &Rig| {
        r.commands()
            .iter()
            .filter(|c| **c == id::PERMIT_JOINING)
            .count()
    };
    let before = permits(&rig);
    let router = rig.submit(Request::PermitJoin {
        duration_s: 2,
        target: Some(0x1234),
        install_codes_only: false,
    });
    assert_eq!(rig.outcome(router), Terminal::Done(Reply::None));
    assert_eq!(permits(&rig), before);
    assert!(matches!(
        rig.sent().last(),
        Some(Command::SendUnicast { index_or_destination: 0x1234, aps, .. }) if aps.cluster_id == 0x0036
    ));
    // The window ends by itself.
    let from = rig.log.len();
    rig.until("window closed", |l| {
        l[from..].contains(&CoordEvent::PermitJoin { remaining_s: 0 })
    });
    rig.sim.ncp(|n| {
        assert!(n.transient_keys().is_empty());
        assert_eq!(n.policy(PolicyId::TRUST_CENTER_POLICY), Some(0x02));
    });
    rig.finish();
}

/// A permit join that fails half way (here the Mgmt_Permit_Joining_req
/// broadcast: no buffer) leaves nothing open: neither the coordinator,
/// nor the trust center policy, nor the transient key.
#[test]
fn a_failed_permit_join_leaves_nothing_open() {
    let mut rig = Rig::new(sim(13));
    rig.next_up();
    rig.sim.ncp(|n| n.busy_sends(1));
    let open = rig.submit(Request::PermitJoin {
        duration_s: 60,
        target: None,
        install_codes_only: false,
    });
    assert_eq!(rig.outcome(open), Terminal::Refused(CoordError::Busy));
    rig.sim.ncp(|n| {
        assert_eq!(n.permit_joining(), 0);
        assert!(n.transient_keys().is_empty());
        assert_eq!(n.policy(PolicyId::TRUST_CENTER_POLICY), Some(0x02));
    });
    assert_eq!(rig.coord().status().permit_join_s, 0);
    assert!(
        !rig.log
            .iter()
            .any(|e| matches!(e, CoordEvent::PermitJoin { .. }))
    );
    rig.finish();
}

/// A permit join through a router waits for its delivery; the previous
/// window ending meanwhile does not close the new one.
#[test]
fn a_new_permit_window_survives_the_end_of_the_previous_one() {
    let mut rig = Rig::new(sim(13));
    rig.next_up();
    let first = rig.submit(Request::PermitJoin {
        duration_s: 1,
        target: None,
        install_codes_only: false,
    });
    assert_eq!(rig.outcome(first), Terminal::Done(Reply::None));
    rig.sim.ncp(|n| n.hold_message_sent(true));
    let router = rig.submit(Request::PermitJoin {
        duration_s: 60,
        target: Some(0x1234),
        install_codes_only: false,
    });
    rig.sim_until("router request", |n| n.held_message_sent() == 1);
    // 3 s of virtual time: the first window has ended meanwhile.
    thread::sleep(Duration::from_millis(300));
    rig.sim.ncp(|n| {
        n.hold_message_sent(false);
        n.release_message_sent(usize::MAX);
    });
    assert_eq!(rig.outcome(router), Terminal::Done(Reply::None));
    rig.sim.ncp(|n| {
        assert_eq!(n.policy(PolicyId::TRUST_CENTER_POLICY), Some(0x03));
        assert_eq!(n.transient_keys().len(), 1);
    });
    assert!(rig.coord().status().permit_join_s > 50);
    rig.finish();
}

/// The link key of the AN1089 install code 83FED3…C3B5.
const IC_KEY: [u8; 16] = [
    0x66, 0xB6, 0x90, 0x09, 0x81, 0xE1, 0xEE, 0x3C, 0xA4, 0x20, 0x6B, 0x6B, 0x86, 0x1C, 0x02, 0xBB,
];
const IC_DEV: u64 = 0x0017_8801_08A1_B2C3;
const OTHER_DEV: u64 = 0x000B_57FF_FE07_A9E3;

fn permit(rig: &mut Rig, duration_s: u8, install_codes_only: bool) -> Terminal {
    let id = rig.submit(Request::PermitJoin {
        duration_s,
        target: None,
        install_codes_only,
    });
    rig.outcome(id)
}

/// Install codes (`docs/install-codes.md`): a code added while joining is
/// closed waits; the window imports its device's transient key before the
/// well-known wildcard, so its device joins with its install-code key and
/// every other device with the well-known key; closing clears both; the
/// device's join uses the code up.
#[test]
fn install_code_keys_join_their_devices_beside_the_well_known_key() {
    let mut rig = Rig::new(sim(13));
    rig.next_up();
    let caps = rig.coord().status().caps.unwrap();
    assert!(caps.install_codes.keys && caps.install_codes.only_policy);
    let ttl = Duration::from_secs(600);
    rig.admin.install_code_add(IC_DEV, IC_KEY, ttl).unwrap();
    rig.sim
        .ncp(|n| assert!(n.transient_keys().is_empty(), "joining is closed"));
    let listed = rig.admin.install_codes().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].ieee, IC_DEV);
    assert!((590..=600).contains(&listed[0].expires_in_s));

    assert_eq!(permit(&mut rig, 60, false), Terminal::Done(Reply::None));
    rig.sim.ncp(|n| {
        assert_eq!(
            n.transient_keys(),
            &[(Eui64::from_u64(IC_DEV), IC_KEY), (Eui64([0xFF; 8]), ZA09)]
        );
        assert_eq!(n.policy(PolicyId::TRUST_CENTER_POLICY), Some(0x03));
        assert_eq!(n.tc_admits(Eui64::from_u64(IC_DEV), IC_KEY), Some(true));
        assert_eq!(n.tc_admits(Eui64::from_u64(IC_DEV), ZA09), Some(false));
        assert_eq!(n.tc_admits(Eui64::from_u64(OTHER_DEV), ZA09), Some(true));
    });
    // A second code while open: at once, before the wildcard.
    rig.admin.install_code_add(OTHER_DEV, [7; 16], ttl).unwrap();
    rig.sim.ncp(|n| {
        assert_eq!(
            n.transient_keys(),
            &[
                (Eui64::from_u64(IC_DEV), IC_KEY),
                (Eui64::from_u64(OTHER_DEV), [7; 16]),
                (Eui64([0xFF; 8]), ZA09)
            ]
        );
        assert_eq!(n.tc_admits(Eui64::from_u64(OTHER_DEV), [7; 16]), Some(true));
    });
    // Removed while open: the table again without it.
    assert_eq!(rig.admin.install_code_remove(OTHER_DEV), Ok(true));
    assert_eq!(rig.admin.install_code_remove(OTHER_DEV), Ok(false));
    rig.sim.ncp(|n| {
        assert_eq!(
            n.transient_keys(),
            &[(Eui64::from_u64(IC_DEV), IC_KEY), (Eui64([0xFF; 8]), ZA09)]
        );
    });
    // The trust center admits the device: the code stays (its key
    // transport may fail, the device tries again) …
    rig.inject(|_| {
        tc_join(
            0x4321,
            IC_DEV,
            DeviceUpdate::STANDARD_SECURITY_UNSECURED_JOIN,
            JoinDecision::USE_PRECONFIGURED_KEY,
        )
    });
    rig.until("joined", |l| {
        l.iter()
            .any(|e| matches!(e, CoordEvent::DeviceJoined { ieee, .. } if *ieee == IC_DEV))
    });
    let listed = rig.admin.install_codes().unwrap();
    assert_eq!((listed.len(), listed[0].admitted), (1, true));
    // … also through a rebuild of the window's keys …
    rig.admin.install_code_add(OTHER_DEV, [7; 16], ttl).unwrap();
    assert_eq!(rig.admin.install_code_remove(OTHER_DEV), Ok(true));
    rig.sim
        .ncp(|n| assert_eq!(n.tc_admits(Eui64::from_u64(IC_DEV), IC_KEY), Some(true)));
    // … and a window open to install codes only (its first attempt failed).
    assert_eq!(permit(&mut rig, 60, true), Terminal::Done(Reply::None));
    rig.sim
        .ncp(|n| assert_eq!(n.tc_admits(Eui64::from_u64(IC_DEV), IC_KEY), Some(true)));
    // Its Device_annce: the join is done, the code used up.
    let mut annce = vec![0x05, 0x21, 0x43];
    annce.extend_from_slice(&IC_DEV.to_le_bytes());
    annce.push(0x80);
    rig.inject(|n| incoming(n, 0x4321, 0, 0x0013, &annce));
    let t = Instant::now();
    while !rig.admin.install_codes().unwrap().is_empty() {
        assert!(
            t.elapsed() < T,
            "the code still waits after the Device_annce"
        );
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(permit(&mut rig, 0, false), Terminal::Done(Reply::None));
    rig.sim.ncp(|n| {
        assert!(n.transient_keys().is_empty());
        assert_eq!(n.policy(PolicyId::TRUST_CENTER_POLICY), Some(0x02));
    });
    rig.finish();
}

/// Joining open to install codes only: no well-known key, and the policy
/// admits a device with a transient key of its own only
/// (`JOINS_USE_INSTALL_CODE_KEY`); without a code waiting it is refused;
/// an expired code's key goes from the open window.
#[test]
fn joining_open_to_install_codes_only() {
    let mut rig = Rig::new(sim(14));
    rig.next_up();
    match permit(&mut rig, 60, true) {
        Terminal::Refused(e) => assert!(e.to_string().contains("no install code"), "{e}"),
        t => panic!("{t:?}"),
    }
    rig.sim.ncp(|n| assert_eq!(n.permit_joining(), 0));
    rig.admin
        .install_code_add(IC_DEV, IC_KEY, Duration::from_secs(30))
        .unwrap();
    assert_eq!(permit(&mut rig, 120, true), Terminal::Done(Reply::None));
    rig.sim.ncp(|n| {
        assert_eq!(n.transient_keys(), &[(Eui64::from_u64(IC_DEV), IC_KEY)]);
        assert_eq!(n.policy(PolicyId::TRUST_CENTER_POLICY), Some(0x13));
        assert_eq!(n.tc_admits(Eui64::from_u64(IC_DEV), IC_KEY), Some(true));
        assert_eq!(n.tc_admits(Eui64::from_u64(OTHER_DEV), ZA09), None);
    });
    // Opened again for everyone: the well-known key is back.
    assert_eq!(permit(&mut rig, 120, false), Terminal::Done(Reply::None));
    rig.sim.ncp(|n| {
        assert_eq!(n.transient_keys().len(), 2);
        assert_eq!(n.policy(PolicyId::TRUST_CENTER_POLICY), Some(0x03));
    });
    // The code expires after 30 s (virtual): its key goes, the window stays.
    rig.sim_until("expired", |n| n.transient_keys().len() == 1);
    rig.sim
        .ncp(|n| assert_eq!(n.transient_keys(), &[(Eui64([0xFF; 8]), ZA09)]));
    assert_eq!(rig.admin.install_codes().unwrap(), vec![]);
    assert!(rig.coord().status().permit_join_s > 0);
    rig.finish();
}

/// A full table refuses another device's code; leaving the network drops
/// the codes.
#[test]
fn install_codes_are_bounded_and_go_with_the_network() {
    let mut rig = Rig::new(sim(13));
    rig.next_up();
    let ttl = Duration::from_secs(600);
    for i in 0..hub_coord::install_code::MAX_PENDING as u64 {
        rig.admin
            .install_code_add(0x1000 + i, [i as u8; 16], ttl)
            .unwrap();
    }
    let e = rig
        .admin
        .install_code_add(0x2000, [0; 16], ttl)
        .unwrap_err();
    assert!(
        matches!(
            e.meaning(),
            CoordError::Backend {
                kind: Kind::TableFull,
                ..
            }
        ),
        "{e:?}"
    );
    // Its own code again replaces it.
    rig.admin.install_code_add(0x1000, [9; 16], ttl).unwrap();
    rig.admin.leave_reset(false).unwrap();
    assert_eq!(rig.admin.install_codes().unwrap(), vec![]);
    rig.finish();
}

/// Software flow control on the UART: an XOFF from the NCP holds the
/// requests (no frame lost, no session lost) until XON.
#[test]
fn xoff_from_the_ncp_holds_requests_until_xon() {
    let mut rig = Rig::new(sim(13));
    rig.next_up();
    rig.sim.xoff();
    let ids: Vec<RequestId> = (0..3).map(|_| rig.submit(unicast(0x1234))).collect();
    thread::sleep(Duration::from_millis(20));
    rig.sim.xon();
    for id in &ids {
        assert_eq!(rig.outcome(*id), Terminal::Delivered);
    }
    let d = rig.admin.diagnostics(0xFF, false);
    let xoff = d
        .host_link
        .iter()
        .find(|c| c.name == Some("rx_xoff"))
        .unwrap();
    assert_eq!(xoff.value, 1);
    assert!(!rig.log.iter().any(down));
    rig.finish();
}

/// The application behind (a small event queue nobody drains): the worker
/// keeps the link (ASH ACKs, no session loss) and stops reading callbacks;
/// the host's not-ready holds the NCP's. Once drained, every indication
/// arrives, in order, none lost.
#[test]
fn a_slow_application_holds_callbacks_not_the_link() {
    let mut rig = Rig::with(sim(13), opts(), Faults::none(), 4);
    rig.next_up();
    let mut n = 0u8;
    for _ in 0..3 {
        for _ in 0..25 {
            rig.inject(|s| incoming(s, 0x1234, 0x0104, 6, &[n]));
            n += 1;
        }
        // 2 s of virtual time with nobody draining.
        thread::sleep(Duration::from_millis(200));
    }
    let id = rig.submit(unicast(0x1234));
    rig.until("all indications", |l| {
        l.iter()
            .filter(|e| matches!(e, CoordEvent::Indication(_)))
            .count()
            == 75
    });
    rig.outcome(id);
    let payloads: Vec<u8> = rig
        .log
        .iter()
        .filter_map(|e| match e {
            CoordEvent::Indication(i) => Some(i.payload[0]),
            _ => None,
        })
        .collect();
    assert_eq!(payloads, (0..75).collect::<Vec<u8>>());
    assert_eq!(rig.sim.ncp(|s| s.dropped_callbacks()), 0);
    assert!(
        !rig.log
            .iter()
            .any(|e| down(e) || matches!(e, CoordEvent::Dropped { .. }))
    );
    rig.finish();
}

// ------------------------------------------------------------ admin

#[test]
fn admin_scans_tables_channel_change_zdo_and_diagnostics() {
    let beacon = ZigbeeNetwork {
        channel: 20,
        pan_id: 0x7777,
        extended_pan_id: [7; 8],
        allowing_join: true,
        stack_profile: 2,
        nwk_update_id: 3,
    };
    let cfg = SimConfig {
        energy: vec![(11, -40), (15, -100)],
        beacons: vec![(beacon, 180, -60)],
        neighbors: vec![NeighborTableEntry {
            short_id: 0x1111,
            average_lqi: 200,
            in_cost: 1,
            out_cost: 3,
            age: 2,
            long_id: Eui64::from_u64(0x11),
        }],
        children: vec![ChildData {
            eui64: Eui64::from_u64(0x22),
            node_type: NodeType::SLEEPY_END_DEVICE,
            id: 0x2222,
            timeout: 8,
            ..ChildData::default()
        }],
        routes: vec![RouteTableEntry {
            destination: 0x3333,
            next_hop: 0x1111,
            ..RouteTableEntry::default()
        }],
        ..sim(13)
    };
    let mut rig = Rig::new(cfg);
    rig.next_up();
    let energy = rig.admin.energy_scan((1 << 11) | (1 << 15), 2).unwrap();
    assert_eq!(energy.len(), 2);
    assert_eq!(
        (energy[0].channel, energy[0].max_rssi_dbm, energy[0].energy),
        (11, -40, 255)
    );
    assert_eq!((energy[1].channel, energy[1].energy), (15, 0));
    let beacons = rig.admin.active_scan(0x07FF_F800, 2).unwrap();
    assert_eq!(beacons.len(), 1);
    assert_eq!(
        (
            beacons[0].pan_id,
            beacons[0].permit_join,
            beacons[0].update_id
        ),
        (0x7777, true, 3)
    );
    assert!(rig.admin.energy_scan(0, 2).is_err());

    let t = rig.admin.coordinator_tables(true);
    let n = t.neighbors.unwrap();
    assert_eq!((n[0].nwk, n[0].lqi, n[0].device_type), (0x1111, 200, 1));
    let c = t.children.unwrap();
    assert_eq!(
        (c[0].nwk, c[0].capability, c[0].timeout_exp),
        (0x2222, 0x80, 8)
    );
    assert_eq!(t.routes.unwrap().unwrap()[0].dst, 0x3333);

    let inv = rig.submit(Request::DeviceInventory);
    match rig.outcome(inv) {
        Terminal::Done(Reply::Inventory(i)) => {
            let found: Vec<(u64, Option<u8>)> =
                i.devices.iter().map(|d| (d.ieee, d.device_type)).collect();
            assert_eq!(found, [(0x22, Some(2)), (0x11, Some(1))]);
        }
        t => panic!("{t:?}"),
    }

    let change = rig.admin.change_channel(20).unwrap();
    assert_eq!((change.channel, change.nwk_update_id), (20, 1));
    assert_eq!(rig.coord().status().network.unwrap().channel, 20);
    assert!(rig.admin.change_channel(27).is_err());

    // ZDO: the request goes out; the answer (matched by TSN, cluster and
    // sender) is returned and passed on as an indication too.
    let admin = rig.admin.clone();
    let zdo = thread::spawn(move || {
        admin.zdo_request(0x1111, 0x0031, &[0x42, 0x00], Duration::from_secs(5))
    });
    rig.sim_until("ZDO sent", |n| {
        n.sent().iter().any(
            |m| matches!(&m.command, Command::SendUnicast { aps, .. } if aps.cluster_id == 0x0031),
        )
    });
    rig.inject(|n| incoming(n, 0x1111, 0, 0x8031, &[0x41, 0x00, 0x01]));
    rig.inject(|n| incoming(n, 0x1111, 0, 0x8031, &[0x42, 0x00, 0x01]));
    assert_eq!(zdo.join().unwrap(), Ok(vec![0x00, 0x01]));
    rig.sim
        .ncp(|n| n.config_mut().unicast_delivery = Delivery::Failed);
    let e = rig
        .admin
        .zdo_request(0x1111, 0x0031, &[0x43, 0x00], Duration::from_secs(5))
        .unwrap_err();
    assert!(matches!(e, CoordError::NoAck(_)), "{e:?}");

    let d = rig.admin.diagnostics(0xFF, true);
    assert_eq!(d.counters.iter().filter(|c| c.id < 0x100).count(), 41);
    assert_eq!(d.counters[23].name, Some("ash_xoff"));
    assert!(
        d.counters
            .iter()
            .any(|c| c.name == Some("nwk_frame_counter"))
    );
    assert_eq!(d.status.unwrap().network_state, 2);
    assert!(d.errors.is_empty(), "{:?}", d.errors);
    assert!(rig.commands().contains(&id::READ_AND_CLEAR_COUNTERS));
    rig.finish();
}

/// The tag of an admin ZDO request is free once its messageSentHandler
/// came; the response that ends the wait later must not touch the request
/// that took the tag meanwhile (EZSP 13: 8-bit tags wrap after 255 sends).
#[test]
fn a_zdo_wait_does_not_touch_a_request_that_reused_its_tag() {
    let mut rig = Rig::new(sim(13));
    rig.next_up();
    let admin = rig.admin.clone();
    let zdo = thread::spawn(move || {
        admin.zdo_request(0x1111, 0x0031, &[0x42, 0x00], Duration::from_secs(600))
    });
    let is_zdo =
        |c: &Command| matches!(c, Command::SendUnicast { aps, .. } if aps.cluster_id == 0x0031);
    rig.sim_until("ZDO sent", |n| n.sent().iter().any(|m| is_zdo(&m.command)));
    // Through the other 254 tags while the response is awaited.
    let done: Vec<RequestId> = (0..250).map(|_| rig.submit(unicast(0x1234))).collect();
    for id in &done {
        assert_eq!(rig.outcome(*id), Terminal::Delivered);
    }
    rig.sim.ncp(|n| n.hold_message_sent(true));
    let held: Vec<RequestId> = (0..20).map(|_| rig.submit(unicast(0x1234))).collect();
    rig.sim_until("held", |n| n.held_message_sent() == 20);
    let tags: Vec<u16> = rig
        .sent()
        .iter()
        .filter_map(|c| match c {
            Command::SendUnicast { tag, .. } => Some(*tag),
            _ => None,
        })
        .collect();
    let zdo_tag = tags[0];
    assert!(
        tags[tags.len() - 20..].contains(&zdo_tag),
        "the tag was taken again"
    );
    rig.inject(|n| incoming(n, 0x1111, 0, 0x8031, &[0x42, 0x00]));
    assert_eq!(zdo.join().unwrap(), Ok(vec![0x00]));
    rig.sim.ncp(|n| {
        n.hold_message_sent(false);
        n.release_message_sent(usize::MAX);
    });
    for id in &held {
        assert_eq!(rig.outcome(*id), Terminal::Delivered);
    }
    rig.finish();
}

/// Only NOT_JOINED says the NCP stores no network. Another networkInit
/// failure leaves the network unknown, and forming (which would overwrite
/// a network still in the NCP's NVM) is refused.
#[test]
fn a_failed_network_init_reports_unknown_and_refuses_to_form() {
    let mut rig = Rig::new(SimConfig {
        network_init_fails: true,
        ..sim(13)
    });
    rig.next_up();
    let st = rig.coord().status();
    assert_eq!(st.network_state, NetState::FormedDown);
    assert_eq!(st.ownership, NetworkOwnership::Unknown);
    assert!(
        rig.log
            .contains(&CoordEvent::Ownership(Box::new(NetworkOwnership::Unknown)))
    );
    let e = rig
        .admin
        .form(FormParams {
            channel_mask: 1 << 11,
            ..FormParams::default()
        })
        .unwrap_err();
    assert!(
        matches!(
            e.meaning(),
            CoordError::Backend {
                kind: Kind::InvalidState,
                ..
            }
        ),
        "{e:?}"
    );
    let c = rig.commands();
    assert!(!c.contains(&id::FORM_NETWORK) && !c.contains(&id::SET_INITIAL_SECURITY_STATE));
    rig.finish();
}

#[test]
fn leave_reset_clears_the_network_and_a_new_one_can_be_formed() {
    let mut rig = Rig::new(sim(14));
    rig.next_up();
    let add = rig.submit(Request::Group {
        endpoint: 1,
        group: 0x1001,
        add: true,
    });
    rig.outcome(add);
    rig.admin.leave_reset(false).unwrap();
    let st = rig.coord().status();
    assert_eq!(
        (st.network_state, st.network, st.ownership),
        (NetState::None, None, NetworkOwnership::NoNetwork)
    );
    rig.until("left", |l| {
        l.contains(&CoordEvent::Ownership(Box::new(
            NetworkOwnership::NoNetwork,
        )))
    });
    let leaving = position(&rig.log, |e| {
        *e == CoordEvent::NetworkState(NetChange::Leaving)
    })
    .unwrap();
    let net_down = position(&rig.log, |e| {
        *e == CoordEvent::NetworkState(NetChange::Down)
    })
    .unwrap();
    assert!(leaving < net_down);
    assert!(!rig.sim.ncp(|n| n.network_up()));
    assert_eq!(rig.sim.ncp(|n| n.multicast_table()[0].endpoint), 0);
    let p = rig.admin.form(FormParams {
        channel_mask: 1 << 11,
        ..FormParams::default()
    });
    assert_eq!(p.map(|p| p.channel), Ok(11));
    rig.finish();
}

/// A removal forgets the address; a router in the neighbor table gets an
/// APS Remove-Device (to itself) asking it to leave and keeps its key table
/// entry (the command is encrypted with it); another device's entry is
/// erased. The NCP's statuses do not fail the request.
#[test]
fn a_removal_asks_a_router_to_leave_and_erases_other_keys() {
    for version in [13, 14] {
        let (router, other) = (Eui64::from_u64(0x11), Eui64::from_u64(0x22));
        let mut cfg = sim(version);
        cfg.key_table_size = 4;
        cfg.neighbors = vec![NeighborTableEntry {
            short_id: 0x1111,
            long_id: router,
            average_lqi: 200,
            ..NeighborTableEntry::default()
        }];
        cfg.key_table = vec![
            Some((router, [1; 16], ApsKeyMetadata::default())),
            Some((other, [2; 16], ApsKeyMetadata::default())),
        ];
        let mut rig = Rig::new(cfg);
        rig.next_up();
        rig.inject(|_| Callback::TrustCenterJoin {
            new_node_id: 0x2222,
            new_node_eui64: other,
            status: DeviceUpdate::STANDARD_SECURITY_UNSECURED_JOIN,
            policy_decision: JoinDecision::USE_PRECONFIGURED_KEY,
            parent_of_new_node_id: 0,
        });
        rig.until("joined", |l| {
            l.iter()
                .any(|e| matches!(e, CoordEvent::DeviceJoined { .. }))
        });
        // Of the association before, behind the new join: nothing is erased.
        let id = rig.submit(Request::RemoveDevice {
            ieee: 0x22,
            nwk: Some(0x2221),
        });
        assert_eq!(rig.outcome(id), Terminal::Done(Reply::None));
        assert!(rig.sim.ncp(|n| n.config().key_table[1].is_some()));
        for (ieee, nwk) in [(0x11, 0x1111), (0x22, 0x2222), (0x33, 0x3333)] {
            let id = rig.submit(Request::RemoveDevice {
                ieee,
                nwk: Some(nwk),
            });
            assert_eq!(
                rig.outcome(id),
                Terminal::Done(Reply::None),
                "EZSP {version}"
            );
        }
        assert_eq!(
            rig.sim.ncp(|n| n.removals().to_vec()),
            [(0x1111, router, router)],
            "EZSP {version}"
        );
        let keys: Vec<Option<Eui64>> = rig.sim.ncp(|n| {
            n.config()
                .key_table
                .iter()
                .map(|k| k.map(|(e, ..)| e))
                .collect()
        });
        assert_eq!(keys, [Some(router), None], "EZSP {version}");
        rig.finish();
    }
}

/// The reset line of the watchdog tests: the virtual times of its resets,
/// each a hardware reset of the simulated NCP; `busy` as the Dongle Max's
/// while its NCP updater has the UART.
#[derive(Debug, Default)]
struct WdLine {
    sim: std::sync::Mutex<Option<Sim>>,
    resets: std::sync::Mutex<Vec<u64>>,
    busy: std::sync::atomic::AtomicBool,
}

impl hub_coord::watchdog::NcpLine for WdLine {
    fn reset(&self) -> std::io::Result<()> {
        let sim = self.sim.lock().unwrap().clone().unwrap();
        self.resets.lock().unwrap().push(sim.now_ms());
        sim.hardware_reset(ResetCode::POWER_ON);
        Ok(())
    }
    fn busy(&self) -> Option<&'static str> {
        self.busy
            .load(std::sync::atomic::Ordering::SeqCst)
            .then_some("ncp update")
    }
}

/// A session on the virtual clock at up to 1000× real time (a 1 s poll),
/// with the default (production) watchdog and `line`.
fn watched(line: &Arc<WdLine>) -> Rig {
    watched_with(line, None)
}

/// [`watched`] with the watchdog's memory in `store`.
fn watched_with(
    line: &Arc<WdLine>,
    store: Option<Arc<dyn hub_coord::watchdog::WatchdogStore>>,
) -> Rig {
    let mut o = opts();
    o.poll = Duration::from_secs(1);
    o.line = Some(line.clone());
    o.watchdog_store = store;
    let mut rig = Rig::with(sim(13), o, Faults::none(), EVENT_SLOTS);
    rig.sim.set_pace(Some(1000));
    *line.sim.lock().unwrap() = Some(rig.sim.clone());
    rig.next_up();
    rig
}

/// Runs until the virtual clock reaches `at` (ms), or `stop`.
fn run_to(rig: &mut Rig, at: u64, stop: impl Fn() -> bool) {
    let t = Instant::now();
    while rig.sim.now_ms() < at && !stop() {
        rig.drain();
        assert!(
            t.elapsed() < Duration::from_secs(60),
            "virtual {} ms",
            rig.sim.now_ms()
        );
        thread::sleep(Duration::from_millis(5));
    }
}

/// A stuck NCP (ASH acknowledges, no EZSP response): missed keepalives
/// reset it once through its reset line; still stuck after it, the next
/// reset waits for the backoff (5 min).
#[test]
fn watchdog_resets_a_stuck_ncp_once_then_backs_off() {
    use hub_coord::watchdog::Stuck;
    let line = Arc::new(WdLine::default());
    let mut rig = watched(&line);
    let t0 = rig.sim.now_ms();
    rig.sim.ncp(|n| n.mute(true));
    run_to(&mut rig, t0 + 3_600_000, || {
        line.resets.lock().unwrap().len() >= 2
    });
    let resets = line.resets.lock().unwrap().clone();
    assert!(resets.len() >= 2, "{resets:?} {:?}", rig.admin.watchdog());
    // Three keepalives a minute apart (and the grace after the start).
    assert!(
        resets[0] - t0 >= 150_000 && resets[0] - t0 <= 300_000,
        "{}",
        resets[0] - t0
    );
    // The backoff, plus a session start that was under way (its 2 s
    // command timeouts).
    let gap = resets[1] - resets[0];
    assert!((300_000..=310_000).contains(&gap), "{gap}");
    let r = rig.admin.watchdog().unwrap();
    assert!(r.resets >= 2 && r.reset_line && r.deferred >= 1, "{r:?}");
    assert!(
        r.last_reason.is_some_and(|w| w != Stuck::Keepalive),
        "{r:?}"
    );
    rig.finish();
}

/// A healthy network without traffic answers the keepalives: never reset.
#[test]
fn watchdog_never_resets_a_quiet_healthy_ncp() {
    let line = Arc::new(WdLine::default());
    let mut rig = watched(&line);
    let t0 = rig.sim.now_ms();
    run_to(&mut rig, t0 + 3_600_000, || false);
    let r = rig.admin.watchdog().unwrap();
    assert!(r.probes >= 30, "{r:?}");
    assert_eq!(
        (r.resets, r.probe_misses, r.timeouts, r.deferred),
        (0, 0, 0, 0),
        "{r:?}"
    );
    assert!(line.resets.lock().unwrap().is_empty());
    rig.finish();
}

/// While an NCP updater has the UART (the Dongle Max's Gecko bootloader),
/// a silent NCP is not reset.
#[test]
fn watchdog_holds_during_an_ncp_update() {
    let line = Arc::new(WdLine::default());
    let mut rig = watched(&line);
    line.busy.store(true, std::sync::atomic::Ordering::SeqCst);
    rig.sim.ncp(|n| n.mute(true));
    let t0 = rig.sim.now_ms();
    run_to(&mut rig, t0 + 3_600_000, || false);
    let r = rig.admin.watchdog().unwrap();
    assert_eq!((r.held, r.resets), (Some("ncp update"), 0), "{r:?}");
    assert!(line.resets.lock().unwrap().is_empty());
    rig.finish();
}

/// The hub's store of the watchdog's memory, and its writes.
#[derive(Debug, Default)]
struct WdStore(std::sync::Mutex<(Option<hub_coord::watchdog::WatchdogMemory>, u32)>);

impl hub_coord::watchdog::WatchdogStore for WdStore {
    fn load(&self) -> Option<hub_coord::watchdog::WatchdogMemory> {
        self.0.lock().unwrap().0
    }
    fn save(&self, m: &hub_coord::watchdog::WatchdogMemory) {
        let mut s = self.0.lock().unwrap();
        *s = (Some(*m), s.1 + 1);
    }
}

/// The backoff survives a hub restart: started on the memory of a streak
/// of two resets, the worker waits 600 s (the next backoff) before its
/// first reset of a stuck NCP, not the 3 min its keepalives need, and
/// keeps the next level (one write).
#[test]
fn watchdog_backoff_survives_a_hub_restart() {
    use hub_coord::watchdog::{Stuck, WatchdogMemory};
    let line = Arc::new(WdLine::default());
    let store = Arc::new(WdStore::default());
    let kept = WatchdogMemory {
        level: 2,
        resets: 2,
        last_reason: Some(Stuck::Keepalive),
        last_reset_unix: 0,
    };
    store.0.lock().unwrap().0 = Some(kept);
    let mut rig = watched_with(&line, Some(store.clone()));
    rig.sim.ncp(|n| n.mute(true));
    // The worker saves the memory after the line's reset: wait for it.
    run_to(&mut rig, 1_200_000, || store.0.lock().unwrap().1 > 0);
    let resets = line.resets.lock().unwrap().clone();
    // From the worker's start at 0 on the virtual clock.
    assert!(
        resets
            .first()
            .is_some_and(|t| (600_000..=610_000).contains(t)),
        "{resets:?}"
    );
    let (m, writes) = *store.0.lock().unwrap();
    let m = m.unwrap();
    assert_eq!((m.level, m.resets, writes), (3, 3, 1), "{m:?}");
    // Its report for the admin follows the write.
    let t = Instant::now();
    let r = loop {
        let r = rig.admin.watchdog().unwrap();
        if r.resets == 3 || t.elapsed() > T {
            break r;
        }
        thread::sleep(Duration::from_millis(2));
    };
    assert!(r.resets == 3 && r.deferred >= 1, "{r:?}");
    rig.finish();
}

/// The simulated port's rate, switched by the worker's rate probe.
#[derive(Debug)]
struct SimRate {
    sim: Sim,
    set: Mutex<Vec<u32>>,
    found: Mutex<Vec<u32>>,
}

impl LineRate for SimRate {
    fn set(&self, baud: u32) -> bool {
        self.sim.set_host_baud(baud);
        self.set.lock().unwrap().push(baud);
        true
    }

    fn found(&self, baud: u32) {
        self.found.lock().unwrap().push(baud);
    }
}

/// A rig whose NCP image runs at `ncp_baud` while the host starts at
/// 115 200, with the rate probe on (`probe`) or off.
fn rate_rig(ncp_baud: u32, probe: bool) -> (Rig, Arc<SimRate>) {
    let (sim, transport, clock) = Sim::new(sim(13), Faults::none());
    sim.set_pace(Some(PACE));
    sim.set_ncp_baud(ncp_baud);
    sim.set_host_baud(115_200);
    let rate = Arc::new(SimRate {
        sim: sim.clone(),
        set: Mutex::new(Vec::new()),
        found: Mutex::new(Vec::new()),
    });
    let mut o = opts();
    o.host.ash.rstack_timeout_ms = 500;
    o.host.ash.reset_retries = 0;
    o.baud = 115_200;
    if probe {
        o.rates = candidate_rates(115_200, 115_200);
        o.line_rate = Some(rate.clone());
    }
    let q = Arc::new(EventQueue::new(EVENT_SLOTS, Box::new(|| {})));
    let backend = BackendConfig {
        endpoints: vec![hub_endpoint()],
    };
    let (coord, admin) = EzspCoordinator::start(transport, clock, o, backend, q.clone()).unwrap();
    let rig = Rig {
        sim,
        coord: Some(coord),
        admin,
        q,
        log: Vec::new(),
        ids: Vec::new(),
    };
    (rig, rate)
}

/// An EmberZNet image built for another rate (SONOFF's 921 600 Bd build on
/// a port at 115 200): no RSTACK; the other rates are tried, the session
/// comes up at the NCP's, reports it and keeps it.
#[test]
fn an_ncp_at_another_rate_is_found_and_its_rate_kept() {
    assert_eq!(
        candidate_rates(115_200, 115_200),
        [115_200, 230_400, 460_800, 921_600]
    );
    assert_eq!(
        candidate_rates(921_600, 115_200),
        [921_600, 115_200, 230_400, 460_800]
    );
    let (mut rig, rate) = rate_rig(921_600, true);
    let from = rig.log.len();
    rig.until("session up", |l| l[from..].iter().any(|e| up(e).is_some()));
    let info = rig.log.iter().find_map(|e| match e {
        CoordEvent::Session(s) => match &**s {
            SessionEvent::Up { info, .. } => Some(info.clone()),
            _ => None,
        },
        _ => None,
    });
    assert_eq!(info.map(|i| i.baud), Some(921_600));
    assert_eq!(*rate.found.lock().unwrap(), [921_600]);
    assert_eq!(*rate.set.lock().unwrap(), [230_400, 460_800, 921_600]);
    rig.finish();
}

/// Nothing answers at any rate: the port is set back to the configured
/// rate, nothing is kept, and the worker retries later; without the probe
/// no other rate is ever tried.
#[test]
fn no_answer_at_any_rate_goes_back_to_the_configured_one() {
    let (mut rig, rate) = rate_rig(57_600, true);
    let t = Instant::now();
    while rate.set.lock().unwrap().len() < 8 {
        assert!(t.elapsed() < T, "{:?}", rate.set.lock().unwrap());
        thread::sleep(Duration::from_millis(5));
    }
    let set = rate.set.lock().unwrap().clone();
    assert_eq!(set[..4], [230_400, 460_800, 921_600, 115_200], "{set:?}");
    assert!(rate.found.lock().unwrap().is_empty());
    rig.coord.take().unwrap().shutdown();

    let (mut rig, rate) = rate_rig(921_600, false);
    thread::sleep(Duration::from_millis(300));
    assert!(rate.set.lock().unwrap().is_empty());
    rig.drain();
    assert!(!rig.log.iter().any(|e| up(e).is_some()));
    rig.coord.take().unwrap().shutdown();
}

/// A network reset, formation or adoption checked in one session runs in
/// no other: a restart between the check and the job refuses it before
/// anything is sent.
#[test]
fn admin_mutations_are_bound_to_their_session() {
    let mut rig = Rig::new(sim(13));
    let old = rig.next_up();
    rig.sim.ncp(|n| n.spontaneous_reset(ResetCode::WATCHDOG));
    let new = rig.next_up();
    assert_ne!(old, new);
    let changed = hub_coord::session_changed();
    assert_eq!(
        rig.admin.leave_reset_in(old, false, None),
        Err(changed.clone())
    );
    assert_eq!(
        rig.admin.form_in(old, FormParams::default()).map(|_| ()),
        Err(changed.clone())
    );
    assert_eq!(rig.admin.bring_up_stored_in(old), Err(changed));
    assert!(!rig.commands().contains(&id::LEAVE_NETWORK));
    assert!(rig.sim.ncp(|n| n.network_up()), "nothing was erased");
    rig.admin.leave_reset_in(new, false, None).unwrap();
    assert!(rig.commands().contains(&id::LEAVE_NETWORK));
    rig.finish();
}

/// A remote radio's link that the test reconnects.
#[derive(Debug, Default)]
struct Link(std::sync::atomic::AtomicU32);

impl hub_coord::watchdog::RemoteLink for Link {
    fn down(&self) -> Option<&'static str> {
        None
    }
    fn connections(&self) -> u32 {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// The radio's link connected again (another radio may be behind the
/// bridge now): a new session verifies it, and a mutation checked in the
/// old one is refused, nothing erased.
#[test]
fn a_reconnected_link_is_a_new_session() {
    let link = Arc::new(Link::default());
    link.0.store(1, std::sync::atomic::Ordering::SeqCst);
    let mut o = opts();
    o.remote = Some(link.clone());
    let mut rig = Rig::with(sim(13), o, Faults::none(), EVENT_SLOTS);
    let old = rig.next_up();
    link.0.store(2, std::sync::atomic::Ordering::SeqCst);
    let new = rig.next_up();
    assert_ne!(old, new);
    assert_eq!(
        rig.admin.leave_reset_in(old, false, None),
        Err(hub_coord::session_changed())
    );
    assert!(!rig.commands().contains(&id::LEAVE_NETWORK));
    assert!(rig.sim.ncp(|n| n.network_up()), "nothing was erased");
    rig.finish();
}

/// A stack status that came while the leave read the network's counters
/// (queued by the host, not yet applied by the worker) is applied before
/// the token is compared: a network that went down or came up, or came up
/// and went down again (the same state and identity, another revision),
/// refuses the leave.
#[test]
fn a_leave_applies_the_statuses_of_its_reads_before_the_token() {
    use crate::ezsp::types::StatusKind::{NetworkDown, NetworkUp};
    let mut rig = Rig::new(sim(13));
    let epoch = rig.next_up();
    // Up -> down; then from down: up and down again (ABA), and up.
    for kinds in [
        vec![NetworkDown],
        vec![NetworkUp, NetworkDown],
        vec![NetworkUp],
    ] {
        let st = rig.coord().status();
        let seen = hub_coord::Expected::of(&st);
        rig.sim
            .ncp(|n| n.stack_status_before_response_to(id::GET_VALUE, kinds.clone()));
        let r = rig.admin.leave_reset_in(epoch, false, Some(seen));
        assert!(
            r.as_ref().is_err_and(hub_coord::is_network_changed),
            "{kinds:?}: {r:?}"
        );
        assert!(!rig.commands().contains(&id::LEAVE_NETWORK), "{kinds:?}");
    }
    assert!(rig.sim.ncp(|n| n.network_up()), "nothing was erased");
    rig.finish();
}

/// The radio's TCP link connects again while the leave reads the
/// network's counters (another radio may answer with the same IEEE and
/// revision): no leave.
#[test]
fn a_leave_refuses_a_link_that_reconnected_during_its_reads() {
    let link = Arc::new(Link::default());
    link.0.store(1, std::sync::atomic::Ordering::SeqCst);
    let mut o = opts();
    o.remote = Some(link.clone());
    let mut rig = Rig::with(sim(13), o, Faults::none(), EVENT_SLOTS);
    let epoch = rig.next_up();
    let seen = hub_coord::Expected::of(&rig.coord().status());
    let l = link.clone();
    rig.sim.ncp(|n| {
        n.on_command(
            id::GET_VALUE,
            crate::sim::Hook(Box::new(move || {
                l.0.store(2, std::sync::atomic::Ordering::SeqCst)
            })),
        )
    });
    let r = rig.admin.leave_reset_in(epoch, false, Some(seen));
    assert_eq!(r, Err(hub_coord::session_changed()));
    assert!(!rig.commands().contains(&id::LEAVE_NETWORK));
    rig.finish();
}

/// A network reset decided on another network than the radio's (it came
/// up, went down or changed since the snapshot, also while the job waited
/// in the queue) is refused by the worker right before the leave.
#[test]
fn a_leave_decided_on_another_network_is_refused() {
    let mut rig = Rig::new(sim(13));
    let epoch = rig.next_up();
    let st = rig.coord().status();
    assert_eq!(st.network_state, NetState::Up);
    let seen = hub_coord::Expected::of(&st);
    let down = hub_coord::Expected {
        state: NetState::FormedDown,
        ..seen
    };
    let other = hub_coord::Expected {
        network: seen.network.map(|(e, p, c)| (e, p ^ 1, c)),
        ..seen
    };
    for e in [down, other] {
        let r = rig.admin.leave_reset_in(epoch, false, Some(e));
        assert!(
            r.as_ref().is_err_and(hub_coord::is_network_changed),
            "{r:?}"
        );
    }
    assert!(!rig.commands().contains(&id::LEAVE_NETWORK));
    assert!(rig.sim.ncp(|n| n.network_up()), "nothing was erased");
    rig.admin.leave_reset_in(epoch, false, Some(seen)).unwrap();
    assert!(rig.commands().contains(&id::LEAVE_NETWORK));
    rig.finish();
}
