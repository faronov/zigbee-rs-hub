//! Bookkeeping shared by the backends whose one worker thread owns the NCP
//! link (EZSP, ZNP): the coordinator side of request submission
//! ([`Front`]: ids, the queue cap, cancellation, the status snapshot), the
//! worker's input ([`Inbox`]) and its request tickets ([`Tickets`]), the
//! events it holds while the application is behind ([`Outbox`]), and the
//! traffic gate of `NcpNv` backends ([`TrafficGate`]).
//!
//! Protocol-specific parts stay in the backends: how a request is
//! converted and refused at `submit`, what occupies an NCP slot, how
//! outcomes map from NCP statuses, session recovery and network ownership.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::watchdog::WatchdogReport;
use crate::{
    CoordError, CoordEvent, CoordStatus, EventQueue, Heard, NetState, NetworkOwnership, RequestId,
    SessionState,
};

/// Events a worker holds for the application before it stops taking the
/// NCP's callbacks (the application is behind).
pub const OUT_LIMIT: usize = 16;
/// Slots a worker's request queue keeps once drained.
pub const QUEUE_KEEP: usize = 64;

/// The worker's input, in order: requests (`C`), admin jobs (`J`), stop.
pub enum Msg<C, J> {
    /// A request of the application.
    Cmd(RequestId, Box<C>),
    /// An admin job.
    Admin(J),
    /// The worker stops.
    Stop,
}

/// The worker's input queue: a queue under a mutex, closed when the
/// worker stops; it gives back the buffer of a burst once drained.
pub struct Inbox<C, J> {
    q: Mutex<(VecDeque<Msg<C, J>>, bool)>,
}

impl<C, J> Default for Inbox<C, J> {
    fn default() -> Self {
        Self {
            q: Mutex::new((VecDeque::new(), false)),
        }
    }
}

impl<C, J> Inbox<C, J> {
    /// `Err(m)` once the worker has stopped.
    pub fn send(&self, m: Msg<C, J>) -> Result<(), Msg<C, J>> {
        let mut q = self.q.lock().unwrap();
        if q.1 {
            return Err(m);
        }
        q.0.push_back(m);
        Ok(())
    }

    /// Everything queued now.
    pub fn take(&self) -> VecDeque<Msg<C, J>> {
        std::mem::take(&mut self.q.lock().unwrap().0)
    }

    /// Closes the inbox (later sends fail) and returns what was queued.
    pub fn close(&self) -> VecDeque<Msg<C, J>> {
        let mut q = self.q.lock().unwrap();
        q.1 = true;
        std::mem::take(&mut q.0)
    }
}

/// Requests cancelled before the worker took them.
#[derive(Default)]
struct Cancels {
    /// Last request the worker took.
    taken: u32,
    ids: Vec<u32>,
}

/// The tickets of the requests queued for the worker: how many (against
/// the cap, design §3.5), the most at once, and the cancellations of those
/// the worker has not taken yet.
pub struct Tickets {
    cap: usize,
    queued: AtomicUsize,
    high_water: AtomicUsize,
    cancels: Mutex<Cancels>,
}

impl Tickets {
    /// At most `cap` requests queued.
    pub fn new(cap: usize) -> Self {
        Self {
            cap,
            queued: AtomicUsize::new(0),
            high_water: AtomicUsize::new(0),
            cancels: Mutex::default(),
        }
    }

    /// Requests queued now, and the most at once.
    pub fn queued(&self) -> (usize, usize) {
        (
            self.queued.load(Ordering::Relaxed),
            self.high_water.load(Ordering::Relaxed),
        )
    }

    /// Cancellations kept for requests not taken yet.
    pub fn cancels_kept(&self) -> usize {
        self.cancels.lock().unwrap().ids.len()
    }

    /// `Busy` at the cap.
    fn admit(&self) -> Result<(), CoordError> {
        if self.queued.load(Ordering::Relaxed) >= self.cap {
            return Err(CoordError::Busy);
        }
        Ok(())
    }

    fn add(&self) {
        let n = self.queued.fetch_add(1, Ordering::Relaxed) + 1;
        // Only `submit` raises the mark (no `fetch_max`: see the ZRHP pump).
        if n > self.high_water.load(Ordering::Relaxed) {
            self.high_water.store(n, Ordering::Relaxed);
        }
    }

    fn cancel(&self, id: RequestId) {
        let mut c = self.cancels.lock().unwrap();
        if id.0 > c.taken && !c.ids.contains(&id.0) {
            c.ids.push(id.0);
        }
    }

    /// The worker takes queued request `id` off the queue (requests are
    /// taken in order); `false` when it was cancelled.
    pub fn dequeue(&self, id: RequestId) -> bool {
        self.queued.fetch_sub(1, Ordering::Relaxed);
        let mut c = self.cancels.lock().unwrap();
        c.taken = id.0;
        let cancelled = c.ids.contains(&id.0);
        // Cancellations up to `taken` can never match again.
        c.ids.retain(|x| *x > id.0);
        !cancelled
    }
}

