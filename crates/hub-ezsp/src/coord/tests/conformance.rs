//! The coordinator contract suite (`hub_coord::testkit`) on the EZSP
//! backend and its simulated EmberZNet NCP (EZSP 13), one APS unicast slot.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::Duration;

use hub_coord::testkit::{
    BusyRefusal, ChildPolls, Harness, HeldNetwork, NetworkSetup, Oversize, Profile, SLEEPY_IEEE,
    SLEEPY_NWK, Setup,
};
use hub_coord::{
    BackendConfig, BackendKind, Coordinator, EVENT_SLOTS, EventQueue, OwnershipModel, Request,
};

use super::super::{COMMAND_CAP, EzspCoordinator, traffic_closed};
use super::{OwnerGate, PACE, hub_endpoint, incoming, opts};
use crate::ash::ResetCode;
use crate::ezsp::command::id;
use crate::ezsp::types::*;
use crate::sim::{Delivery, Faults, Sim, SimConfig};

struct Ezsp {
    sim: Sim,
    coord: Option<EzspCoordinator>,
    q: Arc<EventQueue>,
    traffic: Option<Arc<AtomicU32>>,
}

impl Harness for Ezsp {
    const PROFILE: Profile = Profile {
        backend: BackendKind::Ezsp,
        ownership: OwnershipModel::NcpNv,
        command_cap: COMMAND_CAP,
        busy: BusyRefusal::Reported,
        child_polls: ChildPolls::Reported,
        traffic_gate: true,
        held_network: HeldNetwork::GateBeforeInit,
        oversize: Oversize::AtSubmit,
    };

    fn start(setup: Setup) -> Self {
        // A second unicast slot for others while the child's frame waits.
        let slots = if setup.sleepy_child { 2 } else { 1 };
        let mut cfg = SimConfig {
            ezsp_version: 13,
            config_values: vec![(ConfigId::APS_UNICAST_MESSAGE_COUNT, slots)],
            ..SimConfig::default()
        };
        if setup.sleepy_child {
            cfg.children = vec![ChildData {
                eui64: Eui64::from_u64(SLEEPY_IEEE),
                node_type: NodeType::SLEEPY_END_DEVICE,
                id: SLEEPY_NWK,
                timeout: 8,
                ..ChildData::default()
            }];
        }
        let mut o = opts();
        // The NCP image's own slots.
        o.config
            .retain(|(id, _)| *id != ConfigId::APS_UNICAST_MESSAGE_COUNT);
        // A stalled control request outlasts the scenario's checks.
        o.host.command_timeout = Duration::from_secs(10);
        if setup.network == NetworkSetup::Held {
            // Another NCP's network: held.
            o.network_gate = Some(OwnerGate::owner([0xEE; 8]));
        }
        let traffic = setup.traffic_gate.then(|| Arc::new(AtomicU32::new(0)));
        o.traffic = traffic.clone();
        let (sim, transport, clock) = Sim::new(cfg, Faults::none());
        sim.set_pace(Some(PACE));
        let q = Arc::new(EventQueue::new(EVENT_SLOTS, Box::new(|| {})));
        let backend = BackendConfig {
            endpoints: vec![hub_endpoint()],
        };
        let (coord, _) = EzspCoordinator::start(transport, clock, o, backend, q.clone()).unwrap();
        Ezsp {
            sim,
            coord: Some(coord),
            q,
            traffic,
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
        self.sim.ncp(|n| n.hold_message_sent(on));
    }

    fn release_confirms(&mut self) {
        self.sim.ncp(|n| n.release_message_sent(usize::MAX));
    }

    fn busy(&mut self, n: u32) {
        self.sim.ncp(|s| s.busy_sends(n));
    }

    /// The simulated NCP fails every unicast from now on.
    fn unreachable(&mut self, _nwk: u16) {
        self.sim
            .ncp(|n| n.config_mut().unicast_delivery = Delivery::Failed);
    }

    fn indicate(&mut self, nwk: u16) {
        self.sim.ncp(|n| {
            let cb = incoming(
                n,
                nwk,
                0x0104,
                6,
                &[0x18, 0x01, 0x0A, 0x00, 0x00, 0x10, 0x01],
            );
            n.callback(cb)
        });
    }

    fn stall_control(&mut self) -> Request {
        self.sim
            .ncp(|n| n.stall(Some(id::SET_MULTICAST_TABLE_ENTRY)));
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
        self.sim.ncp(|n| n.spontaneous_reset(ResetCode::WATCHDOG));
    }

    /// Two polls 1.5 s apart (virtual): the first releases what the NCP
    /// holds (reported at once from EZSP 11 when it does), the second is
    /// reported 2 s after it.
    fn child_polls(&mut self, nwk: u16) {
        self.sim.ncp(|n| n.child_poll(nwk));
        thread::sleep(Duration::from_millis(1500 / PACE));
        self.sim.ncp(|n| n.child_poll(nwk));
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

    /// `networkInit` ever reached the NCP, or its network is up.
    fn network_brought_up(&self) -> bool {
        self.sim
            .ncp(|n| n.network_up() || n.commands().contains(&id::NETWORK_INIT))
    }

    fn shutdown(mut self) {
        self.coord.take().unwrap().shutdown();
    }
}

hub_coord::contract_suite!(Ezsp);
