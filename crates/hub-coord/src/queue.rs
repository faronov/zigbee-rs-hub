//! The bounded event queue between a backend worker and the application
//! thread (design §3): preallocated slots, a worker that waits while the
//! queue is full, and a doorbell that wakes the application at most once
//! until it drains the queue; a worker that does not wait ([`EventQueue::try_push`])
//! can have a bell of its own rung when the application makes room.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};

use crate::{CoordEvent, Heard};

/// Slots of the application's event queue, and the most events it takes
/// per doorbell.
pub const EVENT_SLOTS: usize = 64;

/// Wakes the consumer (the application queues an input for itself). Must
/// not block.
pub type Doorbell = Box<dyn Fn() + Send + Sync>;

/// A bounded queue of [`CoordEvent`]s.
pub struct EventQueue {
    state: Mutex<State>,
    space: Condvar,
    rung: AtomicBool,
    doorbell: Doorbell,
    capacity: usize,
    /// A [`Self::try_push`] found the queue full since the last drain.
    refused: AtomicBool,
    /// Rung once the application takes an event after such a refusal.
    room: OnceLock<Doorbell>,
}

struct State {
    events: VecDeque<CoordEvent>,
    /// When each was received ([`Heard::short`]). Apart from the events:
    /// 2 bytes a slot, not 8.
    heard: VecDeque<u16>,
    closed: bool,
    high_water: usize,
}

impl EventQueue {
    /// A queue of `capacity` slots (allocated now) that rings `doorbell`.
    pub fn new(capacity: usize, doorbell: Doorbell) -> Self {
        Self {
            state: Mutex::new(State {
                events: VecDeque::with_capacity(capacity),
                heard: VecDeque::with_capacity(capacity),
                closed: false,
                high_water: 0,
            }),
            space: Condvar::new(),
            rung: AtomicBool::new(false),
            doorbell,
            capacity: capacity.max(1),
            refused: AtomicBool::new(false),
            room: OnceLock::new(),
        }
    }

    /// Worker side: `bell` is rung (on the application's thread; must not
    /// block) when the application takes an event after a
    /// [`Self::try_push`] found the queue full, so a worker that keeps
    /// what it could not push hands it over without polling. Once per
    /// queue: `false` when one is set already.
    pub fn set_room_bell(&self, bell: Doorbell) -> bool {
        self.room.set(bell).is_ok()
    }

    /// Worker side: appends `ev`, waiting while the queue is full, and
    /// rings the doorbell unless it is still rung. `false`: the queue is
    /// closed (the event is dropped).
    pub fn push(&self, ev: CoordEvent) -> bool {
        // Before the wait.
        let heard = Heard::now(0);
        let mut s = self.state.lock().unwrap();
        while s.events.len() >= self.capacity && !s.closed {
            s = self.space.wait(s).unwrap();
        }
        if s.closed {
            return false;
        }
        s.events.push_back(ev);
        s.heard.push_back(heard.short());
        s.high_water = s.high_water.max(s.events.len());
        drop(s);
        self.ring();
        true
    }

    /// Worker side, never waits: appends `ev` and rings the doorbell as
    /// [`Self::push`] does, unless the queue is full or closed (`Err(ev)`).
    /// For workers that must keep servicing their link while the
    /// application is behind (EZSP: ASH needs ACKs, and the host's own
    /// not-ready flow control then holds the NCP's callbacks).
    pub fn try_push(&self, ev: CoordEvent) -> Result<(), CoordEvent> {
        self.try_push_heard(ev, Heard::now(0))
    }

    /// [`Self::try_push`] of an event received at `heard`: a worker that
    /// kept what it could not push says when it came.
    pub fn try_push_heard(&self, ev: CoordEvent, heard: Heard) -> Result<(), CoordEvent> {
        let mut s = self.state.lock().unwrap();
        if s.closed {
            return Err(ev);
        }
        if s.events.len() >= self.capacity {
            self.refused.store(true, Ordering::SeqCst);
            return Err(ev);
        }
        s.events.push_back(ev);
        s.heard.push_back(heard.short());
        s.high_water = s.high_water.max(s.events.len());
        drop(s);
        self.ring();
        Ok(())
    }

    fn ring(&self) {
        if !self.rung.swap(true, Ordering::SeqCst) {
            (self.doorbell)();
        }
    }

    /// Application side, on the doorbell: hands up to `max` events to `f`,
    /// in order, and rings again when more remain. Returns how many.
    pub fn drain(&self, max: usize, mut f: impl FnMut(CoordEvent)) -> usize {
        self.drain_heard(max, |ev, _| f(ev))
    }

    /// [`Self::drain`], each event with the ms since it was received
    /// ([`Heard::since_short`]).
    pub fn drain_heard(&self, max: usize, mut f: impl FnMut(CoordEvent, u16)) -> usize {
        // Cleared first: an event pushed from now on rings again.
        self.rung.store(false, Ordering::SeqCst);
        let mut n = 0;
        while n < max {
            let ev = {
                let mut s = self.state.lock().unwrap();
                let ev = s.events.pop_front().zip(s.heard.pop_front());
                if ev.is_some() {
                    self.space.notify_one();
                }
                ev
            };
            let Some((ev, heard)) = ev else { return n };
            if self.refused.swap(false, Ordering::SeqCst) {
                self.room_freed();
            }
            f(ev, Heard::since_short(heard));
            n += 1;
        }
        if !self.state.lock().unwrap().events.is_empty() {
            self.ring();
        }
        n
    }

    /// Out of line: the stack check adds the worker's bell as its call
    /// (`tools/zrhp-stacks.sh`).
    #[inline(never)]
    fn room_freed(&self) {
        if let Some(bell) = self.room.get() {
            bell();
        }
    }

