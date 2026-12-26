//! `std::sync::mpsc` as the hub uses it, in a fraction of its code: many
//! senders, one receiver, a queue under one mutex.
//!
//! std's channels are three implementations (an array, a list of blocks, a
//! rendezvous) chosen at run time, so every message type costs the
//! firmware all three, some 4 KB each time. Here a type costs a few
//! hundred bytes. The names, the results and the error types are std's;
//! what the hub does not use is left out: a bound of 0 (a rendezvous) and
//! the iterators.
//!
//! - Memory: a channel makes its lock and its condition variables when it
//!   is made (ESP-IDF allocates them at their first use), so that waiting
//!   and polling allocate nothing. A bounded one has the room of all its
//!   messages from the start too, as std's, and never allocates again. One
//!   without a bound keeps its messages in blocks of up to [`BLOCK`] (std:
//!   31) and an index of a few bytes a block: however many wait, it needs
//!   no large piece of a fragmented heap. A block goes back once it is
//!   read, the last one stays. An allocation that fails ends the program,
//!   as std's does.
//! - Nothing of a message runs under the lock (its `Drop`, its `Clone`):
//!   it is only moved. So no panic poisons it, and a message may hold ends
//!   of its own channel.

use std::cell::Cell;
use std::collections::VecDeque;
use std::marker::PhantomData;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

pub use std::sync::mpsc::{RecvError, RecvTimeoutError, SendError, TryRecvError, TrySendError};

/// Messages in a block of a channel without a bound.
const BLOCK: usize = 16;

/// The longest single wait; a longer one is several. ESP-IDF's
/// `pthread_cond_timedwait` counts in 32-bit milliseconds: from 24.8 days
/// on it would return at once, again and again. A wait without an end has
/// one too: `pthread_cond_wait` that cannot allocate the condition variable
/// returns at once and std does not see it, the timed one panics.
const LONGEST: Duration = Duration::from_secs(24 * 3600);

struct State<T> {
    /// The messages, oldest first: the block being read ...
    first: VecDeque<T>,
    /// ... and those after it, none of them empty; none while `first` is.
    later: VecDeque<VecDeque<T>>,
    senders: usize,
    receiver: bool,
    /// The receiver waits for a message.
    waiting: bool,
    /// Senders waiting for room.
    blocked: usize,
}

struct Chan<T> {
    state: Mutex<State<T>>,
    /// Messages it holds at most, if it has a bound: all in `first`.
    bound: Option<usize>,
    filled: Condvar,
    freed: Condvar,
}

impl<T> State<T> {
    fn push(&mut self, t: T, block: usize) {
        let last = self.later.back_mut().unwrap_or(&mut self.first);
        if last.len() < block {
            last.push_back(t);
        } else {
            let mut b = VecDeque::with_capacity(block);
            b.push_back(t);
            self.later.push_back(b);
        }
    }

    fn pop(&mut self) -> Option<T> {
        let t = self.first.pop_front()?;
        if self.first.is_empty()
            && let Some(b) = self.later.pop_front()
        {
            self.first = b;
            if self.later.is_empty() {
                self.later = VecDeque::new();
            }
        }
        Some(t)
    }
}

impl<T> Chan<T> {
    fn lock(&self) -> MutexGuard<'_, State<T>> {
        // Whatever happened to its last owner, the state is whole.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queues `t`; a full queue is waited for with `wait`.
    fn send(&self, t: T, wait: bool) -> Result<(), TrySendError<T>> {
        let mut s = self.lock();
        while s.receiver && self.bound.is_some_and(|n| s.first.len() >= n) {
            if !wait {
                return Err(TrySendError::Full(t));
            }
            s.blocked += 1;
            s = self
                .freed
                .wait_timeout(s, LONGEST)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
            s.blocked -= 1;
        }
        if !s.receiver {
            return Err(TrySendError::Disconnected(t));
        }
        s.push(t, self.bound.unwrap_or(BLOCK));
        let wake = s.waiting;
        drop(s);
        if wake {
            self.filled.notify_one();
        }
        Ok(())
    }

    /// The next message, waited for until `end` (`None`: for as long as
    /// there are senders). Out of line: its frame is not under what the
    /// caller does with the message (the lifecycle's thread has few bytes
    /// to spare).
    #[inline(never)]
    fn recv(&self, end: Option<Instant>) -> Result<T, RecvTimeoutError> {
        let mut s = self.lock();
        loop {
            if let Some(t) = s.pop() {
                let wake = s.blocked > 0;
                drop(s);
                if wake {
                    // All: ESP-IDF's `pthread_cond_signal` wakes the first
                    // in its list, the same one again until that has run,
                    // so that two signals can be one wake-up.
                    self.freed.notify_all();
                }
                return Ok(t);
            }
            if s.senders == 0 {
                return Err(RecvTimeoutError::Disconnected);
            }
            let left = end.map_or(LONGEST, |e| e.saturating_duration_since(Instant::now()));
            if left.is_zero() {
                return Err(RecvTimeoutError::Timeout);
            }
            s.waiting = true;
            s = self
                .filled
                .wait_timeout(s, left.min(LONGEST))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
            s.waiting = false;
        }
    }

