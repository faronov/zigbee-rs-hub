//! The narrow boundary between the engine and the coordinator backend:
//! ticketed requests out ([`Request`]: APS data, GP requests, group
//! membership, device removal, permit join), outcomes and indications in.
//!
//! The engine is sans-IO: it never blocks. [`ZigbeeTransport::submit`]
//! returns a [`RequestId`] at once (or refuses the request); what happens
//! to the request follows through [`crate::hub::Hub::on_outcome`]: at most
//! one [`Progress`] (`Accepted`, with the ZCL TSN of a remote GP request),
//! then exactly one [`Terminal`]. Everything else that arrives (APS
//! indications, GP events, joins) is fed into [`crate::hub::Hub`] methods
//! with the current time. Responses are matched by ZCL/ZDO transaction
//! sequence numbers the engine allocates itself.

use crate::gp::types::GpRequest;
pub use hub_coord::{
    ApsDst, ApsIndication, ApsRequest, CoordError, Progress, Reply, Request, RequestId, Terminal,
    TxOptions,
};

/// What [`crate::hub::Hub::on_outcome`] takes: a request's progress or its
/// final outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Intermediate outcome (at most once, before the terminal one).
    Progress(Progress),
    /// Final outcome (exactly once).
    Done(Terminal),
}

impl From<Progress> for Outcome {
    fn from(p: Progress) -> Self {
        Self::Progress(p)
    }
}

impl From<Terminal> for Outcome {
    fn from(t: Terminal) -> Self {
        Self::Done(t)
    }
}

/// What the engine needs from the coordinator backend.
/// The engine's coordinator.
pub trait ZigbeeTransport {
    /// Queues a request: its ID at once, its outcome later through
    /// [`crate::hub::Hub::on_outcome`]; `Err`: refused at once, nothing
    /// was sent. Every request but [`Request::Aps`] is a barrier: nothing
    /// submitted later reaches the NCP before it completes.
    fn submit(&mut self, req: Request) -> Result<RequestId, CoordError>;

    /// What follows a request [`Self::submit`] refused (a failed configure
    /// op, interview step or control request: the next one, a resolution,
    /// a configure) waits for [`crate::hub::Hub::end_refused`], which the
    /// caller runs after its input, instead of following at once under the
    /// call that sent it. The app's transport: on the ESP32 its thread's
    /// stack then holds the request's frames or what follows, not both.
    /// A constant, so that the engine built for a transport has one of the
    /// two paths only.
    const DEFER_REFUSALS: bool = false;

    /// An outcome the transport decided itself in [`Self::submit`], which
    /// the engine applies right after the request that produced it (the
    /// mock's automatic completion). Backends hand their outcomes to
    /// [`crate::hub::Hub::on_outcome`] instead and return `None`.
    fn completed(&mut self) -> Option<(RequestId, Outcome)> {
        None
    }

    /// The APS request `id` still waits for its outcome: the NCP may hold
    /// it for a sleepy child's next poll, the backend behind an earlier
    /// request to the same device. `false` when the transport does not
    /// know.
    fn in_flight(&self, id: RequestId) -> bool {
        let _ = id;
        false
    }

    /// The hub's own Green Power sink's pairing with `gpd`, as its device
    /// record stores it ([`crate::persist::GpPairing`]); `None`: the NCP has
    /// the sink (what a record holds stays).
    fn gp_pairing(&self, gpd: &hub_coord::gp::GpdId) -> Option<Option<Vec<u8>>> {
        let _ = gpd;
        None
    }

    /// What the hub may know of that pairing (no key), with its counter now.
    fn gp_record(&self, gpd: &hub_coord::gp::GpdId) -> Option<hub_coord::gp::GpSinkRecord> {
        let _ = gpd;
        None
    }

    /// The network's records are cleared: so are the pairings in the hub's
    /// own sink, and a commissioning under way.
    fn gp_clear(&mut self) {}

    /// The pairing a device record holds, at its load. `false`: the hub's
    /// own sink cannot use it.
    fn gp_restore(&mut self, pairing: &[u8]) -> bool {
        let _ = pairing;
        true
    }

    /// The device `gpd` is gone from the hub: so is its pairing in the hub's
    /// own sink, without a word on the network.
    fn gp_forget(&mut self, gpd: &hub_coord::gp::GpdId) {
        let _ = gpd;
    }

    /// The router `nwk` has a Green Power proxy that may know none of the
    /// paired devices: the hub's own sink sends it its pairings.
    fn gp_new_proxy(&mut self, nwk: u16) {
        let _ = nwk;
    }

    /// Network and NCP facts for `network/info` (a JSON object; `None`:
    /// the host core does not know them).
    fn network_info(&mut self) -> Option<serde_json::Value> {
        None
    }
}