    /// No consumer any more: queued events are dropped, a waiting worker
    /// returns and later pushes fail.
    pub fn close(&self) {
        let mut s = self.state.lock().unwrap();
        s.closed = true;
        s.events.clear();
        s.heard.clear();
        self.space.notify_all();
    }

    /// Whether [`Self::close`] was called.
    pub fn is_closed(&self) -> bool {
        self.state.lock().unwrap().closed
    }

    /// Events queued now.
    pub fn len(&self) -> usize {
        self.state.lock().unwrap().events.len()
    }

    /// Whether no event is queued.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Most events queued at once.
    pub fn high_water(&self) -> usize {
        self.state.lock().unwrap().high_water
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    fn ev(n: u32) -> CoordEvent {
        CoordEvent::PermitJoin { remaining_s: n }
    }

    fn queue(capacity: usize) -> (Arc<EventQueue>, Arc<AtomicUsize>) {
        let rings = Arc::new(AtomicUsize::new(0));
        let r = rings.clone();
        let q = EventQueue::new(
            capacity,
            Box::new(move || {
                r.fetch_add(1, Ordering::SeqCst);
            }),
        );
        (Arc::new(q), rings)
    }

    #[test]
    fn one_doorbell_until_drained_and_again_while_events_remain() {
        let (q, rings) = queue(8);
        for n in 0..5 {
            assert!(q.push(ev(n)));
        }
        assert_eq!(rings.load(Ordering::SeqCst), 1);
        let mut got = Vec::new();
        assert_eq!(q.drain(3, |e| got.push(e)), 3);
        assert_eq!(got, [ev(0), ev(1), ev(2)]);
        // Two left: rung again.
        assert_eq!(rings.load(Ordering::SeqCst), 2);
        assert_eq!(q.drain(3, |e| got.push(e)), 2);
        assert_eq!(rings.load(Ordering::SeqCst), 2);
        assert!(q.push(ev(9)));
        assert_eq!(rings.load(Ordering::SeqCst), 3);
        assert_eq!(q.high_water(), 5);
    }

    #[test]
    fn a_full_queue_holds_the_worker_until_the_app_drains_it() {
        let (q, _) = queue(2);
        let w = q.clone();
        let worker = std::thread::spawn(move || (0..5).all(|n| w.push(ev(n))));
        let mut got = Vec::new();
        while got.len() < 5 {
            q.drain(EVENT_SLOTS, |e| got.push(e));
            assert!(q.len() <= 2);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(worker.join().unwrap());
        assert_eq!(got, (0..5).map(ev).collect::<Vec<_>>());
    }

    #[test]
    fn try_push_never_waits_and_refuses_when_full_or_closed() {
        let (q, rings) = queue(2);
        assert_eq!(q.try_push(ev(0)), Ok(()));
        assert_eq!(q.try_push(ev(1)), Ok(()));
        assert_eq!(q.try_push(ev(2)), Err(ev(2)));
        assert_eq!(rings.load(Ordering::SeqCst), 1);
        let mut got = Vec::new();
        q.drain(1, |e| got.push(e));
        assert_eq!(q.try_push(ev(2)), Ok(()));
        q.drain(EVENT_SLOTS, |e| got.push(e));
        assert_eq!(got, [ev(0), ev(1), ev(2)]);
        q.close();
        assert_eq!(q.try_push(ev(3)), Err(ev(3)));
    }

    /// The age an event is handed over with counts from when it was
    /// received: the time in the queue, and with a worker that held it
    /// while the queue was full.
    #[test]
    fn an_event_keeps_when_it_was_received() {
        let (q, _) = queue(1);
        let mut out = crate::worker::Outbox::new(q.clone());
        out.emit_heard(ev(0), Heard::now(0).earlier(Duration::from_secs(9)));
        out.emit(ev(1));
        std::thread::sleep(Duration::from_millis(30));
        let mut ages = Vec::new();
        while ages.len() < 2 {
            q.drain_heard(EVENT_SLOTS, |_, ms| ages.push(ms));
            out.flush();
        }
        assert!(ages[0] >= 9000 && (28..9000).contains(&ages[1]), "{ages:?}");
    }

    #[test]
    fn closing_releases_a_waiting_worker() {
        let (q, _) = queue(1);
        assert!(q.push(ev(0)));
        let w = q.clone();
        let worker = std::thread::spawn(move || w.push(ev(1)));
        std::thread::sleep(Duration::from_millis(20));
        q.close();
        assert!(!worker.join().unwrap());
        assert!(q.is_empty() && q.is_closed());
        assert!(!q.push(ev(2)));
    }

    #[test]
    fn a_refused_try_push_rings_the_room_bell_once_room_is_made() {
        let (q, _) = queue(1);
        let rooms = Arc::new(AtomicUsize::new(0));
        let r = rooms.clone();
        assert!(q.set_room_bell(Box::new(move || {
            r.fetch_add(1, Ordering::SeqCst);
        })));
        assert!(!q.set_room_bell(Box::new(|| {})));
        assert!(q.try_push(ev(1)).is_ok());
        // Room taken without a refusal: no bell.
        assert_eq!(q.drain(8, |_| {}), 1);
        assert_eq!(rooms.load(Ordering::SeqCst), 0);
        assert!(q.try_push(ev(2)).is_ok());
        assert!(q.try_push(ev(3)).is_err());
        assert!(q.try_push(ev(4)).is_err());
        assert_eq!(q.drain(8, |_| {}), 1);
        assert_eq!(rooms.load(Ordering::SeqCst), 1);
        assert_eq!(q.drain(8, |_| {}), 0);
        assert_eq!(rooms.load(Ordering::SeqCst), 1);
    }
}
