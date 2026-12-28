//! The engine's [`ZigbeeTransport`] on a coordinator backend
//! ([`Coordinator`]).
//!
//! Requests get a [`RequestId`] from the backend at once, which never
//! waits. Their outcomes come back as [`CoordEvent`](hub_coord::CoordEvent)s
//! the app hands to [`CoordTransport::outcome`]:
//!
//! - APS outcomes are counted ([`ApsCounters`], [`count`]) and kept for the
//!   1 s tick ([`CoordTransport::take_done`]), where the engine fails a
//!   command at once on a delivery failure instead of after its response
//!   timeout.
//! - Outcomes of control requests (GP, group membership, removal, permit
//!   join) are passed on as soon as the app has them
//!   ([`CoordTransport::take_control`]).
//! - The app's own requests (the device inventory) come back to the app.
//! - The confirmed outcome of each acknowledged unicast is kept by its
//!   destination for the link health ([`CoordTransport::take_deliveries`]).
//! - Device traffic is refused while the [`Records`] do not vouch for the
//!   NCP's network (`NcpNv` backends: until the NCP's network of the
//!   session matches the ownership tag, design §2.7). While they wait for
//!   a new session's ownership report ([`Records::deciding`]: a few
//!   seconds after the start or an NCP restart), the engine's requests
//!   wait in the backend instead; those still waiting when the records
//!   decide against them, or do not decide in time, end here
//!   ([`CoordTransport::expire_waiting`]).

use std::collections::VecDeque;
use std::sync::Arc;

use hub_coord::{ApsDst, BackendKind, CoordStatus, Coordinator, NetState, NetworkAdmin, RegistryState, StackReport};
#[cfg(feature = "zrhp")]
use hub_coord::NcpFault;
use hub_devices::hub::ApiError;
use hub_devices::transport::{CoordError, Outcome, Request, RequestId, Terminal, ZigbeeTransport};

use crate::backend::Records;

/// Outcome counters of APS requests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ApsCounters {
    /// Accepted by the NCP.
    pub accepted: u64,
    /// Refused with `BUSY`.
    pub busy: u64,
    /// Refused otherwise, or lost in a reset.
    pub failed: u64,
    /// Confirmed delivered (APS ACK for acknowledged unicasts).
    pub delivered: u64,
    /// Confirmed not delivered (no APS ACK, no route, …).
    pub not_delivered: u64,
    /// Accepted, but no confirm in time.
    pub unconfirmed: u64,
}

/// Counts the outcome of an APS request (design §4):
///
/// | Outcome | Counters |
/// |---|---|
/// | `Delivered` | accepted, delivered |
/// | `NotDelivered` | accepted, not_delivered |
/// | `Sent` | accepted |
/// | `Refused(Busy)` | busy |
/// | `Refused(_)` | failed |
/// | `Unknown(Timeout)` | accepted, unconfirmed |
/// | `Unknown(_)` | failed |
/// | `Cancelled` | — |
pub fn count(c: &mut ApsCounters, t: &Terminal) {
    match t {
        Terminal::Delivered => {
            c.accepted += 1;
            c.delivered += 1;
        }
        Terminal::NotDelivered(_) => {
            c.accepted += 1;
            c.not_delivered += 1;
        }
        Terminal::Sent => c.accepted += 1,
        Terminal::Refused(CoordError::Busy) => c.busy += 1,
        Terminal::Refused(_) => c.failed += 1,
        Terminal::Unknown(CoordError::Timeout) => {
            c.accepted += 1;
            c.unconfirmed += 1;
        }
        Terminal::Unknown(_) => c.failed += 1,
        Terminal::Cancelled | Terminal::Done(_) => {}
    }
}

/// Delivery outcomes kept between two looks (the app looks every second).
pub const MAX_DELIVERIES: usize = 64;

/// Removes `id` from `ids`; `false` when it was not there.
fn not_verified() -> CoordError {
    CoordError::described(CoordError::LinkDown, "the NCP's network is not verified as this hub's (network/info.registry)")
}