/// State shared by a coordinator, its admin handle and its worker; `C`
/// and `J` are the backend's requests and admin jobs.
pub struct Shared<C, J> {
    /// The worker's input.
    pub inbox: Inbox<C, J>,
    /// The requests queued for the worker.
    pub tickets: Tickets,
    /// The snapshot `Coordinator::status` returns.
    pub status: Mutex<CoordStatus>,
    /// The TX power the NCP runs with (dBm), once known.
    pub tx_power: Mutex<Option<i8>>,
    /// The worker has stopped.
    pub stopped: AtomicBool,
    /// The watchdog's last report (refreshed once a second).
    pub watchdog: Mutex<Option<WatchdogReport>>,
}

impl<C, J> Shared<C, J> {
    /// At most `cap` requests queued; no session yet.
    pub fn new(cap: usize, tx_power: Option<i8>) -> Self {
        Self {
            inbox: Inbox::default(),
            tickets: Tickets::new(cap),
            status: Mutex::new(CoordStatus {
                session: SessionState::Down,
                epoch: None,
                ncp: None,
                caps: None,
                network_state: NetState::None,
                network: None,
                ownership: NetworkOwnership::Unknown,
                permit_join_s: 0,
                fault: None,
                revision: 0,
            }),
            tx_power: Mutex::new(tx_power),
            stopped: AtomicBool::new(false),
            watchdog: Mutex::new(None),
        }
    }

    /// Moves the inbox into the worker's queues; `false` on `Stop`.
    pub fn take_inbox(
        &self,
        fifo: &mut VecDeque<(RequestId, Box<C>)>,
        jobs: &mut VecDeque<J>,
    ) -> bool {
        for m in self.inbox.take() {
            match m {
                Msg::Cmd(id, cmd) => fifo.push_back((id, cmd)),
                Msg::Admin(job) => jobs.push_back(job),
                Msg::Stop => return false,
            }
        }
        if fifo.is_empty() && fifo.capacity() > QUEUE_KEEP {
            fifo.shrink_to(QUEUE_KEEP);
        }
        true
    }

    /// The worker stops: later sends fail, `fail` gets the admin jobs
    /// still queued (in order).
    pub fn stop_worker(&self, mut fail: impl FnMut(J)) {
        self.stopped.store(true, Ordering::SeqCst);
        for m in self.inbox.close() {
            if let Msg::Admin(job) = m {
                fail(job);
            }
        }
    }
}

/// The coordinator side of a worker backend: request ids, submission
/// against the cap, cancellation, the status snapshot. Dropping it stops
/// the worker.
pub struct Front<C, J> {
    shared: Arc<Shared<C, J>>,
    events: Arc<EventQueue>,
    next_id: u32,
    worker: Option<JoinHandle<()>>,
}

impl<C, J> Front<C, J> {
    /// The front of the worker `worker` that runs on `shared` and sends
    /// its events to `events`.
    pub fn new(shared: Arc<Shared<C, J>>, events: Arc<EventQueue>, worker: JoinHandle<()>) -> Self {
        Self {
            shared,
            events,
            next_id: 0,
            worker: Some(worker),
        }
    }

    /// The state shared with the worker.
    pub fn shared(&self) -> &Shared<C, J> {
        &self.shared
    }

    /// The session state now.
    pub fn session(&self) -> SessionState {
        self.shared.status.lock().unwrap().session
    }

    /// `Busy` once the cap is queued: before the request is converted.
    pub fn admit(&self) -> Result<(), CoordError> {
        self.shared.tickets.admit()
    }

    /// Queues `cmd` for the worker under the next id.
    pub fn enqueue(&mut self, cmd: C) -> Result<RequestId, CoordError> {
        self.next_id = self.next_id.wrapping_add(1);
        let id = RequestId(self.next_id);
        self.shared.tickets.add();
        if self.shared.inbox.send(Msg::Cmd(id, Box::new(cmd))).is_err() {
            self.shared.tickets.queued.fetch_sub(1, Ordering::Relaxed);
            return Err(CoordError::LinkDown);
        }
        Ok(id)
    }

    /// `Coordinator::cancel`: a request the worker has not taken yet ends
    /// `Cancelled` when it does.
    pub fn cancel(&self, id: RequestId) {
        self.shared.tickets.cancel(id);
    }

    /// `Coordinator::status`.
    pub fn status(&self) -> CoordStatus {
        self.shared.status.lock().unwrap().clone()
    }

    /// `Coordinator::permit_join_s`.
    pub fn permit_join_s(&self) -> u32 {
        self.shared.status.lock().unwrap().permit_join_s
    }

    /// Requests queued for the worker now, and the most at once.
    pub fn queued(&self) -> (usize, usize) {
        self.shared.tickets.queued()
    }

    /// Stops the worker and waits for it at most `max` (a backend that lets
    /// the radio go first, as ZiGate does); whether it ended.
    pub fn stop_and_wait(&mut self, max: Duration) -> bool {
        self.stop();
        let until = std::time::Instant::now() + max;
        let Some(h) = &self.worker else {
            return true;
        };
        while !h.is_finished() && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(2));
        }
        if !h.is_finished() {
            return false;
        }
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
        true
    }

    /// Stops the worker and waits for it.
    pub fn shutdown(mut self) {
        self.stop();
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }

    fn stop(&mut self) {
        let _ = self.shared.inbox.send(Msg::Stop);
        self.events.close();
    }
}

