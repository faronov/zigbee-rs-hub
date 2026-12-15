//! The coordinator contract suite (feature `testkit`, tests only): one set
//! of scenarios every backend runs against its simulated NCP
//! (`docs/coordinator-boundary.md` §2.2, "Contract").
//!
//! A backend implements [`Harness`] over its simulator and invokes
//! [`contract_suite!`](crate::contract_suite) in a test module; every
//! scenario becomes a `#[test]`. Where a backend legitimately behaves
//! otherwise, its [`Profile`] says so and the scenario checks that
//! behaviour instead: nothing is skipped silently.
//!
//! - [`log`]: backend-neutral checks of an event log ([`log::check`]: one
//!   terminal per request, progress before it, sessions alternate);
//! - [`Rig`]: a harness with the events it collected and the requests it
//!   submitted;
//! - [`scenarios`]: the suite.

pub mod log;
pub mod scenarios;

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crate::{
    ApsDst, ApsRequest, BackendKind, CoordError, CoordEvent, Coordinator, EventQueue,
    OwnershipModel, Request, RequestId, Terminal, TxOptions,
};

/// Real-time limit of every wait of the suite.
pub const T: Duration = Duration::from_secs(30);
/// The device the scenarios send to: a mains-powered router the simulated
/// NCP delivers to.
pub const DEVICE: u16 = 0x1234;
/// The sleepy child of [`Setup::sleepy_child`]: its short address.
pub const SLEEPY_NWK: u16 = 0x2222;
/// The sleepy child of [`Setup::sleepy_child`]: its IEEE address.
pub const SLEEPY_IEEE: u64 = 0x0015_8D00_00C5_0001;

/// What the simulated NCP starts with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkSetup {
    /// A formed network the hub owns, brought up by the session.
    Owned,
    /// The NCP stores a network the hub does not own (another host's): the
    /// backend's network gate, if it has one, holds it.
    Held,
}

/// How a harness starts its backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Setup {
    /// The network on the NCP.
    pub network: NetworkSetup,
    /// One sleepy end device ([`SLEEPY_IEEE`] at [`SLEEPY_NWK`]) is a child
    /// of the NCP: frames for it, and only for it, wait in the simulated
    /// NCP's indirect queue for its poll. The NCP has two unicast slots
    /// then, so that the frame held for the child does not block the next
    /// unicast to another device.
    pub sleepy_child: bool,
    /// Device traffic goes out only once the host vouched for the session
    /// ([`Harness::open_traffic`]); only for profiles with
    /// [`Profile::traffic_gate`].
    pub traffic_gate: bool,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            network: NetworkSetup::Owned,
            sleepy_child: false,
            traffic_gate: false,
        }
    }
}

/// What a data request the NCP refuses as busy (its queue or buffers full)
/// ends with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusyRefusal {
    /// `Refused(Busy)`: the engine retries (EZSP, ZNP).
    Reported,
    /// The backend sends it again itself, in order (ZRHP): `Delivered`.
    Retried,
}

/// How a sleepy child's polls reach the engine, which releases what it
/// holds for the child when it polls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildPolls {
    /// As [`CoordEvent::ChildPoll`] (EZSP `pollHandler`, ZRHP
    /// `EVT_CHILD_POLL` negotiated).
    Reported,
    /// Never: the NCP protocol has no poll indication (Z-Stack MT). The
    /// engine releases a sleepy device's commands at its next frame
    /// instead.
    NotReported,
}

/// How a session treats a network the NCP stores that the hub does not
/// own ([`NetworkSetup::Held`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldNetwork {
    /// The backend asks its gate before it brings the stored network up
    /// (EZSP: before `networkInit`): held, the network stays down,
    /// `NetState::None`, ownership `Unknown`.
    GateBeforeInit,
    /// The backend brings a stored network up at every session start
    /// without a gate before it (ZNP: `ZDO_STARTUP_FROM_APP`): the network
    /// comes up; only device traffic is held ([`Profile::traffic_gate`])
    /// and the application keeps the records closed.
    UpTrafficGated,
    /// The host store owns the network (`OwnershipModel::HostStore`, ZRHP):
    /// the session resumes the stored network onto the NCP; there is no
    /// NCP-held network to guard.
    HostStore,
}

/// Where an APS payload larger than
/// [`Capabilities::max_asdu`](crate::Capabilities::max_asdu) is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Oversize {
    /// `submit` refuses it (EZSP, ZNP).
    AtSubmit,
    /// The NCP refuses it: `Refused` (ZRHP checks no size in `submit`).
    ByNcp,
}

