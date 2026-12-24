//! The link against a loopback "bridge": a TCP server that pumps the
//! bytes between its client and a simulated NCP (ZRHP: `hub-ncp`'s
//! simulator; EZSP: `hub-ezsp`'s; ZNP: `hub-znp`'s; ZiGate: `hub-zigate`'s),
//! as ESPHome's
//! `stream_server` pumps them between its client and the radio's UART.
//! Connect, drop and reconnect, an outage longer than the backends' link
//! timeouts, an NCP reset seen and one missed, and garbage on the stream.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use hub_coord::watchdog::WatchdogConfig;
use hub_coord::{
    BackendConfig, CoordEvent, Coordinator, EndpointConfig, EventQueue, NetworkAdmin, Request,
    SessionState, Terminal,
};
use hub_ezsp::SystemClock;
use hub_ezsp::coord::{EzspAdmin, EzspCoordinator, EzspOptions, LinkReport};
use hub_ezsp::sim::{Faults, Sim, SimConfig, SimTransport};
use hub_link::bridge::{Bridge, EzspSim, ZigateSim, ZnpSim, ZrhpSim};
use hub_link::{LinkState, TcpAddr, TcpConfig, TcpLink};
use hub_ncp::driver::CallOpts;
use hub_ncp::lifecycle::{FormRequest, Hub, HubConfig, Rng};
use hub_ncp::sim::SimNcp;
use hub_ncp::store::Store;
use hub_ncp::transport::pipe;
use hub_ncp::zrhp::codec::Rest;
use hub_ncp::zrhp::msg::system::SysEcho;

const T: Duration = Duration::from_secs(30);

fn link(addr: TcpAddr) -> TcpLink {
    TcpLink::start(TcpConfig {
        retry_min: Duration::from_millis(50),
        retry_max: Duration::from_millis(250),
        ..TcpConfig::new(addr)
    })
    .unwrap()
}