fn take(ids: &mut Vec<RequestId>, id: RequestId) -> bool {
    let i = ids.iter().position(|x| *x == id);
    i.map(|i| ids.swap_remove(i)).is_some()
}

/// The transport.
pub struct CoordTransport {
    coord: Box<dyn Coordinator>,
    admin: Arc<dyn NetworkAdmin>,
    /// IEEE → NWK of known devices (the address a removal names).
    pub nwk: hub_vecmap::VecMap<u64, u16>,
    /// The engine's APS requests in flight (`Vec`s: far less code than
    /// B-tree sets on the hub).
    aps: Vec<RequestId>,
    /// The destinations of the acknowledged unicasts among them.
    dsts: Vec<(RequestId, ApsDst)>,
    /// Their confirmed outcomes since the last look: delivered or not.
    deliveries: Vec<(ApsDst, bool)>,
    /// The engine's control requests in flight.
    controls: Vec<RequestId>,
    /// The app's own requests in flight.
    own: Vec<RequestId>,
    /// Control requests the engine submitted so far.
    submitted: u64,
    /// Outcomes of finished APS requests, for the tick.
    done: Vec<(RequestId, Terminal)>,
    /// Outcomes of control requests, for the app as soon as it is back.
    control: VecDeque<(RequestId, Outcome)>,
    /// APS outcome counters.
    pub counters: ApsCounters,
    /// The hub's records: whose they are (`network/info.registry`), and
    /// whether device traffic may go to the NCP.
    pub records: Option<Arc<dyn Records>>,
    /// The app's `boot_id` ([`crate::admin::network_token`]).
    pub boot_id: u32,
    /// The remote radio's link (`network/info.radio`).
    #[cfg(feature = "remote-radio")]
    pub remote: Option<hub_link::TcpLink>,
    /// Engine requests submitted while the records were deciding.
    waiting: Vec<RequestId>,
    /// Ended by [`Self::expire_waiting`]: the backend's outcome is dropped.
    ended: Vec<RequestId>,
    /// The hub's own Green Power sink ([`crate::app::gp`]).
    #[cfg(feature = "host-gp")]
    pub gp: Option<crate::app::gp::GpHost>,
}

impl CoordTransport {
    /// A transport on `coord`; `admin` tells the TX power the operator set.
    pub fn new(coord: Box<dyn Coordinator>, admin: Arc<dyn NetworkAdmin>) -> Self {
        Self {
            coord,
            admin,
            nwk: hub_vecmap::VecMap::new(),
            aps: Vec::new(),
            dsts: Vec::new(),
            deliveries: Vec::new(),
            controls: Vec::new(),
            own: Vec::new(),
            submitted: 0,
            done: Vec::new(),
            control: VecDeque::new(),
            counters: ApsCounters::default(),
            records: None,
            boot_id: 0,
            #[cfg(feature = "remote-radio")]
            remote: None,
            waiting: Vec::new(),
            ended: Vec::new(),
            #[cfg(feature = "host-gp")]
            gp: None,
        }
    }

    /// The backend's status snapshot.
    pub fn status(&self) -> CoordStatus {
        self.coord.status()
    }

    /// Permit-join seconds left.
    pub fn permit_join_s(&self) -> u32 {
        self.coord.permit_join_s()
    }

    /// Device traffic is refused while the NCP's network is not the
    /// records'; `Ok(true)`: it waits for their decision.
    fn held(&self) -> Result<bool, CoordError> {
        match &self.records {
            Some(r) if !r.verified() => r.deciding().then_some(true).ok_or_else(not_verified),
            _ => Ok(false),
        }
    }

