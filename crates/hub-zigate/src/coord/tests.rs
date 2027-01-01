//! The ZiGate backend against the simulated Hub NCP image (the worker on
//! its own thread, real time): the session, the stock firmware's refusal,
//! addressing, events, control requests and administration. The contract
//! suite runs in [`conformance`].

use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

mod conformance;

use hub_coord::{
    ApsDst, ApsRequest, BackendConfig, BackupItem, BackupSink, CoordError, CoordEvent, Coordinator,
    EVENT_SLOTS, EndpointConfig, EventQueue, FormParams, JoinKind, NetChange, NetState,
    NetworkAdmin, NetworkIdentity, NetworkOwnership, Reply, Request, RequestId, SessionEvent,
    SessionState, Terminal, TxOptions,
};

use super::*;
use crate::msg::{ApsAck, HubNetState, dst_mode, hub_status, table, ty};
use crate::sim::{Sim, SimConfig, SimDevice, SimNetwork};

/// Real-time limit of every wait.
const T: Duration = Duration::from_secs(20);
const DEVICE: u16 = 0x1234;
const DEVICE_IEEE: u64 = 0x0015_8D00_0012_3401;

fn opts() -> ZigateOptions {
    ZigateOptions {
        confirm_timeout: Duration::from_secs(10),
        network_up_timeout: Duration::from_secs(2),
        formation_timeout: Duration::from_secs(5),
        retry_min: Duration::from_millis(100),
        retry_max: Duration::from_millis(500),
        watchdog: None,
        ..ZigateOptions::default()
    }
}

fn hub_endpoint() -> EndpointConfig {
    EndpointConfig {
        ep: 1,
        profile: 0x0104,
        device_id: 0x0005,
        version: 0,
        in_clusters: vec![0x0000, 0x0003, 0x000A],
        out_clusters: vec![0x0003, 0x0006],
    }
}

fn aps(dst: ApsDst, ack: bool) -> ApsRequest {
    ApsRequest {
        dst,
        dst_ep: 1,
        src_ep: 1,
        profile: 0x0104,
        cluster: 6,
        payload: vec![0x01, 0x07, 0x02],
        options: TxOptions {
            ack,
            ..TxOptions::default()
        },
    }
}

struct Rig {
    sim: Sim,
    coord: Option<ZigateCoordinator>,
    admin: ZigateAdmin,
    q: Arc<EventQueue>,
    log: Vec<CoordEvent>,
    link: Arc<Mutex<LinkReport>>,
}

impl Rig {
    fn start(cfg: SimConfig) -> Self {
        Self::with(cfg, opts())
    }

    fn with(cfg: SimConfig, options: ZigateOptions) -> Self {
        let (sim, transport, clock) = Sim::new(cfg);
        let q = Arc::new(EventQueue::new(EVENT_SLOTS, Box::new(|| {})));
        let link = Arc::new(Mutex::new(LinkReport::default()));
        let o = ZigateOptions {
            link: Some(link.clone()),
            ..options
        };
        let backend = BackendConfig {
            endpoints: vec![hub_endpoint()],
        };
        let (coord, admin) =
            ZigateCoordinator::start(transport, clock, o, backend, q.clone()).unwrap();
        Rig {
            sim,
            coord: Some(coord),
            admin,
            q,
            log: Vec::new(),
            link,
        }
    }

    fn coord(&mut self) -> &mut ZigateCoordinator {
        self.coord.as_mut().unwrap()
    }

    fn drain(&mut self) {
        let log = &mut self.log;
        self.q.drain(usize::MAX, |e| log.push(e));
    }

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

    fn up(&mut self) {
        self.until("session up", |l| {
            l.iter().any(
                |e| matches!(e, CoordEvent::Session(s) if matches!(**s, SessionEvent::Up { .. })),
            )
        });
    }

    fn submit(&mut self, r: Request) -> RequestId {
        self.coord().submit(r, None).expect("submit")
    }

    fn outcome(&mut self, id: RequestId) -> Terminal {
        self.until("terminal", |l| {
            l.iter()
                .any(|e| matches!(e, CoordEvent::Done { id: i, .. } if *i == id))
        });
        self.log
            .iter()
            .find_map(|e| match e {
                CoordEvent::Done { id: i, t } if *i == id => Some(t.clone()),
                _ => None,
            })
            .unwrap()
    }

    fn finish(mut self) {
        self.coord.take().unwrap().shutdown();
        // The image turns its modes off at these: the hub never sends them.
        let cmds = self.sim.ncp(|n| n.commands().to_vec());
        assert!(
            !cmds
                .iter()
                .any(|c| crate::msg::mode::STOCK_HOST_ONLY.contains(c)),
            "{cmds:04X?}"
        );
    }
}

#[test]
fn stopping_the_hub_turns_the_passthrough_off() {
    let mut rig = Rig::start(SimConfig::default());
    rig.up();
    assert_eq!(rig.sim.ncp(|n| n.mode()), crate::msg::mode::ALL);
    rig.coord.take().unwrap().shutdown();
    assert_eq!(rig.sim.ncp(|n| n.mode()), 0);
    let cmds = rig.sim.ncp(|n| n.commands().to_vec());
    assert_eq!(cmds.last(), Some(&ty::HUB_SET_MODE), "{cmds:04X?}");
}

#[test]
fn a_radio_that_does_not_answer_does_not_hold_the_stop() {
    let mut rig = Rig::start(SimConfig::default());
    rig.up();
    rig.sim.ncp(|n| n.stall(Some(ty::HUB_SET_MODE)));
    let t = Instant::now();
    rig.coord.take().unwrap().shutdown();
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    assert_eq!(rig.sim.ncp(|n| n.mode()), crate::msg::mode::ALL);
}

#[test]
fn a_stock_firmware_is_refused_as_incompatible() {
    let mut rig = Rig::start(SimConfig {
        stock: Some(0x0003_031E),
        ..SimConfig::default()
    });
    rig.until("incompatible", |l| {
        l.iter()
            .any(|e| matches!(e, CoordEvent::Session(s) if **s == SessionEvent::Incompatible))
    });
    assert_eq!(rig.coord().status().session, SessionState::Incompatible);
    let why = rig.link.lock().unwrap().incompatible.clone().unwrap();
    assert!(why.contains("3.1e") && why.contains("HUB_NCP"), "{why}");
    // Nothing but probes reached the radio: no mode, no raw-mode PDM write.
    let cmds = rig.sim.ncp(|n| n.commands().to_vec());
    assert!(
        cmds.iter()
            .all(|c| matches!(*c, ty::HUB_INFO | ty::GET_VERSION)),
        "{cmds:04X?}"
    );
    // Data requests are refused while no session will come.
    let r = rig
        .coord()
        .submit(Request::Aps(aps(ApsDst::Nwk(DEVICE), true)), None);
    assert!(r.is_err(), "{r:?}");
    rig.finish();
}

#[test]
fn the_session_turns_passthrough_on_and_reports_the_network() {
    let mut rig = Rig::start(SimConfig::default());
    rig.up();
    let n = SimNetwork::default();
    assert_eq!(rig.sim.ncp(|n| n.mode()), crate::msg::mode::ALL);
    let st = rig.coord().status();
    assert_eq!(st.network_state, NetState::Up);
    let NetworkOwnership::Observed(id) = st.ownership else {
        panic!("{:?}", st.ownership)
    };
    assert_eq!(id.ext_pan_id, n.ext_pan_id.to_le_bytes());
    assert_eq!(id.key_id, Some(NetworkIdentity::key_id_for(&n.key)));
    assert_eq!((id.pan_id, id.channel), (n.pan_id, n.channel));
    let ncp = st.ncp.unwrap();
    assert_eq!(ncp.ieee, Some(rig.sim.ncp(|n| n.ieee()).to_le_bytes()));
    assert!(ncp.fw.starts_with("3.23 hub ABI 1.0"), "{}", ncp.fw);
    let caps = st.caps.unwrap();
    assert_eq!((caps.max_asdu, caps.max_in_flight), (82, 3));
    assert!(caps.backup.export_keys && !caps.backup.restore);
    // Ownership, then Up, then the network.
    let at = |f: &dyn Fn(&CoordEvent) -> bool| rig.log.iter().position(f).unwrap();
    let o = at(&|e| matches!(e, CoordEvent::Ownership(_)));
    let u = at(&|e| matches!(e, CoordEvent::Session(_)));
    let n = at(&|e| *e == CoordEvent::NetworkState(NetChange::Up));
    assert!(o < u && u < n, "{:#?}", rig.log);
    rig.finish();
}

