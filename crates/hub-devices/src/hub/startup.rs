//! The reads of a session's start: the states nobody reported since the
//! hub started ([`Hub::refresh_unknown`]).
//!
//! An entity is marked when the session starts and stays marked until its
//! reads are sent, whatever reports come meanwhile: a report of one of its
//! values says nothing about the others. The requests go out within one
//! budget for all devices ([`READS_MAX`]): a hub without PSRAM has no room
//! for those of every device at once. What does not fit stays marked, which
//! takes no memory; a request a sleepy device did not answer is marked
//! again too, not kept for its next wake.

use super::*;
use crate::device::Entity;
use crate::vecmap::VecMap;
use crate::zcl::frame::parse_read_attributes;

/// Requests of these reads sent and not answered, at most.
const READS_MAX: usize = 16;

/// ... of which for mains devices: a sleepy device awake for a few seconds
/// finds room though mains devices are gone.
const MAINS_MAX: usize = 12;

/// Between two mains devices: one a tick (1 s), also when a session starts
/// right before one.
const MAINS_EVERY_MS: Millis = 500;

/// How often an entity is read in a session when the reads get lost (a
/// mains device's request is sent again besides, as any other).
const TRIES: u8 = 3;

/// Whether an entity's state is still to be read, and how often it may be.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ReadDue(u8);

impl ReadDue {
    const DUE: u8 = 0x80;

    pub(crate) fn new() -> Self {
        Self(Self::DUE | TRIES)
    }
    /// Its request is out already, sent in the session before: not due, but
    /// again when that request gets lost.
    fn held() -> Self {
        Self(TRIES - 1)
    }
    pub(crate) fn is_due(self) -> bool {
        self.0 & Self::DUE != 0
    }
    fn sent(&mut self) {
        self.0 = (self.0 & !Self::DUE).saturating_sub(1);
    }
    /// The read got lost: due again unless that was the last try.
    fn lost(&mut self) {
        if self.0 != 0 {
            self.0 |= Self::DUE;
        }
    }
}

/// What reads the states of entities: each attribute once, all Tuya
/// datapoints with one dataQuery.
#[derive(Debug, Clone, Default)]
pub(crate) struct Reads {
    attrs: VecMap<(u8, u16, Option<u16>), Vec<u16>>,
    tuya: bool,
}

impl Reads {
    /// Attributes a request asks for.
    const CHUNK: usize = 5;

    pub(crate) fn add(&mut self, e: &Entity) {
        for (_, v) in e.r.def.values() {
            let (cluster, mfr, attr) = match &v.binding {
                Binding::Zcl(z) => (z.cluster, z.mfr, z.attr),
                Binding::Struct {
                    cluster, attr, mfr, ..
                } => (*cluster, *mfr, *attr),
                b => {
                    self.tuya |= matches!(b, Binding::Tuya { .. });
                    continue;
                }
            };
            let attrs = self.attrs.entry((e.r.ep, cluster, mfr)).or_default();
            if !attrs.contains(&attr) {
                attrs.push(attr);
            }
        }
    }

    fn of(e: &Entity) -> Self {
        let mut r = Self::default();
        r.add(e);
        r
    }

    /// How many requests.
    pub(crate) fn requests(&self) -> usize {
        let chunks = |v: &Vec<u16>| v.len().div_ceil(Self::CHUNK);
        self.attrs.values().map(chunks).sum::<usize>() + usize::from(self.tuya)
    }

    /// Without the attributes `r` (Read Attributes) asks for; whether there
    /// were any.
    fn without(&mut self, r: &ApsRequest) -> bool {
        let Ok(f) = ZclFrame::parse(&r.payload) else {
            return false;
        };
        let asked = parse_read_attributes(&f.payload).unwrap_or_default();
        let Some(v) = self.attrs.get_mut(&(r.dst_ep, r.cluster, f.header.mfr)) else {
            return false;
        };
        let n = v.len();
        v.retain(|a| !asked.contains(a));
        v.len() != n
    }
}

