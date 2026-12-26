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

/// `$n` messages waiting in a channel without a bound of `$imp`, then
/// taken: the largest block it asked for and the bytes it keeps.
macro_rules! burst {
    ($imp:path, $n:expr) => {{
        use $imp as imp;
        let (tx, rx) = imp::channel::<Message>();
        let before = LIVE.get();
        LARGEST.set(0);
        (0..$n).for_each(|_| tx.send(M).unwrap());
        assert_eq!((0..$n).filter(|_| rx.try_recv() == Ok(M)).count(), $n);
        assert!(rx.try_recv().is_err());
        (LARGEST.get(), LIVE.get() - before)
    }};
}

/// A heap without a piece larger than std's block of 31 messages: whatever
/// std can queue there, this can. A session's budget without PSRAM (20 KiB,
/// 64 B and its text a request) admits some 160 small requests.
#[test]
fn a_burst_needs_no_larger_piece_of_the_heap_than_stds() {
    let (piece, _) = burst!(std::sync::mpsc, 160);
    LIMIT.set(piece);
    for n in [1, 31, 160, 1000] {
        burst!(std::sync::mpsc, n);
        burst!(hub_coord::mpsc, n);
    }
    LIMIT.set(usize::MAX);
}

#[test]
fn a_queue_that_grew_gives_its_blocks_back() {
    for n in [1, 17, 160, 1000] {
        let (_, kept) = burst!(hub_coord::mpsc, n);
        let (_, stds) = burst!(std::sync::mpsc, n);
        assert!(
            kept <= 16 * size_of::<Message>() as isize,
            "{n} messages: {kept} B kept"
        );
        assert!(kept <= stds, "{n} messages: {kept} B kept, std {stds} B");
    }
}

/// Blocks are read in order, also while others are filled.
#[test]
fn the_order_holds_over_the_blocks() {
    let (tx, rx) = mpsc::channel();
    let (mut sent, mut read) = (0, 0);
    for (send, take) in [(40, 10), (1, 25), (100, 106), (16, 16), (17, 1), (3, 19)] {
        for _ in 0..send {
            tx.send(sent).unwrap();
            sent += 1;
        }
        for _ in 0..take {
            assert_eq!(rx.try_recv(), Ok(read));
            read += 1;
        }
    }
    assert_eq!(
        (sent, rx.try_recv()),
        (read, Err(mpsc::TryRecvError::Empty))
    );
}
