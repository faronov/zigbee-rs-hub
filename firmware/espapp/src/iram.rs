//! The classic ESP32's IRAM as a second heap for Rust data: images without
//! PSRAM whose sdkconfig list has `firmware/gateway/sdkconfig.iram-heap`
//! (`CONFIG_ESP32_IRAM_AS_8BIT_ACCESSIBLE_MEMORY`, one core). docs/iram-heap.md.
//!
//! The IRAM no code uses and the second core's cache are heap with
//! `MALLOC_CAP_IRAM_8BIT` and neither `MALLOC_CAP_DEFAULT`, `_8BIT` nor
//! `_DMA`: `malloc`, drivers' and DMA buffers and thread stacks never get it
//! (the two C allocations that can: docs/iram-heap.md), and what counts DRAM
//! (`logs::DRAM_CAPS`, the admission checks) does not see it. [`crate::alloc`] places blocks by `hub_core::iram_heap`.

use core::sync::atomic::{AtomicUsize, Ordering};

use esp_idf_svc::sys;
use hub_core::iram_heap::Pool;

pub const CAPS: u32 = sys::MALLOC_CAP_INTERNAL | sys::MALLOC_CAP_IRAM_8BIT;

/// Where the heap can be: the second core's cache and SRAM0's IRAM.
const ADDRESSES: core::ops::Range<usize> = 0x4007_8000..0x400A_0000;

/// Blocks that prefer IRAM and DRAM took since boot (new, or resized there),
/// and their bytes.
static TO_DRAM: AtomicUsize = AtomicUsize::new(0);
static TO_DRAM_BYTES: AtomicUsize = AtomicUsize::new(0);

/// The heap a Rust block is in.
pub fn pool(p: *const u8) -> Pool {
    if ADDRESSES.contains(&(p as usize)) { Pool::Iram } else { Pool::Dram }
}

/// The caps a Rust block is asked with.
pub const fn caps(pool: Pool) -> u32 {
    match pool {
        Pool::Iram => CAPS,
        Pool::Dram => sys::MALLOC_CAP_DEFAULT,
    }
}

/// Counted, never logged (a log line allocates).
pub(crate) fn missed(bytes: usize) {
    TO_DRAM.fetch_add(1, Ordering::Relaxed);
    TO_DRAM_BYTES.fetch_add(bytes, Ordering::Relaxed);
}

/// The IRAM heap (`hub/system` `heap.iram`, `mem` on the console).
pub struct Stats {
    pub total: usize,
    pub free: usize,
    pub min_free: usize,
    pub largest_block: usize,
    /// Blocks that prefer it and DRAM took since boot (new, or resized
    /// there: a growing one counts each time), and their bytes.
    pub to_dram: (usize, usize),
}

pub fn stats() -> Stats {
    unsafe {
        Stats {
            total: sys::heap_caps_get_total_size(sys::MALLOC_CAP_IRAM_8BIT),
            free: sys::heap_caps_get_free_size(sys::MALLOC_CAP_IRAM_8BIT),
            min_free: sys::heap_caps_get_minimum_free_size(sys::MALLOC_CAP_IRAM_8BIT),
            largest_block: sys::heap_caps_get_largest_free_block(sys::MALLOC_CAP_IRAM_8BIT),
            to_dram: (TO_DRAM.load(Ordering::Relaxed), TO_DRAM_BYTES.load(Ordering::Relaxed)),
        }
    }
}