impl<C, J> Drop for Front<C, J> {
    fn drop(&mut self) {
        self.stop();
    }
}

/// `submit` of a data request: refused only when no session will come.
pub fn aps_admitted(session: SessionState) -> Result<(), CoordError> {
    // Queued until the session is back.
    if matches!(session, SessionState::Stopped | SessionState::Incompatible) {
        return Err(CoordError::LinkDown);
    }
    Ok(())
}

/// `submit` of a control request: refused without a session, unless the
/// application waits for the next one (`hold`: control requests are held
/// with the data requests, [`TrafficGate`]) and a session is starting.
pub fn control_admitted(session: SessionState, hold: bool) -> Result<(), CoordError> {
    let starting = matches!(
        session,
        SessionState::Down | SessionState::Negotiating | SessionState::Resuming
    );
    if session != SessionState::Ready && !(hold && starting) {
        return Err(CoordError::LinkDown);
    }
    Ok(())
}

/// The events a worker holds while the application is behind, and the
/// queue they go to.
pub struct Outbox {
    out: VecDeque<(CoordEvent, Heard)>,
    events: Arc<EventQueue>,
}

impl Outbox {
    /// Events for `events`.
    pub fn new(events: Arc<EventQueue>) -> Self {
        Self {
            out: VecDeque::new(),
            events,
        }
    }

    /// Queues `ev`, then passes what it can to the application.
    pub fn emit(&mut self, ev: CoordEvent) {
        self.emit_heard(ev, Heard::now(0));
    }

    /// [`Self::emit`] of an event received at `heard`.
    pub fn emit_heard(&mut self, ev: CoordEvent, heard: Heard) {
        self.out.push_back((ev, heard));
        self.flush();
    }

    /// Passes held events to the application; `false` while it is behind.
    pub fn flush(&mut self) -> bool {
        while let Some((ev, heard)) = self.out.pop_front() {
            if let Err(ev) = self.events.try_push_heard(ev, heard) {
                self.out.push_front((ev, heard));
                return false;
            }
        }
        true
    }

    /// Fewer than [`OUT_LIMIT`] events wait: the worker may take more
    /// callbacks.
    pub fn has_room(&self) -> bool {
        self.out.len() < OUT_LIMIT
    }

    /// The application closed the event queue (the backend stops).
    pub fn is_closed(&self) -> bool {
        self.events.is_closed()
    }
}

/// The value of an `NcpNv` backend's traffic flag for session `epoch`,
/// closed; `| 1` opens it (the application vouched for the session's
/// network). 0: no session.
pub fn traffic_closed(epoch: u32) -> u32 {
    epoch.wrapping_shl(1)
}

/// The traffic gate of an `NcpNv` backend: device traffic goes out only
/// for the session whose network the application vouched for (the flag
/// [`traffic_closed`]` | 1`); requests queued while it is closed wait for
/// the decision at most `hold`, then end `Refused(LinkDown)`. No flag: the
/// gate is always open.
pub struct TrafficGate {
    flag: Option<Arc<AtomicU32>>,
    hold: Duration,
    hold_until: u64,
}

impl TrafficGate {
    /// The gate on `flag`, requests waiting for a decision at most `hold`.
    pub fn new(flag: Option<Arc<AtomicU32>>, hold: Duration) -> Self {
        Self {
            flag,
            hold,
            hold_until: 0,
        }
    }

    /// Session `epoch` is up: closed until the application decides.
    pub fn session_up(&self, epoch: u32) {
        if let Some(t) = &self.flag {
            t.store(traffic_closed(epoch), Ordering::SeqCst);
        }
    }

    /// The session ended: no epoch, closed.
    pub fn close(&self) {
        if let Some(t) = &self.flag {
            t.store(0, Ordering::SeqCst);
        }
    }

    /// Requests may go out to session `epoch` (`up`: it is up).
    pub fn is_open(&self, up: bool, epoch: u32) -> bool {
        self.flag
            .as_ref()
            .is_none_or(|t| up && t.load(Ordering::SeqCst) == traffic_closed(epoch) | 1)
    }

    /// Requests queued from `now` on wait for the decision about the next
    /// session.
    pub fn hold_from(&mut self, now: u64) {
        self.hold_until = now.saturating_add(self.hold.as_millis() as u64);
    }

    /// Requests queued while the gate is closed still wait at `now`.
    pub fn holding(&self, now: u64) -> bool {
        now < self.hold_until
    }
}

/// The outcome of a request a closed [`TrafficGate`] drops, unsent.
pub fn not_verified() -> CoordError {
    CoordError::described(
        CoordError::LinkDown,
        "not sent: the NCP's network is not verified as the application's",
    )
}

/// The outcome of a request on the NCP when its session ends.
pub fn session_lost() -> CoordError {
    CoordError::described(CoordError::DeliveryUnknown, "NCP reset or link lost")
}
