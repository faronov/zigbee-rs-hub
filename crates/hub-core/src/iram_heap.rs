//! Which of a classic ESP32's two heaps a Rust block goes to, in an image
//! that uses the IRAM as a second heap (docs/iram-heap.md; the allocator is
//! `firmware/espapp/src/alloc.rs`).
//!
//! The IRAM takes aligned 32-bit loads and stores; the others are emulated
//! by an exception handler at about 200 cycles each. So blocks of
//! word-aligned types (records, maps, `Arc`s, vectors of structures) prefer
//! it, and byte data (`String`, `Vec<u8>`: I/O buffers, frames, JSON) prefer
//! DRAM. Neither preference fails an allocation the other heap can take.

/// A heap of internal RAM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pool {
    /// Byte-accessible, DMA-capable: also C code's, the drivers' and every
    /// thread stack's.
    Dram,
    /// Rust data only.
    Iram,
}

/// The largest block that prefers IRAM: larger ones are tables and buffers
/// that would split the smaller heap.
pub const IRAM_BLOCK_MAX: usize = 8 * 1024;

impl Pool {
    /// The heap a block prefers.
    pub const fn preferred(align: usize, size: usize) -> Self {
        if align >= 4 && size <= IRAM_BLOCK_MAX { Self::Iram } else { Self::Dram }
    }

    const fn other(self) -> Self {
        match self {
            Self::Dram => Self::Iram,
            Self::Iram => Self::Dram,
        }
    }
}

/// A new block: from the heap it prefers, else from the other (`take`
/// allocates from one heap). With the heap that had it.
pub fn place<T>(align: usize, size: usize, mut take: impl FnMut(Pool) -> Option<T>) -> Option<(T, Pool)> {
    let first = Pool::preferred(align, size);
    take(first).map(|b| (b, first)).or_else(|| take(first.other()).map(|b| (b, first.other())))
}

/// A block of `here` resized: it stays in its heap while its new size
/// prefers it, else it moves; whichever fails, the other way is tried
/// (`stay` resizes in the block's heap, `take` moves it to another one).
/// With the heap it is in then.
pub fn resize<T>(here: Pool, align: usize, size: usize, stay: impl FnOnce() -> Option<T>, take: impl FnOnce(Pool) -> Option<T>) -> Option<(T, Pool)> {
    let stay = || stay().map(|b| (b, here));
    let take = || take(here.other()).map(|b| (b, here.other()));
    if Pool::preferred(align, size) == here { stay().or_else(take) } else { take().or_else(stay) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_prefer_iram_and_byte_data_dram() {
        assert_eq!(Pool::preferred(4, 40), Pool::Iram);
        assert_eq!(Pool::preferred(8, IRAM_BLOCK_MAX), Pool::Iram);
        assert_eq!(Pool::preferred(4, IRAM_BLOCK_MAX + 1), Pool::Dram);
        assert_eq!(Pool::preferred(1, 8), Pool::Dram);
        assert_eq!(Pool::preferred(2, 64), Pool::Dram);
    }

    /// Bytes left in DRAM and in IRAM.
    fn from(left: [usize; 2], size: usize) -> impl FnMut(Pool) -> Option<Pool> {
        move |p| (left[p as usize] >= size).then_some(p)
    }

    #[test]
    fn a_full_heap_sends_the_block_to_the_other() {
        assert_eq!(place(4, 40, from([100, 100], 40)), Some((Pool::Iram, Pool::Iram)));
        assert_eq!(place(4, 40, from([100, 0], 40)), Some((Pool::Dram, Pool::Dram)));
        assert_eq!(place(1, 40, from([100, 100], 40)), Some((Pool::Dram, Pool::Dram)));
        assert_eq!(place(1, 40, from([0, 100], 40)), Some((Pool::Iram, Pool::Iram)));
        assert_eq!(place(1, 40, from([0, 0], 40)), None);
    }

    #[test]
    fn a_resized_block_moves_only_when_it_outgrows_its_heap_or_it_is_full() {
        let grow = |here, align, size, left: [usize; 2]| {
            resize(here, align, size, || (left[here as usize] >= size).then_some("stays"), |p| from(left, size)(p).map(|_| "moves"))
        };
        let big = IRAM_BLOCK_MAX * 2;
        assert_eq!(grow(Pool::Iram, 4, 80, [100, 100]), Some(("stays", Pool::Iram)));
        assert_eq!(grow(Pool::Iram, 4, 80, [100, 0]), Some(("moves", Pool::Dram)));
        assert_eq!(grow(Pool::Iram, 4, big, [big, big]), Some(("moves", Pool::Dram)));
        assert_eq!(grow(Pool::Iram, 4, big, [0, big]), Some(("stays", Pool::Iram)));
        // Records that had to go to DRAM come back once there is room.
        assert_eq!(grow(Pool::Dram, 4, 80, [100, 100]), Some(("moves", Pool::Iram)));
        assert_eq!(grow(Pool::Dram, 1, 80, [100, 100]), Some(("stays", Pool::Dram)));
        assert_eq!(grow(Pool::Dram, 1, 80, [0, 0]), None);
    }
}