    /// Ends the engine's requests still waiting for the records' decision
    /// when they decided against them or did not decide in time: cancelled
    /// in the backend, refused for the engine. Once a second.
    pub fn expire_waiting(&mut self) {
        if self.waiting.is_empty() {
            return;
        }
        match &self.records {
            Some(r) if !r.verified() && !r.deciding() => {}
            Some(r) if !r.verified() => return,
            _ => return self.waiting.clear(),
        }
        for id in std::mem::take(&mut self.waiting) {
            self.coord.cancel(id);
            self.ended.push(id);
            let t = Terminal::Refused(not_verified());
            if take(&mut self.aps, id) {
                count(&mut self.counters, &t);
                self.delivered(id, &t);
                self.done.push((id, t));
            } else if take(&mut self.controls, id) {
                self.control.push_back((id, Outcome::Done(t)));
            }
        }
    }

    /// A request of the app itself, not the engine's: its outcome comes
    /// back from [`Self::outcome`]. Only once the records are verified,
    /// except the coordinator's manufacturer code.
    pub fn submit_own(&mut self, req: Request) -> Result<RequestId, CoordError> {
        // The coordinator's own node descriptor is no device traffic.
        if !matches!(req, Request::ManufacturerCode { .. }) && self.held()? {
            return Err(not_verified());
        }
        let id = self.coord.submit(req, None)?;
        self.own.push(id);
        Ok(id)
    }

    /// An outcome from the backend: kept for the engine, or returned when
    /// the request is the app's own.
    pub fn outcome(&mut self, id: RequestId, o: Outcome) -> Option<Outcome> {
        let done = matches!(o, Outcome::Done(_));
        if done {
            take(&mut self.waiting, id);
        }
        if self.ended.contains(&id) {
            if done {
                take(&mut self.ended, id);
            }
            return None;
        }
        if self.own.contains(&id) {
            if done {
                take(&mut self.own, id);
            }
            #[cfg(feature = "host-gp")]
            if self.gp.as_mut().is_some_and(|gp| gp.outcome(id, &o)) {
                return None;
            }
            return Some(o);
        }
        match o {
            Outcome::Done(t) if take(&mut self.aps, id) => {
                count(&mut self.counters, &t);
                self.delivered(id, &t);
                self.done.push((id, t));
            }
            o => {
                if done {
                    take(&mut self.controls, id);
                }
                self.control.push_back((id, o));
            }
        }
        None
    }

    /// Control requests of the engine wait for their outcome.
    pub fn controls_open(&self) -> bool {
        !self.controls.is_empty()
    }

    /// How many control requests the engine has submitted.
    pub fn controls_submitted(&self) -> u64 {
        self.submitted
    }

    /// Outcomes of the APS requests finished since the last call, in the
    /// order they finished.
    pub fn take_done(&mut self) -> Vec<(RequestId, Terminal)> {
        std::mem::take(&mut self.done)
    }

    /// The confirmed outcomes of acknowledged unicasts since the last
    /// call, by destination: `true` delivered, `false` not (no APS ACK, no
    /// route). Refusals, timeouts and broadcasts are not the link's.
    pub fn take_deliveries(&mut self) -> Vec<(ApsDst, bool)> {
        std::mem::take(&mut self.deliveries)
    }

    /// APS requests of the engine in flight.
    pub fn aps_in_flight(&self) -> usize {
        self.aps.len()
    }

    /// Keeps the outcome of `id` if it was an acknowledged unicast (at most
    /// [`MAX_DELIVERIES`] between two looks).
    fn delivered(&mut self, id: RequestId, t: &Terminal) {
        let Some(i) = self.dsts.iter().position(|(x, _)| *x == id) else { return };
        let (_, dst) = self.dsts.swap_remove(i);
        let ok = match t {
            Terminal::Delivered => true,
            Terminal::NotDelivered(_) => false,
            _ => return,
        };
        if self.deliveries.len() < MAX_DELIVERIES {
            self.deliveries.push((dst, ok));
        }
    }

    /// The next outcome of a control request.
    pub fn take_control(&mut self) -> Option<(RequestId, Outcome)> {
        self.control.pop_front()
    }
}

impl ZigbeeTransport for CoordTransport {
    // The app ends them after each input (`app::settle`), not under the
    // engine's call that sent them: a refused request's follow-ups (the
    // next configure op, a resolution and its catalog lookup, a configure)
    // are not on the app thread's stack on top of that call's, which may
    // be an automation's API request under the tick.
    const DEFER_REFUSALS: bool = true;

