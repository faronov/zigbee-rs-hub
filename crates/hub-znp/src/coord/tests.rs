//! The ZNP backend against the simulated Z-Stack on a paced virtual clock
//! (the worker runs on its own thread): session start, the request
//! contract (outcomes, barriers, busy, session loss), indications, joins
//! and leaves, administration, backup and restore. Contract checks are
//! backend-neutral ([`super::contract`]).

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use hub_coord::{
    ApsDst, ApsRequest, BackendConfig, BackendKind, BackupItem, BackupSink, CoordError, CoordEvent,
    Coordinator, EVENT_SLOTS, EndpointConfig, EventQueue, FormParams, GpRequest, JoinKind,
    NetChange, NetState, NetworkAdmin, NetworkIdentity, NetworkOwnership, OwnershipModel, Progress,
    Reply, Request, RequestId, RestoreOptions, SessionEvent, SessionState, Terminal, TxOptions,
    restore_note,
};

use super::contract::{check, down, position, progress, terminal, up};
use super::*;
use crate::command::Callback;
use crate::security;
use crate::sim::{Sim, SimConfig, SimNetwork};
use crate::types::*;

/// Real-time limit of every wait.
const T: Duration = Duration::from_secs(30);
/// Virtual milliseconds per real millisecond.
const PACE: u64 = 10;