/// Whether the state is not known since the start (a restored last value
/// is not either).
fn unknown(e: &Entity) -> bool {
    (e.state.last_reported().is_none() || e.state.restored()) && !e.orphaned
}

impl Device {
    /// A state of it is still to be read ([`Hub::refresh_unknown`]).
    pub(crate) fn reads_due(&self) -> bool {
        self.entities.iter().any(|e| e.read.is_due())
    }

    fn read_now(&self) -> bool {
        self.interview == InterviewStep::Done && self.gp.is_none() && self.reads_due()
    }
}

impl<T: ZigbeeTransport> Hub<T> {
    /// Reads the never-reported states of interviewed Zigbee devices, e.g.
    /// after a restart restored them without states: a device reporting on
    /// change only (or every max interval) leaves them unknown for minutes.
    /// Now and with the next ticks go out those of the sleepy devices awake
    /// and of one mains device a second; a sleepy device's when it is heard
    /// from. Called again in a new session, it takes the reads of the
    /// last one over: what the transport still holds is waited for, what got
    /// lost is read again. Returns the number of entities to read.
    pub fn refresh_unknown(&mut self, now: Millis) -> usize {
        let lost: Vec<(bool, u8)> = self
            .pending
            .iter()
            .filter(|(_, p)| p.purpose == Purpose::Startup && !self.transport.in_flight(p.rid))
            .map(|(k, _)| *k)
            .collect();
        for k in lost {
            if let Some(p) = self.pending.remove(&k) {
                self.startup_mark(&p.device, Some(&p.req), |r| *r = ReadDue::new());
            }
        }
        let held = std::mem::take(&mut self.startup_queries);
        for (rid, id) in held {
            if self.transport.in_flight(rid) {
                self.startup_queries.push((rid, id));
            } else {
                self.startup_mark(&id, None, |r| *r = ReadDue::new());
            }
        }
        let mut n = 0;
        for d in self.devices.values_mut() {
            if d.interview != InterviewStep::Done || d.gp.is_some() {
                continue;
            }
            let queried = self.startup_queries.iter().any(|(_, q)| *q == d.id);
            for e in &mut d.entities {
                let mut left = Reads::of(e);
                let mut held = left.tuya && queried;
                left.tuya &= !queried;
                for p in self.pending.values() {
                    if p.purpose == Purpose::Startup && p.device == d.id {
                        held |= left.without(&p.req);
                    }
                }
                e.read = if (e.read.is_due() || unknown(e)) && left.requests() > 0 {
                    n += 1;
                    ReadDue::new()
                } else if held {
                    ReadDue::held()
                } else {
                    ReadDue::default()
                };
            }
        }
        self.startup_tick(now);
        n
    }

    /// The unknown states of one device (an imported one, first heard from).
    pub(crate) fn refresh_unknown_of(&mut self, id: &str, now: Millis) {
        let Some(d) = self.devices.get_mut(id) else {
            return;
        };
        for e in d.entities.iter_mut().filter(|e| unknown(e)) {
            if Reads::of(e).requests() > 0 {
                e.read = ReadDue::new();
            }
        }
        if d.sleepy() {
            self.startup_awake(id, now);
        } else {
            self.startup_reads(id, MAINS_MAX, now);
        }
    }

    pub(super) fn startup_tick(&mut self, now: Millis) {
        let (mut awake, mut mains) = (Vec::new(), None);
        for (id, d) in self.devices.iter().filter(|(_, d)| d.read_now()) {
            if !d.sleepy() {
                mains = mains.or(Some(id));
            } else if now <= d.awake_until {
                awake.push(id.clone());
            }
        }
        let mains = mains.cloned();
        for id in awake {
            self.startup_reads(&id, READS_MAX, now);
        }
        let since = self.startup_mains_at.map(|t| now.saturating_sub(t));
        if let Some(id) = mains.filter(|_| since.is_none_or(|t| t >= MAINS_EVERY_MS)) {
            self.startup_mains_at = Some(now);
            self.startup_reads(&id, MAINS_MAX, now);
        }
    }