    fn in_flight(&self, id: RequestId) -> bool {
        self.aps.contains(&id)
    }

    fn submit(&mut self, req: Request) -> Result<RequestId, CoordError> {
        let req = match req {
            // The app reads the NCP's devices itself (`import_ncp_devices`).
            Request::DeviceInventory => return Err(CoordError::Unsupported),
            // The NCP removes by the address the transport knows, as before.
            Request::RemoveDevice { ieee, .. } => Request::RemoveDevice { ieee, nwk: self.nwk.get(&ieee).copied() },
            req => req,
        };
        let wait = self.held()?;
        #[cfg(feature = "host-gp")]
        if let (Request::Gp(r), Some(gp)) = (&req, &mut self.gp) {
            let id = gp.submit(r.clone());
            self.controls.push(id);
            self.submitted += 1;
            return Ok(id);
        }
        let aps = matches!(req, Request::Aps(_));
        let unicast = match &req {
            Request::Aps(a) if a.options.ack && !matches!(a.dst, ApsDst::Group(_)) => Some(a.dst),
            _ => None,
        };
        let id = self.coord.submit(req, None)?;
        if wait {
            self.waiting.push(id);
        }
        if aps {
            self.aps.push(id);
            if let Some(d) = unicast {
                self.dsts.push((id, d));
            }
        } else {
            self.controls.push(id);
            self.submitted += 1;
        }
        Ok(id)
    }

    #[cfg(feature = "host-gp")]
    fn gp_pairing(&self, gpd: &hub_coord::gp::GpdId) -> Option<Option<Vec<u8>>> {
        self.gp.as_ref().map(|g| g.pairing(gpd))
    }

    #[cfg(feature = "host-gp")]
    fn gp_record(&self, gpd: &hub_coord::gp::GpdId) -> Option<hub_coord::gp::GpSinkRecord> {
        self.gp.as_ref()?.record(gpd)
    }

    #[cfg(feature = "host-gp")]
    fn gp_clear(&mut self) {
        if let Some(g) = &mut self.gp {
            g.clear();
        }
    }

    #[cfg(feature = "host-gp")]
    fn gp_restore(&mut self, pairing: &[u8]) -> bool {
        self.gp.as_mut().is_none_or(|g| g.restore(pairing))
    }

    #[cfg(feature = "host-gp")]
    fn gp_forget(&mut self, gpd: &hub_coord::gp::GpdId) {
        if let Some(g) = &mut self.gp {
            g.forget(gpd);
        }
    }

    #[cfg(feature = "host-gp")]
    fn gp_new_proxy(&mut self, nwk: u16) {
        if let Some(g) = &mut self.gp {
            g.new_proxy(nwk);
        }
    }

    fn network_info(&mut self) -> Option<serde_json::Value> {
        let mut st = self.coord.status();
        let held = self.records.as_ref().and_then(|r| r.held_identity());
        let token = crate::admin::network_token(self.boot_id, &st, self.admin.admin_generation(), held.as_deref());
        let registry = self.records.as_ref().map(|r| r.registry());
        // An NCP-held network as the hub decided it.
        if let Some(o) = self.records.as_ref().and_then(|r| r.ownership(&st.ownership)) {
            st.ownership = o;
        }
        let mut o = network_info(&st, self.admin.tx_power_setting(), registry.as_ref());
        // A stored network the session held down (`network/adopt`).
        if let Some(h) = self.records.as_ref().and_then(|r| r.held()) {
            o["held"] = h;
        }
        // API 1.17: what `network/reset` confirms.
        if let Some(t) = token {
            o["token"] = t.into();
        }
        // An interrupted restore: the radio's network may be incomplete.
        if let Some(m) = self.records.as_ref().and_then(|r| crate::admin::restoring::get(&**r)) {
            o["restore_pending"] = m.json();
        }
        if let Some(s) = self.admin.stack_report() {
            o["stack"] = stack_json(&s);
        }
        #[cfg(feature = "remote-radio")]
        if let Some(l) = &self.remote {
            o["radio"] = crate::radio::status_json(&l.status());
        }
        Some(o)
    }
}