/// What sets a backend apart, as the suite expects it. Every field is a
/// documented difference of the contract, not a test that is skipped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Profile {
    /// [`Capabilities::backend`](crate::Capabilities::backend).
    pub backend: BackendKind,
    /// [`Capabilities::ownership`](crate::Capabilities::ownership).
    pub ownership: OwnershipModel,
    /// Requests queued for the backend at most; `submit` refuses more with
    /// `Busy`.
    pub command_cap: usize,
    /// See [`BusyRefusal`].
    pub busy: BusyRefusal,
    /// See [`ChildPolls`].
    pub child_polls: ChildPolls,
    /// The backend takes a traffic gate from the application (`NcpNv`
    /// backends): device traffic only for the session the application
    /// verified. `false`: none (ZRHP: the driver holds requests until the
    /// host store's network is resumed).
    pub traffic_gate: bool,
    /// See [`HeldNetwork`].
    pub held_network: HeldNetwork,
    /// See [`Oversize`].
    pub oversize: Oversize,
}

/// A backend on its simulated NCP, as the suite drives it.
///
/// Hooks act on the simulated NCP. A hook its profile excludes (for
/// example [`Harness::open_traffic`] without [`Profile::traffic_gate`]) is
/// never called and may panic.
pub trait Harness: Sized {
    /// The backend's differences.
    const PROFILE: Profile;

    /// Starts the backend on a new simulated NCP. At most one acknowledged
    /// unicast to a device is on the NCP at a time (EZSP, ZNP: one APS
    /// slot, two with [`Setup::sleepy_child`]; ZRHP: one request per
    /// device anyway).
    fn start(setup: Setup) -> Self;

    /// The backend.
    fn coordinator(&mut self) -> &mut dyn Coordinator;

    /// The queue the backend's events go to.
    fn events(&self) -> &Arc<EventQueue>;

    /// APS data requests that reached the NCP (unicasts, groupcasts and
    /// broadcasts). The scenarios count them only where the NCP refuses
    /// none.
    fn aps_taken(&self) -> usize;

    /// While `on`, the NCP takes unicasts and holds their delivery
    /// outcomes back (until [`Harness::release_confirms`]).
    fn hold_confirms(&mut self, on: bool);

    /// The outcomes held back so far are reported, oldest first.
    fn release_confirms(&mut self);

    /// The NCP refuses its next `n` data requests as busy.
    fn busy(&mut self, n: u32);

    /// Unicasts to `nwk` are not delivered (no APS ACK) from now on.
    fn unreachable(&mut self, nwk: u16);

    /// `nwk` sends the hub a ZCL frame (an attribute report) now.
    fn indicate(&mut self, nwk: u16);

    /// The NCP stops answering a control request (its response never
    /// comes, the backend times it out) and returns that request.
    fn stall_control(&mut self) -> Request;

    /// The NCP answers every request again.
    fn unstall(&mut self);

    /// The NCP restarts (watchdog, power), as its stack does on its own.
    fn restart_ncp(&mut self);

    /// The sleepy child polls its parent as it does when it wakes (as
    /// often as the backend needs to report the poll): the simulated NCP's
    /// own poll handling reports the poll (where its protocol does) and
    /// sends the frames it holds for the child.
    fn child_polls(&mut self, nwk: u16);

    /// The application vouches for session `epoch`: device traffic may go
    /// out. `false`: the gate was not closed for that session.
    fn open_traffic(&mut self, epoch: u32) -> bool;

    /// The traffic gate is closed for session `epoch`.
    fn traffic_closed(&self, epoch: u32) -> bool;

    /// The NCP was asked to bring its stored network up, or did (it
    /// joined or formed it): for EZSP, `networkInit` ever reached it.
    fn network_brought_up(&self) -> bool;

    /// Stops the backend.
    fn shutdown(self);
}

/// A [`Harness`] with the events it collected and the requests it
/// submitted.
pub struct Rig<H: Harness> {
    /// The backend.
    pub h: H,
    /// Every event so far, in order.
    pub log: Vec<CoordEvent>,
    /// Every request submitted (the log must end each once).
    pub ids: Vec<RequestId>,
}

impl<H: Harness> Rig<H> {
    /// Starts the backend.
    pub fn start(setup: Setup) -> Self {
        Self {
            h: H::start(setup),
            log: Vec::new(),
            ids: Vec::new(),
        }
    }

    /// Takes the events queued now.
    pub fn drain(&mut self) {
        let log = &mut self.log;
        self.h.events().drain(usize::MAX, |e| log.push(e));
    }