    /// Sleepy device `id` was just heard from.
    pub(super) fn startup_awake(&mut self, id: &str, now: Millis) {
        let awake = |d: &Device| d.sleepy() && now <= d.awake_until;
        if self.devices.get(id).is_some_and(awake) {
            self.startup_reads(id, READS_MAX, now);
        }
    }

    /// Sends the reads of device `id`, entity by entity, while less than
    /// `max` requests are out; the entities left stay marked.
    fn startup_reads(&mut self, id: &str, max: usize, now: Millis) {
        let Some(d) = self.devices.get(id).filter(|d| d.read_now()) else {
            return;
        };
        let out = |p: &&Pending| p.purpose == Purpose::Startup;
        let open = self.pending.values().filter(out).count() + self.startup_queries.len();
        // The entities read, each with what is not sent yet.
        let (mut reads, mut left) = (Reads::default(), Vec::new());
        for (i, e) in d.entities.iter().enumerate() {
            if !e.read.is_due() {
                continue;
            }
            let mut more = reads.clone();
            more.add(e);
            // An entity that alone needs more than the budget goes when
            // nothing else is out: it would never be read otherwise.
            if open + more.requests() > max && !(open == 0 && left.is_empty()) {
                break;
            }
            reads = more;
            left.push((i, Reads::of(e)));
        }
        for ((ep, cluster, mfr), attrs) in &reads.attrs {
            for a in attrs.chunks(Reads::CHUNK) {
                let f = self.read_frame(*mfr, a);
                let Some(d) = self.devices.get(id) else {
                    return;
                };
                let (req, tsn) = (self.zcl_request(d, *ep, *cluster, &f), f.header.tsn);
                // Refused (no session, a full queue): what is left stays
                // marked.
                if self
                    .transmit(id, req.clone(), Purpose::Startup, tsn, false, 0, now)
                    .is_err()
                {
                    return;
                }
                self.startup_sent(id, &mut left, |r| {
                    r.without(&req);
                });
            }
        }
        if reads.tuya {
            let Ok(rid) = self.tuya_query(id, now) else {
                return;
            };
            self.startup_queries.extend(
                rid.filter(|r| self.transport.in_flight(*r))
                    .map(|r| (r, id.to_string())),
            );
        }
        self.startup_sent(id, &mut left, |r| r.tuya = false);
    }

    /// A request of `id` was taken: `took` leaves out what it reads. The
    /// entities with nothing `left` are read, their marks go.
    fn startup_sent(
        &mut self,
        id: &str,
        left: &mut Vec<(usize, Reads)>,
        took: impl Fn(&mut Reads),
    ) {
        let Some(d) = self.devices.get_mut(id) else {
            return;
        };
        left.retain_mut(|(i, r)| {
            took(r);
            let more = r.requests() > 0;
            if let Some(e) = d.entities.get_mut(*i).filter(|_| !more) {
                e.read.sent();
            }
            more
        });
    }

    /// A read of a sleepy device got no answer: marked for its next wake.
    pub(super) fn startup_lost(&mut self, p: &Pending) {
        self.startup_mark(&p.device, Some(&p.req), ReadDue::lost);
    }

    /// The outcome of a dataQuery of these reads; whether it was one.
    pub(super) fn startup_query_done(&mut self, id: RequestId, delivered: bool) -> bool {
        let Some(i) = self.startup_queries.iter().position(|(r, _)| *r == id) else {
            return false;
        };
        let (_, device) = self.startup_queries.swap_remove(i);
        if !delivered {
            self.startup_mark(&device, None, ReadDue::lost);
        }
        true
    }

    /// `f` on the entities of `id` that `req` reads (`None`: a dataQuery).
    fn startup_mark(&mut self, id: &str, req: Option<&ApsRequest>, f: impl Fn(&mut ReadDue)) {
        let Some(d) = self.devices.get_mut(id) else {
            return;
        };
        for e in d.entities.iter_mut().filter(|e| !e.orphaned) {
            let mut reads = Reads::of(e);
            if req.map_or(reads.tuya, |r| reads.without(r)) {
                f(&mut e.read);
            }
        }
    }
}