fn opts() -> ZnpOptions {
    ZnpOptions {
        confirm_timeout: Duration::from_secs(20),
        network_up_timeout: Duration::from_secs(5),
        formation_timeout: Duration::from_secs(10),
        retry_min: Duration::from_millis(200),
        ..ZnpOptions::default()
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

fn zdo(nwk: u16) -> Request {
    Request::Aps(ApsRequest {
        dst: ApsDst::Nwk(nwk),
        dst_ep: 0,
        src_ep: 0,
        profile: 0,
        cluster: 0x0005,
        payload: vec![0x21, nwk as u8, (nwk >> 8) as u8],
        options: TxOptions {
            ack: true,
            extended_timeout: false,
        },
    })
}

struct Rig {
    sim: Sim,
    coord: Option<ZnpCoordinator>,
    admin: ZnpAdmin,
    q: Arc<EventQueue>,
    log: Vec<CoordEvent>,
    ids: Vec<RequestId>,
}

impl Rig {
    fn new(cfg: SimConfig) -> Rig {
        Rig::with(cfg, opts())
    }

    fn with(cfg: SimConfig, opts: ZnpOptions) -> Rig {
        let (sim, transport, clock) = Sim::new(cfg);
        sim.set_pace(Some(PACE));
        let q = Arc::new(EventQueue::new(EVENT_SLOTS, Box::new(|| {})));
        let backend = BackendConfig {
            endpoints: vec![hub_endpoint()],
        };
        let (coord, admin) =
            ZnpCoordinator::start(transport, clock, opts, backend, q.clone()).unwrap();
        Rig {
            sim,
            coord: Some(coord),
            admin,
            q,
            log: Vec::new(),
            ids: Vec::new(),
        }
    }

    fn coord(&mut self) -> &mut ZnpCoordinator {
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

    fn wait_up(&mut self, n: usize) {
        self.until("session up", |l| {
            l.iter().filter(|e| up(e).is_some()).count() >= n
        });
    }

    fn submit(&mut self, r: Request) -> RequestId {
        let id = self.coord().submit(r, None).unwrap();
        self.ids.push(id);
        id
    }

    fn terminal(&mut self, id: RequestId) -> Terminal {
        self.until("terminal", |l| terminal(l, id).is_some());
        terminal(&self.log, id).unwrap().1.clone()
    }

    fn finish(mut self) {
        self.drain();
        check(&self.log, &self.ids).unwrap();
        self.coord.take().unwrap().shutdown();
    }
}

fn wait_for(what: &str, f: impl Fn() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < T, "{what}");
        thread::sleep(Duration::from_millis(2));
    }
}

fn observed(log: &[CoordEvent]) -> Option<NetworkIdentity> {
    log.iter().rev().find_map(|e| match e {
        CoordEvent::Ownership(o) => match &**o {
            NetworkOwnership::Observed(id) => Some(*id),
            _ => None,
        },
        _ => None,
    })
}

fn incompatible(l: &[CoordEvent]) -> bool {
    l.iter()
        .any(|e| matches!(e, CoordEvent::Session(s) if **s == SessionEvent::Incompatible))
}

#[test]
fn a_stored_network_is_resumed_and_reported() {
    let mut r = Rig::new(SimConfig::default());
    r.wait_up(1);
    let net = SimNetwork::default();
    let id = observed(&r.log).expect("ownership");
    assert_eq!(id.ext_pan_id, net.ext_pan_id);
    assert_eq!(id.pan_id, net.pan_id);
    assert_eq!(id.key_id, Some(NetworkIdentity::key_id_for(&net.key)));
    assert_eq!(id.coordinator_ieee, SimConfig::default().ieee);
    let (caps, info) = r
        .log
        .iter()
        .find_map(|e| match e {
            CoordEvent::Session(s) => match &**s {
                SessionEvent::Up { caps, info, .. } => Some((caps.clone(), info.clone())),
                _ => None,
            },
            _ => None,
        })
        .unwrap();
    assert!(info.fw.contains("20250321"), "{}", info.fw);
    assert_eq!(caps.backend, BackendKind::Znp);
    assert_eq!(caps.ownership, OwnershipModel::NcpNv);
    assert!(!caps.gp.sink && !caps.radio.active_scan && caps.backup.restore);
    assert!(r.log.contains(&CoordEvent::NetworkState(NetChange::Up)));
    // Ownership before Up (the application decides first).
    let o = position(&r.log, |e| matches!(e, CoordEvent::Ownership(_))).unwrap();
    let u = position(&r.log, |e| up(e).is_some()).unwrap();
    assert!(o < u);
    r.sim.ncp(|n| {
        assert_eq!(n.endpoints(), [1]);
        assert!(n.msg_cb());
        assert!(n.running());
        assert_eq!(n.osal(nv::CONCENTRATOR_ENABLE).unwrap(), &[1]);
        assert_eq!(n.osal(nv::ZDO_DIRECT_CB).unwrap(), &[1]);
        assert_eq!(
            n.osal(nv::NWK_CHILD_AGE_ENABLE).unwrap(),
            &[1],
            "child aging from 20230507"
        );
    });
    let st = r.coord().status();
    assert_eq!(st.session, SessionState::Ready);
    assert_eq!(st.network_state, NetState::Up);
    r.finish();
}

#[test]
fn older_stacks_are_incompatible() {
    for product in [product::ZSTACK_12, product::ZSTACK_30X] {
        let mut cfg = SimConfig::default();
        cfg.version.product = product;
        cfg.ex_nv = false;
        let mut r = Rig::new(cfg);
        r.until("incompatible", incompatible);
        assert_eq!(r.coord().status().session, SessionState::Incompatible);
        assert!(matches!(
            r.coord().submit(aps(ApsDst::Nwk(1), true), None),
            Err(CoordError::LinkDown)
        ));
        r.finish();
    }
    // A packed (8051) build.
    let cfg = SimConfig {
        assoc_entry: 28,
        ..SimConfig::default()
    };
    let mut r = Rig::new(cfg);
    r.until("packed refused", incompatible);
    r.finish();
}

#[test]
fn a_stick_that_does_not_answer_is_reset_by_its_line() {
    let mut r = Rig::new(SimConfig::default());
    r.wait_up(1);
    // The next ping goes unanswered: the reset line brings the NCP back.
    r.sim.ncp(|n| n.stall(Some((0x01, 0x01))));
    r.sim.ncp(|n| n.spontaneous_reset());
    r.until("down", |l| l.iter().any(down));
    thread::sleep(Duration::from_millis(300));
    r.sim.ncp(|n| n.stall(None));
    r.wait_up(2);
    assert!(r.sim.ncp(|n| n.resets()) >= 2);
    r.finish();
}

#[test]
fn no_network_until_formed() {
    let cfg = SimConfig {
        formed: false,
        ..SimConfig::default()
    };
    let mut r = Rig::new(cfg);
    r.wait_up(1);
    assert!(
        r.log
            .iter()
            .any(|e| matches!(e, CoordEvent::Ownership(o) if **o == NetworkOwnership::NoNetwork))
    );
    assert!(!r.sim.ncp(|n| n.running()), "nothing is started");
    assert_eq!(r.coord().status().network_state, NetState::None);
    let p = FormParams {
        channel_mask: 1 << 20,
        pan_id: Some(0x2222),
        ext_pan_id: Some([0x31; 8]),
        network_key: Some([0x44; 16]),
        tx_power: 0,
    };
    let n = r.admin.form(p).unwrap();
    assert_eq!((n.pan_id, n.channel, n.ext_pan_id), (0x2222, 20, [0x31; 8]));
    r.drain();
    // The NV was cleared: a new session before the formation.
    assert!(r.log.iter().filter(|e| up(e).is_some()).count() >= 2);
    let id = observed(&r.log).unwrap();
    assert_eq!(id.key_id, Some(NetworkIdentity::key_id_for(&[0x44; 16])));
    r.sim.ncp(|n| {
        assert!(n.running());
        assert_eq!(
            n.osal(nv::HAS_CONFIGURED_ZSTACK3).unwrap(),
            &[nv::CONFIGURED]
        );
        assert_eq!(n.endpoints(), [1], "registered again after the reset");
    });
    // Forming over a network is refused.
    assert!(r.admin.form(p).is_err());
    // Leaving clears it again.
    r.admin.leave_reset(false).unwrap();
    assert_eq!(r.coord().status().ownership, NetworkOwnership::NoNetwork);
    assert!(!r.sim.ncp(|n| n.formed()));
    r.finish();
}

/// A formation that reports the coordinator started only after the
/// request gave up (a noisy channel): the hub endpoint is registered when
/// it does, and the network is reported.
#[test]
fn a_formation_that_finishes_late_is_taken_up() {
    let cfg = SimConfig {
        formed: false,
        formation_ms: 15_000,
        ..SimConfig::default()
    };
    let mut r = Rig::new(cfg);
    r.wait_up(1);
    let p = FormParams {
        channel_mask: 1 << 15,
        ..FormParams::default()
    };
    let e = r.admin.form(p).unwrap_err();
    assert!(matches!(e.meaning(), CoordError::Timeout), "{e:?}");
    assert!(
        r.sim.ncp(|n| n.endpoints().is_empty()),
        "not before it is up"
    );
    let sim = r.sim.clone();
    wait_for("registered once up", || {
        sim.ncp(|n| n.endpoints() == [1] && n.msg_cb())
    });
    r.until("the network reported", |l| observed(l).is_some());
    assert_eq!(r.coord().status().network_state, NetState::Up);
    r.finish();
}

#[test]
fn unicast_outcomes() {
    let mut r = Rig::new(SimConfig::default());
    r.wait_up(1);
    let ok = r.submit(aps(ApsDst::Nwk(0x1234), true));
    assert_eq!(r.terminal(ok), Terminal::Delivered);
    assert!(matches!(
        progress(&r.log, ok),
        Some((_, Progress::Accepted { .. }))
    ));
    let no_ack = r.submit(aps(ApsDst::Nwk(0x1234), false));
    assert_eq!(r.terminal(no_ack), Terminal::Sent);
    r.sim.ncp(|n| n.set_unreachable(0x4444, true));
    let lost = r.submit(aps(ApsDst::Nwk(0x4444), true));
    assert!(matches!(
        r.terminal(lost),
        Terminal::NotDelivered(CoordError::NoAck(_))
    ));
    // No MAC ACK: the worker asks for a route for the engine's retry.
    let mac = r.submit(aps(ApsDst::Nwk(0x4444), false));
    assert!(matches!(
        r.terminal(mac),
        Terminal::NotDelivered(CoordError::NoAck(_))
    ));
    r.sim.ncp(|n| n.busy_sends(1));
    let busy = r.submit(aps(ApsDst::Nwk(0x1234), true));
    assert_eq!(r.terminal(busy), Terminal::Refused(CoordError::Busy));
    // Broadcasts, groups and ZDO frames get no delivery confirm.
    let b = r.submit(aps(ApsDst::Nwk(0xFFFD), false));
    assert_eq!(r.terminal(b), Terminal::Sent);
    let g = r.submit(aps(ApsDst::Group(0x0385), false));
    assert_eq!(r.terminal(g), Terminal::Sent);
    let z = r.submit(zdo(0x1234));
    assert_eq!(r.terminal(z), Terminal::Sent);
    // The group's late confirm does not end the next request.
    let after = r.submit(aps(ApsDst::Nwk(0x1234), true));
    assert_eq!(r.terminal(after), Terminal::Delivered);
    r.sim.ncp(|n| {
        let s = n.sent();
        let zdo_frame = s.iter().find(|d| d.src_ep == 0).unwrap();
        assert_eq!(zdo_frame.data[0], 0x21, "the engine's ZDO sequence number");
        let g = s.iter().find(|d| d.mode == addr_mode::GROUP).unwrap();
        assert_eq!((g.nwk, g.dst_ep), (0x0385, 0xFF));
        let u = s
            .iter()
            .find(|d| d.mode == addr_mode::NWK && d.src_ep == 1)
            .unwrap();
        assert_eq!(
            u.options,
            tx_options::ACK_REQUEST | tx_options::SUPPRESS_ROUTE_DISC_NETWORK
        );
        assert!(
            n.requests()
                .contains(&(0x05, crate::command::id::ZDO_EXT_ROUTE_DISC)),
            "a route discovery after the failed unicast"
        );
    });
    // A too large payload is refused at once.
    let mut big = aps(ApsDst::Nwk(1), true);
    if let Request::Aps(a) = &mut big {
        a.payload = vec![0; 83];
    }
    assert!(r.coord().submit(big, None).is_err());
    r.finish();
}

#[test]
fn ieee_destinations_resolve_through_the_address_manager() {
    let mut r = Rig::new(SimConfig::default());
    r.wait_up(1);
    let ieee = 0x0012_4B00_1122_3344u64;
    r.sim
        .ncp(|n| n.add_device(ieee.to_le_bytes(), 0x7777, false, Some(1)));
    let id = r.submit(aps(ApsDst::Ieee(ieee), true));
    assert_eq!(r.terminal(id), Terminal::Delivered);
    r.sim.ncp(|n| {
        let last = n.sent().last().unwrap().clone();
        assert_eq!((last.mode, last.nwk), (addr_mode::NWK, 0x7777));
    });
    // Unknown to everyone: Z-Stack's own IEEE addressing (no route here).
    let unknown = r.submit(aps(ApsDst::Ieee(0x99), true));
    assert!(matches!(r.terminal(unknown), Terminal::NotDelivered(_)));
    r.sim.ncp(|n| {
        assert_eq!(n.sent().last().unwrap().mode, addr_mode::IEEE);
    });
    r.finish();
}

#[test]
fn unicasts_in_flight_are_capped() {
    let o = ZnpOptions {
        max_in_flight: 2,
        ..opts()
    };
    let mut r = Rig::with(SimConfig::default(), o);
    r.wait_up(1);
    r.sim.ncp(|n| n.hold_confirms(true));
    let ids: Vec<_> = (0..4)
        .map(|_| r.submit(aps(ApsDst::Nwk(0x1234), true)))
        .collect();
    wait_for("two on the NCP", || r.sim.ncp(|n| n.held_confirms()) == 2);
    thread::sleep(Duration::from_millis(100));
    assert_eq!(
        r.sim.ncp(|n| n.held_confirms()),
        2,
        "the cap holds the rest"
    );
    r.sim.ncp(|n| {
        n.hold_confirms(false);
        n.release_confirms();
    });
    for id in ids {
        assert_eq!(r.terminal(id), Terminal::Delivered);
    }
    r.finish();
}

#[test]
fn a_confirm_that_never_comes_times_out() {
    let o = ZnpOptions {
        confirm_timeout: Duration::from_secs(3),
        ..opts()
    };
    let mut r = Rig::with(SimConfig::default(), o);
    r.wait_up(1);
    r.sim.ncp(|n| n.hold_confirms(true));
    let id = r.submit(aps(ApsDst::Nwk(0x1234), true));
    assert_eq!(r.terminal(id), Terminal::Unknown(CoordError::Timeout));
    r.finish();
}

#[test]
fn indications_joins_announcements_and_leaves() {
    let mut r = Rig::new(SimConfig::default());
    r.wait_up(1);
    let p = r.submit(Request::PermitJoin {
        duration_s: 60,
        target: None,
    });
    assert_eq!(r.terminal(p), Terminal::Done(Reply::None));
    let ieee = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
    r.sim.ncp(|n| n.join(ieee, 0x4D32, true, 0x80));
    r.until("joined and announced", |l| {
        l.iter()
            .any(|e| matches!(e, CoordEvent::DeviceJoined { .. }))
            && l.iter()
                .any(|e| matches!(e, CoordEvent::Indication(i) if i.cluster == 0x0013))
    });
    let joined = r.log.iter().find_map(|e| match e {
        CoordEvent::DeviceJoined { ieee, nwk, kind } => Some((*ieee, *nwk, *kind)),
        _ => None,
    });
    assert_eq!(
        joined,
        Some((u64::from_le_bytes(ieee), 0x4D32, JoinKind::Association))
    );
    thread::sleep(Duration::from_millis(400));
    r.drain();
    let annces: Vec<_> = r
        .log
        .iter()
        .filter_map(|e| match e {
            CoordEvent::Indication(i) if i.cluster == 0x0013 => Some(i.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(annces.len(), 1, "one announcement from two MT paths");
    assert_eq!(annces[0].payload[1..3], 0x4D32u16.to_le_bytes());
    assert_eq!(annces[0].src_ieee, Some(u64::from_le_bytes(ieee)));
    // A ZCL report, a group frame, a frame to an unregistered endpoint, a
    // ZDO response.
    r.sim.ncp(|n| {
        n.incoming(0x4D32, 1, 1, 0x0104, 0x0006, None, &[0x18, 0x05, 0x0A], 180);
        n.incoming(
            0x4D32,
            1,
            0xFF,
            0x0104,
            0x0006,
            Some(0x0385),
            &[0x01, 0x06, 0x02],
            170,
        );
        n.incoming(0x4D32, 1, 9, 0x0104, 0x0006, None, &[0x18], 170);
        n.incoming(
            0x4D32,
            0,
            0,
            0,
            0x8005,
            None,
            &[0x21, 0x00, 0x32, 0x4D, 0x01, 0x01],
            0,
        );
    });
    r.until("ZDO response", |l| {
        l.iter()
            .any(|e| matches!(e, CoordEvent::Indication(i) if i.cluster == 0x8005))
    });
    let inds: Vec<_> = r
        .log
        .iter()
        .filter_map(|e| match e {
            CoordEvent::Indication(i) if i.cluster != 0x0013 => Some(i.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        inds.len(),
        2,
        "no member of the group yet, endpoint 9 unknown"
    );
    assert_eq!((inds[0].profile, inds[0].lqi), (0x0104, 180));
    assert_eq!(inds[0].rssi(), None);
    assert_eq!(inds[1].payload, [0x21, 0x00, 0x32, 0x4D, 0x01, 0x01]);
    assert_eq!(inds[1].lqi, 180, "the last LQI of the device");
    // Group membership, then the group frame arrives.
    let g = r.submit(Request::Group {
        endpoint: 1,
        group: 0x0385,
        add: true,
    });
    assert_eq!(r.terminal(g), Terminal::Done(Reply::None));
    let again = r.submit(Request::Group {
        endpoint: 1,
        group: 0x0385,
        add: true,
    });
    assert_eq!(r.terminal(again), Terminal::Done(Reply::None), "duplicate");
    r.sim.ncp(|n| {
        assert_eq!(n.groups(1), [0x0385]);
        n.incoming(
            0x4D32,
            1,
            0xFF,
            0x0104,
            0x0006,
            Some(0x0385),
            &[0x01, 0x06, 0x02],
            170,
        );
    });
    r.until("group frame", |l| {
        l.iter()
            .any(|e| matches!(e, CoordEvent::Indication(i) if i.group == Some(0x0385)))
    });
    r.sim.ncp(|n| n.leave(ieee, 0x4D32, false));
    r.until("left", |l| {
        l.iter().any(|e| {
            matches!(
                e,
                CoordEvent::DeviceLeft {
                    rejoin: Some(false),
                    aged_out: false,
                    ..
                }
            )
        })
    });
    let rm = r.submit(Request::Group {
        endpoint: 1,
        group: 0x0385,
        add: false,
    });
    assert_eq!(r.terminal(rm), Terminal::Done(Reply::None));
    assert!(r.sim.ncp(|n| n.groups(1).is_empty()));
    r.finish();
}

/// `ZDO_TC_DEV_IND` comes for associations and rejoins alike: an
/// association only within a joining window that could admit it (the
/// coordinator's for its child, a router's for a router's child, 10 s
/// after it closed), a secured rejoin otherwise.
#[test]
fn trust_center_joins_are_associations_only_while_joining_is_open() {
    let mut r = Rig::new(SimConfig::default());
    r.wait_up(1);
    let mut next = 0x6000u16;
    let mut admitted = |r: &mut Rig, parent: u16| {
        next += 1;
        let nwk = next;
        r.sim.ncp(|n| {
            n.callback(Callback::TcDevice {
                nwk,
                ieee: [nwk as u8; 8],
                parent,
            })
        });
        r.until("joined", |l| {
            l.iter()
                .any(|e| matches!(e, CoordEvent::DeviceJoined { nwk: n, .. } if *n == nwk))
        });
        r.log
            .iter()
            .find_map(|e| match e {
                CoordEvent::DeviceJoined { nwk: n, kind, .. } if *n == nwk => Some(*kind),
                _ => None,
            })
            .unwrap()
    };
    let permit = |r: &mut Rig, duration_s: u8, target: Option<u16>| {
        let p = r.submit(Request::PermitJoin { duration_s, target });
        assert_eq!(r.terminal(p), Terminal::Done(Reply::None));
    };
    let (assoc, rejoin) = (JoinKind::Association, JoinKind::SecuredRejoin);
    // Joining closed: a child's and a router's child's secured rejoin.
    assert_eq!(
        (admitted(&mut r, 0), admitted(&mut r, 0x3003)),
        (rejoin, rejoin)
    );
    // The coordinator alone: its child associates, a router's rejoins.
    permit(&mut r, 60, Some(0x0000));
    assert_eq!(
        (admitted(&mut r, 0), admitted(&mut r, 0x3003)),
        (assoc, rejoin)
    );
    // Closed: an association at its end is reported up to 10 s later.
    permit(&mut r, 0, Some(0x0000));
    let closed = r.sim.now_ms();
    assert_eq!(admitted(&mut r, 0), assoc);
    wait_for("the grace", || r.sim.now_ms() > closed + 10_000);
    assert_eq!(admitted(&mut r, 0), rejoin);
    // One router (the coordinator stays closed on this build).
    permit(&mut r, 60, Some(0x3003));
    assert_eq!(r.coord().permit_join_s(), 0);
    assert_eq!(
        (admitted(&mut r, 0x3003), admitted(&mut r, 0)),
        (assoc, rejoin)
    );
    permit(&mut r, 0, None);
    // Everywhere, for 2 s: then rejoins again once the grace is over.
    permit(&mut r, 2, None);
    assert_eq!(
        (admitted(&mut r, 0), admitted(&mut r, 0x4004)),
        (assoc, assoc)
    );
    let opened = r.sim.now_ms();
    wait_for("closed and the grace", || r.sim.now_ms() > opened + 12_000);
    assert_eq!(
        (admitted(&mut r, 0), admitted(&mut r, 0x4004)),
        (rejoin, rejoin)
    );
    // An NCP reset closes the coordinator's window.
    permit(&mut r, 60, None);
    r.sim.ncp(|n| n.spontaneous_reset());
    r.wait_up(2);
    assert_eq!(
        (admitted(&mut r, 0), admitted(&mut r, 0x4004)),
        (rejoin, assoc)
    );
    r.finish();
}

#[test]
fn a_full_group_table_refuses() {
    let cfg = SimConfig {
        groups: 1,
        ..SimConfig::default()
    };
    let mut r = Rig::new(cfg);
    r.wait_up(1);
    let a = r.submit(Request::Group {
        endpoint: 1,
        group: 1,
        add: true,
    });
    assert_eq!(r.terminal(a), Terminal::Done(Reply::None));
    let b = r.submit(Request::Group {
        endpoint: 1,
        group: 2,
        add: true,
    });
    assert!(matches!(r.terminal(b), Terminal::Refused(_)));
    r.finish();
}

#[test]
fn permit_join_everywhere_and_through_one_router() {
    let mut r = Rig::new(SimConfig::default());
    r.wait_up(1);
    let p = r.submit(Request::PermitJoin {
        duration_s: 255,
        target: None,
    });
    assert_eq!(r.terminal(p), Terminal::Done(Reply::None));
    assert!(r.sim.ncp(|n| n.permit_open()));
    let s = r.coord().permit_join_s();
    assert!((250..=254).contains(&s), "{s}");
    assert!(r.log.contains(&CoordEvent::PermitJoin { remaining_s: 254 }));
    let close = r.submit(Request::PermitJoin {
        duration_s: 0,
        target: None,
    });
    assert_eq!(r.terminal(close), Terminal::Done(Reply::None));
    assert!(!r.sim.ncp(|n| n.permit_open()));
    assert_eq!(r.coord().permit_join_s(), 0);
    let router = r.submit(Request::PermitJoin {
        duration_s: 60,
        target: Some(0x1111),
    });
    assert_eq!(r.terminal(router), Terminal::Done(Reply::None));
    r.sim.ncp(|n| n.set_unreachable(0x2222, true));
    let gone = r.submit(Request::PermitJoin {
        duration_s: 60,
        target: Some(0x2222),
    });
    assert!(matches!(r.terminal(gone), Terminal::NotDelivered(_)));
    // The window ends by itself.
    let short = r.submit(Request::PermitJoin {
        duration_s: 2,
        target: None,
    });
    assert_eq!(r.terminal(short), Terminal::Done(Reply::None));
    r.until("closed", |l| {
        l.iter().rev().find_map(|e| match e {
            CoordEvent::PermitJoin { remaining_s } => Some(*remaining_s == 0),
            _ => None,
        }) == Some(true)
    });
    r.finish();
}

#[test]
fn removal_inventory_and_gp() {
    let mut r = Rig::new(SimConfig::default());
    r.wait_up(1);
    let child = [1u8; 8];
    let router_child = [2u8; 8];
    r.sim.ncp(|n| {
        n.add_device(child, 0x1001, true, Some(0));
        n.add_device([3u8; 8], 0x3003, false, Some(2));
        n.callback(Callback::TcDevice {
            nwk: 0x2002,
            ieee: router_child,
            parent: 0x3003,
        });
    });
    r.until("joined", |l| {
        l.iter()
            .any(|e| matches!(e, CoordEvent::DeviceJoined { nwk: 0x2002, .. }))
    });
    let inv = r.submit(Request::DeviceInventory);
    let Terminal::Done(Reply::Inventory(inv)) = r.terminal(inv) else {
        panic!()
    };
    assert_eq!(inv.devices.len(), 2);
    let c = inv.devices.iter().find(|d| d.nwk == Some(0x1001)).unwrap();
    assert_eq!(c.device_type, Some(2));
    let rm = r.submit(Request::RemoveDevice {
        ieee: u64::from_le_bytes(router_child),
        nwk: Some(0x2002),
    });
    assert_eq!(r.terminal(rm), Terminal::Done(Reply::None));
    let rm2 = r.submit(Request::RemoveDevice {
        ieee: u64::from_le_bytes(child),
        nwk: Some(0x1001),
    });
    assert_eq!(r.terminal(rm2), Terminal::Done(Reply::None));
    r.sim.ncp(|n| {
        let rem = n.removals();
        assert!(
            rem.contains(&(router_child, 0x3003)),
            "through its parent: {rem:?}"
        );
        assert!(rem.contains(&(child, 0xFFFF)), "its key: {rem:?}");
        assert!(
            n.devices().iter().any(|d| d.ieee == child),
            "the coordinator's child keeps its association"
        );
    });
    let gp = r.coord().submit(
        Request::Gp(GpRequest::SinkCommissioning {
            action: 0,
            flags: 0,
            window_s: 0,
        }),
        None,
    );
    assert!(matches!(gp, Err(e) if *e.meaning() == CoordError::Unsupported));
    r.finish();
}

#[test]
fn a_reset_of_the_ncp_ends_the_session_and_its_requests() {
    let mut r = Rig::new(SimConfig::default());
    r.wait_up(1);
    r.sim.ncp(|n| n.hold_confirms(true));
    let on = r.submit(aps(ApsDst::Nwk(0x1234), true));
    wait_for("on the NCP", || r.sim.ncp(|n| n.held_confirms()) == 1);
    r.sim.ncp(|n| n.spontaneous_reset());
    assert!(matches!(
        r.terminal(on),
        Terminal::Unknown(CoordError::Described(_))
    ));
    r.wait_up(2);
    let epochs: Vec<u32> = r.log.iter().filter_map(up).collect();
    assert_eq!(epochs.len(), 2);
    assert!(epochs[1] > epochs[0]);
    let d = position(&r.log, down).expect("down");
    let (t, _) = terminal(&r.log, on).unwrap();
    assert!(
        d < t,
        "Down before the lost request's terminal: {:#?}",
        r.log
    );
    r.sim.ncp(|n| {
        assert!(n.running(), "resumed");
        assert_eq!(n.endpoints(), [1], "registered again");
    });
    r.sim.ncp(|n| n.hold_confirms(false));
    let after = r.submit(aps(ApsDst::Nwk(0x1234), true));
    assert_eq!(r.terminal(after), Terminal::Delivered);
    r.finish();
}

#[test]
fn admin_scan_channel_power_tables_and_zdo() {
    let mut r = Rig::new(SimConfig::default());
    r.wait_up(1);
    let e = r.admin.energy_scan(1 << 15 | 1 << 20, 3).unwrap();
    assert_eq!(e.iter().map(|c| c.channel).collect::<Vec<_>>(), [15, 20]);
    assert!(e[0].energy < e[1].energy);
    // Two scans queued at once: the second starts as soon as the first
    // has its AREQ, before that answer's raw copy (8 ms later), which is
    // not the second's answer.
    let (a, b) = thread::scope(|s| {
        let a = s.spawn(|| r.admin.energy_scan(1 << 15 | 1 << 20, 3));
        thread::sleep(Duration::from_millis(5));
        let b = s.spawn(|| r.admin.energy_scan(1 << 25, 0));
        (a.join().unwrap().unwrap(), b.join().unwrap().unwrap())
    });
    let channels = |e: &[hub_coord::EnergyChannel]| e.iter().map(|c| c.channel).collect::<Vec<_>>();
    assert_eq!((channels(&a), channels(&b)), (vec![15, 20], vec![25]));
    assert!(r.admin.active_scan(1 << 15, 3).is_err());
    assert_eq!(r.admin.set_tx_power(8).unwrap(), 8);
    assert_eq!(r.sim.ncp(|n| n.tx_power()), 8);
    assert_eq!(r.admin.tx_power_setting(), Some(8));
    assert!(r.admin.set_tx_power(30).is_err());
    let c = r.admin.change_channel(25).unwrap();
    assert_eq!((c.channel, c.nwk_update_id), (25, 1));
    r.sim.ncp(|n| {
        let b = n
            .sent()
            .iter()
            .filter(|d| d.cluster == 0x0038 && d.mode == addr_mode::BROADCAST)
            .count();
        assert_eq!(b, 2, "Mgmt_NWK_Update_req broadcast first");
    });
    r.until("ownership on the new channel", |l| {
        observed(l).is_some_and(|i| i.channel == 25)
    });
    r.sim.ncp(|n| {
        n.add_device([5; 8], 0x5005, true, Some(0));
        n.add_device([6; 8], 0x6006, false, Some(0));
    });
    let t = r.admin.coordinator_tables(true);
    let n = t.neighbors.unwrap();
    assert_eq!(n.len(), 2);
    let c = t.children.unwrap();
    assert_eq!(c.len(), 1);
    assert_eq!((c[0].nwk, c[0].capability), (0x5005, 0x80));
    assert!(t.routes.unwrap().is_ok());
    // A ZDO request answered through the raw ZDO callback.
    let sim = r.sim.clone();
    let answer = thread::spawn(move || {
        wait_for("ZDO sent", || {
            sim.ncp(|n| n.sent().iter().any(|d| d.cluster == 0x0002))
        });
        sim.ncp(|n| {
            n.incoming(
                0x5005,
                0,
                0,
                0,
                0x8002,
                None,
                &[0x77, 0x00, 0x05, 0x50, 1, 2, 3],
                0,
            )
        });
    });
    let rsp = r
        .admin
        .zdo_request(0x5005, 0x0002, &[0x77, 0x05, 0x50], Duration::from_secs(2))
        .unwrap();
    answer.join().unwrap();
    assert_eq!(rsp, [0x00, 0x05, 0x50, 1, 2, 3]);
    let d = r.admin.diagnostics(0, false);
    assert!(d.errors.is_empty(), "{:?}", d.errors);
    assert!(
        d.counters
            .iter()
            .any(|c| c.name == Some("nwk_frame_counter") && c.value > 0)
    );
    assert!(
        d.host_link
            .iter()
            .any(|c| c.name == Some("sreqs") && c.value > 10)
    );
    r.finish();
}

/// Z-Stack answers each Mgmt_Lqi_req / Mgmt_Rtg_req twice (the AREQ, the
/// raw frame about 7 ms later): the second copy of a page reaches the
/// host while it waits for the next page and must not be taken for it.
/// Eight neighbours (three pages) and thirteen routes (two pages, one
/// inactive) come back exactly, twice in a row.
#[test]
fn paged_tables_are_read_exactly_despite_the_twin_answers() {
    let mut r = Rig::new(SimConfig::default());
    r.wait_up(1);
    let devices: Vec<([u8; 8], u16, bool)> = (1..=8u8)
        .map(|i| ([i; 8], 0x1000 + u16::from(i), i % 2 == 0))
        .collect();
    r.sim.ncp(|n| {
        for (ieee, nwk, child) in &devices {
            n.add_device(*ieee, *nwk, *child, Some(0));
        }
        for i in 0..13u16 {
            n.add_route(0x2000 + i, 0x1001, if i == 4 { 3 } else { 0 });
        }
    });
    for _ in 0..2 {
        let t = r.admin.coordinator_tables(true);
        let n = t.neighbors.unwrap();
        assert_eq!(
            n.iter().map(|x| (x.ieee, x.nwk)).collect::<Vec<_>>(),
            devices.iter().map(|(i, n, _)| (*i, *n)).collect::<Vec<_>>()
        );
        let children: Vec<u16> = t.children.unwrap().iter().map(|c| c.nwk).collect();
        assert_eq!(children, [0x1002, 0x1004, 0x1006, 0x1008]);
        let routes: Vec<u16> = t.routes.unwrap().unwrap().iter().map(|x| x.dst).collect();
        let want: Vec<u16> = (0..13).filter(|i| *i != 4).map(|i| 0x2000 + i).collect();
        assert_eq!(routes, want, "the inactive route left out");
    }
    r.finish();
}

struct Items(Vec<BackupItem>);

impl BackupSink for Items {
    fn item(&mut self, item: &BackupItem) -> Result<(), CoordError> {
        self.0.push(*item);
        Ok(())
    }
}

fn restore(r: &Rig, items: &[BackupItem]) -> Result<hub_coord::RestoreReport, CoordError> {
    let mut enc = r.admin.restore_encoder().unwrap();
    for i in items {
        enc.push(i).unwrap();
    }
    let blob = enc.finish();
    let o = RestoreOptions::default();
    r.admin.restore_check(&blob, o)?;
    r.admin.backup_restore(blob, o)
}

#[test]
fn backup_and_restore_onto_another_stick() {
    let mut a = Rig::new(SimConfig::default());
    a.wait_up(1);
    let seed = SimConfig::default().tclk_seed;
    let child = [0xA1; 8];
    let router = [0xB2; 8];
    a.sim.ncp(|n| {
        n.add_device(child, 0x1A1A, true, Some(5));
        n.add_device(router, 0x2B2B, false, Some(9));
    });
    let mut items = Items(Vec::new());
    a.admin.backup_export(true, &mut items).unwrap();
    let items = items.0;
    let net = SimNetwork::default();
    let nk = items
        .iter()
        .find_map(|i| match i {
            BackupItem::NetworkKey {
                key, tx_counter, ..
            } => Some((*key, *tx_counter)),
            _ => None,
        })
        .unwrap();
    assert_eq!(nk.0, net.key);
    assert!(nk.1 >= net.nwk_frame_counter);
    assert!(items.contains(&BackupItem::ZstackTclkSeed(seed)));
    let devs: Vec<_> = items
        .iter()
        .filter_map(|i| match i {
            BackupItem::Device(d) => Some(*d),
            _ => None,
        })
        .collect();
    assert_eq!(devs.len(), 2);
    let c = devs.iter().find(|d| d.ieee == child).unwrap();
    assert!(c.is_child);
    assert_eq!(
        c.link.unwrap().key,
        security::hashed_key(&child, &seed, 5),
        "the hashed key"
    );
    // No keys without `keys`.
    let mut plain = Items(Vec::new());
    a.admin.backup_export(false, &mut plain).unwrap();
    assert!(
        !plain
            .0
            .iter()
            .any(|i| matches!(i, BackupItem::NetworkKey { .. }))
    );
    a.finish();

    // A fresh stick with another factory IEEE and no network.
    let cfg = SimConfig {
        ieee: [0x42; 8],
        formed: false,
        tclk_seed: [0x99; 16],
        ..SimConfig::default()
    };
    let mut b = Rig::new(cfg);
    b.wait_up(1);
    let report = restore(&b, &items).unwrap();
    assert!(report.notes.contains(&(0, restore_note::IEEE_REWRITTEN)));
    assert_eq!(report.link_keys_on_ncp, 2);
    assert_eq!(report.children, 1);
    assert!(report.nwk_fc_start >= nk.1 + 10_000);
    b.drain();
    let id = observed(&b.log).unwrap();
    assert_eq!(id.ext_pan_id, net.ext_pan_id);
    assert_eq!(
        id.coordinator_ieee,
        SimConfig::default().ieee,
        "the backup's IEEE"
    );
    assert_eq!(id.key_id, Some(NetworkIdentity::key_id_for(&net.key)));
    b.sim.ncp(|n| {
        assert!(n.running());
        assert_eq!(n.osal(nv::TCLK_SEED).unwrap(), &seed, "the backup's seed");
        let devs = n.devices();
        assert_eq!(devs.len(), 2);
        assert!(
            devs.iter()
                .any(|d| d.ieee == child && d.user & addr_mgr_user::ASSOC != 0)
        );
        let tclk: Vec<_> = (0..40)
            .filter_map(|s| n.ex_item(exnv::TCLK_TABLE, s))
            .filter_map(|v| TclkDevEntry::decode(v).ok())
            .filter(|e| e.ieee != [0; 8])
            .collect();
        assert_eq!(tclk.len(), 2);
        let e = tclk.iter().find(|e| e.ieee == child).unwrap();
        assert_eq!(e.seed_shift, 5);
        assert!(e.tx_counter >= 10_000, "plus the margin");
    });
    // A second restore of the same backup starts above the first.
    let again = restore(&b, &items).unwrap();
    assert!(again.nwk_fc_start > report.nwk_fc_start);
    assert!(again.notes.contains(&(0, restore_note::FLOOR_RAISED)));
    b.finish();
}

fn device(ieee: [u8; 8], nwk: u16, key: [u8; 16]) -> BackupItem {
    BackupItem::Device(hub_coord::BackupDevice {
        ieee,
        nwk: Some(nwk),
        is_child: false,
        child: None,
        link: Some(hub_coord::BackupLinkKey {
            key,
            key_seq: 0,
            attrs: 2,
            origin: 4,
            tx_counter: 10,
            rx_floor: 2,
        }),
    })
}

fn foreign_network(counter: u32) -> Vec<BackupItem> {
    vec![
        BackupItem::Node {
            ieee: SimConfig::default().ieee,
            ieee_override: true,
        },
        BackupItem::Network {
            pan_id: 0x3333,
            ext_pan_id: [0x77; 8],
            channel: 11,
            channel_mask: 1 << 11,
            nwk_update_id: 0,
            nwk_manager: 0,
            security_level: 5,
            tx_power: None,
        },
        BackupItem::NetworkKey {
            key: [0x12; 16],
            seq: 0,
            tx_counter: counter,
            active: true,
        },
    ]
}

#[test]
fn another_stacks_backup_keeps_its_keys_unhashed_where_no_seed_fits() {
    let cfg = SimConfig {
        formed: false,
        ..SimConfig::default()
    };
    let mut r = Rig::new(cfg);
    r.wait_up(1);
    let mut items = foreign_network(5000);
    items.push(BackupItem::HashedTclkSeed([0x33; 16]));
    items.push(device([1; 8], 0x1111, [0xAA; 16]));
    items.push(device([2; 8], 0x2222, [0xBB; 16]));
    let report = restore(&r, &items).unwrap();
    assert!(
        report
            .notes
            .contains(&(0, restore_note::TCLK_ROOT_GENERATED))
    );
    assert_eq!(report.link_keys_on_ncp, 2);
    r.sim.ncp(|n| {
        let seed: [u8; 16] = n.osal(nv::TCLK_SEED).unwrap()[..16].try_into().unwrap();
        // One key gives the seed, the other goes to the unhashed table.
        let hashed = [([1u8; 8], [0xAAu8; 16]), ([2u8; 8], [0xBB; 16])]
            .iter()
            .filter(|(i, k)| security::find_shift(i, k, &seed).is_some())
            .count();
        assert_eq!(hashed, 1);
        let unhashed = ApsKeyData::decode(n.ex_item(exnv::APS_KEY_DATA_TABLE, 0).unwrap()).unwrap();
        assert!(unhashed.key == [0xAA; 16] || unhashed.key == [0xBB; 16]);
        let table = decode_link_key_table(n.osal(nv::APS_LINK_KEY_TABLE).unwrap()).unwrap();
        assert_eq!(table.len(), 1);
        assert_eq!(table[0].auth_state, AUTHENTICATED_CBCK);
    });
    // The export reads both kinds back.
    let mut out = Items(Vec::new());
    r.admin.backup_export(true, &mut out).unwrap();
    let keys: Vec<_> = out
        .0
        .iter()
        .filter_map(|i| match i {
            BackupItem::Device(d) => d.link.map(|l| (d.ieee, l.key)),
            _ => None,
        })
        .collect();
    assert!(keys.contains(&([1; 8], [0xAA; 16])));
    assert!(keys.contains(&([2; 8], [0xBB; 16])));
    r.finish();
}

#[test]
fn a_restore_that_does_not_fit_is_refused_before_anything_changes() {
    let mut r = Rig::new(SimConfig::default());
    r.wait_up(1);
    assert!(restore(&r, &foreign_network(u32::MAX - 5)).is_err());
    assert!(r.sim.ncp(|n| n.running()), "the network stays");
    assert_eq!(observed(&r.log).unwrap().ext_pan_id, [0xDD; 8]);
    r.finish();
}

#[test]
fn keys_never_reach_the_debug_output() {
    let net = SimNetwork::default();
    let f = crate::command::Request::OsalNvWriteExt {
        id: nv::PRECFGKEY,
        offset: 0,
        data: net.key.to_vec(),
    };
    let s = format!("{f:?} {:?}", f.frame());
    assert!(!s.contains("0B, 0D"), "{s}");
    let k = NwkKeyDesc {
        seq: 0,
        key: [0x5A; 16],
    };
    assert!(!format!("{k:?}").contains("90"));
}