/// `ncp.backend` of `k`: `None` for a backend API 1 has no value for.
pub fn api_backend(k: BackendKind) -> Option<&'static str> {
    match k {
        BackendKind::Zrhp | BackendKind::Ezsp | BackendKind::Znp => Some(k.as_str()),
        // The ZiGate (hub-coord's feature `zigate`, possibly from another
        // crate of the build).
        #[allow(unreachable_patterns)]
        _ => None,
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// `network/info`: the backend's view of the network and the NCP
/// (`tx_power_requested`: what the operator set), and whose the hub's
/// network-scoped records are (`registry`). EUI-64 values are big-endian
/// hex, as in device records.
pub fn network_info(st: &CoordStatus, tx_power_requested: Option<i8>, registry: Option<&RegistryState>) -> serde_json::Value {
    use hub_devices::json;
    let be = |b: &[u8; 8]| {
        let mut r = *b;
        r.reverse();
        hex(&r)
    };
    let mut o = json!({
        "state": match st.network_state { NetState::Up => "up", NetState::FormedDown => "formed_down", NetState::None => "none" },
        "session": format!("{:?}", st.session).to_lowercase(),
        "ownership": st.ownership.as_str(),
        "permit_join_s": st.permit_join_s,
    });
    if let Some(n) = &st.network {
        o["pan_id"] = n.pan_id.into();
        o["ext_pan_id"] = be(&n.ext_pan_id).into();
        o["channel"] = n.channel.into();
        o["nwk_update_id"] = n.nwk_update_id.into();
        if let Some(p) = n.tx_power {
            o["tx_power"] = p.into();
        }
    }
    // Re-applied after every NCP restart.
    if let Some(p) = tx_power_requested {
        o["tx_power_requested"] = p.into();
    }
    // What `network/set_tx_power` can select (ZRHP capacities 20/21).
    if let Some((min, max)) = st.caps.as_ref().and_then(|c| c.radio.tx_power_range) {
        for (k, v) in [("tx_power_min", min), ("tx_power_max", max)] {
            o[k] = v.into();
        }
    }
    // The radio picks the PAN ID itself (ZiGate): `network/reset` and
    // `network/form` refuse `pan_id`. Absent: it takes one.
    if st.caps.as_ref().is_some_and(|c| !c.radio.form_ids) {
        o["form_pan_id"] = false.into();
    }
    if let Some(r) = registry {
        o["registry"] = registry_json(r);
    }
    // API 1.15: the radio runs no Zigbee stack (zigbee-rs NCPs).
    #[cfg(feature = "zrhp")]
    if let Some(f) = &st.fault {
        o["fault"] = fault_json(f);
    }
    if let Some(s) = &st.ncp {
        let mut ncp_o = json!({
            "fw": s.fw,
            "protocol": format!("{}.{}", s.protocol.0, s.protocol.1),
            "chip": s.chip,
            "baud": s.baud,
            "flow_control": s.flow_control,
        });
        // API 1.11: whose protocol `protocol` is (`zrhp`, `ezsp`, `znp`: ZRHP,
        // EZSP or Z-Stack's MT version). Absent for a backend API 1 has no
        // value for (the Linux daemon's ZiGate: `hub/system` `radio`).
        if let Some(b) = st.caps.as_ref().and_then(|c| api_backend(c.backend)) {
            ncp_o["backend"] = b.into();
        }
        // What SYS_GET_INFO told, when the NCP answered it.
        if let Some(ieee) = &s.ieee {
            ncp_o["ieee"] = be(ieee).into();
            ncp_o["flash_kib"] = (s.flash_size / 1024).into();
            ncp_o["board"] = s.board.clone().into();
            ncp_o["product"] = s.product.clone().into();
        }
        o["ncp"] = ncp_o;
    }
    // What the NCP holds (EZSP: the configuration values it took).
    if let Some(c) = &st.caps {
        let t = &c.tables;
        let mut cap = json!({"in_flight": c.max_in_flight, "asdu": c.max_asdu});
        for (k, v) in [
            ("hub_groups", c.hub_groups()),
            ("address_table", t.address_map),
            ("children", t.children),
            ("neighbors", t.neighbors),
            ("routes", t.routes),
            ("source_routes", t.source_routes),
            ("bindings", t.bindings),
            ("link_keys", t.link_keys),
        ] {
            if let Some(v) = v {
                cap[k] = v.into();
            }
        }
        o["capacity"] = cap;
    }
    o
}

/// `stack` of `network/info` and `network/diagnostics` (API 1.19).
#[inline(never)]
pub fn stack_json(s: &StackReport) -> serde_json::Value {
    let mut o = hub_devices::json!({"restarts": s.restarts, "last_restart_s": s.last_restart_s, "previous_restart_s": s.previous_restart_s});
    if let Some(f) = &s.failing {
        let message = format!("the radio's stack keeps failing for {} s; it restarts itself in {} s, the network stays", f.for_s, f.restart_in_s);
        o["failing"] = hub_devices::json!({"for_s": f.for_s, "failures": f.failures, "restart_in_s": f.restart_in_s, "message": message});
    }
    o
}

/// `network/info.fault` (API 1.15): `code`, `message` and `hint` for
/// people, and for a layout mismatch the radio's `flash_kib`. The error of
/// every request that needs the network ([`fault_error`]).
#[cfg(feature = "zrhp")]
#[inline(never)]
pub fn fault_json(f: &NcpFault) -> serde_json::Value {
    let e = fault_error(f);
    let NcpFault::LayoutMismatch { flash_size } = *f;
    hub_devices::json!({"code": e.code, "flash_kib": flash_size / 1024, "message": e.message, "hint": e.hint()})
}

/// The refusal of a request that needs the network while the radio runs
/// no Zigbee stack (only a zigbee-rs NCP reports one).
pub fn fault_refusal(st: &CoordStatus) -> Option<ApiError> {
    #[cfg(feature = "zrhp")]
    return st.fault.as_ref().map(fault_error);
    #[cfg(not(feature = "zrhp"))]
    {
        let _ = st;
        None
    }
}

/// The API error of a radio fault (`ncp_layout_mismatch`).
#[cfg(feature = "zrhp")]
#[inline(never)]
pub fn fault_error(f: &NcpFault) -> ApiError {
    let NcpFault::LayoutMismatch { flash_size } = *f;
    let mb = flash_size >> 20;
    let message = match flash_size {
        0 => "the radio's firmware is built for a larger flash than the radio has: its Zigbee stack does not start".to_string(),
        f => format!(
            "the radio's firmware is built for {} but this radio has {mb} MB of flash: its Zigbee stack does not start",
            if f < 4 << 20 { "a 4 MB chip" } else { "a larger flash" }
        ),
    };
    ApiError::new(hub_devices::hub::why::LAYOUT_MISMATCH_CODE, message)
}

/// `network/info.registry`: `state`, and for foreign records the tag's
/// `backend` and `why`.
pub fn registry_json(r: &RegistryState) -> serde_json::Value {
    let mut o = serde_json::Map::new();
    o.insert("state".into(), r.as_str().into());
    if let RegistryState::Foreign { backend, why } = r {
        o.insert("backend".into(), (*backend).into());
        o.insert("why".into(), (*why).into());
    }
    o.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use hub_ncp::driver::{Error, Outcome as Answer};
    use hub_ncp::zrhp::msg::{Kind, ids};
    use hub_ncp::zrhp::types::Status;
    use hub_ncp::{Message, coord::aps_terminal};

    fn reply(status: Status) -> Message {
        Message { kind: Kind::Response, msg_id: ids::APS_DATA_REQUEST, tid: 7, payload: vec![status.to_u8()] }
    }

    fn confirm(status: u8, zb_status: u8) -> Option<Message> {
        confirm_flags(status, zb_status, 1)
    }

    /// `flags` bit0: the APS ACK came (only an acknowledged unicast's).
    fn confirm_flags(status: u8, zb_status: u8, flags: u8) -> Option<Message> {
        let payload = vec![7, 0, status, zb_status, 1, 0x34, 0x12, flags, 10, 0];
        Some(Message { kind: Kind::Event, msg_id: ids::EVT_APS_DATA_CONFIRM, tid: 1, payload })
    }

    /// Every branch of the host core's APS outcomes, its terminal and the
    /// counters it moves (design §4).
    #[test]
    fn aps_outcomes_count_as_pinned() {
        let ok = |confirm| Ok(Answer { reply: reply(Status::Success), confirm, session: 1 });
        let refused = |s| Ok(Answer { reply: reply(s), confirm: None, session: 1 });
        let c = |accepted, busy, failed, delivered, not_delivered, unconfirmed| ApsCounters {
            accepted,
            busy,
            failed,
            delivered,
            not_delivered,
            unconfirmed,
        };
        let failed = c(0, 0, 1, 0, 0, 0);
        let rows: Vec<(Result<Answer, Error>, &str, ApsCounters)> = vec![
            (ok(confirm(0, 0)), "Delivered", c(1, 0, 0, 1, 0, 0)),
            // Confirmed after the transmission only (broadcast, groupcast,
            // a unicast without APS ACK), as EZSP and ZNP report theirs.
            (ok(confirm_flags(0, 0, 0)), "Sent", c(1, 0, 0, 0, 0, 0)),
            (ok(confirm(1, 0xD0)), "NotDelivered", c(1, 0, 0, 0, 1, 0)),
            // Also when only the radio's ACKs were lost: no refusal.
            (ok(confirm(1, 0xD1)), "NotDelivered", c(1, 0, 0, 0, 1, 0)),
            (ok(None), "Sent", c(1, 0, 0, 0, 0, 0)),
            (refused(Status::Busy), "Refused(Busy)", c(0, 1, 0, 0, 0, 0)),
            (refused(Status::InvalidParameter), "Refused", failed),
            (refused(Status::InProgress), "Refused", failed),
            (Err(Error::Timeout), "Unknown(Timeout)", c(1, 0, 0, 0, 0, 1)),
            (Err(Error::LinkReset), "Unknown", failed),
            (Err(Error::Rejected(2)), "Unknown", failed),
            (Err(Error::Codec), "Unknown", failed),
            (Err(Error::Closed), "Unknown", failed),
            // The driver's own refusal of a payload too large.
            (Err(Error::Status(Status::TooLarge)), "Unknown", failed),
        ];
        for (r, want, counters) in rows {
            let t = aps_terminal(r, false);
            let name = match &t {
                Terminal::Delivered => "Delivered",
                Terminal::NotDelivered(_) => "NotDelivered",
                Terminal::Sent => "Sent",
                Terminal::Refused(CoordError::Busy) => "Refused(Busy)",
                Terminal::Refused(_) => "Refused",
                Terminal::Unknown(CoordError::Timeout) => "Unknown(Timeout)",
                Terminal::Unknown(_) => "Unknown",
                t => panic!("{t:?}"),
            };
            let mut got = ApsCounters::default();
            count(&mut got, &t);
            assert_eq!((name, got), (want, counters), "{t:?}");
        }
        // Texts as the engine has always shown them.
        let t = aps_terminal(ok(confirm(1, 0xD0)), false);
        assert_eq!(t, hub_ncp::coord::zrhp_not_delivered(0xD0, false));
        let Terminal::NotDelivered(e) = t else { unreachable!() };
        assert_eq!(e.to_string(), "no route to the device");
        let Terminal::Refused(e) = aps_terminal(refused(Status::InvalidParameter), false) else { unreachable!() };
        assert_eq!(e.to_string(), "the radio refused: invalid parameter (ZRHP status 0x03)");
    }
}
