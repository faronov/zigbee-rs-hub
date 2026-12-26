//! The channel's own tests (`src/mpsc.rs`) once more on a lock and a
//! condition variable as ESP-IDF 5.5.6 has them (std's over its pthreads),
//! which differ from the host's:
//!
//! - both allocate at their first use;
//! - a signal goes to the first waiter in the list, which stays the first
//!   until it has run: two signals can be one wake-up;
//! - a timeout is counted in 32-bit milliseconds.
//!
//! `std` below is this file, so `src/mpsc.rs` is compiled as it is, with
//! `std::sync` from here.

extern crate self as std;
extern crate std as real;

pub use real::{cell, collections, marker, mem, thread, time};

#[path = "../src/mpsc.rs"]
#[allow(dead_code)]
mod mpsc;

pub mod sync {
    pub use real::sync::{Arc, PoisonError, atomic, mpsc};

    use real::boxed::Box;
    use real::collections::VecDeque;
    use real::ops::{Deref, DerefMut};
    use real::sync as host;
    use real::time::Duration;

    /// What ESP-IDF allocates at an object's first use.
    #[derive(Default)]
    struct FirstUse(host::OnceLock<Box<[u8; 100]>>);

    impl FirstUse {
        fn used(&self) {
            self.0.get_or_init(|| {
                crate::may_allocate();
                Box::new([0; 100])
            });
        }
    }

    pub struct Mutex<T>(host::Mutex<T>, FirstUse);
    pub struct MutexGuard<'a, T>(Option<host::MutexGuard<'a, T>>, &'a Mutex<T>);

    impl<T> Mutex<T> {
        pub fn new(t: T) -> Self {
            Self(host::Mutex::new(t), FirstUse::default())
        }

        pub fn lock(&self) -> host::LockResult<MutexGuard<'_, T>> {
            self.1.used();
            match self.0.lock() {
                Ok(g) => Ok(MutexGuard(Some(g), self)),
                Err(e) => Err(PoisonError::new(MutexGuard(Some(e.into_inner()), self))),
            }
        }
    }

    impl<T> Deref for MutexGuard<'_, T> {
        type Target = T;
        fn deref(&self) -> &T {
            self.0.as_ref().unwrap()
        }
    }

    impl<T> DerefMut for MutexGuard<'_, T> {
        fn deref_mut(&mut self) -> &mut T {
            self.0.as_mut().unwrap()
        }
    }

    /// A waiter's semaphore (on its stack there), given or not.
    type Waiter = Arc<(host::Mutex<bool>, host::Condvar)>;

    #[derive(Default)]
    pub struct Condvar(host::Mutex<VecDeque<Waiter>>, FirstUse);

    fn give(w: &Waiter) {
        *w.0.lock().unwrap() = true;
        w.1.notify_one();
    }

    impl Condvar {
        pub fn new() -> Self {
            Self::default()
        }

        pub fn notify_one(&self) {
            self.1.used();
            self.0.lock().unwrap().front().into_iter().for_each(give);
        }

        pub fn notify_all(&self) {
            self.1.used();
            self.0.lock().unwrap().iter().for_each(give);
        }

        pub fn wait_timeout<'a, T>(
            &self,
            mut g: MutexGuard<'a, T>,
            timeout: Duration,
        ) -> host::LockResult<(MutexGuard<'a, T>, ())> {
            self.1.used();
            let ms = timeout.as_micros().div_ceil(1000) as i32;
            if ms <= 0 {
                return Ok((g, ()));
            }
            let me = Waiter::default();
            self.0.lock().unwrap().push_back(me.clone());
            drop(g.0.take());
            let given = me.0.lock().unwrap();
            let wait = Duration::from_millis(ms as u64);
            drop(me.1.wait_timeout_while(given, wait, |given| !*given));
            self.0.lock().unwrap().retain(|w| !Arc::ptr_eq(w, &me));
            g.1.lock()
                .map(|g| (g, ()))
                .map_err(|e| PoisonError::new((e.into_inner(), ())))
        }
    }
}

thread_local! {
    static NO_MEMORY: cell::Cell<bool> = const { cell::Cell::new(false) };
}

/// The first use of a lock or a condition variable without memory for it
/// restarts the hub.
fn may_allocate() {
    assert!(
        !NO_MEMORY.replace(false),
        "no memory at a first use: the hub restarts"
    );
}

/// `f` on a thread that finds no memory for a first use.
fn without_memory<R: Send + 'static>(
    f: impl FnOnce() -> R + Send + 'static,
) -> thread::JoinHandle<R> {
    thread::spawn(|| {
        NO_MEMORY.set(true);
        f()
    })
}

#[test]
fn polling_a_fresh_channel_allocates_nothing() {
    use mpsc::TryRecvError::Empty;
    without_memory(|| {
        NO_MEMORY.set(false);
        let (_tx, rx) = mpsc::sync_channel::<u8>(1);
        let (_utx, urx) = mpsc::channel::<u8>();
        NO_MEMORY.set(true);
        assert_eq!((rx.try_recv(), urx.try_recv()), (Err(Empty), Err(Empty)));
    })
    .join()
    .unwrap();
}

#[test]
fn the_first_wait_and_the_first_wake_up_allocate_nothing() {
    use mpsc::RecvTimeoutError::Timeout;
    use time::Duration;
    let (tx, rx) = mpsc::sync_channel::<u8>(1);
    let (utx, urx) = mpsc::channel::<u8>();
    without_memory(move || {
        let ms = Duration::from_millis(1);
        assert_eq!(
            (rx.recv_timeout(ms), urx.recv_timeout(ms)),
            (Err(Timeout), Err(Timeout))
        );
        // The second one waits for room.
        let full = without_memory(move || (tx.send(1), tx.send(2)));
        thread::sleep(Duration::from_millis(50));
        assert_eq!((rx.recv(), rx.recv()), (Ok(1), Ok(2)));
        assert_eq!(full.join().unwrap(), (Ok(()), Ok(())));
        let wakes = without_memory(move || {
            thread::sleep(Duration::from_millis(50));
            utx.send(3)
        });
        assert_eq!(urx.recv(), Ok(3));
        assert_eq!(wakes.join().unwrap(), Ok(()));
    })
    .join()
    .unwrap();
}
