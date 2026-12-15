//! The coordinator contract suite (`hub_coord::testkit`) on the ZNP
//! backend and its simulated Z-Stack 3.x.0, one unicast in flight.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use hub_coord::testkit::{
    BusyRefusal, ChildPolls, Harness, HeldNetwork, NetworkSetup, Oversize, Profile, SLEEPY_IEEE,
    SLEEPY_NWK, Setup,
};
use hub_coord::{
    BackendConfig, BackendKind, Coordinator, EVENT_SLOTS, EventQueue, OwnershipModel, Request,
};

use super::super::{COMMAND_CAP, ZnpCoordinator, ZnpOptions, traffic_closed};
use super::{PACE, hub_endpoint, opts};
use crate::command::id;
use crate::frame::subsystem;
use crate::sim::{Sim, SimConfig, SimNetwork};

struct Znp {
    sim: Sim,
    coord: Option<ZnpCoordinator>,
    q: Arc<EventQueue>,
    traffic: Option<Arc<AtomicU32>>,
    /// The NCP holds what it sends to the sleepy child until it polls.
    sleepy: bool,
}

impl Harness for Znp {
    const PROFILE: Profile = Profile {
        backend: BackendKind::Znp,
        ownership: OwnershipModel::NcpNv,
        command_cap: COMMAND_CAP,
        busy: BusyRefusal::Reported,
        child_polls: ChildPolls::NotReported,
        traffic_gate: true,
        held_network: HeldNetwork::UpTrafficGated,
        oversize: Oversize::AtSubmit,
    };

    fn start(setup: Setup) -> Self {
        let mut cfg = SimConfig::default();
        if setup.network == NetworkSetup::Held {
            // Another host's network.
            cfg.network = SimNetwork {
                ext_pan_id: [0xAB; 8],
                ..SimNetwork::default()
            };
        }
        if setup.sleepy_child {
            cfg.devices = vec![(SLEEPY_IEEE.to_le_bytes(), SLEEPY_NWK, true)];
        }
        let traffic = setup.traffic_gate.then(|| Arc::new(AtomicU32::new(0)));
        let o = ZnpOptions {
            max_in_flight: 1,
            traffic: traffic.clone(),
            ..opts()
        };
        let (sim, transport, clock) = Sim::new(cfg);
        sim.set_pace(Some(PACE));
        // Z-Stack holds a sleepy child's frames in its indirect queue until
        // the child polls: the simulator holds their confirms instead.
        if setup.sleepy_child {
            sim.ncp(|n| n.hold_confirms(true));
        }
        let q = Arc::new(EventQueue::new(EVENT_SLOTS, Box::new(|| {})));
        let backend = BackendConfig {
            endpoints: vec![hub_endpoint()],
        };
        let (coord, _) = ZnpCoordinator::start(transport, clock, o, backend, q.clone()).unwrap();
        Znp {
            sim,
            coord: Some(coord),
            q,
            traffic,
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
        self.sim.ncp(|n| n.sent().len())
    }

    fn hold_confirms(&mut self, on: bool) {
        self.sim.ncp(|n| n.hold_confirms(on));
    }

    fn release_confirms(&mut self) {
        self.sim.ncp(|n| n.release_confirms());
    }

    fn busy(&mut self, n: u32) {
        self.sim.ncp(|s| s.busy_sends(n));
    }

    fn unreachable(&mut self, nwk: u16) {
        self.sim.ncp(|n| n.set_unreachable(nwk, true));
    }

    fn indicate(&mut self, nwk: u16) {
        let report = [0x18, 0x01, 0x0A, 0x00, 0x00, 0x10, 0x01];
        self.sim
            .ncp(|n| n.incoming(nwk, 1, 1, 0x0104, 6, None, &report, 200));
    }

    fn stall_control(&mut self) -> Request {
        self.sim
            .ncp(|n| n.stall(Some((subsystem::ZDO, id::ZDO_EXT_ADD_GROUP))));
        Request::Group {
            endpoint: 1,
            group: 0x1001,
            add: true,
        }
    }

    fn unstall(&mut self) {
        self.sim.ncp(|n| n.stall(None));
    }

    fn restart_ncp(&mut self) {
        self.sim.ncp(|n| n.spontaneous_reset());
    }

    /// Z-Stack reports no polls: the frames held for the child go out.
    fn child_polls(&mut self, _nwk: u16) {
        assert!(self.sleepy);
        self.sim.ncp(|n| n.release_confirms());
    }

    fn open_traffic(&mut self, epoch: u32) -> bool {
        let closed = traffic_closed(epoch);
        self.traffic
            .as_ref()
            .unwrap()
            .compare_exchange(closed, closed | 1, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    fn traffic_closed(&self, epoch: u32) -> bool {
        self.traffic.as_ref().unwrap().load(Ordering::SeqCst) == traffic_closed(epoch)
    }

    fn network_brought_up(&self) -> bool {
        self.sim.ncp(|n| n.running())
    }

    fn shutdown(mut self) {
        self.coord.take().unwrap().shutdown();
    }
}

hub_coord::contract_suite!(Znp);