fn wait(what: &str, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < T, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

fn rng() -> Rng {
    let n = Arc::new(AtomicU32::new(0x5EED_1234));
    Arc::new(move |buf: &mut [u8]| {
        for b in buf {
            let x = n.fetch_add(0x9E37_79B9, Ordering::Relaxed);
            *b = (x >> 13) as u8 ^ (x >> 24) as u8;
        }
    })
}

fn echo(hub: &Hub, opts: CallOpts) -> Result<(), hub_ncp::Error> {
    let data = [0x5A; 24];
    let rsp = hub.client().call(&SysEcho { data: Rest(&data) }, opts)?;
    assert_eq!(&rsp.payload[1..], &data[..]);
    Ok(())
}

/// The NCP health watchdog's thresholds for the outage tests: keepalives
/// every half second, a reset after two missed ones or two seconds not
/// ready; nothing judged for `grace` after the start or a hold.
fn quick_watchdog(grace: Duration) -> Option<WatchdogConfig> {
    Some(WatchdogConfig {
        probe_every: Duration::from_millis(500),
        probe_timeout: Duration::from_millis(300),
        probe_misses: 2,
        not_ready: Duration::from_secs(2),
        grace,
        ..WatchdogConfig::default()
    })
}

fn zrhp_hub(bridge: &Bridge) -> (Hub, TcpLink) {
    zrhp_hub_with(bridge, |_, _| {})
}

fn zrhp_hub_with(bridge: &Bridge, f: impl FnOnce(&mut HubConfig, &TcpLink)) -> (Hub, TcpLink) {
    let link = link(bridge.addr());
    let mut cfg = HubConfig::default();
    hub_link::zrhp::driver(&mut cfg.driver, Some(115_200));
    f(&mut cfg, &link);
    let hub = Hub::start(
        cfg,
        link.port(),
        link.port(),
        None,
        Store::volatile(),
        rng(),
    );
    hub_link::zrhp::attach(&link, &hub);
    (hub, link)
}

#[test]
fn zrhp_over_tcp_forms_and_resumes_after_drops() {
    let (host, ncp) = pipe::pair();
    let sim = SimNcp::start(ncp);
    let (rx, tx) = host.split();
    let bridge = Bridge::start(ZrhpSim(rx, tx));
    let (hub, link) = zrhp_hub(&bridge);
    assert!(hub.wait_ready(T), "no ZRHP session over TCP");
    echo(&hub, CallOpts::default()).unwrap();
    let net = hub
        .form(FormRequest {
            channel_mask: 1 << 15,
            ..FormRequest::default()
        })
        .unwrap();
    assert_eq!(net.channel, 15);
    // The remote UART's rate paces the link, as on a wire.
    assert_eq!(hub.client().session().unwrap().line.baud, 115_200);

    // A short drop: the link connects again; the session carries on.
    bridge.outage(Duration::from_millis(100));
    wait("the reconnect", || link.status().connects == 2);
    echo(&hub, CallOpts::default()).unwrap();

    // An outage longer than the link timeout: a request made meanwhile
    // gets its outcome by its deadline, and the session resumes (the same
    // NCP, its network up) once the bridge is back.
    bridge.outage(Duration::from_secs(5));
    wait("the drop", || {
        link.status().state == LinkState::Disconnected
    });
    assert!(echo(&hub, CallOpts::timeout(Duration::from_secs(1))).is_err());
    wait("the reconnect after the outage", || {
        link.status().connects == 3
    });
    assert!(hub.wait_ready(T), "no session after the outage");
    echo(&hub, CallOpts::default()).unwrap();
    assert!(hub.wait_status(T, |s| s.network_state == 2
        && s.network.is_some_and(|n| n.channel == 15)));
    let st = link.status();
    assert_eq!((st.state, st.drops), (LinkState::Connected, 2));
    assert!(st.rx_bytes > 0 && st.tx_bytes > 0);
    assert_eq!(st.warning, None);
    assert_eq!(bridge.clients(), 3);
    hub.shutdown();
    link.shutdown();
    sim.stop();
}

/// The NCP health watchdog waits for the bridge: while the link is down it
/// holds ("radio link down") instead of missing keepalives and resetting
/// a radio no reset reaches.
#[test]
fn zrhp_watchdog_holds_while_the_bridge_is_away() {
    let (host, ncp) = pipe::pair();
    let sim = SimNcp::start(ncp);
    let (rx, tx) = host.split();
    let bridge = Bridge::start(ZrhpSim(rx, tx));
    let (hub, link) = zrhp_hub_with(&bridge, |cfg, link| {
        cfg.watchdog = quick_watchdog(Duration::from_secs(1));
        cfg.remote = Some(Arc::new(link.clone()));
    });
    assert!(hub.wait_ready(T));
    hub.form(FormRequest {
        channel_mask: 1 << 15,
        ..FormRequest::default()
    })
    .unwrap();
    bridge.outage(Duration::from_secs(4));
    wait("the hold", || {
        hub.watchdog_report().unwrap().held == Some("radio link down")
    });
    wait("the reconnect", || link.status().connects == 2);
    assert!(hub.wait_ready(T));
    let probes = hub.watchdog_report().unwrap().probes;
    wait("keepalives answered", || {
        let r = hub.watchdog_report().unwrap();
        r.held.is_none() && r.probes >= probes + 3
    });
    let r = hub.watchdog_report().unwrap();
    assert_eq!((r.resets, r.probe_misses), (0, 0), "{r:?}");
    echo(&hub, CallOpts::default()).unwrap();
    hub.shutdown();
    link.shutdown();
    sim.stop();
}

#[test]
fn zrhp_garbage_on_the_stream_is_reported() {
    let (host, ncp) = pipe::pair();
    let sim = SimNcp::start(ncp);
    let (rx, tx) = host.split();
    let bridge = Bridge::start(ZrhpSim(rx, tx));
    let (hub, link) = zrhp_hub(&bridge);
    assert!(hub.wait_ready(T));
    assert_eq!(link.status().warning, None);
    // Another client's frames, or a mismatched rate: bytes that are no
    // ZRHP frames, each ended by a delimiter.
    for i in 0..40u8 {
        bridge.garbage(&[0x11, 0x22 ^ i, 0x33, 0x44, 0x55, i | 1, 0x00]);
    }
    wait("the warning", || link.status().warning.is_some());
    let st = link.status();
    assert!(st.protocol_errors >= 20, "{st:?}");
    assert!(
        st.summary()
            .contains("another client connected to the bridge"),
        "{}",
        st.summary()
    );
    // The link itself copes.
    echo(&hub, CallOpts::default()).unwrap();
    hub.shutdown();
    link.shutdown();
    sim.stop();
}

struct EzspRig {
    coord: EzspCoordinator,
    admin: EzspAdmin,
    report: Arc<Mutex<LinkReport>>,
    link: TcpLink,
    q: Arc<EventQueue>,
}

impl EzspRig {
    /// The device inventory (read-only), and its terminal within `T`.
    fn inventory(&mut self, deadline: Duration) -> Terminal {
        let id = self
            .coord
            .submit(Request::DeviceInventory, Some(deadline))
            .unwrap();
        let t0 = Instant::now();
        loop {
            let mut got = None;
            self.q.drain(64, |ev| {
                if let CoordEvent::Done { id: done, t } = ev
                    && done == id
                {
                    got = Some(t);
                }
            });
            if let Some(t) = got {
                return t;
            }
            assert!(t0.elapsed() < T, "no outcome of the inventory");
            thread::sleep(Duration::from_millis(20));
        }
    }
}

fn ezsp_rig(bridge: &Bridge) -> EzspRig {
    ezsp_rig_with(bridge, |_, _| {})
}

fn ezsp_rig_with(bridge: &Bridge, f: impl FnOnce(&mut EzspOptions, &TcpLink)) -> EzspRig {
    let link = link(bridge.addr());
    let report = Arc::new(Mutex::new(LinkReport::default()));
    let mut opts = EzspOptions {
        retry_min: Duration::from_millis(200),
        link: Some(report.clone()),
        ..EzspOptions::default()
    };
    f(&mut opts, &link);
    let q = Arc::new(EventQueue::new(64, Box::new(|| {})));
    let ep = EndpointConfig {
        ep: 1,
        profile: 0x0104,
        device_id: 0x0005,
        version: 0,
        in_clusters: vec![0],
        out_clusters: vec![6],
    };
    let (coord, admin) = EzspCoordinator::start(
        link.port(),
        SystemClock::default(),
        opts,
        BackendConfig {
            endpoints: vec![ep],
        },
        q.clone(),
    )
    .unwrap();
    hub_link::ezsp::attach(&link, &report);
    EzspRig {
        coord,
        admin,
        report,
        link,
        q,
    }
}

fn ezsp_sim() -> (Sim, SimTransport) {
    let (sim, transport, _clock) = Sim::new(
        SimConfig {
            ezsp_version: 13,
            ..SimConfig::default()
        },
        Faults::none(),
    );
    // The simulated NCP's clock follows real time (the host's is real).
    sim.set_pace(Some(1));
    (sim, transport)
}

#[test]
fn ezsp_over_tcp_starts_and_recovers_after_an_outage() {
    let (_sim, transport) = ezsp_sim();
    let bridge = Bridge::start(EzspSim(transport));
    let mut rig = ezsp_rig(&bridge);
    let ready = |rig: &EzspRig| rig.coord.status().session == SessionState::Ready;
    wait("an EZSP session over TCP", || ready(&rig));
    assert_eq!(rig.report.lock().unwrap().sessions, 1);
    assert!(matches!(
        rig.inventory(Duration::from_secs(5)),
        Terminal::Done(_)
    ));

    // A request during an outage gets its outcome by its deadline; its
    // unacknowledged frames end the session (no hardware reset over TCP),
    // which starts again with an ASH RST once the bridge is back.
    bridge.outage(Duration::from_secs(8));
    wait("the drop", || {
        rig.link.status().state == LinkState::Disconnected
    });
    assert!(!matches!(
        rig.inventory(Duration::from_secs(3)),
        Terminal::Done(_)
    ));
    wait("a new EZSP session after the outage", || {
        ready(&rig) && rig.report.lock().unwrap().sessions >= 2
    });
    assert!(matches!(
        rig.inventory(Duration::from_secs(5)),
        Terminal::Done(_)
    ));
    let st = rig.link.status();
    assert_eq!(st.state, LinkState::Connected);
    assert!(st.drops >= 1);
    assert_eq!(st.warning, None);
    rig.link.shutdown();
}

#[test]
fn ezsp_garbage_on_the_stream_is_reported() {
    let (_sim, transport) = ezsp_sim();
    let bridge = Bridge::start(EzspSim(transport));
    let rig = ezsp_rig(&bridge);
    wait("an EZSP session over TCP", || {
        rig.coord.status().session == SessionState::Ready
    });
    // ASH-looking frames with bad CRCs (another host's traffic cut up).
    for i in 0..30u8 {
        bridge.garbage(&[0x25 ^ i, 0x42, 0x21, 0xA8, 0x56, 0x12, i, 0x7E]);
    }
    wait("the warning", || rig.link.status().warning.is_some());
    assert!(rig.link.status().protocol_errors >= 20);
    rig.link.shutdown();
}

/// As on ZRHP: the watchdog holds while the bridge is away, instead of
/// resetting the radio for a session that is down (no reset would reach
/// it); the session comes back with the bridge.
#[test]
fn ezsp_watchdog_holds_while_the_bridge_is_away() {
    let (_sim, transport) = ezsp_sim();
    let bridge = Bridge::start(EzspSim(transport));
    let rig = ezsp_rig_with(&bridge, |o, link| {
        o.watchdog = quick_watchdog(Duration::from_secs(5));
        o.remote = Some(Arc::new(link.clone()));
    });
    let report = || rig.admin.watchdog().unwrap_or_default();
    wait("an EZSP session over TCP", || {
        rig.coord.status().session == SessionState::Ready
    });
    bridge.outage(Duration::from_secs(8));
    wait("the hold", || report().held == Some("radio link down"));
    wait("a new EZSP session after the outage", || {
        rig.link.status().connects == 2
            && rig.coord.status().session == SessionState::Ready
            && report().held.is_none()
    });
    thread::sleep(Duration::from_secs(2));
    let r = report();
    assert_eq!(r.resets, 0, "{r:?}");
    assert_eq!(rig.coord.status().session, SessionState::Ready);
    rig.link.shutdown();
}

struct ZnpRig {
    coord: hub_znp::coord::ZnpCoordinator,
    admin: hub_znp::coord::ZnpAdmin,
    report: Arc<Mutex<hub_znp::coord::LinkReport>>,
    link: TcpLink,
    q: Arc<EventQueue>,
}

impl ZnpRig {
    fn ready(&self) -> bool {
        self.coord.status().session == SessionState::Ready
    }

    fn sessions(&self) -> u32 {
        self.report.lock().unwrap().sessions
    }

    /// The device inventory (read-only), and its terminal within `T`.
    fn inventory(&mut self, deadline: Duration) -> Terminal {
        let id = self
            .coord
            .submit(Request::DeviceInventory, Some(deadline))
            .unwrap();
        let t0 = Instant::now();
        loop {
            let mut got = None;
            self.q.drain(64, |ev| {
                if let CoordEvent::Done { id: done, t } = ev
                    && done == id
                {
                    got = Some(t);
                }
            });
            if let Some(t) = got {
                return t;
            }
            assert!(t0.elapsed() < T, "no outcome of the inventory");
            thread::sleep(Duration::from_millis(20));
        }
    }
}

/// A Koenkk Z-Stack 3.x.0 coordinator (CC2652P) with a network, behind
/// the bridge; its clock follows real time.
fn znp_sim() -> (hub_znp::sim::Sim, hub_znp::sim::SimTransport) {
    let (sim, transport, _clock) = hub_znp::sim::Sim::new(hub_znp::sim::SimConfig::default());
    sim.set_pace(Some(1));
    (sim, transport)
}

fn znp_rig_with(
    bridge: &Bridge,
    f: impl FnOnce(&mut hub_znp::coord::ZnpOptions, &TcpLink),
) -> ZnpRig {
    let link = link(bridge.addr());
    let report = Arc::new(Mutex::new(hub_znp::coord::LinkReport::default()));
    let mut opts = hub_znp::coord::ZnpOptions {
        retry_min: Duration::from_millis(200),
        link: Some(report.clone()),
        remote: Some(Arc::new(link.clone())),
        ..Default::default()
    };
    f(&mut opts, &link);
    let q = Arc::new(EventQueue::new(64, Box::new(|| {})));
    let ep = EndpointConfig {
        ep: 1,
        profile: 0x0104,
        device_id: 0x0005,
        version: 0,
        in_clusters: vec![0],
        out_clusters: vec![6],
    };
    let (coord, admin) = hub_znp::coord::ZnpCoordinator::start(
        link.port(),
        hub_znp::SystemClock::default(),
        opts,
        BackendConfig {
            endpoints: vec![ep],
        },
        q.clone(),
    )
    .unwrap();
    hub_link::znp::attach(&link, &report);
    ZnpRig {
        coord,
        admin,
        report,
        link,
        q,
    }
}

/// Z-Stack over TCP: the session starts, the paged tables come back
/// exactly although Z-Stack answers each page twice (the AREQ and the raw
/// ZDO frame), and a short drop changes nothing: the NCP kept its session
/// (checked after the reconnect), no reset.
#[test]
fn znp_over_tcp_starts_reads_tables_and_rides_out_a_drop() {
    let (sim, transport) = znp_sim();
    let bridge = Bridge::start(ZnpSim(transport));
    let mut rig = znp_rig_with(&bridge, |_, _| {});
    wait("a ZNP session over TCP", || rig.ready());
    assert!(matches!(
        rig.inventory(Duration::from_secs(5)),
        Terminal::Done(_)
    ));
    let devices: Vec<([u8; 8], u16)> = (1..=8u8).map(|i| ([i; 8], 0x1000 + u16::from(i))).collect();
    sim.ncp(|n| {
        for (ieee, nwk) in &devices {
            n.add_device(*ieee, *nwk, nwk % 2 == 0, Some(0));
        }
        for i in 0..13u16 {
            n.add_route(0x2000 + i, 0x1001, 0);
        }
    });
    let t = rig.admin.coordinator_tables(true);
    let n: Vec<_> = t
        .neighbors
        .unwrap()
        .iter()
        .map(|x| (x.ieee, x.nwk))
        .collect();
    assert_eq!(n, devices);
    assert_eq!(t.routes.unwrap().unwrap().len(), 13);

    let resets = sim.ncp(|n| n.resets());
    let asked = sim.ncp(|n| n.requests().len());
    bridge.outage(Duration::from_millis(300));
    wait("the reconnect", || rig.link.status().connects == 2);
    wait("the NCP checked", || {
        sim.ncp(|n| n.requests().len()) >= asked + 3
    });
    assert!(matches!(
        rig.inventory(Duration::from_secs(5)),
        Terminal::Done(_)
    ));
    assert_eq!((rig.sessions(), sim.ncp(|n| n.resets())), (1, resets));
    let st = rig.link.status();
    assert_eq!((st.state, st.warning), (LinkState::Connected, None));
    rig.coord.shutdown();
    rig.link.shutdown();
}

/// The NCP restarts while the bridge is away: its `SYS_RESET_IND` goes
/// nowhere, its endpoints and ZDO callbacks (RAM) are gone. The check
/// after the reconnect finds it, and a new session registers them again.
/// A reset while connected is seen at once.
#[test]
fn znp_ncp_resets_over_tcp_start_a_new_session() {
    let (sim, transport) = znp_sim();
    let bridge = Bridge::start(ZnpSim(transport));
    let mut rig = znp_rig_with(&bridge, |_, _| {});
    wait("a ZNP session over TCP", || rig.ready());
    bridge.outage(Duration::from_secs(1));
    wait("the drop", || {
        rig.link.status().state == LinkState::Disconnected
    });
    sim.ncp(|n| n.spontaneous_reset());
    wait("the reconnect", || rig.link.status().connects == 2);
    wait("a new session after the missed reset", || {
        rig.ready() && rig.sessions() == 2
    });
    assert!(sim.ncp(|n| n.endpoints() == [1] && n.msg_cb() && n.running()));
    assert!(matches!(
        rig.inventory(Duration::from_secs(5)),
        Terminal::Done(_)
    ));

    sim.ncp(|n| n.spontaneous_reset());
    wait("a new session after the reset", || {
        rig.ready() && rig.sessions() == 3
    });
    assert_eq!(rig.link.status().connects, 2);
    rig.coord.shutdown();
    rig.link.shutdown();
}

/// While the bridge is away another host (Zigbee2MQTT on the same
/// bridge) forms another network on the stick and registers its own
/// endpoint 1, so the coordinator is started and the hub's endpoint looks
/// kept: the network in NV is not the session's (or the session had none),
/// and a new session reports the other network (whose records the app
/// then keeps closed).
#[test]
fn znp_another_network_formed_while_away_starts_a_new_session() {
    for formed in [true, false] {
        let (sim, transport, _clock) = hub_znp::sim::Sim::new(hub_znp::sim::SimConfig {
            formed,
            ..Default::default()
        });
        sim.set_pace(Some(1));
        let bridge = Bridge::start(ZnpSim(transport));
        let rig = znp_rig_with(&bridge, |_, _| {});
        wait("a ZNP session over TCP", || rig.ready());
        let epid = |rig: &ZnpRig| match rig.coord.status().ownership {
            hub_coord::NetworkOwnership::Observed(i) => Some(i.ext_pan_id),
            _ => None,
        };
        assert_eq!(epid(&rig), formed.then_some([0xDD; 8]));
        bridge.outage(Duration::from_secs(1));
        wait("the drop", || {
            rig.link.status().state == LinkState::Disconnected
        });
        let other = hub_znp::sim::SimNetwork {
            pan_id: 0x2B2B,
            ext_pan_id: [0xEE; 8],
            channel: 20,
            channel_mask: 1 << 20,
            key: [0x77; 16],
            ..Default::default()
        };
        sim.ncp(|n| n.another_host_runs(other, 1));
        wait("the reconnect", || rig.link.status().connects == 2);
        wait("a new session on the other network", || {
            rig.ready() && rig.sessions() == 2 && epid(&rig) == Some([0xEE; 8])
        });
        let st = rig.coord.status();
        let Some(n) = st.network else {
            panic!("{st:?}")
        };
        assert_eq!((n.pan_id, n.channel), (0x2B2B, 20), "formed {formed}");
        rig.coord.shutdown();
        rig.link.shutdown();
    }
}

/// No reset line over TCP: a Z-Stack that stops answering the keepalives
/// is reset with `SYS_RESET_REQ`, and the session comes back. While the
/// bridge is away the watchdog holds instead.
#[test]
fn znp_watchdog_over_tcp_resets_in_software_and_holds_while_away() {
    let (sim, transport) = znp_sim();
    let bridge = Bridge::start(ZnpSim(transport));
    let rig = znp_rig_with(&bridge, |o, _| {
        o.watchdog = quick_watchdog(Duration::from_secs(1));
    });
    let report = || rig.admin.watchdog().unwrap_or_default();
    wait("a ZNP session over TCP", || rig.ready());
    // Longer than an SREQ's timeout (6 s): one sent as the link dropped
    // holds the worker, and its watchdog, that long.
    bridge.outage(Duration::from_secs(8));
    wait("the hold", || report().held == Some("radio link down"));
    wait("the reconnect", || rig.link.status().connects == 2);
    thread::sleep(Duration::from_secs(2));
    assert_eq!((report().resets, rig.sessions()), (0, 1), "{:?}", report());

    let resets = sim.ncp(|n| n.resets());
    let keepalive = hub_znp::Request::GetDeviceInfo.ids();
    sim.ncp(|n| n.stall(Some(keepalive)));
    wait("the watchdog's reset", || report().resets == 1);
    sim.ncp(|n| n.stall(None));
    wait("a new session after it", || {
        rig.ready() && rig.sessions() == 2
    });
    let w = report();
    assert!(!w.reset_line, "{w:?}");
    // SYS_RESET_REQ: the watchdog's, then the session's own.
    assert!(sim.ncp(|n| n.resets()) >= resets + 2);
    rig.coord.shutdown();
    rig.link.shutdown();
}

#[test]
fn znp_garbage_on_the_stream_is_reported() {
    let (_sim, transport) = znp_sim();
    let bridge = Bridge::start(ZnpSim(transport));
    let rig = znp_rig_with(&bridge, |_, _| {});
    wait("a ZNP session over TCP", || rig.ready());
    // MT frames with bad check bytes (another host's traffic cut up).
    for i in 0..30u8 {
        bridge.garbage(&[0xFE, 0x02, 0x61, 0x01, i, 0x22, 0x00]);
    }
    wait("the warning", || rig.link.status().warning.is_some());
    assert!(rig.link.status().protocol_errors >= 20);
    rig.link.shutdown();
}

fn zigate_rig(
    bridge: &Bridge,
) -> (
    hub_zigate::coord::ZigateCoordinator,
    Arc<Mutex<hub_zigate::coord::LinkReport>>,
    TcpLink,
) {
    let link = link(bridge.addr());
    let report = Arc::new(Mutex::new(hub_zigate::coord::LinkReport::default()));
    let opts = hub_zigate::coord::ZigateOptions {
        retry_min: Duration::from_millis(200),
        link: Some(report.clone()),
        remote: Some(Arc::new(link.clone())),
        ..Default::default()
    };
    let q = Arc::new(EventQueue::new(64, Box::new(|| {})));
    let (coord, _admin) = hub_zigate::coord::ZigateCoordinator::start(
        link.port(),
        hub_zigate::SystemClock::default(),
        opts,
        BackendConfig::default(),
        q,
    )
    .unwrap();
    hub_link::zigate::attach(&link, &report);
    (coord, report, link)
}

/// The ZiGate over TCP: the session starts; a drop changes nothing (the
/// radio's boot nonce is the session's); a restart while the bridge is
/// away (its restart frames went nowhere, passthrough is off again) starts
/// a new session after the reconnect, which turns passthrough on again.
#[test]
fn zigate_over_tcp_checks_the_radio_after_a_reconnect() {
    let (sim, transport, _clock) = hub_zigate::sim::Sim::new(Default::default());
    let bridge = Bridge::start(ZigateSim(transport));
    let (coord, report, link) = zigate_rig(&bridge);
    let ready = || coord.status().session == SessionState::Ready;
    let sessions = || report.lock().unwrap().sessions;
    wait("a ZiGate session over TCP", ready);
    // Nothing else is sent meanwhile (no keepalive for a minute).
    let asked = sim.ncp(|n| n.commands().len());
    bridge.outage(Duration::from_millis(300));
    wait("the reconnect", || link.status().connects == 2);
    wait("the radio checked", || {
        sim.ncp(|n| n.commands().len()) > asked
    });
    thread::sleep(Duration::from_millis(300));
    assert_eq!((sessions(), sim.ncp(|n| n.resets())), (1, 0));

    bridge.outage(Duration::from_secs(1));
    wait("the drop", || {
        link.status().state == LinkState::Disconnected
    });
    sim.ncp(|n| n.spontaneous_reset());
    wait("the reconnect", || link.status().connects == 3);
    wait("a new session after the missed restart", || {
        ready() && sessions() == 2
    });
    assert_eq!(sim.ncp(|n| n.mode()), 3);
    let st = link.status();
    assert_eq!((st.state, st.warning), (LinkState::Connected, None));
    coord.shutdown();
    link.shutdown();
}
