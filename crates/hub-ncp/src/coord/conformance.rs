//! The coordinator contract suite (`hub_coord::testkit`) on the ZRHP
//! backend: the host core and the pump on the simulated zigbee-rs NCP
//! (child polls negotiated).

use std::sync::Arc;

use hub_coord::testkit::{
    BusyRefusal, ChildPolls, Harness, HeldNetwork, Oversize, Profile, SLEEPY_IEEE, Setup, T,
};
use hub_coord::{
    BackendConfig, BackendKind, Coordinator, EVENT_SLOTS, EndpointConfig, EventQueue, GpRequest,
    OwnershipModel, Request,
};
use zigbee_zrhp::codec::Bytes16;
use zigbee_zrhp::msg::data::EvtApsDataIndication;
use zigbee_zrhp::msg::ids;
use zigbee_zrhp::msg::network::{AckFramePending, EvtChildPoll};
use zigbee_zrhp::types::Ieee;

use super::pump::{COMMAND_CAP, ZrhpCoordinator};
use crate::lifecycle::{FormRequest, Hub, HubConfig};
use crate::sim::SimNcp;
use crate::store::Store;
use crate::transport::{Line, pipe};

struct Zrhp {
    hub: Hub,
    sim: SimNcp,
    coord: Option<ZrhpCoordinator>,
    q: Arc<EventQueue>,
    /// The NCP holds what it sends to the sleepy child until it polls.
    sleepy: bool,
}

impl Harness for Zrhp {
    const PROFILE: Profile = Profile {
        backend: BackendKind::Zrhp,
        ownership: OwnershipModel::HostStore,
        command_cap: COMMAND_CAP,
        busy: BusyRefusal::Retried,
        child_polls: ChildPolls::Reported,
        traffic_gate: false,
        held_network: HeldNetwork::HostStore,
        oversize: Oversize::ByNcp,
    };

    fn start(setup: Setup) -> Self {
        assert!(!setup.traffic_gate, "no traffic gate");
        let (host, ncp) = pipe::pair();
        let sim = SimNcp::start(ncp);
        sim.with(|s| s.child_polls = true);
        let (rx, tx) = host.split();
        let mut cfg = HubConfig::default();
        cfg.driver.lines = vec![Line::BR_DEFAULT];
        let hub = Hub::start(cfg, rx, tx, None, Store::volatile(), crate::tests::rng());
        assert!(hub.wait_ready(T));
        hub.form(FormRequest::default()).unwrap();
        // The zigbee-rs NCP holds a sleepy child's frames in its indirect
        // queue until the child polls: the simulator holds their confirms.
        if setup.sleepy_child {
            sim.with(|s| s.hold_confirms = true);
        }
        let q = Arc::new(EventQueue::new(EVENT_SLOTS, Box::new(|| {})));
        let backend = BackendConfig {
            endpoints: vec![EndpointConfig {
                ep: 1,
                profile: 0x0104,
                device_id: 0x0005,
                version: 1,
                in_clusters: vec![0x0000, 0x0003, 0x0006],
                out_clusters: vec![0x0003, 0x0006, 0x0019],
            }],
        };
        let coord = ZrhpCoordinator::start(hub.clone(), backend, q.clone());
        Zrhp {
            hub,
            sim,
            coord: Some(coord),
            q,
            sleepy: setup.sleepy_child,
        }
    }

    fn coordinator(&mut self) -> &mut dyn Coordinator {
        self.coord.as_mut().unwrap()
    }

    fn events(&self) -> &Arc<EventQueue> {
        &self.q
    }

    fn aps_taken(&self) -> usize {
        self.sim.with(|s| s.aps.len())
    }

    fn hold_confirms(&mut self, on: bool) {
        self.sim.with(|s| s.hold_confirms = on);
    }

    fn release_confirms(&mut self) {
        self.sim.release_confirms();
    }

    fn busy(&mut self, n: u32) {
        self.sim.with(|s| s.busy = n);
    }

    /// `APS_NO_ACK` (0xA7).
    fn unreachable(&mut self, nwk: u16) {
        self.sim.with(|s| s.undeliverable.push((nwk, 0xA7)));
    }

    fn indicate(&mut self, nwk: u16) {
        let ind = EvtApsDataIndication {
            dst_mode: 2,
            dst: 0,
            dst_ep: 1,
            src_nwk: nwk,
            src_ieee: Ieee::from_u64(0),
            src_ep: 1,
            profile: 0x0104,
            cluster: 6,
            flags: 0,
            lqi: 200,
            rssi: -50,
            last_hop_nwk: nwk,
            aps_counter: 1,
            key_source: 0,
            rx_time_ms: 0,
            asdu: Bytes16(&[0x18, 0x01, 0x0A, 0x00, 0x00, 0x10, 0x01]),
        };
        self.sim.inject_event(
            ids::EVT_APS_DATA_INDICATION,
            crate::driver::encode_body(&ind).unwrap(),
        );
    }

    /// A Green Power sink configuration: a control request that takes the
    /// submitted deadline.
    fn stall_control(&mut self) -> Request {
        self.sim.with(|s| s.stall = Some(ids::GP_SINK_CONFIG));
        Request::Gp(GpRequest::SinkConfig {
            mode: 1,
            communication_mode: 2,
            group: 0x0B84,
            exit_mode: 2,
            window_s: 180,
            security_level: 0,
            groupcast_radius: 0,
        })
    }

    fn unstall(&mut self) {
        self.sim.with(|s| s.stall = None);
    }

    fn restart_ncp(&mut self) {
        self.sim.reboot();
    }

    /// `EVT_CHILD_POLL`; the frames held for the child go out.
    fn child_polls(&mut self, nwk: u16) {
        assert!(self.sleepy);
        let ev = EvtChildPoll::new(
            nwk,
            Some(Ieee::from_u64(SLEEPY_IEEE)),
            AckFramePending::Set,
            0,
        );
        self.sim.inject_event(
            ids::EVT_CHILD_POLL,
            crate::driver::encode_body(&ev).unwrap(),
        );
        self.sim.release_confirms();
    }

    fn open_traffic(&mut self, _epoch: u32) -> bool {
        unreachable!("no traffic gate")
    }

    fn traffic_closed(&self, _epoch: u32) -> bool {
        unreachable!("no traffic gate")
    }

    fn network_brought_up(&self) -> bool {
        self.sim.with(|s| s.network_state == 2)
    }

    fn shutdown(mut self) {
        drop(self.coord.take());
        self.hub.shutdown();
        self.sim.stop();
    }
}

hub_coord::contract_suite!(Zrhp);
