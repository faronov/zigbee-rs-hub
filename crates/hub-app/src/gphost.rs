//! The Green Power sink on the hub (`hub-gp`), for backends whose NCP has
//! none (EZSP, ZNP): between the engine, which sees the sink of a
//! zigbee-rs NCP, and the coordinator.
//!
//! It runs on the application thread, from [`Runner`](crate::app)'s own
//! frames: the engine's `gp/*` requests wait for [`CoordTransport::gp_run`]
//! instead of running under the call that made them. What the sink sends
//! goes out before its records are written, so a slow store does not hold
//! up the answer to a device in commissioning.

use std::collections::VecDeque;
use std::time::Instant;

use hub_coord::gp::{DirectGpdf, GpSinkRecord};
use hub_coord::{ApsIndication, CoordStatus, GpEvent, GpRequest, Heard, NetState, Progress, Reply, SessionState};
use hub_devices::transport::{Outcome, Request, RequestId, Terminal};
use hub_gp::mirror::Mirror;
use hub_gp::{HostSink, Network, Out};
use hub_store::kv;
use log::warn;

use crate::backend::Records;
use crate::platform::Platform;
use crate::transport::CoordTransport;

/// Request IDs of the sink; the backends count theirs from 1.
const IDS: u32 = 0x8000_0000;

/// The sink and what is under way for it.
pub struct GpHost {
    sink: HostSink,
    /// Its clock.
    t0: Instant,
    ids: u32,
    /// The engine's requests, not carried out yet.
    queue: VecDeque<(RequestId, GpRequest)>,
    /// Requests of the sink in the backend: nobody waits for their outcome.
    own: Vec<RequestId>,
    /// The NCP session whose GP groups are set.
    epoch: Option<u32>,
    /// The sink's events for the engine, and when their frame came.
    events: VecDeque<(GpEvent, Heard)>,
}

impl GpHost {
    /// A sink for the pairings of `group`.
    pub fn new(group: u16) -> Self {
        Self {
            sink: HostSink::new(group),
            t0: Instant::now(),
            ids: 0,
            queue: VecDeque::new(),
            own: Vec::new(),
            epoch: None,
            events: VecDeque::new(),
        }
    }

    fn now(&self) -> u64 {
        self.t0.elapsed().as_millis() as u64
    }

    /// The engine's request, for [`CoordTransport::gp_run`].
    pub fn submit(&mut self, r: GpRequest) -> RequestId {
        self.ids = (self.ids + 1) % IDS;
        let id = RequestId(IDS | self.ids);
        self.queue.push_back((id, r));
        id
    }

    /// `true`: `id` was the sink's own request.
    pub fn outcome(&mut self, id: RequestId, o: &Outcome) -> bool {
        let Some(at) = self.own.iter().position(|x| *x == id) else { return false };
        if let Outcome::Done(t) = o {
            self.own.swap_remove(at);
            if let Terminal::Refused(e) = t {
                warn!("gp: the coordinator refused a request of the sink: {e}");
            }
        }
        true
    }

    /// A frame for the Green Power endpoint: the sink's, not the engine's.
    pub fn indication(&mut self, i: &ApsIndication, heard: Heard) -> bool {
        if !hub_gp::is_gp(i) || i.src_ep != zigbee_gp::GP_ENDPOINT {
            return false;
        }
        let now = self.now();
        self.sink.indication(i, now);
        self.collect(heard);
        true
    }

    /// A GPDF the NCP's radio heard.
    pub fn gpdf(&mut self, f: &DirectGpdf, heard: Heard) {
        let now = self.now();
        self.sink.gpdf(f, now);
        self.collect(heard);
    }

    fn collect(&mut self, heard: Heard) {
        while let Some(e) = self.sink.take_event() {
            self.events.push_back((e, heard));
        }
    }

    /// The sink's next event for the engine, and when its frame came.
    pub fn event(&mut self) -> Option<(GpEvent, Heard)> {
        self.collect(Heard::now());
        self.events.pop_front()
    }

    /// The proxy of the router `nwk` learns the pairings.
    pub fn new_proxy(&mut self, nwk: u16) {
        let now = self.now();
        self.sink.new_proxy(nwk, now);
    }

    /// Milliseconds until the sink has something to do on its own.
    pub fn due_in(&self) -> Option<u64> {
        let now = self.now();
        self.sink.next_due(now).map(|d| d.saturating_sub(now))
    }

    /// Whether the sink has `gpd` (`None`: it does not work yet).
    pub fn paired(&self, gpd: &hub_coord::gp::GpdId) -> Option<bool> {
        self.sink.attached().then(|| self.sink.has(gpd))
    }
}

/// The pairings of a zigbee-rs NCP's own sink, kept in the hub's store.
#[derive(Default)]
pub struct GpNcp {
    mirror: Mirror,
    /// The NCP session whose table was asked for.
    asked: Option<u32>,
}

impl GpNcp {
    /// The NCP whose table is to be read in this session.
    pub fn due(&self, st: &CoordStatus, verified: bool) -> Option<u64> {
        let up = st.session == SessionState::Ready && st.network_state == NetState::Up && verified;
        let sink = st.caps.as_ref().is_some_and(|c| c.gp.sink && !c.gp.host_sink);
        st.ncp.as_ref().and_then(|n| n.ieee).map(u64::from_le_bytes).filter(|_| up && sink && self.asked != st.epoch)
    }

