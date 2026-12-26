//! What the hub's channel (`hub_coord::mpsc`) takes from the heap, against
//! std's, and what it does when the heap has no large block left: the
//! images without PSRAM live with a few 10 KB blocks at best.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use hub_coord::mpsc;

struct Counting;

thread_local! {
    static LIVE: Cell<isize> = const { Cell::new(0) };
    static CALLS: Cell<usize> = const { Cell::new(0) };
    static LARGEST: Cell<usize> = const { Cell::new(0) };
    /// No block larger than this is given.
    static LIMIT: Cell<usize> = const { Cell::new(usize::MAX) };
}

// SAFETY: `System`'s, refusing some.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if l.size() > LIMIT.get() {
            return std::ptr::null_mut();
        }
        LIVE.set(LIVE.get() + l.size() as isize);
        CALLS.set(CALLS.get() + 1);
        LARGEST.set(LARGEST.get().max(l.size()));
        unsafe { System.alloc(l) }
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        LIVE.set(LIVE.get() - l.size() as isize);
        unsafe { System.dealloc(p, l) }
    }
}

#[global_allocator]
static HEAP: Counting = Counting;

type Message = [u8; 64];
const M: Message = [7; 64];

/// The largest block and what is kept, in bytes, of `$n` messages waiting
/// in a channel of `$imp`, taken again.
macro_rules! burst {
    ($imp:path, $n:expr) => {{
        use $imp as imp;
        let (tx, rx) = imp::channel::<Message>();
        tx.send(M).unwrap();
        rx.recv().unwrap();
        let before = LIVE.get();
        LARGEST.set(0);
        (0..$n).for_each(|_| tx.send(M).unwrap());
        (0..$n).for_each(|_| assert_eq!(rx.try_recv(), Ok(M)));
        (LARGEST.get(), LIVE.get() - before)
    }};
}

#[test]
fn a_queue_that_grew_gives_its_room_back() {
    for n in [9, 32, 500] {
        let (_, kept) = burst!(hub_coord::mpsc, n);
        assert!(kept <= 0, "{n} messages: {kept} B kept");
    }
}

#[test]
fn up_to_32_waiting_messages_need_no_larger_block_than_stds() {
    for n in [1, 8, 16, 32] {
        let (ours, _) = burst!(hub_coord::mpsc, n);
        // std's first block is there from the first message on.
        LARGEST.set(0);
        let (tx, _rx) = std::sync::mpsc::channel::<Message>();
        tx.send(M).unwrap();
        assert!(
            ours <= LARGEST.get(),
            "{n} messages: {ours} B, std's {} B",
            LARGEST.get()
        );
    }
}

#[test]
fn without_a_block_to_double_it_grows_by_the_message() {
    let (tx, rx) = mpsc::channel::<Message>();
    (0..64).for_each(|_| tx.send(M).unwrap());
    // Room for 80 messages in one block, not for 128.
    LIMIT.set(80 * size_of::<Message>());
    (64..80).for_each(|_| tx.send(M).unwrap());
    LIMIT.set(usize::MAX);
    assert_eq!((0..80).filter(|_| rx.try_recv() == Ok(M)).count(), 80);
    assert_eq!(rx.try_recv(), Err(mpsc::TryRecvError::Empty));
}

#[test]
fn a_bounded_channel_never_allocates_for_a_message() {
    let (tx, rx) = mpsc::sync_channel::<Message>(20);
    // The lock's own (macOS).
    tx.send(M).unwrap();
    rx.recv().unwrap();
    let calls = CALLS.get();
    for _ in 0..3 {
        (0..20).for_each(|_| tx.try_send(M).unwrap());
        assert!(tx.try_send(M).is_err());
        (0..20).for_each(|_| assert_eq!(rx.recv(), Ok(M)));
    }
    assert_eq!(CALLS.get(), calls);
}
