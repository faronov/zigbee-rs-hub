//! The Green Power sink on the hub (`hub-gp`), for backends whose NCP has
//! none (EZSP, ZNP): between the engine, which sees the sink of a
//! zigbee-rs NCP, and the coordinator.
//!
//! A pairing is a part of its device's record
//! ([`GpPairing`](hub_devices::persist::GpPairing)): the registry loads,
//! stores and deletes both together. What a frame or a request does to it is
//! stored first; only then the rest follows ([`Runner::gp_effects`]). The
//! sink exists only while something is paired or the commissioning window is
//! open.
//!
//! It runs on the application thread, from [`Runner`]'s own frames: the
//! engine's `gp/*` requests wait for [`Runner::gp_host`] instead of running
//! under the call that made them.

use std::collections::VecDeque;
use std::time::Instant;

use hub_coord::gp::{DirectGpdf, GpSinkRecord, GpdId};
use hub_coord::{ApsIndication, CoordError, GpEvent, GpRequest, Heard, NetState, Reply, SessionState};
use hub_devices::device::Millis;
use hub_devices::transport::{Outcome, Progress, Request, RequestId, Terminal};
use hub_gp::{HostSink, Network, Out};
use log::{debug, warn};

use super::Runner;
use super::joins::new_device_refused;

/// Request IDs of the engine's `gp/*` requests; the backends count theirs
/// from 1.
const IDS: u32 = 0x8000_0000;
/// The GP group is joined or left again this long after a refusal, then
/// twice as long…
const JOIN_RETRY_MS: u64 = 5_000;
/// … up to this.
const JOIN_RETRY_MAX_MS: u64 = 300_000;

/// The radio's membership in the GP group, in one NCP session.
#[derive(Default)]
struct Join {
    epoch: Option<u32>,
    /// `None`: not known. A radio that keeps its groups may still be in
    /// that of an earlier session.
    joined: Option<bool>,
    asked: Option<(RequestId, bool)>,
    /// Not before this.
    at: u64,
    wait: u64,
}

/// The sink and what is under way for it.
pub struct GpHost {
    group: u16,
    security_level: u8,
    sink: Option<HostSink>,
    net: Option<Network>,
    /// The clock of the sink.
    t0: Instant,
    ids: u32,
    /// The engine's requests, not carried out yet.
    queue: VecDeque<(RequestId, GpRequest)>,
    /// The proxies have been told the pairings in this session.
    told: bool,
    join: Join,
}

