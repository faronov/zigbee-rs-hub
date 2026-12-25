//! The NCP's part of the hub's Green Power sink: the endpoint, the GPDFs
//! its radio hears and those it sends.

use hub_coord::GpRequest;
use hub_coord::gp::{DirectGpdf, GpdId, GpdfSend};

use super::*;
use crate::ezsp::gp::{GpAddress, GpepIncoming};

const GPD: GpdId = GpdId::SrcId(0x0061_7C5E);

fn gp_endpoint() -> EndpointConfig {
    EndpointConfig {
        ep: 242,
        profile: 0xA1E0,
        device_id: 0x0062,
        version: 0,
        in_clusters: vec![0x0021],
        out_clusters: vec![0x0021],
    }
}

fn rig(version: u8) -> Rig {
    let endpoints = vec![hub_endpoint(), gp_endpoint()];
    let mut rig = Rig::with_endpoints(sim(version), opts(), Faults::none(), EVENT_SLOTS, endpoints);
    rig.next_up();
    rig
}

/// A press at level 3, which the NCP cannot open.
fn heard() -> GpepIncoming {
    GpepIncoming {
        status: 0x7F,
        link: 0xE4,
        sequence: 0x2A,
        address: GpAddress::SrcId(0x0061_7C5E),
        security_level: 3,
        key_type: 1,
        auto_commissioning: false,
        rx_after_tx: true,
        frame_counter: 0x0102_032A,
        command_id: 0x9C,
        mic: 0xAD64_3015,
        proxy_index: 0xFF,
        payload: vec![0x51],
    }
}

fn gpdfs(log: &[CoordEvent]) -> Vec<DirectGpdf> {
    let gpdf = |e: &CoordEvent| match e {
        CoordEvent::Gpdf(g, _) => Some((**g).clone()),
        _ => None,
    };
    log.iter().filter_map(gpdf).collect()
}

fn inject(rig: &Rig, f: &GpepIncoming) {
    rig.inject(|_| Callback::Unknown {
        frame_id: id::GPEP_INCOMING_MESSAGE_HANDLER,
        params: f.encode(),
    });
}

#[test]
fn a_gpdf_the_radio_hears_reaches_the_hubs_sink() {
    for version in [8, 13, 19] {
        let mut rig = rig(version);
        let caps = rig.coord().status().caps.clone().unwrap();
        assert!(caps.gp.sink && caps.gp.host_sink && caps.gp.direct && caps.gp.bidirectional);
        // Registered before the network is up, as EmberZNet requires.
        let c = rig.sim.ncp(|n| n.commands().to_vec());
        assert!(last_index_of(&c, id::ADD_ENDPOINT) < index_of(&c, id::NETWORK_INIT));
        assert_eq!(rig.sim.ncp(|n| n.endpoints()[1].endpoint), 242);

        inject(&rig, &heard());
        rig.until("the GPDF", |l| !gpdfs(l).is_empty());
        let want = DirectGpdf {
            gpd_id: GPD,
            mac_seq: 0x2A,
            security_level: 3,
            individual_key: true,
            auto_commissioning: false,
            rx_after_tx: true,
            frame_counter: 0x0102_032A,
            command_id: 0x9C,
            payload: vec![0x51],
            mic: [0x15, 0x30, 0x64, 0xAD],
            opened: false,
            link: 0xE4,
            lqi: 255,
        };
        assert_eq!(gpdfs(&rig.log), [want]);
        // One the NCP verified with a table entry another host left there.
        inject(
            &rig,
            &GpepIncoming {
                status: 0,
                ..heard()
            },
        );
        rig.until("the opened GPDF", |l| gpdfs(l).len() == 2);
        assert!(gpdfs(&rig.log)[1].opened);
        rig.finish();
    }
}

#[test]
fn a_gpdf_waits_in_the_ncp_for_the_receive_window() {
    let mut rig = rig(13);
    let queued = |rig: &Rig| rig.sim.ncp(|n| n.gp_queue().cloned());
    let later = || Some(Instant::now() + Duration::from_secs(30));
    let send = |command_id, until| {
        Request::Gpdf(GpdfSend {
            gpd_id: GPD,
            command_id,
            payload: vec![0x12],
            until,
        })
    };
    // The second replaces the first, also another GPD's; EmberZNet has room
    // for one.
    let other = Request::Gpdf(GpdfSend {
        gpd_id: hub_coord::gp::GpdId::SrcId(0x0061_7C5F),
        command_id: 0xF0,
        payload: vec![],
        until: later(),
    });
    let id = rig.submit(other);
    assert_eq!(rig.outcome(id), Terminal::Done(Reply::None));
    for command_id in [0xF0, 0xF3] {
        let id = rig.submit(send(command_id, later()));
        assert_eq!(rig.outcome(id), Terminal::Done(Reply::None));
        let q = queued(&rig).unwrap();
        assert_eq!(
            (q.address, q.command_id),
            (GpAddress::SrcId(0x0061_7C5E), command_id)
        );
    }
    // One that comes too late replaces it by nothing; taken back, and once
    // more with nothing there.
    for until in [Some(Instant::now()), None, None] {
        let id = rig.submit(send(0xF0, until));
        assert_eq!(rig.outcome(id), Terminal::Done(Reply::None));
        assert_eq!(queued(&rig), None);
    }
    rig.finish();
}

#[test]
fn without_a_sink_on_the_hub_green_power_is_not_offered() {
    let mut rig = Rig::new(sim(13));
    rig.next_up();
    let caps = rig.coord().status().caps.clone().unwrap();
    assert_eq!(caps.gp, hub_coord::GpSupport::default());
    // The NCP has no sink for the engine's requests either way.
    let gp = Request::Gp(GpRequest::SinkCommissioning {
        action: 1,
        flags: 0,
        window_s: 180,
    });
    let e = rig.coord().submit(gp, None).unwrap_err();
    assert_eq!(*e.meaning(), CoordError::Unsupported);
    assert!(rig.admin.firmware().is_none());
    // A GPDF is counted, nothing more.
    inject(&rig, &heard());
    let id = rig.submit(unicast(0x1234));
    rig.outcome(id);
    let d = rig.admin.diagnostics(0xFF, false);
    let counted = d
        .host_link
        .iter()
        .find(|c| c.name == Some("gp_frames_ignored"));
    assert_eq!(counted.map(|c| c.value), Some(1));
    assert!(gpdfs(&rig.log).is_empty());
    rig.finish();
}

/// A command for a button press goes out in the session the press came in,
/// while it is fresh, or not at all.
#[test]
fn an_old_press_is_not_sent() {
    let (before, now) = (hub_coord::Heard::now(0), hub_coord::Heard::now(1));
    let mut rig = Rig::new(sim(13));
    rig.next_up();
    let mut press = |heard| {
        let mut r = unicast(0x1234);
        if let Request::Aps(a) = &mut r {
            a.options.heard = Some(heard);
        }
        let id = rig.submit(r);
        rig.outcome(id)
    };
    assert!(matches!(press(before), Terminal::Refused(_)));
    let t = press(now);
    assert!(!matches!(t, Terminal::Refused(_)), "{t:?}");
    rig.finish();
}
