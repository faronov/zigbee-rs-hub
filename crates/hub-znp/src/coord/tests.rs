//! The ZNP backend against the simulated Z-Stack on a paced virtual clock
//! (the worker runs on its own thread): session start, the request
//! contract (outcomes, barriers, busy, session loss), indications, joins
//! and leaves, administration, backup and restore. Contract checks are
//! backend-neutral (`hub_coord::testkit::log`); the contract suite runs in
//! [`conformance`].

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

mod conformance;

use hub_coord::{
    ApsDst, ApsRequest, BackendConfig, BackendKind, BackupItem, BackupSink, CoordError, CoordEvent,
    Coordinator, EVENT_SLOTS, EndpointConfig, EventQueue, FormParams, GpRequest, JoinKind,
    NetChange, NetState, NetworkAdmin, NetworkIdentity, NetworkOwnership, OwnershipModel, Progress,
    Reply, Request, RequestId, RestoreOptions, SessionEvent, SessionState, Terminal, TxOptions,
    restore_note,
};

use super::*;
use crate::command::Callback;
use crate::security;
use crate::sim::{Sim, SimConfig, SimNetwork};
use crate::types::*;
use hub_coord::testkit::log::{check, down, position, progress, terminal, up};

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
            ..TxOptions::default()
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
            ..TxOptions::default()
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

/// A Z-Stack that reports no build revision (none, or 0: SONOFF's own radio
/// firmware on the Zigbee Bridge Pro answers MT 2.7.11 with revision 0) is
/// no coordinator build anyone publishes: refused, not run with the old
/// builds' warning, whatever `accept_old_builds`.
#[test]
fn a_firmware_without_a_build_revision_is_incompatible() {
    for revision in [None, Some(0)] {
        let mut cfg = SimConfig::default();
        cfg.version.maint = 11;
        cfg.version.code_revision = revision;
        let mut r = Rig::new(cfg);
        r.until("incompatible", incompatible);
        assert_eq!(
            r.coord().status().session,
            SessionState::Incompatible,
            "{revision:?}"
        );
        r.finish();
    }
}