/// Something the mock recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sent {
    /// APS.
    Aps(ApsRequest),
    /// GP request with the TSN the mock returned.
    Gp(GpRequest, Option<u8>),
    /// Group membership.
    Group(u8, u16),
    /// Group membership removed.
    GroupRemove(u8, u16),
    /// Device removal.
    Remove(u64),
    /// Permit join.
    PermitJoin(u8, Option<u16>),
}

/// Recording transport for host tests.
///
/// By default it completes every control request at once (GP remote
/// requests are `Accepted` with the next [`Self::next_gp_tsn`]), as a
/// coordinator that answers before the engine sends anything else; APS
/// requests get no outcome unless a test passes one to
/// [`crate::hub::Hub::on_outcome`]. With [`Self::manual`], nothing
/// completes on its own: the requests wait in [`Self::open`].
#[derive(Debug, Default)]
pub struct MockTransport {
    /// Routers named by [`ZigbeeTransport::gp_new_proxy`].
    pub new_proxies: Vec<u16>,
    /// Everything sent, in order.
    pub sent: Vec<Sent>,
    /// Next ZCL TSN returned for remote GP requests.
    pub next_gp_tsn: u8,
    /// Refuse every APS and GP request with this error.
    pub fail: Option<CoordError>,
    /// Refuse APS requests once this many more were taken.
    pub fail_after: Option<usize>,
    /// The stack address in each refused submit: how deep the refusals'
    /// handling went.
    pub refused_at: Vec<usize>,
    /// What `network_info` returns.
    pub network: Option<serde_json::Value>,
    /// Complete nothing automatically.
    pub manual: bool,
    /// [`Self::manual`]: the requests submitted, for the test to complete.
    pub open: Vec<(RequestId, Request)>,
    next_id: u32,
    done: std::collections::VecDeque<(RequestId, Outcome)>,
}

impl MockTransport {
    /// Takes the recorded traffic.
    pub fn take(&mut self) -> Vec<Sent> {
        std::mem::take(&mut self.sent)
    }
    /// The APS requests sent so far.
    pub fn aps(&self) -> Vec<&ApsRequest> {
        self.sent
            .iter()
            .filter_map(|s| match s {
                Sent::Aps(a) => Some(a),
                _ => None,
            })
            .collect()
    }
    /// The ID of the last request submitted.
    pub fn last_id(&self) -> Option<RequestId> {
        self.next_id.checked_sub(1).map(RequestId)
    }
}

impl ZigbeeTransport for MockTransport {
    fn submit(&mut self, req: Request) -> Result<RequestId, CoordError> {
        if let (Some(e), Request::Aps(_) | Request::Gp(_)) = (&self.fail, &req) {
            let here = 0u8;
            self.refused_at
                .push(std::hint::black_box(&here) as *const u8 as usize);
            return Err(e.clone());
        }
        if let (Some(n), Request::Aps(_)) = (&mut self.fail_after, &req) {
            *n = n.checked_sub(1).ok_or(CoordError::Busy)?;
        }
        let id = RequestId(self.next_id);
        self.next_id += 1;
        let mut tsn = None;
        self.sent.push(match &req {
            Request::Aps(a) => Sent::Aps(a.clone()),
            Request::Gp(g) => {
                tsn = g.is_remote().then(|| {
                    let t = self.next_gp_tsn;
                    self.next_gp_tsn = self.next_gp_tsn.wrapping_add(1);
                    t
                });
                Sent::Gp(g.clone(), tsn)
            }
            Request::Group {
                endpoint,
                group,
                add: true,
            } => Sent::Group(*endpoint, *group),
            Request::Group {
                endpoint, group, ..
            } => Sent::GroupRemove(*endpoint, *group),
            Request::RemoveDevice { ieee, .. } => Sent::Remove(*ieee),
            Request::Gpdf(_) => unreachable!("the hub's sink sends GPDFs, not the engine"),
            Request::PermitJoin {
                duration_s, target, ..
            } => Sent::PermitJoin(*duration_s, *target),
            Request::DeviceInventory | Request::ManufacturerCode { .. } => {
                return Err(CoordError::Unsupported);
            }
        });
        if self.manual {
            self.open.push((id, req));
        } else if !matches!(req, Request::Aps(_)) {
            if tsn.is_some() {
                let p = Progress::Accepted { zcl_tsn: tsn };
                self.done.push_back((id, p.into()));
            }
            self.done
                .push_back((id, Terminal::Done(Reply::None).into()));
        }
        Ok(id)
    }

    fn completed(&mut self) -> Option<(RequestId, Outcome)> {
        self.done.pop_front()
    }

    /// [`Self::manual`]: the requests the test has not taken from
    /// [`Self::open`].
    fn in_flight(&self, id: RequestId) -> bool {
        self.open.iter().any(|(i, _)| *i == id)
    }

    fn gp_new_proxy(&mut self, nwk: u16) {
        self.new_proxies.push(nwk);
    }

    fn network_info(&mut self) -> Option<serde_json::Value> {
        self.network.clone()
    }
}