    fn add_sender(&self) {
        self.lock().senders += 1;
    }

    fn drop_sender(&self) {
        let mut s = self.lock();
        s.senders -= 1;
        let wake = s.senders == 0 && s.waiting;
        drop(s);
        if wake {
            self.filled.notify_one();
        }
    }

    fn drop_receiver(&self) {
        let mut s = self.lock();
        s.receiver = false;
        let left = (std::mem::take(&mut s.first), std::mem::take(&mut s.later));
        let wake = s.blocked > 0;
        drop(s);
        if wake {
            self.freed.notify_all();
        }
        // Outside the lock: a message may hold a sender of this channel.
        drop(left);
    }
}

fn new<T>(bound: Option<usize>) -> Arc<Chan<T>> {
    let c = Arc::new(Chan {
        state: Mutex::new(State {
            first: VecDeque::with_capacity(bound.unwrap_or(0)),
            later: VecDeque::new(),
            senders: 1,
            receiver: true,
            waiting: false,
            blocked: 0,
        }),
        bound,
        filled: Condvar::new(),
        freed: Condvar::new(),
    });
    // Their first use, which allocates them on ESP-IDF.
    drop(c.lock());
    c.filled.notify_one();
    if bound.is_some() {
        c.freed.notify_one();
    }
    c
}

/// The sending side of [`channel`].
pub struct Sender<T>(Arc<Chan<T>>);

/// The sending side of [`sync_channel`].
pub struct SyncSender<T>(Arc<Chan<T>>);

/// The receiving side: one thread's, as std's (not `Sync`).
pub struct Receiver<T>(Arc<Chan<T>>, PhantomData<Cell<()>>);

/// A channel without a bound: sending never waits.
pub fn channel<T>() -> (Sender<T>, Receiver<T>) {
    let c = new(None);
    (Sender(c.clone()), Receiver(c, PhantomData))
}

/// A channel of `bound` messages (1 or more): sending waits for room.
pub fn sync_channel<T>(bound: usize) -> (SyncSender<T>, Receiver<T>) {
    assert!(bound > 0, "no rendezvous channel");
    let c = new(Some(bound));
    (SyncSender(c.clone()), Receiver(c, PhantomData))
}

impl<T> Sender<T> {
    /// Queues `t`; an error gives it back: the receiver is gone.
    pub fn send(&self, t: T) -> Result<(), SendError<T>> {
        gone(self.0.send(t, true))
    }
}

impl<T> SyncSender<T> {
    /// Queues `t`, waiting for room.
    pub fn send(&self, t: T) -> Result<(), SendError<T>> {
        gone(self.0.send(t, true))
    }

    /// Queues `t` if there is room now.
    pub fn try_send(&self, t: T) -> Result<(), TrySendError<T>> {
        self.0.send(t, false)
    }
}

fn gone<T>(r: Result<(), TrySendError<T>>) -> Result<(), SendError<T>> {
    r.map_err(|(TrySendError::Full(t) | TrySendError::Disconnected(t))| SendError(t))
}

impl<T> Receiver<T> {
    /// The next message, waited for as long as there are senders.
    pub fn recv(&self) -> Result<T, RecvError> {
        self.0.recv(None).map_err(|_| RecvError)
    }

    /// The next message, waited for `timeout` at most.
    pub fn recv_timeout(&self, timeout: Duration) -> Result<T, RecvTimeoutError> {
        self.0.recv(Instant::now().checked_add(timeout))
    }

    /// The next message if there is one.
    pub fn try_recv(&self) -> Result<T, TryRecvError> {
        self.recv_timeout(Duration::ZERO).map_err(|e| match e {
            RecvTimeoutError::Timeout => TryRecvError::Empty,
            RecvTimeoutError::Disconnected => TryRecvError::Disconnected,
        })
    }
}

impl<T> Clone for Sender<T> {
    fn clone(&self) -> Self {
        self.0.add_sender();
        Self(self.0.clone())
    }
}

impl<T> Clone for SyncSender<T> {
    fn clone(&self) -> Self {
        self.0.add_sender();
        Self(self.0.clone())
    }
}