    /// It is being read (`false`: try again).
    pub fn asked(&mut self, epoch: Option<u32>, started: bool) {
        self.asked = epoch.filter(|_| started);
    }

    /// The NCP's sink reported `e`.
    pub fn event(&mut self, e: &GpEvent) {
        self.mirror.event(e);
    }

    /// The table of the NCP `ieee`.
    pub fn table(&mut self, records: &dyn Records, ieee: u64, table: &[GpSinkRecord]) {
        kv::with(records, |kv| self.mirror.table(kv, ieee, table));
        self.save(records);
    }

    /// Writes what changed.
    pub fn save(&mut self, records: &dyn Records) {
        if self.mirror.dirty()
            && let Err(e) = kv::with(records, |kv| self.mirror.save(kv))
        {
            warn!("gp: the pairings of the radio's sink are not stored yet: {e}");
        }
    }

    /// Whether the NCP's sink has `gpd` (`None`: its table was not read yet).
    pub fn paired(&self, gpd: &hub_coord::gp::GpdId) -> Option<bool> {
        self.mirror.has(gpd)
    }
}

impl CoordTransport {
    /// The sink's network and records as they are now: it works while the
    /// network is up and the records are its.
    /// `true`: it has just read its pairings.
    #[inline(never)]
    pub fn gp_session(&mut self) -> bool {
        let st = self.status();
        let (Some(gp), Some(records)) = (&mut self.gp, &self.records) else { return false };
        let worked = gp.sink.attached();
        let up = st.session == SessionState::Ready && st.network_state == NetState::Up;
        let gp_caps = st.caps.as_ref().map(|c| c.gp).filter(|c| c.host_sink);
        let ieee = st.ncp.as_ref().and_then(|n| n.ieee);
        let net = match (st.network, gp_caps, ieee) {
            (Some(n), Some(c), Some(ieee)) if up => {
                Some(Network { pan_id: n.pan_id, channel: n.channel, ieee, bidirectional: c.bidirectional })
            }
            _ => None,
        };
        gp.sink.set_network(net);
        let theirs = !records.verified() && !records.deciding();
        if gp.sink.attached() && theirs {
            gp.sink.detach();
        }
        if net.is_none() {
            return false;
        }
        if !gp.sink.attached() && records.verified() {
            if !kv::with(&**records, |kv| gp.sink.attach(kv)) {
                return false;
            }
        } else if gp.epoch != st.epoch {
            gp.sink.join_groups();
        }
        gp.epoch = st.epoch;
        !worked && gp.sink.attached()
    }

    /// Carries out the engine's requests, runs the sink's timers, sends
    /// what it wants sent and then writes its records.
    #[inline(never)]
    pub fn gp_run(&mut self, platform: Option<&dyn Platform>) {
        let Some(records) = self.records.clone() else { return };
        while let Some(gp) = &mut self.gp
            && let Some((id, r)) = gp.queue.pop_front()
        {
            let now = gp.now();
            let random = |b: &mut [u8]| {
                if let Some(p) = platform {
                    p.random(b)
                }
            };
            let result = kv::with(&*records, |kv| gp.sink.request(&r, kv, Some(&random), now));
            let t = match result {
                Ok(zcl_tsn) => {
                    if zcl_tsn.is_some() {
                        self.control.push_back((id, Outcome::Progress(Progress::Accepted { zcl_tsn })));
                    }
                    Terminal::Done(Reply::None)
                }
                Err(e) => Terminal::Refused(e),
            };
            self.control.push_back((id, Outcome::Done(t)));
            self.gp_send();
        }
        let Some(gp) = &mut self.gp else { return };
        let now = gp.now();
        if gp.sink.next_due(now).is_some_and(|d| d <= now) {
            gp.sink.poll(now);
        }
        self.gp_send();
        self.gp_save(&*records);
    }

    fn gp_send(&mut self) {
        let Some(gp) = &mut self.gp else { return };
        while let Some(o) = gp.sink.take_out() {
            let req = match o {
                Out::Aps(a) => Request::Aps(a),
                Out::Gpdf(g) => Request::Gpdf(g),
                Out::Group { group, add } => Request::Group { endpoint: zigbee_gp::GP_ENDPOINT, group, add },
            };
            match self.coord.submit(req, None) {
                Ok(id) => gp.own.push(id),
                Err(e) => warn!("gp: not sent: {e}"),
            }
        }
    }

    /// The hub stops: the sink's counters are stored exactly.
    #[inline(never)]
    pub fn gp_settle(&mut self) {
        if let (Some(gp), Some(records)) = (&mut self.gp, self.records.clone()) {
            gp.sink.settle();
            self.gp_save(&*records);
        }
    }

    #[inline(never)]
    fn gp_save(&mut self, records: &dyn Records) {
        let Some(gp) = &mut self.gp else { return };
        if gp.sink.dirty()
            && let Err(e) = kv::with(records, |kv| gp.sink.save(kv))
        {
            warn!("gp: the pairings are not stored yet: {e}");
        }
    }

    /// Whether the engine's request is the hub's own sink's.
    pub(crate) fn gp_takes(&self, req: &Request) -> bool {
        matches!(req, Request::Gp(_)) && self.gp.is_some() && self.status().caps.is_some_and(|c| c.gp.host_sink)
    }
}