/// Which message a stack without a build revision gets: the CC253x stacks
/// their product's (no 3.x.0 build exists for them), others the missing
/// revision's.
#[test]
fn only_stacks_other_than_cc253x_are_refused_for_no_revision() {
    use super::worker::unrevised;
    use crate::command::Version;
    let v = |product, major, minor, maint, code_revision| Version {
        transport: 2,
        product,
        major,
        minor,
        maint,
        code_revision,
    };
    // SONOFF's Bridge Pro radio firmware and TI's unmodified sample.
    assert!(unrevised(&v(product::ZSTACK_3X0, 2, 7, 11, Some(0))));
    assert!(unrevised(&v(product::ZSTACK_12, 2, 7, 11, None)));
    // CC2530/CC2531: Home 1.2 on MT 2.6, 3.0.x.
    assert!(!unrevised(&v(product::ZSTACK_12, 2, 6, 3, None)));
    assert!(!unrevised(&v(product::ZSTACK_30X, 2, 7, 2, None)));
    // A Koenkk build.
    assert!(!unrevised(&v(product::ZSTACK_3X0, 2, 7, 1, Some(20240710))));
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
        install_codes_only: false,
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
        let p = r.submit(Request::PermitJoin {
            duration_s,
            target,
            install_codes_only: false,
        });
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

/// The link key of the AN1089 install code 83FED3…C3B5.
const IC_KEY: [u8; 16] = [
    0x66, 0xB6, 0x90, 0x09, 0x81, 0xE1, 0xEE, 0x3C, 0xA4, 0x20, 0x6B, 0x6B, 0x86, 0x1C, 0x02, 0xBB,
];
const IC_DEV: u64 = 0x0017_8801_08A1_B2C3;
const ZA09: [u8; 16] = *b"ZigBeeAlliance09";

fn permit(r: &mut Rig, duration_s: u8, install_codes_only: bool) -> Terminal {
    let p = r.submit(Request::PermitJoin {
        duration_s,
        target: None,
        install_codes_only,
    });
    r.terminal(p)
}

/// Install codes (`docs/install-codes.md`): the derived key goes to the
/// trust center at once (`APP_CNF_BDB_ADD_INSTALLCODE` format 2), its
/// device joins with it while every other device joins with the
/// well-known key; the join uses the code up and leaves its entry (the
/// device's link key now); a code that expires or is removed is erased
/// (`ZDO_REMOVE_LINK_KEY`).
#[test]
fn install_codes_reach_the_trust_center_and_go_again() {
    let mut r = Rig::new(SimConfig::default());
    r.wait_up(1);
    let caps = r.coord().status().caps.unwrap();
    assert!(caps.install_codes.keys && caps.install_codes.only_policy);
    let dev = IC_DEV.to_le_bytes();
    r.admin
        .install_code_add(IC_DEV, IC_KEY, Duration::from_secs(600))
        .unwrap();
    r.sim.ncp(|n| assert_eq!(n.ic_keys(), &[(dev, IC_KEY)]));
    let listed = r.admin.install_codes().unwrap();
    assert_eq!((listed.len(), listed[0].ieee), (1, IC_DEV));
    assert_eq!(permit(&mut r, 60, false), Terminal::Done(Reply::None));
    r.sim.ncp(|n| {
        assert!(!n.join_uses_ic());
        assert_eq!(n.tc_admits(dev, IC_KEY), Some(true));
        assert_eq!(n.tc_admits(dev, ZA09), Some(false));
        assert_eq!(n.tc_admits([9; 8], ZA09), Some(true));
    });
    r.sim.ncp(|n| {
        n.callback(Callback::TcDevice {
            nwk: 0x5151,
            ieee: dev,
            parent: 0,
        })
    });
    r.until("joined", |l| {
        l.iter()
            .any(|e| matches!(e, CoordEvent::DeviceJoined { ieee, .. } if *ieee == IC_DEV))
    });
    // Admitted: the code waits for the device's Device_annce (a failed key
    // transport is tried again with it) …
    let listed = r.admin.install_codes().unwrap();
    assert_eq!((listed.len(), listed[0].admitted), (1, true));
    // … which uses it up; the entry stays, the device's key now.
    r.sim.ncp(|n| n.announce(dev, 0x5151, 0x80, 10));
    wait_for("used up", || r.admin.install_codes().unwrap().is_empty());
    assert_eq!(r.admin.install_code_remove(IC_DEV), Ok(false));
    r.sim
        .ncp(|n| assert_eq!(n.ic_keys(), &[(dev, IC_KEY)], "the device's key now"));
    // An admitted device's code removed or expired: its entry is kept too.
    r.admin
        .install_code_add(5, [5; 16], Duration::from_secs(600))
        .unwrap();
    r.sim.ncp(|n| {
        n.callback(Callback::TcDevice {
            nwk: 0x5252,
            ieee: 5u64.to_le_bytes(),
            parent: 0,
        })
    });
    wait_for("admitted", || r.admin.install_codes().unwrap()[0].admitted);
    assert_eq!(r.admin.install_code_remove(5), Ok(true));
    r.sim.ncp(|n| {
        assert_eq!(n.ic_keys().len(), 2);
        assert!(n.removals().is_empty());
    });
    // Another code, removed: erased; one that expires: erased too.
    r.admin
        .install_code_add(7, [7; 16], Duration::from_secs(600))
        .unwrap();
    assert_eq!(r.admin.install_code_remove(7), Ok(true));
    r.admin
        .install_code_add(8, [8; 16], Duration::from_secs(5))
        .unwrap();
    r.sim.ncp(|n| assert_eq!(n.ic_keys().len(), 3));
    wait_for("expired", || r.sim.ncp(|n| n.ic_keys().len() == 2));
    r.sim.ncp(|n| {
        let erased: Vec<[u8; 8]> = n.removals().iter().map(|(i, _)| *i).collect();
        assert_eq!(erased, vec![7u64.to_le_bytes(), 8u64.to_le_bytes()]);
    });
    assert_eq!(r.admin.install_codes().unwrap(), vec![]);
    r.finish();
}

/// Joining open to install codes only: `bdbJoinUsesInstallCodeKey` while
/// the window lasts (refused without a code waiting), cleared when it
/// closes or ends.
#[test]
fn joining_open_to_install_codes_only() {
    let mut r = Rig::new(SimConfig::default());
    r.wait_up(1);
    match permit(&mut r, 60, true) {
        Terminal::Refused(e) => assert!(e.to_string().contains("no install code"), "{e}"),
        t => panic!("{t:?}"),
    }
    assert!(!r.sim.ncp(|n| n.permit_open()));
    r.admin
        .install_code_add(IC_DEV, IC_KEY, Duration::from_secs(600))
        .unwrap();
    assert_eq!(permit(&mut r, 60, true), Terminal::Done(Reply::None));
    r.sim.ncp(|n| {
        assert!(n.join_uses_ic());
        assert_eq!(n.tc_admits(IC_DEV.to_le_bytes(), IC_KEY), Some(true));
        assert_eq!(n.tc_admits([9; 8], ZA09), None);
    });
    // Open for everyone again, then a short codes-only window that ends.
    assert_eq!(permit(&mut r, 60, false), Terminal::Done(Reply::None));
    assert!(!r.sim.ncp(|n| n.join_uses_ic()));
    assert_eq!(permit(&mut r, 2, true), Terminal::Done(Reply::None));
    assert!(r.sim.ncp(|n| n.join_uses_ic()));
    wait_for("window over", || !r.sim.ncp(|n| n.join_uses_ic()));
    // Closing clears it too.
    assert_eq!(permit(&mut r, 60, true), Terminal::Done(Reply::None));
    assert_eq!(permit(&mut r, 0, false), Terminal::Done(Reply::None));
    assert!(!r.sim.ncp(|n| n.join_uses_ic()));
    r.finish();
}

/// Joining open to install codes only through one router (review of
/// #152): the flag goes on before the request and stays on while the
/// router's answer is awaited (the loop's deadlines run meanwhile) and for
/// the window; it goes off once, when the router's window ends.
#[test]
fn install_codes_only_through_one_router() {
    let mut r = Rig::new(SimConfig::default());
    r.wait_up(1);
    r.admin
        .install_code_add(IC_DEV, IC_KEY, Duration::from_secs(600))
        .unwrap();
    let flag = |r: &Rig| {
        r.sim
            .ncp(|n| n.requests().iter().filter(|q| **q == (0x0F, 0x06)).count())
    };
    let p = r.submit(Request::PermitJoin {
        duration_s: 3,
        target: Some(0x1111),
        install_codes_only: true,
    });
    assert_eq!(r.terminal(p), Terminal::Done(Reply::None));
    assert_eq!(flag(&r), 1, "on, not off again");
    assert!(r.sim.ncp(|n| n.join_uses_ic()));
    assert_eq!(r.coord().permit_join_s(), 0, "the coordinator stays closed");
    wait_for("the router's window over", || {
        !r.sim.ncp(|n| n.join_uses_ic())
    });
    assert_eq!(flag(&r), 2);
    r.finish();
}

#[test]
fn permit_join_everywhere_and_through_one_router() {
    let mut r = Rig::new(SimConfig::default());
    r.wait_up(1);
    let p = r.submit(Request::PermitJoin {
        duration_s: 255,
        target: None,
        install_codes_only: false,
    });
    assert_eq!(r.terminal(p), Terminal::Done(Reply::None));
    assert!(r.sim.ncp(|n| n.permit_open()));
    let s = r.coord().permit_join_s();
    assert!((250..=254).contains(&s), "{s}");
    assert!(r.log.contains(&CoordEvent::PermitJoin { remaining_s: 254 }));
    let close = r.submit(Request::PermitJoin {
        duration_s: 0,
        target: None,
        install_codes_only: false,
    });
    assert_eq!(r.terminal(close), Terminal::Done(Reply::None));
    assert!(!r.sim.ncp(|n| n.permit_open()));
    assert_eq!(r.coord().permit_join_s(), 0);
    let router = r.submit(Request::PermitJoin {
        duration_s: 60,
        target: Some(0x1111),
        install_codes_only: false,
    });
    assert_eq!(r.terminal(router), Terminal::Done(Reply::None));
    r.sim.ncp(|n| n.set_unreachable(0x2222, true));
    let gone = r.submit(Request::PermitJoin {
        duration_s: 60,
        target: Some(0x2222),
        install_codes_only: false,
    });
    assert!(matches!(r.terminal(gone), Terminal::NotDelivered(_)));
    // The window ends by itself.
    let short = r.submit(Request::PermitJoin {
        duration_s: 2,
        target: None,
        install_codes_only: false,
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
    // Of the association before, behind the new join: nothing is asked.
    let old = r.submit(Request::RemoveDevice {
        ieee: u64::from_le_bytes(router_child),
        nwk: Some(0x2001),
    });
    assert_eq!(r.terminal(old), Terminal::Done(Reply::None));
    assert!(r.sim.ncp(|n| n.removals().is_empty()));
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
    // Z-Stack's node descriptor is compiled in: no run-time manufacturer
    // code (the LUMI join policy of hub-app reports it unsupported).
    assert!(!r.coord().status().caps.unwrap().manufacturer_code);
    let code = r
        .coord()
        .submit(Request::ManufacturerCode { code: 0x115F }, None);
    assert!(matches!(code, Err(e) if *e.meaning() == CoordError::Unsupported));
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
    // Z-Stack tells neither.
    let s = d.status.unwrap();
    assert_eq!((s.uptime_s, s.free_aps_slots), (None, None));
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
        n.set_key_attributes(router, key_attr::PROVISIONAL);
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
    let origin = |ieee| {
        devs.iter()
            .find(|d| d.ieee == ieee)
            .unwrap()
            .link
            .unwrap()
            .origin
    };
    assert_eq!(origin(child), 4, "negotiated");
    assert_eq!(origin(router), 3, "not verified: perhaps an install code's");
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
        assert_eq!(n.osal(nv::PANID).unwrap(), &id.pan_id.to_le_bytes());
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
        // No key gives the seed: hashed, it would count as negotiated.
        let hashed = [([1u8; 8], [0xAAu8; 16]), ([2u8; 8], [0xBB; 16])]
            .iter()
            .filter(|(i, k)| security::find_shift(i, k, &seed).is_some())
            .count();
        assert_eq!(hashed, 0);
        for (slot, key) in [[0xAA; 16], [0xBB; 16]].into_iter().enumerate() {
            let item = n.ex_item(exnv::APS_KEY_DATA_TABLE, slot as u16).unwrap();
            assert_eq!(ApsKeyData::decode(item).unwrap().key, key);
        }
        let table = decode_link_key_table(n.osal(nv::APS_LINK_KEY_TABLE).unwrap()).unwrap();
        assert_eq!(table.len(), 2);
        assert!(table.iter().all(|e| e.auth_state == AUTHENTICATED_CBCK));
    });
    // The export reads them back, not as negotiated.
    let mut out = Items(Vec::new());
    r.admin.backup_export(true, &mut out).unwrap();
    let keys: Vec<_> = out
        .0
        .iter()
        .filter_map(|i| match i {
            BackupItem::Device(d) => d.link.map(|l| (d.ieee, l.key, l.origin)),
            _ => None,
        })
        .collect();
    assert!(keys.contains(&([1; 8], [0xAA; 16], 3)));
    assert!(keys.contains(&([2; 8], [0xBB; 16], 3)));
    r.finish();
}

/// A key counts as restored only with a slot for the device's address, the
/// key and the entry that joins them; the devices without one are named, and
/// their number is known before the restore.
#[test]
fn a_key_needs_a_slot_in_every_table() {
    for (addr_mgr, aps_link_table, fit) in [(40, 8, 3), (2, 8, 2), (40, 1, 1)] {
        let mut r = Rig::new(SimConfig {
            formed: false,
            addr_mgr,
            aps_link_table,
            ..SimConfig::default()
        });
        r.wait_up(1);
        let mut items = foreign_network(5000);
        // No seed gives two of them.
        for (i, key) in [(1u8, 0xAA), (2, 0xBB), (3, 0xC7)] {
            items.push(device([i; 8], 0x1111 * u16::from(i), [key; 16]));
        }
        let mut enc = r.admin.restore_encoder().unwrap();
        items.iter().for_each(|i| enc.push(i).unwrap());
        let room = r.admin.restore_key_room(&enc.finish()).unwrap().unwrap();
        assert_eq!((room.keys, room.fit, room.update), (3, Some(fit), false));
        let report = restore(&r, &items).unwrap();
        let left: Vec<[u8; 8]> = (fit as u8 + 1..=3).map(|i| [i; 8]).collect();
        assert_eq!(
            (usize::from(report.link_keys_on_ncp), report.without_key),
            (fit, left)
        );
        let mut out = Items(Vec::new());
        r.admin.backup_export(true, &mut out).unwrap();
        let keyed = |i: &&BackupItem| matches!(i, BackupItem::Device(d) if d.link.is_some());
        assert_eq!(
            out.0.iter().filter(keyed).count(),
            fit,
            "in the next backup"
        );
        r.finish();
    }
}

/// An EmberZNet backup names no key of the devices, only the root its radio
/// makes them from. Z-Stack cannot: none is written, the devices count as
/// without a key before the restore and are named after it.
#[test]
fn keys_from_an_emberznet_root_are_lost_and_said_so() {
    for root in [true, false] {
        let mut r = Rig::new(SimConfig {
            formed: false,
            ..SimConfig::default()
        });
        r.wait_up(1);
        let mut items = foreign_network(5000);
        if root {
            items.push(BackupItem::HashedTclkSeed([0x33; 16]));
        }
        items.push(device([1; 8], 0x1111, [0xAA; 16]));
        for ieee in [[2; 8], [3; 8], SimConfig::default().ieee] {
            let BackupItem::Device(d) = device(ieee, 0x2222, [0; 16]) else {
                unreachable!()
            };
            items.push(BackupItem::Device(hub_coord::BackupDevice {
                link: None,
                ..d
            }));
        }
        let mut enc = r.admin.restore_encoder().unwrap();
        items.iter().for_each(|i| enc.push(i).unwrap());
        let room = r.admin.restore_key_room(&enc.finish()).unwrap().unwrap();
        let lost = if root { vec![[2; 8], [3; 8]] } else { vec![] };
        assert_eq!(
            (room.keys, room.rooted, room.fit),
            (1 + lost.len(), lost.len(), Some(1))
        );
        let report = restore(&r, &items).unwrap();
        assert_eq!((report.link_keys_on_ncp, report.without_key), (1, lost));
        r.finish();
    }
}

/// The devices an import adds to an EmberZNet file that names none have no
/// short address: more of them than the address table has slots are all
/// named, and take none of its slots.
#[test]
fn devices_only_named_take_no_address_slot() {
    let mut r = Rig::new(SimConfig {
        formed: false,
        addr_mgr: 2,
        ..SimConfig::default()
    });
    r.wait_up(1);
    // The slots themselves: `devices()` leaves out those without a key.
    let addresses = |r: &Rig| {
        let empty = AddrMgrEntry::empty().encode();
        r.sim.ncp(|n| {
            let slots = (0..2).filter_map(|i| n.ex_item(exnv::ADDRMGR, i));
            slots.filter(|e| **e != empty[..]).count()
        })
    };
    let mut items = foreign_network(5000);
    items.push(BackupItem::HashedTclkSeed([0x33; 16]));
    let named: Vec<[u8; 8]> = (1..=5u8).map(|i| [i; 8]).collect();
    items.extend(named.iter().map(|ieee| {
        BackupItem::Device(hub_coord::BackupDevice {
            ieee: *ieee,
            nwk: None,
            is_child: false,
            child: None,
            link: None,
        })
    }));
    let report = restore(&r, &items).unwrap();
    assert_eq!((report.without_key, addresses(&r)), (named.clone(), 0));
    // Nor from devices after them.
    items.push(device([8; 8], 0x1111, [0xAA; 16]));
    items.push(device([9; 8], 0x2222, [0xBB; 16]));
    let report = restore(&r, &items).unwrap();
    assert_eq!(
        (report.link_keys_on_ncp, report.without_key, addresses(&r)),
        (2, named, 2)
    );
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

/// The reset line of the watchdog tests: the virtual times of its resets,
/// each a reset of the simulated stick; `busy` as a board's while an NCP
/// updater has the UART; `heals`: the reset un-sticks the stack.
#[derive(Debug, Default)]
struct WdLine {
    sim: std::sync::Mutex<Option<Sim>>,
    resets: std::sync::Mutex<Vec<u64>>,
    busy: std::sync::atomic::AtomicBool,
    heals: std::sync::atomic::AtomicBool,
}

impl hub_coord::watchdog::NcpLine for WdLine {
    fn reset(&self) -> std::io::Result<()> {
        use std::sync::atomic::Ordering::SeqCst;
        let sim = self.sim.lock().unwrap().clone().unwrap();
        self.resets.lock().unwrap().push(sim.now_ms());
        let heals = self.heals.load(SeqCst);
        sim.ncp(|n| {
            if heals {
                n.mute(false);
            }
            n.reset_line();
        });
        Ok(())
    }
    fn busy(&self) -> Option<&'static str> {
        self.busy
            .load(std::sync::atomic::Ordering::SeqCst)
            .then_some("ncp update")
    }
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

/// A session on the virtual clock at up to 1000× real time (a 1 s poll),
/// with the default (production) watchdog, `line` and `store`.
fn watched(
    line: &Arc<WdLine>,
    cfg: SimConfig,
    store: Option<Arc<dyn hub_coord::watchdog::WatchdogStore>>,
) -> Rig {
    let mut o = opts();
    o.poll = Duration::from_secs(1);
    o.line = Some(line.clone());
    o.watchdog_store = store;
    let mut r = Rig::with(cfg, o);
    r.sim.set_pace(Some(1000));
    *line.sim.lock().unwrap() = Some(r.sim.clone());
    r.wait_up(1);
    r
}

/// Runs until the virtual clock reaches `at` (ms), or `stop`.
fn run_to(r: &mut Rig, at: u64, stop: impl Fn(&Rig) -> bool) {
    let t = Instant::now();
    while r.sim.now_ms() < at && !stop(r) {
        r.drain();
        assert!(
            t.elapsed() < Duration::from_secs(60),
            "virtual {} ms",
            r.sim.now_ms()
        );
        thread::sleep(Duration::from_millis(5));
    }
}

/// A stuck Z-Stack (no SREQ answered, not even after a reset): missed
/// keepalives reset it once through the board's line; still stuck after
/// it (no session), the next reset waits for the backoff (5 min).
#[test]
fn watchdog_resets_a_stuck_ncp_once_then_backs_off() {
    use hub_coord::watchdog::Stuck;
    let line = Arc::new(WdLine::default());
    let mut r = watched(&line, SimConfig::default(), None);
    let t0 = r.sim.now_ms();
    r.sim.ncp(|n| n.mute(true));
    run_to(&mut r, t0 + 3_600_000, |_| {
        line.resets.lock().unwrap().len() >= 2
    });
    let resets = line.resets.lock().unwrap().clone();
    assert!(resets.len() >= 2, "{resets:?} {:?}", r.admin.watchdog());
    // Three keepalives a minute apart (and the grace after the start).
    let first = resets[0] - t0;
    assert!((150_000..=300_000).contains(&first), "{first}");
    // The backoff, plus a session start that was under way (its pings).
    let gap = resets[1] - resets[0];
    assert!((300_000..=315_000).contains(&gap), "{gap}");
    let w = r.admin.watchdog().unwrap();
    assert!(w.resets >= 2 && w.reset_line, "{w:?}");
    assert_eq!(w.last_reason, Some(Stuck::NotReady), "no session: {w:?}");
    r.finish();
}

/// A healthy network without traffic answers the keepalives: never reset.
#[test]
fn watchdog_never_resets_a_quiet_healthy_ncp() {
    let line = Arc::new(WdLine::default());
    let mut r = watched(&line, SimConfig::default(), None);
    let t0 = r.sim.now_ms();
    run_to(&mut r, t0 + 3_600_000, |_| false);
    let w = r.admin.watchdog().unwrap();
    assert!(w.probes >= 30, "{w:?}");
    assert_eq!(
        (w.resets, w.probe_misses, w.timeouts, w.deferred),
        (0, 0, 0, 0),
        "{w:?}"
    );
    assert!(line.resets.lock().unwrap().is_empty());
    let d = r.admin.diagnostics(0, false);
    assert!(
        d.watchdog.as_ref().is_some_and(|x| x.probes >= w.probes),
        "{d:?}"
    );
    r.finish();
}

/// While an NCP updater has the UART, a silent NCP is not reset.
#[test]
fn watchdog_holds_while_the_line_is_busy() {
    let line = Arc::new(WdLine::default());
    let mut r = watched(&line, SimConfig::default(), None);
    line.busy.store(true, std::sync::atomic::Ordering::SeqCst);
    r.sim.ncp(|n| n.mute(true));
    let t0 = r.sim.now_ms();
    run_to(&mut r, t0 + 3_600_000, |_| false);
    let w = r.admin.watchdog().unwrap();
    assert_eq!((w.held, w.resets), (Some("ncp update"), 0), "{w:?}");
    assert!(line.resets.lock().unwrap().is_empty());
    r.finish();
}

/// After its reset the watchdog lets Z-Stack boot (4 s on a CC2652P
/// stick) before the new session pings it: one reset through the line
/// and the session's own soft reset, not a second hardware reset because
/// the first ping found the stick still booting.
#[test]
fn watchdog_lets_the_stick_boot_before_the_new_session() {
    let line = Arc::new(WdLine::default());
    line.heals.store(true, std::sync::atomic::Ordering::SeqCst);
    let cfg = SimConfig {
        boot_ms: 4_000,
        ..SimConfig::default()
    };
    let mut r = watched(&line, cfg, None);
    let before = r.sim.ncp(|n| n.resets());
    r.sim.ncp(|n| n.mute(true));
    let t0 = r.sim.now_ms();
    run_to(&mut r, t0 + 600_000, |r| {
        r.log.iter().filter(|e| up(e).is_some()).count() >= 2
    });
    assert_eq!(line.resets.lock().unwrap().len(), 1);
    r.wait_up(2);
    assert_eq!(
        r.sim.ncp(|n| n.resets()) - before,
        2,
        "the line's reset and the session's soft reset"
    );
    assert!(r.sim.ncp(|n| n.running()), "the network resumed");
    r.finish();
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
    store.0.lock().unwrap().0 = Some(WatchdogMemory {
        level: 2,
        resets: 2,
        last_reason: Some(Stuck::Keepalive),
        last_reset_unix: 0,
    });
    let mut r = watched(&line, SimConfig::default(), Some(store.clone()));
    r.sim.ncp(|n| n.mute(true));
    // The worker saves the memory, then reports it to the admin, after
    // the line's reset: wait for the report.
    run_to(&mut r, 1_200_000, |r| {
        r.admin.watchdog().is_some_and(|w| w.resets == 3)
    });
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
    let w = r.admin.watchdog().unwrap();
    assert!(w.resets == 3 && w.deferred >= 1, "{w:?}");
    r.finish();
}

/// A network reset or formation checked in one session runs in no other: a
/// restart between the check and the job refuses it before anything is
/// sent.
#[test]
fn admin_mutations_are_bound_to_their_session() {
    let mut r = Rig::new(SimConfig::default());
    r.wait_up(1);
    let old = r.coord().status().epoch.unwrap();
    r.sim.ncp(|n| n.spontaneous_reset());
    r.wait_up(2);
    let new = r.coord().status().epoch.unwrap();
    assert_ne!(old, new);
    let changed = hub_coord::session_changed();
    assert_eq!(
        r.admin.leave_reset_in(old, false, None),
        Err(changed.clone())
    );
    assert_eq!(
        r.admin.form_in(old, FormParams::default()).map(|_| ()),
        Err(changed)
    );
    assert!(r.sim.ncp(|n| n.running()), "nothing was erased");
    // The NV wipe resets the NCP: the leave reports the session after it,
    // which the formation binds to.
    let after = r.admin.leave_reset_in(new, false, None).unwrap().generation;
    assert_ne!(after, new);
    assert!(!r.sim.ncp(|n| n.running()));
    assert_eq!(
        r.admin.form_in(new, FormParams::default()).map(|_| ()),
        Err(hub_coord::session_changed())
    );
    r.admin.form_in(after, FormParams::default()).unwrap();
    r.finish();
}

/// The radio's link connected again while a job reset the NCP (another
/// radio may be behind the bridge): the part after the reset does not run.
#[test]
fn a_reset_job_stops_when_the_link_connected_again() {
    let link = Arc::new(Link::default());
    link.connections
        .store(1, std::sync::atomic::Ordering::SeqCst);
    let mut o = opts();
    o.remote = Some(link.clone());
    let mut r = Rig::with(SimConfig::default(), o);
    r.wait_up(1);
    let epoch = r.coord().status().epoch.unwrap();
    // The session after the reset waits at its first question while the
    // link connects again.
    r.sim.ncp(|n| n.stall(Some((0x01, 0x01))));
    let admin = r.admin.clone();
    let job = thread::spawn(move || admin.leave_reset_in(epoch, false, None));
    thread::sleep(Duration::from_millis(500));
    link.connections
        .store(2, std::sync::atomic::Ordering::SeqCst);
    r.sim.ncp(|n| n.stall(None));
    let e = job.join().unwrap().map(|_| ()).unwrap_err();
    assert!(e.to_string().contains("connected again"), "{e}");
    r.finish();
}

/// A remote radio's link that the test reconnects.
#[derive(Debug, Default)]
struct Link {
    connections: std::sync::atomic::AtomicU32,
}

impl hub_coord::watchdog::RemoteLink for Link {
    fn down(&self) -> Option<&'static str> {
        None
    }
    fn connections(&self) -> u32 {
        self.connections.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// After the radio's link connected again, no admin job runs until the
/// NCP is verified as the session's (its check timed out: held).
#[test]
fn admin_jobs_wait_for_the_reconnect_check() {
    let link = Arc::new(Link::default());
    link.connections
        .store(1, std::sync::atomic::Ordering::SeqCst);
    let mut o = opts();
    o.remote = Some(link.clone());
    o.reconnect_check_limit = Duration::from_secs(3600);
    let mut r = Rig::with(SimConfig::default(), o);
    r.wait_up(1);
    let epoch = r.coord().status().epoch.unwrap();
    // The check's first question goes unanswered: it times out.
    r.sim.ncp(|n| n.stall(Some((0x01, 0x04))));
    link.connections
        .store(2, std::sync::atomic::Ordering::SeqCst);
    thread::sleep(Duration::from_millis(300));
    let admin = r.admin.clone();
    let job = thread::spawn(move || admin.leave_reset_in(epoch, false, None));
    thread::sleep(Duration::from_secs(3));
    assert!(
        !job.is_finished(),
        "the reset ran before the reconnect check"
    );
    assert!(
        r.sim.ncp(|n| n.running()),
        "erased before the reconnect check"
    );
    // Answered again: verified the same radio and session, the job runs.
    r.sim.ncp(|n| n.stall(None));
    job.join().unwrap().unwrap();
    assert!(!r.sim.ncp(|n| n.running()));
    r.finish();
}

/// The NV clear only writes after the token: the lengths of the items it
/// deletes are read before it is compared. A device state that comes with
/// those reads refuses the leave, nothing deleted.
#[test]
fn a_leave_reads_the_nv_lengths_before_the_token() {
    use crate::types::dev_state::HOLD;
    let mut r = Rig::new(SimConfig::default());
    r.wait_up(1);
    let epoch = r.coord().status().epoch.unwrap();
    let seen = hub_coord::Expected::of(&r.coord().status());
    let deletes = |r: &Rig| {
        r.sim.ncp(|n| {
            n.requests()
                .iter()
                .filter(|q| **q == (0x01, crate::command::id::SYS_OSAL_NV_DELETE))
                .count()
        })
    };
    let before = deletes(&r);
    r.sim.ncp(|n| {
        n.callbacks_before_answer_to(
            (0x01, crate::command::id::SYS_OSAL_NV_LENGTH),
            vec![Callback::StateChange { state: HOLD }],
        )
    });
    let res = r.admin.leave_reset_in(epoch, false, Some(seen));
    assert!(
        res.as_ref().is_err_and(hub_coord::is_network_changed),
        "{res:?}"
    );
    assert_eq!(deletes(&r), before, "an NV item was deleted");
    assert!(r.sim.ncp(|n| n.running()));
    r.finish();
}

/// The radio's link connects again while the leave reads (another radio
/// may answer with the same IEEE and revision): the NV is not cleared.
#[test]
fn a_leave_refuses_a_link_that_reconnected_during_its_reads() {
    let link = Arc::new(Link::default());
    link.connections
        .store(1, std::sync::atomic::Ordering::SeqCst);
    let mut o = opts();
    o.remote = Some(link.clone());
    let mut r = Rig::with(SimConfig::default(), o);
    r.wait_up(1);
    let epoch = r.coord().status().epoch.unwrap();
    let seen = hub_coord::Expected::of(&r.coord().status());
    let l = link.clone();
    r.sim.ncp(|n| {
        n.on_request(
            (0x01, crate::command::id::SYS_OSAL_NV_LENGTH),
            crate::sim::Hook(Box::new(move || {
                l.connections.store(2, std::sync::atomic::Ordering::SeqCst)
            })),
        )
    });
    let res = r.admin.leave_reset_in(epoch, false, Some(seen));
    assert_eq!(res, Err(hub_coord::session_changed()));
    assert!(r.sim.ncp(|n| n.running()), "erased after a reconnect");
    r.finish();
}

/// A reconnect check that started within the limit but answered only
/// after it verifies nothing in time: the held job does not run on it.
#[test]
fn a_reconnect_check_answered_after_the_limit_releases_no_job() {
    let link = Arc::new(Link::default());
    link.connections
        .store(1, std::sync::atomic::Ordering::SeqCst);
    let mut o = opts();
    o.remote = Some(link.clone());
    o.reconnect_check_limit = Duration::from_secs(2);
    let mut r = Rig::with(SimConfig::default(), o);
    r.wait_up(1);
    let epoch = r.coord().status().epoch.unwrap();
    // SYS_GET_EXT_ADDR, the check's first question, answers after 3 s:
    // within the request's timeout, beyond the limit.
    r.sim.ncp(|n| n.slow(Some((0x01, 0x04, 3_000))));
    link.connections
        .store(2, std::sync::atomic::Ordering::SeqCst);
    thread::sleep(Duration::from_millis(300));
    let admin = r.admin.clone();
    let job = thread::spawn(move || admin.leave_reset_in(epoch, false, None));
    let t = Instant::now();
    while !job.is_finished() {
        assert!(
            t.elapsed() < Duration::from_secs(15),
            "the job waits for ever"
        );
        thread::sleep(Duration::from_millis(50));
    }
    assert!(job.join().unwrap().is_err());
    r.sim.ncp(|n| n.slow(None));
    r.wait_up(2);
    assert!(r.sim.ncp(|n| n.running()), "nothing was erased");
    r.finish();
}

/// A device state indication that came while the leave read the frame
/// counter floor (queued by the host, not yet applied by the worker) is
/// applied before the token is compared: a network that went down or came
/// up, or came up and went down again (the same state and identity,
/// another revision), refuses the NV wipe.
#[test]
fn a_leave_applies_the_indications_of_its_reads_before_the_token() {
    use crate::types::dev_state::{HOLD, ZB_COORD};
    let mut r = Rig::new(SimConfig::default());
    r.wait_up(1);
    let epoch = r.coord().status().epoch.unwrap();
    let state = |s| Callback::StateChange { state: s };
    // Up -> down; then from down: up and down again (ABA), and up.
    for states in [vec![HOLD], vec![ZB_COORD, HOLD], vec![ZB_COORD]] {
        let seen = hub_coord::Expected::of(&r.coord().status());
        let cbs = states.iter().map(|s| state(*s)).collect();
        r.sim
            .ncp(|n| n.callbacks_before_answer_to((0x01, crate::command::id::SYS_NV_LENGTH), cbs));
        let res = r.admin.leave_reset_in(epoch, false, Some(seen));
        assert!(
            res.as_ref().is_err_and(hub_coord::is_network_changed),
            "{states:?}: {res:?}"
        );
        assert!(r.sim.ncp(|n| n.running()), "{states:?}: erased");
    }
    r.finish();
}

/// A network reset decided on another network than the radio's is refused
/// by the worker right before the NV wipe.
#[test]
fn a_leave_decided_on_another_network_is_refused() {
    let mut r = Rig::new(SimConfig::default());
    r.wait_up(1);
    let st = r.coord().status();
    let epoch = st.epoch.unwrap();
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
        let res = r.admin.leave_reset_in(epoch, false, Some(e));
        assert!(
            res.as_ref().is_err_and(hub_coord::is_network_changed),
            "{res:?}"
        );
    }
    assert!(r.sim.ncp(|n| n.running()), "nothing was erased");
    r.admin.leave_reset_in(epoch, false, Some(seen)).unwrap();
    assert!(!r.sim.ncp(|n| n.running()));
    r.finish();
}

/// A reconnect check that never gets an answer holds an admin job for a
/// bounded time only: then a new session starts and the job ends, nothing
/// erased.
#[test]
fn a_held_admin_job_ends_when_the_reconnect_check_never_answers() {
    let link = Arc::new(Link::default());
    link.connections
        .store(1, std::sync::atomic::Ordering::SeqCst);
    let mut o = opts();
    o.remote = Some(link.clone());
    o.reconnect_check_limit = Duration::from_secs(2);
    let mut r = Rig::with(SimConfig::default(), o);
    r.wait_up(1);
    let epoch = r.coord().status().epoch.unwrap();
    r.sim.ncp(|n| n.stall(Some((0x01, 0x04))));
    link.connections
        .store(2, std::sync::atomic::Ordering::SeqCst);
    thread::sleep(Duration::from_millis(300));
    let admin = r.admin.clone();
    let job = thread::spawn(move || admin.leave_reset_in(epoch, false, None));
    let t = Instant::now();
    while !job.is_finished() {
        assert!(
            t.elapsed() < Duration::from_secs(15),
            "the job waits for ever"
        );
        thread::sleep(Duration::from_millis(50));
    }
    assert!(job.join().unwrap().is_err());
    r.sim.ncp(|n| n.stall(None));
    r.wait_up(2);
    assert!(r.sim.ncp(|n| n.running()), "nothing was erased");
    assert_eq!(r.coord().status().network_state, NetState::Up);
    r.finish();
}

/// A command for a button press goes out in the session the press came in,
/// while it is fresh, or not at all.
#[test]
fn an_old_press_is_not_sent() {
    let (before, now) = (hub_coord::Heard::now(0), hub_coord::Heard::now(1));
    let mut rig = Rig::new(SimConfig::default());
    rig.wait_up(1);
    let mut press = |heard| {
        let mut r = aps(ApsDst::Nwk(0x1234), true);
        if let Request::Aps(a) = &mut r {
            a.options.heard = Some(heard);
        }
        let id = rig.submit(r);
        rig.terminal(id)
    };
    assert!(matches!(press(before), Terminal::Refused(_)));
    assert_eq!(press(now), Terminal::Delivered);
    rig.finish();
}