impl<T> Drop for Sender<T> {
    fn drop(&mut self) {
        self.0.drop_sender();
    }
}

impl<T> Drop for SyncSender<T> {
    fn drop(&mut self) {
        self.0.drop_sender();
    }
}

impl<T> Drop for Receiver<T> {
    fn drop(&mut self) {
        self.0.drop_receiver();
    }
}

#[cfg(test)]
mod tests {
    /// The same assertions on std's channels and on these.
    macro_rules! suite {
        ($name:ident, $imp:path) => {
            mod $name {
                use std::sync::Arc;
                use std::sync::atomic::{AtomicUsize, Ordering};
                use std::thread;
                use std::time::{Duration, Instant};

                use $imp::{
                    RecvError, RecvTimeoutError, SendError, Sender, TryRecvError, TrySendError,
                    channel, sync_channel,
                };

                const LONG: Duration = Duration::from_secs(20);

                #[test]
                fn messages_come_in_order_and_outlive_their_senders() {
                    let (tx, rx) = channel();
                    assert_eq!(rx.try_recv(), Err(TryRecvError::Empty));
                    let other = tx.clone();
                    for i in 0..40 {
                        if i % 2 == 0 { &tx } else { &other }.send(i).unwrap();
                    }
                    drop((tx, other));
                    assert!((0..40).all(|i| if i % 2 == 0 {
                        rx.recv() == Ok(i)
                    } else {
                        rx.try_recv() == Ok(i)
                    }));
                    assert_eq!(rx.recv(), Err(RecvError));
                    assert_eq!(rx.try_recv(), Err(TryRecvError::Disconnected));
                    assert_eq!(
                        rx.recv_timeout(LONG),
                        Err(RecvTimeoutError::Disconnected),
                        "at once"
                    );
                }

                #[test]
                fn a_timeout_is_waited_out_and_a_message_ends_it() {
                    let (tx, rx) = channel();
                    let t = Instant::now();
                    assert_eq!(
                        rx.recv_timeout(Duration::from_millis(60)),
                        Err(RecvTimeoutError::Timeout)
                    );
                    assert!(t.elapsed() >= Duration::from_millis(60));
                    let h = thread::spawn(move || {
                        thread::sleep(Duration::from_millis(50));
                        tx.send(7).unwrap();
                        thread::sleep(Duration::from_millis(50));
                    });
                    assert_eq!(rx.recv_timeout(LONG), Ok(7));
                    assert_eq!(
                        rx.recv_timeout(Duration::MAX),
                        Err(RecvTimeoutError::Disconnected),
                        "its sender went"
                    );
                    h.join().unwrap();
                }

                #[test]
                fn a_receiver_gone_gives_messages_back_and_drops_what_waited() {
                    struct Counted(
                        Arc<AtomicUsize>,
                        #[allow(dead_code)] Option<Sender<Counted>>,
                    );
                    impl Drop for Counted {
                        fn drop(&mut self) {
                            self.0.fetch_add(1, Ordering::SeqCst);
                        }
                    }
                    let n = Arc::new(AtomicUsize::new(0));
                    let (tx, rx) = channel();
                    // A message that holds a sender of its own channel.
                    tx.send(Counted(n.clone(), Some(tx.clone()))).ok().unwrap();
                    tx.send(Counted(n.clone(), None)).ok().unwrap();
                    drop(rx);
                    assert_eq!(n.load(Ordering::SeqCst), 2);
                    let SendError(back) = tx.send(Counted(n.clone(), None)).err().unwrap();
                    assert_eq!(n.load(Ordering::SeqCst), 2);
                    drop(back);
                    assert_eq!(n.load(Ordering::SeqCst), 3);
                }

                #[test]
                fn a_bound_holds() {
                    let (tx, rx) = sync_channel(2);
                    tx.send(1).unwrap();
                    tx.try_send(2).unwrap();
                    assert_eq!(tx.try_send(3), Err(TrySendError::Full(3)));
                    let sent = Arc::new(AtomicUsize::new(0));
                    let waiting: Vec<_> = (0..3)
                        .map(|i| {
                            let (tx, sent) = (tx.clone(), sent.clone());
                            thread::spawn(move || {
                                let r = tx.send(10 + i);
                                sent.fetch_add(1, Ordering::SeqCst);
                                r
                            })
                        })
                        .collect();
                    thread::sleep(Duration::from_millis(80));
                    assert_eq!(sent.load(Ordering::SeqCst), 0, "they wait for room");
                    assert_eq!((rx.recv(), rx.recv()), (Ok(1), Ok(2)));
                    let mut got: Vec<i32> =
                        (0..3).map(|_| rx.recv_timeout(LONG).unwrap()).collect();
                    got.sort();
                    assert_eq!(got, [10, 11, 12]);
                    assert!(waiting.into_iter().all(|h| h.join().unwrap().is_ok()));
                    // The receiver goes while one waits.
                    (tx.send(4).unwrap(), tx.send(5).unwrap());
                    let h = thread::spawn(move || (tx.send(6), tx.try_send(7)));
                    thread::sleep(Duration::from_millis(50));
                    drop(rx);
                    assert_eq!(
                        h.join().unwrap(),
                        (Err(SendError(6)), Err(TrySendError::Disconnected(7)))
                    );
                }

                /// The receiver goes at any moment while senders send, wait
                /// for room and go: every message ends once (received,
                /// given back or dropped with the queue), every thread ends.
                #[test]
                fn a_receiver_that_goes_at_any_moment_leaves_nobody_waiting() {
                    struct Counted(Arc<AtomicUsize>);
                    impl Drop for Counted {
                        fn drop(&mut self) {
                            self.0.fetch_add(1, Ordering::SeqCst);
                        }
                    }
                    for round in 0..400 {
                        let ended = Arc::new(AtomicUsize::new(0));
                        let (tx, rx) = sync_channel(1 + round % 3);
                        let (utx, urx) = channel();
                        let threads: Vec<_> = (0..4)
                            .map(|t| {
                                let (tx, utx, ended) = (tx.clone(), utx.clone(), ended.clone());
                                thread::spawn(move || {
                                    let mut back = 0;
                                    for i in 0..50 {
                                        back += usize::from(match (t + i) % 3 {
                                            0 => utx.send(Counted(ended.clone())).is_err(),
                                            1 => tx.send(Counted(ended.clone())).is_err(),
                                            _ => tx.try_send(Counted(ended.clone())).is_err(),
                                        });
                                    }
                                    back
                                })
                            })
                            .collect();
                        drop((tx, utx));
                        let mut got = 0;
                        for i in 0..round % 120 {
                            got += match i % 4 {
                                0 => usize::from(urx.try_recv().is_ok()),
                                1 => usize::from(
                                    rx.recv_timeout(Duration::from_micros(i as u64)).is_ok(),
                                ),
                                _ => usize::from(rx.recv().is_ok()),
                            };
                        }
                        drop((rx, urx));
                        let back: usize = threads.into_iter().map(|h| h.join().unwrap()).sum();
                        assert!(got + back <= 200);
                        assert_eq!(ended.load(Ordering::SeqCst), 200);
                    }
                }

                #[test]
                fn a_thread_that_panics_is_a_side_that_went() {
                    let (tx, rx) = channel::<u32>();
                    let other = tx.clone();
                    let h = thread::spawn(move || {
                        tx.send(1).unwrap();
                        panic!("the sender's");
                    });
                    assert!(h.join().is_err());
                    other.send(2).unwrap();
                    drop(other);
                    assert_eq!(
                        (rx.recv(), rx.recv(), rx.recv()),
                        (Ok(1), Ok(2), Err(RecvError))
                    );
                    let (tx, rx) = sync_channel::<u32>(1);
                    let h = thread::spawn(move || {
                        rx.recv().unwrap();
                        panic!("the receiver's");
                    });
                    tx.send(1).unwrap();
                    assert!(h.join().is_err());
                    assert!(tx.send(2).is_err() || tx.send(3).is_err());
                    assert_eq!(tx.send(4), Err(SendError(4)));
                }

                #[test]
                fn nothing_is_lost_among_many_senders() {
                    const N: usize = 4000;
                    for bound in [1, 3] {
                        let (tx, rx) = sync_channel(bound);
                        let (utx, urx) = channel();
                        let threads: Vec<_> = (0..4)
                            .map(|t| {
                                let (tx, utx) = (tx.clone(), utx.clone());
                                thread::spawn(move || {
                                    for i in 0..N {
                                        tx.send((t, i)).unwrap();
                                        utx.send((t, i)).unwrap();
                                    }
                                })
                            })
                            .collect();
                        drop((tx, utx));
                        for rx in [rx, urx] {
                            let mut next = [0; 4];
                            while let Ok((t, i)) = rx.recv_timeout(LONG) {
                                assert_eq!(i, next[t], "each sender's in its order");
                                next[t] += 1;
                            }
                            assert_eq!(next, [N; 4]);
                        }
                        threads.into_iter().for_each(|h| h.join().unwrap());
                    }
                }
            }
        };
    }

    suite!(std_channels, std::sync::mpsc);
    suite!(these, crate::mpsc);
}
