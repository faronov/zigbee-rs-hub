//! This test binary's allocator: counts the heap of the thread allocating
//! (each test runs on its own thread; the engine runs on the test's), its
//! peak and its largest single request (the block a fragmented no-PSRAM
//! heap must have in one piece).

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct Counting;

thread_local! {
    static LIVE: Cell<isize> = const { Cell::new(0) };
    static PEAK: Cell<isize> = const { Cell::new(0) };
    static LARGEST: Cell<usize> = const { Cell::new(0) };
    static BLOCKS: Cell<isize> = const { Cell::new(0) };
}

fn count(d: isize) {
    let esp = ((d.abs() + 3) / 4 * 4).max(12) + 4;
    let _ = BLOCKS.try_with(|b| b.set(b.get() + if d > 0 { esp } else { -esp }));
    let _ = LIVE.try_with(|l| {
        let v = l.get() + d;
        l.set(v);
        let _ = PEAK.try_with(|p| p.set(p.get().max(v)));
    });
    if d > 0 {
        let _ = LARGEST.try_with(|l| l.set(l.get().max(d as usize)));
    }
}

// `realloc` is the default one (allocate, copy, free): its peak counts both.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(l) };
        if !p.is_null() {
            count(l.size() as isize);
        }
        p
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        let p = unsafe { System.alloc_zeroed(l) };
        if !p.is_null() {
            count(l.size() as isize);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) };
        count(-(l.size() as isize));
    }
}

#[global_allocator]
static A: Counting = Counting;

/// The thread's live heap.
pub fn live() -> isize {
    LIVE.with(Cell::get)
}

/// Runs `f`; what it allocated beyond what was live before, at most.
pub fn peak_of<R>(f: impl FnOnce() -> R) -> (R, isize) {
    let (r, peak, _) = peak_and_largest(f);
    (r, peak)
}

/// [`peak_of`] and the largest single request `f` made.
pub fn peak_and_largest<R>(f: impl FnOnce() -> R) -> (R, isize, usize) {
    let base = live();
    PEAK.with(|p| p.set(base));
    LARGEST.with(|l| l.set(0));
    let r = f();
    (r, PEAK.with(Cell::get) - base, LARGEST.with(Cell::get))
}

/// The live heap as the ESP32's allocator has it.
pub fn blocks() -> isize {
    BLOCKS.with(Cell::get)
}