/// What the sink takes in.
pub(super) enum GpIn<'a> {
    /// A frame for the Green Power endpoint.
    Aps(&'a ApsIndication),
    /// A GPDF the NCP's radio heard.
    Direct(&'a DirectGpdf),
    /// Its timers.
    Time,
}

impl GpHost {
    /// No pairings yet; new ones use `group`.
    pub fn new(group: u16) -> Self {
        Self {
            group,
            security_level: 0,
            sink: None,
            net: None,
            t0: Instant::now(),
            ids: 0,
            queue: VecDeque::new(),
            told: false,
            join: Join::default(),
        }
    }

    fn now(&self) -> u64 {
        self.t0.elapsed().as_millis() as u64
    }

    fn sink(&mut self) -> &mut HostSink {
        self.sink.get_or_insert_with(|| {
            let mut s = HostSink::new(self.group);
            s.set_security_level(self.security_level);
            s.set_network(self.net);
            s
        })
    }

    /// The engine's request, for [`Runner::gp_host`].
    pub fn submit(&mut self, r: GpRequest) -> RequestId {
        self.ids = (self.ids + 1) % IDS;
        let id = RequestId(IDS | self.ids);
        self.queue.push_back((id, r));
        id
    }

    /// `true`: `id` was the sink's request for its group.
    pub fn outcome(&mut self, id: RequestId, o: &Outcome) -> bool {
        let Some((_, add)) = self.join.asked.filter(|(x, _)| *x == id) else { return false };
        if let Outcome::Done(t) = o {
            self.join.asked = None;
            self.joined(add, matches!(t, Terminal::Done(_) | Terminal::Delivered));
        }
        true
    }

    fn joined(&mut self, add: bool, ok: bool) {
        // Refused to leave a group it was not known to be in: it is not.
        if ok || (!add && self.join.joined.is_none()) {
            (self.join.joined, self.join.wait) = (Some(add), 0);
            return;
        }
        let wait = self.join.wait.max(JOIN_RETRY_MS);
        self.join.at = self.now() + wait;
        self.join.wait = (wait * 2).min(JOIN_RETRY_MAX_MS);
        let what = if add { "is not in the Green Power group yet" } else { "is still in the Green Power group" };
        warn!("gp: the radio {what}: again in {} s", wait / 1000);
    }

    /// When the group membership is to be put right.
    fn join_due(&self) -> Option<u64> {
        let right = self.join.joined == Some(self.sink.is_some());
        (self.net.is_some() && self.join.asked.is_none() && !right).then_some(self.join.at)
    }

    /// The proxy of the router `nwk` learns the pairings.
    pub fn new_proxy(&mut self, nwk: u16) {
        let now = self.now();
        if let Some(s) = &mut self.sink {
            s.new_proxy(nwk, now);
        }
    }

    /// Milliseconds until there is something to do.
    pub fn due_in(&self) -> Option<u64> {
        let now = self.now();
        let sink = self.sink.as_ref().and_then(|s| s.next_due(now));
        sink.into_iter().chain(self.join_due()).min().map(|d| d.saturating_sub(now))
    }

    /// The pairing of `gpd` as it is stored.
    pub fn pairing(&self, gpd: &GpdId) -> Option<Vec<u8>> {
        self.sink.as_ref()?.part(gpd)
    }

    /// What the hub may know of the pairing of `gpd`.
    pub fn record(&self, gpd: &GpdId) -> Option<GpSinkRecord> {
        self.sink.as_ref()?.record(gpd)
    }

    /// A stored pairing. `false`: it cannot be used.
    pub fn restore(&mut self, pairing: &[u8]) -> bool {
        self.told = false;
        self.sink().load(pairing)
    }

    /// The network's records are gone.
    pub fn clear(&mut self) {
        let now = self.now();
        if let Some(s) = &mut self.sink {
            s.clear(now);
        }
    }

    /// The device `gpd` is gone from the hub.
    pub fn forget(&mut self, gpd: &GpdId) {
        if let Some(s) = &mut self.sink {
            s.forget(gpd);
        }
    }
}

impl Runner {
    /// The sink's network as it is now: it works while the network is up
    /// and the hub's records are the network's.
    #[inline(never)]
    pub(super) fn gp_network(&mut self) {
        let st = self.engine.transport.status();
        let verified = self.records.verified();
        let Some(gp) = &mut self.engine.transport.gp else { return };
        let up = verified && st.session == SessionState::Ready && st.network_state == NetState::Up;
        let caps = st.caps.as_ref().map(|c| c.gp).filter(|c| c.host_sink);
        let ieee = st.ncp.as_ref().and_then(|n| n.ieee);
        gp.net = match (st.network, caps, ieee) {
            (Some(n), Some(c), Some(ieee)) if up => {
                Some(Network { pan_id: n.pan_id, channel: n.channel, ieee, bidirectional: c.bidirectional })
            }
            _ => None,
        };
        if gp.join.epoch != st.epoch {
            gp.join = Join { epoch: st.epoch, ..Join::default() };
            gp.told = false;
        }
        let net = gp.net;
        if let Some(s) = &mut gp.sink {
            s.set_network(net);
        }
    }

    /// One input of the sink and all that follows from it. `false`: the
    /// frame is not the sink's.
    #[inline(never)]
    pub(super) fn gp_input(&mut self, input: &GpIn<'_>, heard: Heard, now: Millis) -> bool {
        if self.engine.transport.gp.is_none() {
            return false;
        }
        if let GpIn::Aps(i) = input
            && !hub_gp::is_gp(i)
        {
            let Some(answer) = hub_gp::remote_answer(i) else { return false };
            if let Some(e) = answer {
                self.gp_event(e, heard, now);
            }
            return true;
        }
        // Heard before the radio started again: nobody acts on it any more.
        if !matches!(input, GpIn::Time) && self.engine.transport.status().epoch != Some(heard.session()) {
            debug!("gp: a frame of an earlier session: dropped");
            return true;
        }
        let Some(gp) = &mut self.engine.transport.gp else { return false };
        let at = gp.now();
        let Some(sink) = &mut gp.sink else { return true };
        match input {
            GpIn::Aps(i) => sink.indication(i, at),
            GpIn::Direct(f) => sink.gpdf(f, at),
            GpIn::Time => sink.poll(at),
        }
        self.gp_effects(false, heard, now);
        true
    }

    /// What the sink's last input leads to: the pairing it made or removed
    /// is stored, then its frames go out and its events to the engine, then
    /// the frame counters are stored. `asked`: the engine asked for the
    /// removal, and drops the device itself; its record is gone already.
    /// `false`: the store did not take the change, and nothing of it has
    /// happened (but bindings that were deleted are).
    #[inline(never)]
    fn gp_effects(&mut self, asked: bool, heard: Heard, now: Millis) -> bool {
        let change = self.engine.transport.gp.as_ref().and_then(|g| g.sink.as_ref()?.change());
        let mut paired = None;
        let mut ok = true;
        if let Some(c) = change {
            let id = c.gpd_id.device_id();
            let stored = match &c.part {
                Some((p, record)) => self.gp_store_new(&id, p, record, c.payload.as_deref()),
                None if asked => Ok(()),
                None => self.gp_forget_record(&id).map_err(|e| {
                    warn!("gp: {id} is not removed: {e}");
                    hub_gp::NOT_STORED
                }),
            };
            ok = stored.is_ok();
            paired = c.part.filter(|_| ok).map(|_| id);
            if let Some(s) = self.gp_sink() {
                s.settle_change(stored);
            }
        }
        self.gp_send();
        while let Some(e) = self.gp_sink().and_then(HostSink::take_event) {
            if !(asked && matches!(e, GpEvent::Decommissioned { .. })) {
                self.gp_event(e, heard, now);
            }
        }
        // With what the engine learnt of it.
        if let Some(id) = paired {
            self.registry.store_device(&*self.records, &mut self.engine, &id);
        }
        for (gpd, part) in self.gp_sink().map(HostSink::unsaved).unwrap_or_default() {
            // Not taken: the registry writes the record again.
            if !self.registry.store_pairing(&*self.records, &gpd, &part, None) {
                self.registry.touched(&gpd.device_id(), false, now);
            }
        }
        ok
    }

    fn gp_sink(&mut self) -> Option<&mut HostSink> {
        self.engine.transport.gp.as_mut()?.sink.as_mut()
    }

    /// A pairing the sink made: stored with all that is known of the
    /// device, if the hub has room for it.
    #[inline(never)]
    fn gp_store_new(&mut self, id: &str, pairing: &[u8], record: &GpSinkRecord, payload: Option<&[u8]>) -> Result<(), u8> {
        if self.engine.device(id).is_none() {
            if self.engine.full() {
                return Err(hub_gp::NO_ROOM);
            }
            // The window was opened past the store's guard: that was
            // confirmed then.
            if let Some(e) = new_device_refused(true, &*self.records, &self.cfg) {
                warn!("gp: {id} is not paired: {}", e.message);
                return Err(hub_gp::LOW_MEMORY);
            }
        }
        let new = || self.engine.gp_first_record(record, payload);
        let stored = self.registry.store_pairing(&*self.records, &record.gpd_id, pairing, Some(&new));
        if stored { Ok(()) } else { Err(hub_gp::NOT_STORED) }
    }

    /// Deletes what is stored of a GPD: its bindings, then its record, so
    /// that no binding is left without its device. The first that cannot be
    /// deleted ends it: the device stays, without the bindings already gone.
    fn gp_forget_record(&mut self, id: &str) -> Result<(), String> {
        self.forget_gp_bindings(id)?;
        self.registry.forget(&*self.records, id)
    }

    /// The engine's requests, the sink's timers and its group.
    #[inline(never)]
    pub(super) fn gp_host(&mut self, now: Millis) {
        while let Some((id, r)) = self.engine.transport.gp.as_mut().and_then(|g| g.queue.pop_front()) {
            let t = match self.gp_request(&r, now) {
                Ok(zcl_tsn) => {
                    if zcl_tsn.is_some() {
                        self.outcome(id, Progress::Accepted { zcl_tsn }.into(), now);
                    }
                    Terminal::Done(Reply::None)
                }
                Err(e) => Terminal::Refused(e),
            };
            self.outcome(id, Outcome::Done(t), now);
        }
        let Some(gp) = &mut self.engine.transport.gp else { return };
        let at = gp.now();
        if gp.net.is_some() && !std::mem::replace(&mut gp.told, true)
            && let Some(s) = &mut gp.sink
        {
            s.tell_all(at);
        }
        if gp.sink.as_ref().and_then(|s| s.next_due(at)).is_some_and(|d| d <= at) {
            self.gp_input(&GpIn::Time, Heard::now(0), now);
        }
        self.gp_join();
    }

    /// Carries out `r`; the ZCL sequence number of a frame that will be
    /// answered.
    #[inline(never)]
    fn gp_request(&mut self, r: &GpRequest, now: Millis) -> Result<Option<u8>, CoordError> {
        let platform = self.admin.platform.clone();
        let random = |b: &mut [u8]| {
            if let Some(p) = &platform {
                p.random(b);
            }
        };
        let removed = match r {
            GpRequest::SinkRemove { gpd_id, .. } => Some(gpd_id.device_id()),
            _ => None,
        };
        // Its record first: the sink cannot fail then.
        if let Some(id) = &removed {
            self.gp_forget_record(id).map_err(|e| {
                let text = format!("the hub could not delete it ({e}): it stays paired, bindings already deleted are gone. Remove it again");
                CoordError::described(CoordError::Busy, text)
            })?;
        }
        let Some(gp) = &mut self.engine.transport.gp else { return Err(CoordError::Unsupported) };
        let at = gp.now();
        match r {
            GpRequest::SinkConfig { security_level, .. } => {
                gp.security_level = *security_level;
                if let Some(s) = &mut gp.sink {
                    s.set_security_level(*security_level);
                }
                return Ok(None);
            }
            GpRequest::RemoteSinkTableRequest { .. } => {
                gp.ids = (gp.ids + 1) % IDS;
                let tsn = gp.ids as u8;
                let ask = hub_gp::remote_request(r, tsn).ok_or(CoordError::Unsupported)?;
                self.engine.transport.submit_own(Request::Aps(ask))?;
                return Ok(Some(tsn));
            }
            r if r.is_remote() => {
                return Err(CoordError::described(
                    CoordError::Unsupported,
                    "with this radio the hub cannot change the pairings of another device: unpair the switch there",
                ));
            }
            GpRequest::SinkCommissioning { action, .. } if *action != 0 => gp.sink().request(r, &random, at)?,
            r => {
                if let Some(s) = &mut gp.sink {
                    s.request(r, &random, at)?;
                }
            }
        }
        self.gp_effects(removed.is_some(), Heard::now(0), now);
        Ok(None)
    }

    fn gp_send(&mut self) {
        while let Some(o) = self.gp_sink().and_then(HostSink::take_out) {
            let req = match o {
                Out::Aps(a) => Request::Aps(a),
                Out::Gpdf(g) => Request::Gpdf(g),
            };
            if let Err(e) = self.engine.transport.submit_own(req) {
                debug!("gp: not sent: {e}");
            }
        }
    }

    /// The radio is in the GP group while there is a sink.
    fn gp_join(&mut self) {
        let Some(gp) = &mut self.engine.transport.gp else { return };
        if gp.sink.as_ref().is_some_and(HostSink::idle) {
            gp.sink = None;
        }
        let add = gp.sink.is_some();
        if gp.join_due().is_none_or(|at| gp.now() < at) {
            return;
        }
        let req = Request::Group { endpoint: hub_gp::ENDPOINT, group: gp.group, add };
        let sent = self.engine.transport.submit_own(req);
        let Some(gp) = &mut self.engine.transport.gp else { return };
        match sent {
            Ok(id) => gp.join.asked = Some((id, add)),
            Err(_) => gp.join.at = gp.now() + JOIN_RETRY_MS,
        }
    }

    /// The process ends: every counter is stored as it is, so that no press
    /// after the start is taken for a replay.
    #[inline(never)]
    pub(super) fn gp_settle(&mut self) {
        let now = self.now();
        if let Some(s) = self.gp_sink() {
            s.settle();
            self.gp_effects(false, Heard::now(0), now);
        }
    }
}