    /// Collects events until `stop` holds for the log.
    pub fn until(&mut self, what: &str, stop: impl Fn(&[CoordEvent]) -> bool) {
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

    /// Waits until `pred` holds for the backend, collecting events.
    pub fn wait(&mut self, what: &str, pred: impl Fn(&H) -> bool) {
        let t = Instant::now();
        while !pred(&self.h) {
            self.drain();
            assert!(t.elapsed() < T, "{what}: {:#?}", self.log);
            thread::sleep(Duration::from_millis(2));
        }
    }

    /// Collects events for `d` (real time).
    pub fn idle(&mut self, d: Duration) {
        let t = Instant::now();
        while t.elapsed() < d {
            self.drain();
            thread::sleep(Duration::from_millis(2));
        }
        self.drain();
    }

    /// The epoch of the next `Up` after the events seen so far.
    pub fn next_up(&mut self) -> u32 {
        let from = self.log.len();
        self.until("session up", |l| {
            l[from..].iter().any(|e| log::up(e).is_some())
        });
        self.log[from..].iter().find_map(log::up).unwrap()
    }

    /// Submits `req` with the backend's default deadline; it must be
    /// taken.
    pub fn submit(&mut self, req: Request) -> RequestId {
        self.submit_with(req, None).expect("submit")
    }

    /// Submits `req`.
    pub fn submit_with(
        &mut self,
        req: Request,
        deadline: Option<Duration>,
    ) -> Result<RequestId, CoordError> {
        let id = self.h.coordinator().submit(req, deadline)?;
        self.ids.push(id);
        Ok(id)
    }

    /// The terminal of `id`, once it came.
    pub fn outcome(&mut self, id: RequestId) -> Terminal {
        self.until("terminal", |l| log::terminal(l, id).is_some());
        log::terminal(&self.log, id).unwrap().1.clone()
    }

    /// Where the terminal of `id` is in the log (it must be there).
    pub fn at(&self, id: RequestId) -> usize {
        log::terminal(&self.log, id).expect("terminal").0
    }

    /// Stops the backend; the log must satisfy the request contract.
    pub fn finish(mut self) {
        self.drain();
        log::check(&self.log, &self.ids).unwrap_or_else(|e| panic!("{e}: {:#?}", self.log));
        self.h.shutdown();
    }
}

/// A ZCL On/Off "toggle" to `dst`, an APS ACK asked for when `ack`.
pub fn aps(dst: ApsDst, ack: bool) -> Request {
    Request::Aps(ApsRequest {
        dst,
        dst_ep: 1,
        src_ep: 1,
        profile: 0x0104,
        cluster: 6,
        payload: vec![0x01, 0x07, 0x02],
        options: TxOptions {
            ack,
            extended_timeout: false,
        },
    })
}

/// An acknowledged unicast to `nwk`.
pub fn unicast(nwk: u16) -> Request {
    aps(ApsDst::Nwk(nwk), true)
}

/// An acknowledged unicast to the sleepy child, as the hub sends one to a
/// sleepy device (`extended_timeout`).
pub fn to_sleepy() -> Request {
    let Request::Aps(mut a) = unicast(SLEEPY_NWK) else {
        unreachable!()
    };
    a.options.extended_timeout = true;
    Request::Aps(a)
}

/// Generates one `#[test]` per scenario of the contract suite
/// ([`testkit::scenarios`](crate::testkit::scenarios)) for the
/// [`Harness`](crate::testkit::Harness) `$h`.
#[macro_export]
macro_rules! contract_suite {
    ($h:ty) => {
        $crate::contract_suite!(@tests $h;
            session_reports_epoch_status_and_capabilities,
            aps_outcomes_follow_the_ncp,
            a_terminal_never_overtakes_an_indication_sent_before_it,
            requests_to_a_device_end_in_submission_order,
            control_requests_are_barriers_and_queued_requests_can_be_cancelled,
            submissions_beyond_the_command_cap_are_refused_busy,
            an_ncp_restart_changes_the_epoch_and_ends_requests_on_the_ncp_unknown,
            device_traffic_waits_for_the_applications_decision,
            a_network_the_hub_does_not_own_is_not_brought_up,
            a_sleepy_childs_frame_waits_for_its_poll,
            a_full_event_queue_holds_the_backends_events_in_order,
        );
    };
    (@tests $h:ty; $($name:ident),* $(,)?) => {
        $(
            #[test]
            fn $name() {
                $crate::testkit::scenarios::$name::<$h>();
            }
        )*
    };
}