/// A coordinator resuming its stored network at boot gets no
/// `ZPS_EVENT_NWK_STARTED`: the image reports node state 1 (down). The
/// session confirms the network with `0x0024` (status 4, nothing formed) at
/// once instead of waiting for an event that never comes.
#[test]
fn a_stored_network_the_image_reports_down_is_confirmed_running() {
    let t = Instant::now();
    // An image before RESUMED_NETWORK_UP: the stored network stays down.
    let mut rig = Rig::start(SimConfig {
        hub_caps: 0x3FF,
        ..SimConfig::default()
    });
    rig.up();
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    assert_eq!(rig.coord().status().network_state, NetState::Up);
    assert!(rig.log.contains(&CoordEvent::NetworkState(NetChange::Up)));
    let cmds = rig.sim.ncp(|n| n.commands().to_vec());
    assert_eq!(cmds.iter().filter(|c| **c == ty::START_NETWORK).count(), 1);
    // The same network: nothing formed.
    assert_eq!(rig.sim.ncp(|n| n.network()), Some(SimNetwork::default()));
    // A restart: confirmed again in the new session.
    rig.sim.ncp(|n| n.spontaneous_reset());
    let t = Instant::now();
    while rig.link.lock().unwrap().sessions < 2
        || rig.coord().status().network_state != NetState::Up
    {
        assert!(t.elapsed() < T, "{:?}", rig.coord().status());
        thread::sleep(Duration::from_millis(5));
    }
    rig.finish();
}

#[test]
fn an_image_reporting_resumed_networks_up_is_not_probed() {
    let mut rig = Rig::start(SimConfig::default());
    rig.up();
    assert_eq!(rig.coord().status().network_state, NetState::Up);
    let cmds = rig.sim.ncp(|n| n.commands().to_vec());
    assert!(!cmds.contains(&ty::START_NETWORK), "{cmds:04X?}");
    rig.finish();
}

#[test]
fn a_failed_resume_on_an_image_reporting_it_is_not_taken_for_up() {
    // The image answers 0x0024 "already on a network" whether the stack
    // started or not; on an image that reports a resumed network up
    // itself, down means down.
    let mut rig = Rig::start(SimConfig {
        resume_fails: true,
        ..SimConfig::default()
    });
    rig.up();
    let st = rig.coord().status();
    assert_eq!(st.network_state, NetState::FormedDown);
    let cmds = rig.sim.ncp(|n| n.commands().to_vec());
    assert!(!cmds.contains(&ty::START_NETWORK), "{cmds:04X?}");
    rig.finish();
}

#[test]
fn another_firmwares_persisted_state_is_a_mismatch_until_reset() {
    let mut rig = Rig::start(SimConfig {
        persist_rejected: true,
        ..SimConfig::default()
    });
    rig.up();
    let st = rig.coord().status();
    assert_eq!(st.network_state, NetState::None);
    assert!(st.network.is_none());
    assert!(
        matches!(&st.ownership, NetworkOwnership::Mismatch { found: None, why } if why.contains("another firmware")),
        "{:?}",
        st.ownership
    );
    // Not formed over, not backed up: erased first.
    assert!(rig.admin.form(FormParams::default()).is_err());
    assert!(
        rig.admin
            .backup_export(false, &mut Items(Vec::new()))
            .is_err()
    );
    rig.admin.leave_reset(false).unwrap();
    assert_eq!(rig.coord().status().ownership, NetworkOwnership::NoNetwork);
    rig.admin.form(FormParams::default()).unwrap();
    rig.until("network up", |l| {
        l.contains(&CoordEvent::NetworkState(NetChange::Up))
    });
    assert!(matches!(
        rig.coord().status().ownership,
        NetworkOwnership::Observed(_)
    ));
    rig.finish();
}

#[test]
fn a_stored_network_not_the_coordinators_is_not_observed() {
    type Case = (&'static str, fn(&mut crate::msg::HubNetState));
    let cases: [Case; 5] = [
        ("router", |s| s.device_type = 1),
        ("address", |s| s.nwk = 0x1234),
        ("ieee", |s| s.ieee ^= 1),
        ("pan id", |s| s.pan_id = 0xFFFF),
        ("ext pan id", |s| s.ext_pan_id = u64::MAX),
    ];
    for (what, f) in cases {
        let (sim, transport, clock) = Sim::new(SimConfig::default());
        sim.ncp(|n| n.tamper_net_state(Some(f)));
        let q = Arc::new(EventQueue::new(EVENT_SLOTS, Box::new(|| {})));
        let (coord, _) =
            ZigateCoordinator::start(transport, clock, opts(), BackendConfig::default(), q)
                .unwrap();
        let t = Instant::now();
        while coord.status().session != SessionState::Ready {
            assert!(t.elapsed() < T, "{what}: {:?}", coord.status());
            thread::sleep(Duration::from_millis(5));
        }
        let st = coord.status();
        assert!(
            matches!(st.ownership, NetworkOwnership::Mismatch { found: None, .. }),
            "{what}: {:?}",
            st.ownership
        );
        assert_eq!(st.network_state, NetState::None, "{what}");
        coord.shutdown();
    }
}

#[test]
fn a_silent_radio_is_reset_once_then_asked_again() {
    let (sim, transport, clock) = Sim::new(SimConfig::default());
    sim.ncp(|n| n.stall(Some(ty::HUB_INFO)));
    let q = Arc::new(EventQueue::new(EVENT_SLOTS, Box::new(|| {})));
    let o = ZigateOptions {
        host: crate::host::HostConfig {
            command_timeout: Duration::from_millis(200),
            ..Default::default()
        },
        ..opts()
    };
    let (coord, _) =
        ZigateCoordinator::start(transport, clock, o, BackendConfig::default(), q.clone()).unwrap();
    let t = Instant::now();
    while sim.ncp(|n| n.resets()) == 0 {
        assert!(t.elapsed() < T);
        thread::sleep(Duration::from_millis(5));
    }
    assert!(sim.ncp(|n| n.commands().contains(&ty::RESET)));
    // Later attempts do not reset it again (the watchdog's, budgeted).
    let attempts = || sim.ncp(|n| n.commands().iter().filter(|c| **c == ty::HUB_INFO).count());
    while attempts() < 6 {
        assert!(t.elapsed() < T);
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(sim.ncp(|n| n.resets()), 1);
    sim.ncp(|n| n.stall(None));
    while coord.status().session != SessionState::Ready {
        assert!(t.elapsed() < T, "{:?}", coord.status());
        thread::sleep(Duration::from_millis(5));
    }
    coord.shutdown();
}

#[test]
fn joins_leaves_and_indications_reach_the_engine() {
    let mut rig = Rig::start(SimConfig::default());
    rig.up();
    let ieee = 0x0015_8D00_00AB_CD01;
    rig.sim.ncp(|n| n.join(ieee, 0x4321, 0x80, false));
    rig.until("joined and announced", |l| {
        l.iter()
            .any(|e| matches!(e, CoordEvent::DeviceJoined { .. }))
            && l.iter()
                .any(|e| matches!(e, CoordEvent::Indication(i) if i.cluster == 0x0013))
    });
    assert!(rig.log.contains(&CoordEvent::DeviceJoined {
        ieee,
        nwk: 0x4321,
        kind: JoinKind::Association,
    }));
    let annce = rig
        .log
        .iter()
        .find_map(|e| match e {
            CoordEvent::Indication(i) if i.cluster == 0x0013 => Some(i.clone()),
            _ => None,
        })
        .unwrap();
    assert!(annce.broadcast && annce.src_ep == 0 && annce.profile == 0);
    // A report from it: its IEEE is known now, the LQI is the trailer.
    rig.sim
        .ncp(|n| n.incoming(0x4321, 1, 1, 0x0104, 0x0402, &[0x18, 1, 0x0A], 77));
    rig.until("report", |l| {
        l.iter()
            .any(|e| matches!(e, CoordEvent::Indication(i) if i.cluster == 0x0402))
    });
    let rep = rig
        .log
        .iter()
        .find_map(|e| match e {
            CoordEvent::Indication(i) if i.cluster == 0x0402 => Some(i.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!((rep.src_ieee, rep.lqi, rep.rssi()), (Some(ieee), 77, None));
    rig.sim.ncp(|n| n.leave(ieee, true));
    rig.until("left", |l| {
        l.iter().any(|e| matches!(e, CoordEvent::DeviceLeft { .. }))
    });
    assert!(rig.log.contains(&CoordEvent::DeviceLeft {
        ieee,
        nwk: 0x4321,
        rejoin: Some(true),
        aged_out: false,
    }));
    rig.finish();
}

#[test]
fn aps_requests_are_addressed_as_the_abi_wants() {
    let mut rig = Rig::start(SimConfig::default());
    rig.up();
    let mut reqs = vec![
        aps(ApsDst::Nwk(0xFFFC), false),
        aps(ApsDst::Group(0x1001), false),
        aps(ApsDst::Ieee(0x0011_2233_4455_6677), true),
    ];
    let mut zll = aps(ApsDst::Nwk(DEVICE), true);
    zll.profile = 0xC05E;
    reqs.push(zll);
    let zdo = ApsRequest {
        dst_ep: 0,
        src_ep: 0,
        profile: 0,
        cluster: 0x0005,
        payload: vec![0x21, 0x34, 0x12],
        ..aps(ApsDst::Nwk(DEVICE), false)
    };
    reqs.push(zdo);
    for r in reqs {
        let id = rig.submit(Request::Aps(r));
        let t = rig.outcome(id);
        assert!(matches!(t, Terminal::Sent | Terminal::Delivered), "{t:?}");
    }
    let sent = rig.sim.ncp(|n| n.sent().to_vec());
    let s: Vec<_> = sent
        .iter()
        .map(|a| (a.mode, a.dst, a.dst_ep, a.profile, a.flags & 1))
        .collect();
    assert_eq!(
        s,
        [
            (dst_mode::BROADCAST, 0xFFFC, 1, 0x0104, 0),
            (dst_mode::GROUP, 0x1001, 0xFF, 0x0104, 0),
            (dst_mode::IEEE, 0x0011_2233_4455_6677, 1, 0x0104, 1),
            (dst_mode::NWK, u64::from(DEVICE), 1, 0x0104, 1),
            (dst_mode::NWK, u64::from(DEVICE), 0, 0, 0),
        ]
    );
    // The device's ZDO answer reached the engine.
    rig.until("ZDO answer", |l| {
        l.iter()
            .any(|e| matches!(e, CoordEvent::Indication(i) if i.cluster == 0x8005))
    });
    // A broadcast address the ABI has no class for: refused, never sent.
    let id = rig.submit(Request::Aps(aps(ApsDst::Nwk(0xFFF9), false)));
    let t = rig.outcome(id);
    assert!(
        matches!(&t, Terminal::Refused(e) if matches!(e.meaning(), CoordError::Backend { .. })),
        "{t:?}"
    );
    assert_eq!(rig.sim.ncp(|n| n.sent().len()), 5);
    // Green Power stays the firmware's.
    let mut gp = aps(ApsDst::Nwk(DEVICE), false);
    gp.src_ep = 242;
    assert!(rig.coord().submit(Request::Aps(gp), None).is_err());
    rig.finish();
}

/// JN5169 HIL: out of APS ACK handles (`0x9999` `0x83`), ZPS refuses a
/// request as illegal; the backend sends it again itself, so an interview
/// step is not lost to it.
#[test]
fn a_refusal_for_want_of_ack_handles_is_sent_again() {
    let mut rig = Rig::start(SimConfig::default());
    rig.up();
    rig.sim.ncp(|n| n.refuse_ack_handles(2));
    let id = rig.submit(Request::Aps(aps(ApsDst::Nwk(DEVICE), true)));
    assert_eq!(rig.outcome(id), Terminal::Delivered);
    assert_eq!(rig.sim.ncp(|n| n.sent().len()), 1);
    // A real refusal stays one.
    let id = rig.submit(Request::Aps(aps(ApsDst::Nwk(0xFFF9), true)));
    assert!(matches!(rig.outcome(id), Terminal::Refused(_)));
    rig.finish();
}

/// JN5169 HIL: a unicast to an address that left is buffered for a route
/// discovery (`0x8702` `0xD4`): not its outcome, which comes later.
#[test]
fn a_frame_buffered_for_route_discovery_waits_for_its_outcome() {
    let mut rig = Rig::start(SimConfig::default());
    rig.up();
    rig.sim.ncp(|n| n.set_route_pending(0x4444, true));
    let id = rig.submit(Request::Aps(aps(ApsDst::Nwk(0x4444), true)));
    thread::sleep(Duration::from_millis(300));
    rig.drain();
    assert!(
        !rig.log
            .iter()
            .any(|e| matches!(e, CoordEvent::Done { id: i, .. } if *i == id)),
        "{:#?}",
        rig.log
    );
    rig.sim.ncp(|n| n.release_confirms());
    let t = rig.outcome(id);
    assert!(
        matches!(&t, Terminal::NotDelivered(e) if matches!(e.meaning(), CoordError::NoAck(_))),
        "{t:?}"
    );
    rig.finish();
}

/// A device re-paired with a new short address: its requests still
/// queued go to the new address.
#[test]
fn queued_requests_follow_a_new_short_address() {
    let mut rig = Rig::start(SimConfig::default());
    rig.up();
    let ieee = 0x0015_8D00_00AB_CD02;
    rig.sim.ncp(|n| n.join(ieee, 0x4444, 0x80, false));
    rig.until("joined", |l| {
        l.iter()
            .any(|e| matches!(e, CoordEvent::DeviceJoined { nwk: 0x4444, .. }))
    });
    rig.sim.ncp(|n| n.hold_confirms(true));
    let busy: Vec<_> = (0..3)
        .map(|_| rig.submit(Request::Aps(aps(ApsDst::Nwk(DEVICE), true))))
        .collect();
    let queued = rig.submit(Request::Aps(aps(ApsDst::Nwk(0x4444), true)));
    thread::sleep(Duration::from_millis(100));
    assert_eq!(rig.sim.ncp(|n| n.sent().len()), 3);
    rig.sim.ncp(|n| n.join(ieee, 0x5555, 0x80, false));
    rig.until("joined again", |l| {
        l.iter()
            .any(|e| matches!(e, CoordEvent::DeviceJoined { nwk: 0x5555, .. }))
    });
    rig.sim.ncp(|n| {
        n.hold_confirms(false);
        n.release_confirms();
    });
    for id in busy {
        assert_eq!(rig.outcome(id), Terminal::Delivered);
    }
    assert_eq!(rig.outcome(queued), Terminal::Delivered);
    let last = rig.sim.ncp(|n| n.sent().last().cloned()).unwrap();
    assert_eq!((last.mode, last.dst), (dst_mode::NWK, 0x5555));
    rig.finish();
}

#[test]
fn control_requests_reach_the_radio() {
    let mut rig = Rig::start(SimConfig {
        link_keys: vec![(DEVICE_IEEE, [7; 16])],
        ..SimConfig::default()
    });
    rig.up();
    let id = rig.submit(Request::PermitJoin {
        duration_s: 60,
        target: None,
        install_codes_only: false,
    });
    assert_eq!(rig.outcome(id), Terminal::Done(Reply::None));
    assert_eq!(rig.sim.ncp(|n| n.permit()), 60);
    assert!(
        rig.log
            .contains(&CoordEvent::PermitJoin { remaining_s: 60 })
    );
    assert!((59..=60).contains(&rig.coord().permit_join_s()));
    let only = Request::PermitJoin {
        duration_s: 60,
        target: None,
        install_codes_only: true,
    };
    assert!(matches!(
        rig.coord()
            .submit(only, None)
            .map_err(|e| e.meaning().clone()),
        Err(CoordError::Unsupported)
    ));

    let id = rig.submit(Request::Group {
        endpoint: 1,
        group: 0x2002,
        add: true,
    });
    assert_eq!(rig.outcome(id), Terminal::Done(Reply::None));
    assert_eq!(rig.sim.ncp(|n| n.groups().to_vec()), [(1, 0x2002)]);

    let id = rig.submit(Request::ManufacturerCode { code: 0x115F });
    assert_eq!(rig.outcome(id), Terminal::Done(Reply::None));
    assert_eq!(rig.sim.ncp(|n| n.manufacturer_code()), 0x115F);

    let id = rig.submit(Request::DeviceInventory);
    let Terminal::Done(Reply::Inventory(inv)) = rig.outcome(id) else {
        panic!("{:#?}", rig.log)
    };
    assert_eq!(inv.devices.len(), 1, "{inv:?}");
    let d = inv.devices[0];
    assert_eq!(
        (d.ieee, d.nwk, d.device_type),
        (DEVICE_IEEE, Some(DEVICE), Some(1))
    );

    let id = rig.submit(Request::RemoveDevice {
        ieee: DEVICE_IEEE,
        nwk: Some(DEVICE),
    });
    assert_eq!(rig.outcome(id), Terminal::Done(Reply::None));
    assert!(rig.sim.ncp(|n| n.link_keys().is_empty()));
    rig.finish();
}

#[test]
fn a_formation_without_its_report_is_seen_in_the_network_state() {
    let mut rig = Rig::start(SimConfig {
        network: None,
        devices: Vec::new(),
        formed_report_lost: true,
        ..SimConfig::default()
    });
    rig.up();
    let n = rig.admin.form(FormParams::default()).unwrap();
    assert!((11..=26).contains(&n.channel));
    rig.until("network up", |l| {
        l.contains(&CoordEvent::NetworkState(NetChange::Up))
    });
    assert_eq!(rig.coord().status().network_state, NetState::Up);
    // The firmware tells neither its uptime nor its APDU pool's size.
    let s = rig.admin.diagnostics(0, false).status.unwrap();
    assert_eq!(
        (s.network_state, s.uptime_s, s.free_aps_slots),
        (2, None, None)
    );
    rig.finish();
}

/// A network state poll that fails for a while is asked again within the
/// formation's deadline; the formation itself is not repeated.
#[test]
fn a_failed_network_state_poll_is_asked_again_not_the_formation() {
    let mut rig = Rig::start(SimConfig {
        network: None,
        devices: Vec::new(),
        formed_report_lost: true,
        ..SimConfig::default()
    });
    rig.up();
    rig.sim.ncp(|n| n.busy_commands(ty::HUB_NET_STATE, 2));
    let n = rig.admin.form(FormParams::default()).unwrap();
    assert!((11..=26).contains(&n.channel));
    assert_eq!(rig.coord().status().network_state, NetState::Up);
    let cmds = rig.sim.ncp(|n| n.commands().to_vec());
    assert_eq!(
        cmds.iter().filter(|c| **c == ty::START_NETWORK).count(),
        1,
        "{cmds:04X?}"
    );
    rig.finish();
}

#[test]
fn a_late_formation_is_matched_before_another_start_is_allowed() {
    let mut rig = Rig::with(
        SimConfig {
            network: None,
            devices: Vec::new(),
            formed_report_lost: true,
            ..SimConfig::default()
        },
        ZigateOptions {
            formation_timeout: Duration::from_millis(100),
            ..opts()
        },
    );
    rig.up();
    let p = FormParams {
        channel_mask: 1 << 16,
        ext_pan_id: Some([3; 8]),
        ..Default::default()
    };
    rig.sim.ncp(|n| n.busy_commands(ty::HUB_NET_STATE, 100));
    let err = rig.admin.form(p).unwrap_err();
    assert_eq!(*err.meaning(), CoordError::Timeout);
    rig.sim.ncp(|n| {
        n.busy_commands(ty::HUB_NET_STATE, 0);
        n.tamper_net_state(Some(|ns| ns.ext_pan_id ^= 1));
    });
    assert!(rig.admin.form(FormParams::default()).is_err());
    assert_eq!(rig.coord().status().network_state, NetState::None);
    rig.sim
        .ncp(|n| n.tamper_net_state(Some(|ns| ns.channel = 17)));
    assert!(rig.admin.form(FormParams::default()).is_err());
    assert_eq!(rig.coord().status().network_state, NetState::None);
    rig.sim.ncp(|n| n.tamper_net_state(None));
    rig.until("late formation", |l| {
        l.contains(&CoordEvent::NetworkState(NetChange::Up))
    });
    let st = rig.coord().status();
    assert_eq!(st.network.unwrap().ext_pan_id, [3; 8]);
    assert!(matches!(st.ownership, NetworkOwnership::Observed(_)));
    assert_eq!(
        rig.sim.ncp(|n| n
            .commands()
            .iter()
            .filter(|c| **c == ty::START_NETWORK)
            .count()),
        1
    );
    rig.finish();
}

#[test]
fn a_network_is_formed_and_erased() {
    let mut rig = Rig::start(SimConfig {
        network: None,
        devices: Vec::new(),
        ..SimConfig::default()
    });
    rig.up();
    assert_eq!(rig.coord().status().ownership, NetworkOwnership::NoNetwork);
    let p = FormParams {
        pan_id: Some(0x1234),
        ..FormParams::default()
    };
    let e = rig.admin.form(p).unwrap_err();
    assert_eq!(*e.meaning(), CoordError::Unsupported, "{e}");
    let epid = [1, 2, 3, 4, 5, 6, 7, 8];
    let p = FormParams {
        channel_mask: 1 << 20,
        ext_pan_id: Some(epid),
        ..FormParams::default()
    };
    let n = rig.admin.form(p).unwrap();
    assert_eq!((n.channel, n.ext_pan_id), (20, epid));
    rig.until("network up", |l| {
        l.contains(&CoordEvent::NetworkState(NetChange::Up))
    });
    let owned = rig.log.iter().rev().find_map(|e| match e {
        CoordEvent::Ownership(o) => Some((**o).clone()),
        _ => None,
    });
    assert!(
        matches!(owned, Some(NetworkOwnership::Observed(i)) if i.ext_pan_id == epid && i.key_id.is_some())
    );
    assert!(rig.admin.form(FormParams::default()).is_err(), "has one");

    let from = rig.log.len();
    rig.admin.leave_reset(false).unwrap();
    assert!(!rig.sim.ncp(|n| n.running()));
    assert_eq!(rig.coord().status().ownership, NetworkOwnership::NoNetwork);
    assert_eq!(rig.coord().status().session, SessionState::Ready);
    rig.drain();
    let downs = rig.log[from..]
        .iter()
        .filter(|e| matches!(e, CoordEvent::Session(s) if **s == SessionEvent::Down))
        .count();
    assert_eq!(downs, 1, "{:#?}", rig.log);
    rig.finish();
}

#[test]
fn energy_scan_tables_and_zdo_requests() {
    let mut rig = Rig::start(SimConfig {
        devices: vec![
            SimDevice {
                ieee: DEVICE_IEEE,
                nwk: DEVICE,
                sleepy: false,
            },
            SimDevice {
                ieee: 0x0015_8D00_0000_2222,
                nwk: 0x2222,
                sleepy: true,
            },
        ],
        ..SimConfig::default()
    });
    rig.up();
    let mask = (1 << 11) | (1 << 15) | (1 << 25);
    let e = rig.admin.energy_scan(mask, 2).unwrap();
    let got: Vec<_> = e.iter().map(|c| (c.channel, c.energy)).collect();
    assert_eq!(got, [(11, 77), (15, 105), (25, 175)]);

    let t = rig.admin.coordinator_tables(true);
    let n = t.neighbors.unwrap();
    assert_eq!(n.len(), 2);
    let c = t.children.unwrap();
    assert_eq!(c.len(), 1);
    assert_eq!(c[0].nwk, 0x2222);
    assert_eq!(t.routes.unwrap().unwrap()[0].dst, DEVICE);

    let r = rig
        .admin
        .zdo_request(DEVICE, 0x0005, &[0x42, 0x34, 0x12], Duration::from_secs(2))
        .unwrap();
    assert_eq!(r, [0x00, 0x34, 0x12, 1, 1]);
    // Answered to the admin, not passed to the engine as well.
    rig.drain();
    assert!(
        !rig.log
            .iter()
            .any(|e| matches!(e, CoordEvent::Indication(i) if i.cluster == 0x8005))
    );
    rig.sim.ncp(|n| n.set_unreachable(DEVICE, true));
    let e = rig
        .admin
        .zdo_request(DEVICE, 0x0005, &[0x43, 0x34, 0x12], Duration::from_secs(2))
        .unwrap_err();
    assert!(matches!(e.meaning(), CoordError::NoAck(_)), "{e:?}");
    let d = rig.admin.diagnostics(0, false);
    assert!(d.errors.is_empty(), "{:?}", d.errors);
    assert_eq!(d.status.unwrap().network_state, 2);
    assert!(d.frame_counters.unwrap().nwk >= SimNetwork::default().nwk_frame_counter);
    rig.finish();
}

struct Items(Vec<BackupItem>);

impl BackupSink for Items {
    fn item(&mut self, item: &BackupItem) -> Result<(), CoordError> {
        self.0.push(*item);
        Ok(())
    }
}

/// A keyed backup needs the whole neighbour table (it tells the children):
/// a refused page fails it instead of exporting a sleepy child as a router.
#[test]
fn a_refused_neighbour_page_fails_a_keyed_backup() {
    let mut rig = Rig::start(SimConfig {
        devices: vec![
            SimDevice {
                ieee: DEVICE_IEEE,
                nwk: DEVICE,
                sleepy: false,
            },
            SimDevice {
                ieee: 0x0015_8D00_00AB_0002,
                nwk: 0x2222,
                sleepy: true,
            },
        ],
        ..SimConfig::default()
    });
    rig.up();
    rig.sim.ncp(|n| n.busy_commands(ty::NEIGHBOURS, 1));
    let r = rig.admin.backup_export(true, &mut Items(Vec::new()));
    assert!(r.is_err(), "{r:?}");
    let mut items = Items(Vec::new());
    rig.admin.backup_export(true, &mut items).unwrap();
    let child = items.0.iter().find_map(|i| match i {
        BackupItem::Device(d) if d.ieee == 0x0015_8D00_00AB_0002u64.to_le_bytes() => {
            Some(d.is_child)
        }
        _ => None,
    });
    assert_eq!(child, Some(true));
    rig.finish();
}

/// The simulator pages its neighbour and route tables as the stack does:
/// a ninth neighbour and a seventeenth route come with the next page.
#[test]
fn tables_are_read_past_their_first_page() {
    let devices: Vec<SimDevice> = (0..20u16)
        .map(|i| SimDevice {
            ieee: 0x0015_8D00_0000_1000 + u64::from(i),
            nwk: 0x1000 + i,
            sleepy: false,
        })
        .collect();
    let mut rig = Rig::start(SimConfig {
        devices,
        ..SimConfig::default()
    });
    rig.up();
    let t = rig.admin.coordinator_tables(true);
    assert_eq!(t.neighbors.unwrap().len(), 20);
    assert_eq!(t.routes.unwrap().unwrap().len(), 20);
    rig.finish();
}

/// An APS ACK with a request's counter but from another device (the
/// counter wrapped while a sleepy device's request waited) is not that
/// request's outcome.
#[test]
fn an_ack_from_another_device_does_not_end_a_request() {
    let mut rig = Rig::start(SimConfig::default());
    rig.up();
    rig.sim.ncp(|n| n.hold_confirms(true));
    let id = rig.submit(Request::Aps(aps(ApsDst::Nwk(DEVICE), true)));
    thread::sleep(Duration::from_millis(100));
    let seq = rig.sim.ncp(|n| n.aps_counter());
    let other = ApsAck {
        status: 0xA7,
        dst: 0x7777,
        dst_ep: 1,
        cluster: 6,
        seq,
    };
    rig.sim
        .ncp(|n| n.frame(ty::APS_DATA_ACK, &other.encode(), 0));
    thread::sleep(Duration::from_millis(100));
    rig.sim.ncp(|n| {
        n.hold_confirms(false);
        n.release_confirms();
    });
    assert_eq!(rig.outcome(id), Terminal::Delivered);
    rig.finish();
}

#[test]
fn the_backup_exports_keys_counters_and_devices() {
    let key = [0x77; 16];
    let mut rig = Rig::start(SimConfig {
        link_keys: vec![(DEVICE_IEEE, key)],
        ..SimConfig::default()
    });
    rig.up();
    let id = rig.submit(Request::Aps(aps(ApsDst::Nwk(DEVICE), true)));
    assert_eq!(rig.outcome(id), Terminal::Delivered);
    let n = SimNetwork::default();
    // The hub image refuses unlocks and reads now and then (its tick timer
    // window): the export tries again.
    rig.sim.ncp(|n| n.refuse_key_export(5));
    let mut items = Items(Vec::new());
    rig.admin.backup_export(true, &mut items).unwrap();
    let nk = items.0.iter().find_map(|i| match i {
        BackupItem::NetworkKey {
            key, tx_counter, ..
        } => Some((*key, *tx_counter)),
        _ => None,
    });
    assert_eq!(
        nk,
        Some((n.key, n.nwk_frame_counter + 1)),
        "the live counter"
    );
    assert!(
        items
            .0
            .iter()
            .any(|i| matches!(i, BackupItem::TcLinkKey { key, .. } if key == b"ZigBeeAlliance09"))
    );
    assert!(items.0.iter().any(|i| matches!(i,
        BackupItem::Network { ext_pan_id, .. } if *ext_pan_id == n.ext_pan_id.to_le_bytes())));
    let dev = items.0.iter().find_map(|i| match i {
        BackupItem::Device(d) => Some(*d),
        _ => None,
    });
    let dev = dev.unwrap();
    assert_eq!(dev.ieee, DEVICE_IEEE.to_le_bytes());
    assert_eq!(dev.nwk, Some(DEVICE));
    assert_eq!(dev.link.map(|l| l.key), Some(key));

    let mut items = Items(Vec::new());
    rig.admin.backup_export(false, &mut items).unwrap();
    assert!(!items.0.iter().any(|i| matches!(
        i,
        BackupItem::NetworkKey { .. } | BackupItem::TcLinkKey { .. }
    )));
    assert!(
        items
            .0
            .iter()
            .any(|i| matches!(i, BackupItem::Device(d) if d.link.is_none()))
    );
    rig.finish();
}

#[test]
fn a_link_key_not_exported_as_listed_fails_the_keyed_backup() {
    let key = [0x77; 16];
    // What, the image's capabilities, the answer's change, a keyed backup.
    type Case = (&'static str, u32, fn(&mut crate::msg::OcbLinkKey), bool);
    let cases: [Case; 4] = [
        ("another device's key", 0x1BFF, |k| k.eui64 ^= 1, false),
        (
            "locked",
            0x1BFF,
            |k| k.status = crate::msg::ocb_status::LOCKED,
            false,
        ),
        (
            "listed without a key",
            0x1BFF,
            |k| k.status = crate::msg::ocb_status::NOT_FOUND,
            false,
        ),
        // An older image lists slots a flash erase emptied.
        (
            "stale slot of an older image",
            0x3FF,
            |k| k.status = crate::msg::ocb_status::NOT_FOUND,
            true,
        ),
    ];
    for (what, hub_caps, f, keyed_ok) in cases {
        let mut rig = Rig::start(SimConfig {
            link_keys: vec![(DEVICE_IEEE, key)],
            hub_caps,
            ..SimConfig::default()
        });
        rig.up();
        rig.sim.ncp(|n| n.tamper_link_key(Some(f)));
        let mut items = Items(Vec::new());
        let r = rig.admin.backup_export(true, &mut items);
        assert_eq!(r.is_ok(), keyed_ok, "{what}: {r:?}");
        if keyed_ok {
            assert!(
                items
                    .0
                    .iter()
                    .any(|i| matches!(i, BackupItem::Device(d) if d.link.is_none())),
                "{what}"
            );
        }
        // Without keys the backup goes on.
        rig.admin
            .backup_export(false, &mut Items(Vec::new()))
            .unwrap();
        rig.finish();
    }
}

/// A table page the radio refuses fails a keyed backup (it must not miss
/// a device or a link key); a backup without keys goes on.
#[test]
fn a_refused_table_page_fails_a_keyed_backup() {
    for t in [table::FLASH_TCLK, table::ADDRESS_MAP, table::MAC] {
        let mut rig = Rig::start(SimConfig {
            link_keys: vec![(DEVICE_IEEE, [7; 16])],
            ..SimConfig::default()
        });
        rig.up();
        rig.sim.ncp(|n| n.fail_table(Some(t)));
        let r = rig.admin.backup_export(true, &mut Items(Vec::new()));
        assert!(r.is_err(), "table {t}: {r:?}");
        if t != table::FLASH_TCLK {
            rig.admin
                .backup_export(false, &mut Items(Vec::new()))
                .unwrap();
        }
        rig.finish();
    }
}

/// A table cursor that does not advance fails a keyed backup (its rows
/// would be incomplete); a backup without keys goes on.
#[test]
fn a_stuck_table_cursor_fails_a_keyed_backup() {
    for t in [table::FLASH_TCLK, table::ADDRESS_MAP, table::MAC] {
        let mut rig = Rig::start(SimConfig {
            link_keys: vec![(DEVICE_IEEE, [7; 16])],
            ..SimConfig::default()
        });
        rig.up();
        rig.sim.ncp(|n| n.stick_table(Some(t)));
        let r = rig.admin.backup_export(true, &mut Items(Vec::new()));
        assert!(r.is_err(), "table {t}: {r:?}");
        if t != table::FLASH_TCLK {
            rig.admin
                .backup_export(false, &mut Items(Vec::new()))
                .unwrap();
        }
        rig.finish();
    }
}

/// A link whose connections the test counts.
#[derive(Debug, Default)]
struct Link(std::sync::atomic::AtomicU32, std::sync::atomic::AtomicBool);

impl hub_coord::watchdog::RemoteLink for Link {
    fn down(&self) -> Option<&'static str> {
        self.1
            .load(std::sync::atomic::Ordering::SeqCst)
            .then_some("offline")
    }
    fn connections(&self) -> u32 {
        self.0.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[test]
fn an_unverified_reconnect_expires_requests_then_ends_held_jobs() {
    use std::sync::atomic::Ordering::SeqCst;
    let link = Arc::new(Link::default());
    let mut rig = Rig::with(
        SimConfig::default(),
        ZigateOptions {
            remote: Some(link.clone()),
            reconnect_check_limit: Duration::from_secs(2),
            confirm_timeout: Duration::from_millis(500),
            ..opts()
        },
    );
    rig.up();
    rig.sim.ncp(|n| n.hold_confirms(true));
    let id = rig.submit(Request::Aps(aps(ApsDst::Nwk(DEVICE), true)));
    let start = Instant::now();
    while rig.sim.ncp(|n| n.sent().is_empty()) {
        assert!(start.elapsed() < T);
        thread::sleep(Duration::from_millis(5));
    }
    link.1.store(true, SeqCst);
    link.0.store(1, SeqCst);
    assert_eq!(rig.outcome(id), Terminal::Unknown(CoordError::Timeout));
    assert_eq!(rig.coord().status().session, SessionState::Ready);
    let queued = rig.submit(Request::Aps(aps(ApsDst::Nwk(DEVICE), true)));
    let admin = rig.admin.clone();
    let job = thread::spawn(move || admin.energy_scan(1 << 15, 1));
    while !job.is_finished() {
        assert!(start.elapsed() < T);
        link.0.fetch_add(1, SeqCst);
        thread::sleep(Duration::from_millis(50));
    }
    assert!(job.join().unwrap().is_err());
    assert!(matches!(rig.outcome(queued), Terminal::Refused(_)));
    assert_eq!(rig.sim.ncp(|n| n.sent().len()), 1);
    assert!(!rig.sim.ncp(|n| n.commands().contains(&ty::MGMT_NWK_UPDATE)));
    rig.finish();
}

#[test]
fn nothing_goes_out_after_a_reconnect_until_the_radio_is_verified() {
    let (sim, transport, clock) = Sim::new(SimConfig::default());
    let q = Arc::new(EventQueue::new(EVENT_SLOTS, Box::new(|| {})));
    let link = Arc::new(Link::default());
    let o = ZigateOptions {
        host: crate::host::HostConfig {
            command_timeout: Duration::from_millis(200),
            ..Default::default()
        },
        remote: Some(link.clone()),
        ..opts()
    };
    let backend = BackendConfig {
        endpoints: vec![hub_endpoint()],
    };
    let (mut coord, admin) = ZigateCoordinator::start(transport, clock, o, backend, q).unwrap();
    let t = Instant::now();
    while coord.status().session != SessionState::Ready {
        assert!(t.elapsed() < T, "{:?}", coord.status());
        thread::sleep(Duration::from_millis(5));
    }
    // The port opened again; the radio does not answer yet.
    sim.ncp(|n| n.stall(Some(ty::HUB_INFO)));
    link.0.store(1, std::sync::atomic::Ordering::SeqCst);
    thread::sleep(Duration::from_millis(50));
    let sent = sim.ncp(|n| n.sent().len());
    coord
        .submit(Request::Aps(aps(ApsDst::Nwk(DEVICE), true)), None)
        .unwrap();
    let scan = thread::spawn(move || admin.energy_scan(1 << 15, 1));
    thread::sleep(Duration::from_millis(900));
    assert_eq!(sim.ncp(|n| n.sent().len()), sent, "sent before the check");
    assert!(
        !sim.ncp(|n| n.commands().contains(&ty::MGMT_NWK_UPDATE)),
        "admin before the check"
    );
    // It answers: the same boot, the same session; then both go out.
    sim.ncp(|n| n.stall(None));
    while sim.ncp(|n| n.sent().len()) == sent {
        assert!(t.elapsed() < T);
        thread::sleep(Duration::from_millis(5));
    }
    let _ = scan.join().unwrap();
    assert!(sim.ncp(|n| n.commands().contains(&ty::MGMT_NWK_UPDATE)));
    assert_eq!(sim.ncp(|n| n.resets()), 0, "no reset");
    coord.shutdown();
}

#[test]
fn noise_on_the_line_does_not_end_the_session() {
    let mut rig = Rig::start(SimConfig::default());
    rig.up();
    rig.sim.ncp(|n| {
        n.raw(&[0x55, 0xAA, 0x01, 0x80, 0x00, 0x03, 0x01, 0x02]);
        n.raw(&[0x01, 0x80, 0x12, 0x00, 0x05, 0xFF, 0x00, 0x03]);
    });
    let id = rig.submit(Request::Aps(aps(ApsDst::Nwk(DEVICE), true)));
    assert_eq!(rig.outcome(id), Terminal::Delivered);
    // The link report is refreshed once a second.
    let t = Instant::now();
    loop {
        let c = rig.link.lock().unwrap().counters;
        if c.rx_skipped_bytes + c.rx_bad_checksum + c.rx_bad_length + c.rx_malformed > 0 {
            break;
        }
        assert!(t.elapsed() < T, "{c:?}");
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(rig.coord().status().session, SessionState::Ready);
    rig.finish();
}

/// A USB adapter unplugged and plugged in again: the radio restarted while
/// the port was closed, passthrough off. The first stock indication is
/// delivered and starts a new session, not the keepalive minutes later
/// (JN5169 HIL: the interviews of three devices stalled).
#[test]
fn a_stock_indication_finds_a_restart_whose_frames_were_lost() {
    let (sim, transport, clock) = Sim::new(SimConfig::default());
    let q = Arc::new(EventQueue::new(EVENT_SLOTS, Box::new(|| {})));
    let link = Arc::new(Mutex::new(LinkReport::default()));
    let o = ZigateOptions {
        link: Some(link.clone()),
        watchdog: None,
        ..opts()
    };
    let (coord, _) =
        ZigateCoordinator::start(transport, clock, o, BackendConfig::default(), q.clone()).unwrap();
    let t = Instant::now();
    let sessions = || link.lock().unwrap().sessions;
    while sessions() < 1 {
        assert!(t.elapsed() < T);
        thread::sleep(Duration::from_millis(5));
    }
    sim.ncp(|n| n.silent_reset());
    // The JN5169's Node_Desc_rsp of an IKEA plug after it was plugged in
    // again (HIL): delivered, then the new session.
    let rsp = hex("0000008002000002c78c02000001008cc701408e7c11525200002c520000");
    sim.ncp(|n| n.frame(crate::msg::ty::DATA_INDICATION, &rsp, 0x8c));
    while sessions() < 2 || sim.ncp(|n| n.mode()) != crate::msg::mode::ALL {
        assert!(t.elapsed() < T, "{:?}", coord.status());
        thread::sleep(Duration::from_millis(5));
    }
    let mut got = None;
    q.drain(usize::MAX, |e| {
        if let CoordEvent::Indication(i) = e
            && i.cluster == 0x8002
        {
            got = Some(i);
        }
    });
    let i = got.expect("the Node_Desc_rsp delivered");
    assert_eq!((i.profile, i.src_ep, i.dst_ep), (0, 0, 0));
    assert_eq!(i.src_nwk, 0xC78C);
    assert_eq!(&i.payload[..4], &[0x01, 0x00, 0x8C, 0xC7]);
    assert_eq!(i.payload.len(), 17);
    coord.shutdown();
}

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|k| u8::from_str_radix(&s[k..k + 2], 16).unwrap())
        .collect()
}

#[test]
fn the_keepalive_finds_a_restart_whose_frames_were_lost() {
    let (sim, transport, clock) = Sim::new(SimConfig::default());
    let q = Arc::new(EventQueue::new(EVENT_SLOTS, Box::new(|| {})));
    let link = Arc::new(Mutex::new(LinkReport::default()));
    let o = ZigateOptions {
        link: Some(link.clone()),
        watchdog: Some(hub_coord::watchdog::WatchdogConfig {
            probe_every: Duration::from_millis(300),
            grace: Duration::ZERO,
            ..Default::default()
        }),
        ..opts()
    };
    let (coord, _) =
        ZigateCoordinator::start(transport, clock, o, BackendConfig::default(), q.clone()).unwrap();
    let t = Instant::now();
    let sessions = || link.lock().unwrap().sessions;
    while sessions() < 1 {
        assert!(t.elapsed() < T);
        thread::sleep(Duration::from_millis(5));
    }
    sim.ncp(|n| n.silent_reset());
    assert_eq!(sim.ncp(|n| n.mode()), 0);
    while sessions() < 2 || sim.ncp(|n| n.mode()) != crate::msg::mode::ALL {
        assert!(t.elapsed() < T, "{:?}", coord.status());
        thread::sleep(Duration::from_millis(5));
    }
    coord.shutdown();
}

#[test]
fn a_network_the_radio_reports_down_later_goes_down_and_up_again() {
    let (sim, transport, clock) = Sim::new(SimConfig::default());
    let q = Arc::new(EventQueue::new(EVENT_SLOTS, Box::new(|| {})));
    let o = ZigateOptions {
        watchdog: Some(hub_coord::watchdog::WatchdogConfig {
            probe_every: Duration::from_millis(300),
            grace: Duration::ZERO,
            ..Default::default()
        }),
        ..opts()
    };
    let (coord, _) =
        ZigateCoordinator::start(transport, clock, o, BackendConfig::default(), q.clone()).unwrap();
    let t = Instant::now();
    let mut log = Vec::new();
    let mut wait = |what: &str, f: &dyn Fn(&[CoordEvent]) -> bool| {
        while !f(&log) {
            q.drain(usize::MAX, |e| log.push(e));
            assert!(t.elapsed() < T, "{what}: {log:#?}");
            thread::sleep(Duration::from_millis(5));
        }
    };
    wait("up", &|l| {
        l.contains(&CoordEvent::NetworkState(NetChange::Up))
    });
    sim.ncp(|n| n.set_network_up(false));
    wait("down", &|l| {
        l.contains(&CoordEvent::NetworkState(NetChange::Down))
    });
    assert_eq!(coord.status().network_state, NetState::FormedDown);
    sim.ncp(|n| n.set_network_up(true));
    wait("up again", &|l| {
        l.iter()
            .filter(|e| **e == CoordEvent::NetworkState(NetChange::Up))
            .count()
            == 2
    });
    assert_eq!(coord.status().network_state, NetState::Up);
    coord.shutdown();
}

/// A network reset or formation checked in one session runs in no other: a
/// restart between the check and the job refuses it before anything is
/// sent.
#[test]
fn admin_mutations_are_bound_to_their_session() {
    let mut rig = Rig::start(SimConfig::default());
    rig.up();
    let old = rig.coord().status().epoch.unwrap();
    rig.sim.ncp(|n| n.spontaneous_reset());
    let t = Instant::now();
    let new = loop {
        rig.drain();
        let st = rig.coord().status();
        if let (SessionState::Ready, Some(e)) = (st.session, st.epoch)
            && e != old
        {
            break e;
        }
        assert!(t.elapsed() < T, "no new session");
        thread::sleep(Duration::from_millis(5));
    };
    let changed = hub_coord::session_changed();
    assert_eq!(
        rig.admin.leave_reset_in(old, false, None),
        Err(changed.clone())
    );
    assert_eq!(
        rig.admin.form_in(old, FormParams::default()).map(|_| ()),
        Err(changed)
    );
    let cmds = rig.sim.ncp(|n| n.commands().to_vec());
    assert!(!cmds.contains(&ty::ERASE_PERSISTENT_DATA), "{cmds:04X?}");
    assert!(rig.sim.ncp(|n| n.network().is_some()), "nothing was erased");
    let after = rig
        .admin
        .leave_reset_in(new, false, None)
        .unwrap()
        .generation;
    assert!(rig.sim.ncp(|n| n.network().is_none()));
    // The radio restarted: the formation that follows binds to the
    // session after the reset, which the leave returned.
    assert_ne!(after, new);
    assert_eq!(rig.coord().status().epoch, Some(after));
    assert_eq!(
        rig.admin.form_in(new, FormParams::default()).map(|_| ()),
        Err(hub_coord::session_changed())
    );
    rig.admin.form_in(after, FormParams::default()).unwrap();
    rig.finish();
}

/// A network-state report the radio sent after the caller looked (here
/// an unsolicited `0x8024` for the same network: same state and identity,
/// another revision) refuses the leave; the radio's network is read and
/// its queued reports applied first.
#[test]
fn a_leave_after_a_network_report_since_the_token_is_refused() {
    let mut rig = Rig::start(SimConfig::default());
    rig.up();
    let st = rig.coord().status();
    let epoch = st.epoch.unwrap();
    let seen = hub_coord::Expected::of(&st);
    rig.sim.ncp(|n| n.report_formed());
    let r = rig.admin.leave_reset_in(epoch, false, Some(seen));
    assert!(
        r.as_ref().is_err_and(hub_coord::is_network_changed),
        "{r:?}"
    );
    assert!(rig.sim.ncp(|n| n.network().is_some()), "nothing was erased");
    let seen = hub_coord::Expected::of(&rig.coord().status());
    rig.admin.leave_reset_in(epoch, false, Some(seen)).unwrap();
    assert!(rig.sim.ncp(|n| n.network().is_none()));
    rig.finish();
}

/// The leave compares the radio's own answer, not the session's picture:
/// another IEEE, another network or passthrough off (an unseen restart)
/// in `HUB_NET_STATE` refuses it, nothing erased, and the session is read
/// anew.
#[test]
fn a_leave_compares_what_the_radio_answers() {
    type Tamper = (&'static str, fn(&mut HubNetState));
    let tampers: [Tamper; 3] = [
        ("another IEEE", |n| n.ieee = 0x0015_8D00_0099_0001),
        ("another network", |n| n.ext_pan_id ^= 0xFF),
        ("passthrough off", |n| n.mode = 0),
    ];
    for (what, f) in tampers {
        let mut rig = Rig::start(SimConfig::default());
        rig.up();
        let st = rig.coord().status();
        let epoch = st.epoch.unwrap();
        let seen = hub_coord::Expected::of(&st);
        rig.sim.ncp(|n| n.tamper_net_state(Some(f)));
        let r = rig.admin.leave_reset_in(epoch, false, Some(seen));
        assert!(
            r.as_ref().is_err_and(hub_coord::is_network_changed),
            "{what}: {r:?}"
        );
        assert!(rig.sim.ncp(|n| n.network().is_some()), "{what}: erased");
        assert!(
            !rig.sim
                .ncp(|n| n.commands().contains(&ty::ERASE_PERSISTENT_DATA)),
            "{what}: erase sent"
        );
        rig.sim.ncp(|n| n.tamper_net_state(None));
        rig.finish();
    }
}

static RELINKS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// A link that connects again whenever the radio answers `HUB_NET_STATE`
/// (its tamper below): a reconnect while the leave reads the radio.
#[derive(Debug)]
struct Relinks;

impl hub_coord::watchdog::RemoteLink for Relinks {
    fn down(&self) -> Option<&'static str> {
        None
    }
    fn connections(&self) -> u32 {
        RELINKS.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// The link connects again while the leave reads the radio (maybe another
/// radio behind the bridge, its cached identity alike): refused, nothing
/// erased.
#[test]
fn a_leave_refuses_a_link_that_reconnected_during_its_reads() {
    let (sim, transport, clock) = Sim::new(SimConfig::default());
    let q = Arc::new(EventQueue::new(EVENT_SLOTS, Box::new(|| {})));
    let o = ZigateOptions {
        remote: Some(Arc::new(Relinks)),
        ..opts()
    };
    let backend = BackendConfig {
        endpoints: vec![hub_endpoint()],
    };
    let (coord, admin) = ZigateCoordinator::start(transport, clock, o, backend, q).unwrap();
    let t = Instant::now();
    while coord.status().session != SessionState::Ready
        || coord.status().network_state != NetState::Up
    {
        assert!(t.elapsed() < T, "{:?}", coord.status());
        thread::sleep(Duration::from_millis(5));
    }
    let st = coord.status();
    let seen = hub_coord::Expected::of(&st);
    sim.ncp(|n| {
        n.tamper_net_state(Some(|_| {
            RELINKS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }))
    });
    let r = admin.leave_reset_in(st.epoch.unwrap(), false, Some(seen));
    assert!(r.is_err(), "{r:?}");
    assert!(sim.ncp(|n| n.network().is_some()), "erased");
    assert!(!sim.ncp(|n| n.commands().contains(&ty::ERASE_PERSISTENT_DATA)));
    coord.shutdown();
}

/// Another radio that answers after the reset (a swapped module behind a
/// bridge) is not returned as the reset radio's successor: nothing is
/// formed on it.
#[test]
fn a_leave_answered_by_another_radio_returns_no_session() {
    let mut rig = Rig::start(SimConfig::default());
    rig.up();
    let epoch = rig.coord().status().epoch.unwrap();
    rig.sim.ncp(|n| n.set_ieee(0x0015_8D00_0099_0001));
    let r = rig.admin.leave_reset_in(epoch, false, None);
    let e = r.expect_err("another radio");
    assert!(e.to_string().contains("another radio"), "{e}");
    rig.finish();
}

/// A network reset decided on another network than the radio's (it came
/// up, went down or changed since, also while the job waited) is refused
/// by the worker right before the erase.
#[test]
fn a_leave_decided_on_another_network_is_refused() {
    let mut rig = Rig::start(SimConfig::default());
    rig.up();
    let st = rig.coord().status();
    assert_eq!(st.network_state, NetState::Up);
    let epoch = st.epoch.unwrap();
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
    assert!(rig.sim.ncp(|n| n.network().is_some()), "nothing was erased");
    rig.admin.leave_reset_in(epoch, false, Some(seen)).unwrap();
    assert!(rig.sim.ncp(|n| n.network().is_none()));
    rig.finish();
}

/// A ZPS status of a transmission says nothing about whether the device got
/// the frame; other refusals were never sent.
#[test]
fn a_missing_ack_is_no_refusal() {
    use super::convert::{hub_error, refused_terminal};
    let end = |zps| refused_terminal(hub_error(hub_status::STACK_REFUSED, zps));
    for zps in [0xA7, 0xD1, 0xE9, 0xF0] {
        assert!(matches!(end(zps), Terminal::NotDelivered(_)), "{zps:02X}");
    }
    for zps in [0xA3, 0xC2, 0xD0] {
        assert!(matches!(end(zps), Terminal::Refused(_)), "{zps:02X}");
    }
    let full = hub_error(hub_status::NO_BUFFER, 0);
    assert!(matches!(refused_terminal(full), Terminal::Refused(_)));
}
