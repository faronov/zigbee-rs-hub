//! Rust heap allocator that prefers PSRAM when the module has it.
//!
//! ESP-IDF's `malloc` keeps every request below
//! `CONFIG_SPIRAM_MALLOC_ALWAYSINTERNAL` in internal RAM. The hub's data are
//! many small Rust allocations (decoded definitions, device records, JSON
//! values), so on an S3 with PSRAM they filled the ~120 KB of internal heap
//! while the 2 MB of PSRAM stayed empty (an N4R2 board: 4 KB internal free a
//! minute after a fresh boot, every maintenance request refused). Rust data
//! never needs internal RAM here: it is not touched by IRAM interrupt
//! handlers, flash writes copy a PSRAM source through a bounce buffer, and
//! thread stacks are allocated by FreeRTOS, not through this allocator.
//!
//! Atomics are the exception the image is built for: on the S3 the S32C1I
//! instruction (compare-and-set, behind every atomic read-modify-write) is
//! not atomic between the two cores on PSRAM. ESP-IDF builds its own C code
//! without it (`CONFIG_STDATOMIC_S32C1I_SPIRAM_WORKAROUND`): its `__atomic_*`
//! functions take a lock for PSRAM addresses. With S32C1I, every `Arc`
//! count, channel index and lazily created `Mutex` in this heap could race
//! between the cores: lost updates, a channel slot claimed twice, two
//! threads in one mutex, then freed memory in use (the likely cause of
//! zeroed `Sender`s, failed mutex unlocks, cache and MMU faults under load).
//! `.cargo/config.toml` turns the instruction off for all Rust code (std
//! included), so Rust atomics call those functions too; `hub atomics` on the
//! console checks it. The classic ESP32 (Dongle-M) has the same issue
//! and the same flag.
//!
//! Without PSRAM (or before [`init`]) every request goes to the default
//! heap, as before. An image built without PSRAM support (the no-PSRAM
//! profile, `CONFIG_SPIRAM` off) keeps S32C1I (atomic on internal RAM;
//! ESP-IDF then has no `__atomic_*` functions to call) and counts the Rust
//! heap ([`rust_heap`]): its only RAM is shared with Wi-Fi, lwIP and the
//! drivers.
//!
//! Such an image may have the classic ESP32's IRAM as a second heap
//! ([`crate::iram`], docs/iram-heap.md): blocks are placed by
//! `hub_core::iram_heap`. There S32C1I and the FPU's loads and stores do
//! not work and fail silently, so it is built without both.

#[cfg(all(target_feature = "s32c1i", esp_idf_spiram))]
compile_error!(
    "Rust atomics would use S32C1I, which is not atomic on PSRAM: build the firmware from its directory \
     (firmware/hub, firmware/donglem: their .cargo/config.toml sets -C target-feature=-s32c1i)"
);

#[cfg(all(any(target_feature = "s32c1i", target_feature = "fp"), esp_idf_esp32_iram_as_8bit_accessible_memory))]
compile_error!(
    "Rust data in IRAM would be corrupted silently by S32C1I and the FPU's loads and stores: build the firmware \
     from its directory (firmware/gw03: its .cargo/config.toml sets -C target-feature=-s32c1i,-fp)"
);

use core::alloc::{GlobalAlloc, Layout};
use core::ffi::c_void;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use esp_idf_svc::sys;

static PSRAM: AtomicBool = AtomicBool::new(false);

/// `malloc`'s alignment on the S3 (larger alignments go through
/// `heap_caps_aligned_alloc`).
const MIN_ALIGN: usize = 4;

pub struct PreferPsram;

/// Rust allocations PSRAM could not take (PSRAM images): how many, and the
/// bytes of those internal RAM took instead. Counted, never logged (a log
/// line allocates).
#[cfg(esp_idf_spiram)]
static FALLBACKS: AtomicUsize = AtomicUsize::new(0);
#[cfg(esp_idf_spiram)]
static FALLBACK_BYTES: AtomicUsize = AtomicUsize::new(0);

/// Bytes the Rust heap holds, its peak and the blocks (no-PSRAM images).
#[cfg(not(esp_idf_spiram))]
static LIVE: AtomicUsize = AtomicUsize::new(0);
#[cfg(not(esp_idf_spiram))]
static PEAK: AtomicUsize = AtomicUsize::new(0);
#[cfg(not(esp_idf_spiram))]
static BLOCKS: AtomicUsize = AtomicUsize::new(0);

/// The Rust heap of a no-PSRAM image: bytes held, peak bytes since boot or
/// [`reset_peak`], blocks. `None` in an image with PSRAM support (not
/// counted there).
pub fn rust_heap() -> Option<(usize, usize, usize)> {
    #[cfg(not(esp_idf_spiram))]
    return Some((LIVE.load(Ordering::Relaxed), PEAK.load(Ordering::Relaxed), BLOCKS.load(Ordering::Relaxed)));
    #[cfg(esp_idf_spiram)]
    None
}

/// Rust allocations PSRAM could not take since boot, and the bytes
/// internal RAM took instead (`hub/system` `heap.psram_fallback`). `None`
/// without PSRAM.
pub fn psram_fallbacks() -> Option<(usize, usize)> {
    #[cfg(esp_idf_spiram)]
    if PSRAM.load(Ordering::Acquire) {
        return Some((FALLBACKS.load(Ordering::Relaxed), FALLBACK_BYTES.load(Ordering::Relaxed)));
    }
    None
}

/// Starts a new peak of [`rust_heap`] (and of the internal heap's minimum
/// free, ESP-IDF's local minimum).
pub fn reset_peak() {
    #[cfg(not(esp_idf_spiram))]
    PEAK.store(LIVE.load(Ordering::Relaxed), Ordering::Relaxed);
    unsafe {
        sys::heap_caps_monitor_local_minimum_free_size_stop();
        sys::heap_caps_monitor_local_minimum_free_size_start();
    }
}

#[cfg(not(esp_idf_spiram))]
fn counted(p: *mut u8, add: usize, sub: usize) -> *mut u8 {
    if !p.is_null() {
        let live = LIVE.fetch_add(add, Ordering::Relaxed) + add - sub;
        LIVE.fetch_sub(sub, Ordering::Relaxed);
        // Not `fetch_max`: LLVM's Xtensa backend fails on its S32C1I loop
        // ("Undefined temporary symbol"); a statistic may miss a race.
        if live > PEAK.load(Ordering::Relaxed) {
            PEAK.store(live, Ordering::Relaxed);
        }
        if sub == 0 {
            BLOCKS.fetch_add(1, Ordering::Relaxed);
        }
    }
    p
}

/// Rust allocations go to PSRAM from now on, if the module has some; so do
/// mbedTLS's with `CONFIG_MBEDTLS_CUSTOM_MEM_ALLOC`.
pub fn init() -> bool {
    #[cfg(esp_idf_mbedtls_custom_mem_alloc)]
    mbedtls::init();
    let has = unsafe { sys::heap_caps_get_total_size(sys::MALLOC_CAP_SPIRAM) } > 0;
    PSRAM.store(has, Ordering::Release);
    has
}

unsafe fn caps_alloc(layout: Layout, caps: u32) -> *mut u8 {
    unsafe {
        if layout.align() <= MIN_ALIGN {
            sys::heap_caps_malloc(layout.size(), caps).cast()
        } else {
            sys::heap_caps_aligned_alloc(layout.align(), layout.size(), caps).cast()
        }
    }
}

/// A no-PSRAM image's block.
#[cfg(all(not(esp_idf_spiram), not(esp_idf_esp32_iram_as_8bit_accessible_memory)))]
unsafe fn internal_alloc(layout: Layout) -> *mut u8 {
    unsafe { caps_alloc(layout, sys::MALLOC_CAP_DEFAULT) }
}

#[cfg(all(not(esp_idf_spiram), not(esp_idf_esp32_iram_as_8bit_accessible_memory)))]
unsafe fn internal_realloc(ptr: *mut u8, _: Layout, new_size: usize) -> *mut u8 {
    unsafe { sys::heap_caps_realloc(ptr.cast(), new_size, sys::MALLOC_CAP_DEFAULT).cast() }
}

/// With the IRAM heap: the heap the block prefers, else the other one.
#[cfg(all(not(esp_idf_spiram), esp_idf_esp32_iram_as_8bit_accessible_memory))]
unsafe fn internal_alloc(layout: Layout) -> *mut u8 {
    use crate::iram;
    use hub_core::iram_heap::place;
    let take = |pool| core::ptr::NonNull::new(unsafe { caps_alloc(layout, iram::caps(pool)) });
    place(layout.align(), layout.size(), take).map_or(core::ptr::null_mut(), |(p, pool)| placed(p, pool, layout.align(), layout.size()))
}

/// The block, counted when it prefers IRAM and is in DRAM.
#[cfg(all(not(esp_idf_spiram), esp_idf_esp32_iram_as_8bit_accessible_memory))]
fn placed(p: core::ptr::NonNull<u8>, pool: hub_core::iram_heap::Pool, align: usize, size: usize) -> *mut u8 {
    use hub_core::iram_heap::Pool;
    if pool == Pool::Dram && Pool::preferred(align, size) == Pool::Iram {
        crate::iram::missed(size);
    }
    p.as_ptr()
}

#[cfg(all(not(esp_idf_spiram), esp_idf_esp32_iram_as_8bit_accessible_memory))]
unsafe fn internal_realloc(ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
    use crate::iram;
    use core::ptr::NonNull;
    let here = iram::pool(ptr);
    let stay = || NonNull::new(unsafe { sys::heap_caps_realloc(ptr.cast(), new_size, iram::caps(here)) }.cast::<u8>());
    let take = |pool| unsafe {
        let p = NonNull::new(caps_alloc(Layout::from_size_align_unchecked(new_size, layout.align()), iram::caps(pool)))?;
        core::ptr::copy_nonoverlapping(ptr, p.as_ptr(), layout.size().min(new_size));
        sys::heap_caps_free(ptr.cast::<c_void>());
        Some(p)
    };
    hub_core::iram_heap::resize(here, layout.align(), new_size, stay, take).map_or(core::ptr::null_mut(), |(p, pool)| placed(p, pool, layout.align(), new_size))
}

unsafe impl GlobalAlloc for PreferPsram {
    #[cfg(not(esp_idf_spiram))]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        counted(unsafe { internal_alloc(layout) }, layout.size(), 0)
    }

    #[cfg(not(esp_idf_spiram))]
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { sys::heap_caps_free(ptr.cast::<c_void>()) }
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        BLOCKS.fetch_sub(1, Ordering::Relaxed);
    }

    #[cfg(not(esp_idf_spiram))]
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        unsafe {
            if layout.align() <= MIN_ALIGN {
                return counted(internal_realloc(ptr, layout, new_size), new_size, layout.size());
            }
            let p = self.alloc(Layout::from_size_align_unchecked(new_size, layout.align()));
            if !p.is_null() {
                core::ptr::copy_nonoverlapping(ptr, p, layout.size().min(new_size));
                self.dealloc(ptr, layout);
            }
            p
        }
    }

    #[cfg(esp_idf_spiram)]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        unsafe {
            if PSRAM.load(Ordering::Acquire) {
                let p = caps_alloc(layout, sys::MALLOC_CAP_SPIRAM | sys::MALLOC_CAP_8BIT);
                if !p.is_null() {
                    return p;
                }
                FALLBACKS.fetch_add(1, Ordering::Relaxed);
                let p = caps_alloc(layout, sys::MALLOC_CAP_DEFAULT);
                if !p.is_null() {
                    FALLBACK_BYTES.fetch_add(layout.size(), Ordering::Relaxed);
                }
                return p;
            }
            caps_alloc(layout, sys::MALLOC_CAP_DEFAULT)
        }
    }

    #[cfg(esp_idf_spiram)]
    unsafe fn dealloc(&self, ptr: *mut u8, _layout: Layout) {
        // `heap_caps_free` releases memory of any heap, aligned or not.
        unsafe { sys::heap_caps_free(ptr.cast::<c_void>()) }
    }

    #[cfg(esp_idf_spiram)]
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        unsafe {
            if layout.align() <= MIN_ALIGN {
                let a = ptr as usize as u32; // Grows in place or moves within the caps it has.
                #[cfg(not(target_arch = "riscv32"))] let external = (sys::SOC_EXTRAM_DATA_LOW..sys::SOC_EXTRAM_DATA_HIGH).contains(&a);
                #[cfg(target_arch = "riscv32")] let external = (sys::SOC_EXTRAM_LOW..sys::SOC_EXTRAM_HIGH).contains(&a); // ESP32-S31: PSRAM
                let caps =
                    if external { sys::MALLOC_CAP_SPIRAM | sys::MALLOC_CAP_8BIT } else { sys::MALLOC_CAP_DEFAULT };
                let p = sys::heap_caps_realloc(ptr.cast(), new_size, caps).cast::<u8>();
                if !p.is_null() {
                    return p;
                }
            }
            let new = Layout::from_size_align_unchecked(new_size, layout.align());
            let p = self.alloc(new);
            if !p.is_null() {
                core::ptr::copy_nonoverlapping(ptr, p, layout.size().min(new_size));
                self.dealloc(ptr, layout);
            }
            p
        }
    }
}

/// mbedTLS's allocator (`CONFIG_MBEDTLS_CUSTOM_MEM_ALLOC`: the S3 and
/// Dongle-M images, for the catalog's download), set by [`init`]: PSRAM
/// first, internal RAM when the module has none or it is full. mbedTLS's
/// own default takes everything from internal RAM; malloc's rule (its
/// "default" mode) still every block up to
/// `CONFIG_SPIRAM_MALLOC_ALWAYSINTERNAL` (1 KiB): a TLS handshake's and the
/// parsed roots' many small ones, measured at some 18 KB of the Dongle-M's
/// DRAM besides the download thread's stack. mbedTLS runs in tasks only
/// (the download thread, Wi-Fi's supplicant), never with the cache off;
/// ESP-IDF's PSRAM mode (`CONFIG_MBEDTLS_EXTERNAL_MEM_ALLOC`) relies on the
/// same, but has no fallback for a board without PSRAM. Blocks mbedTLS took
/// before [`init`] free here as well (`heap_caps_free` takes any heap's).
#[cfg(esp_idf_mbedtls_custom_mem_alloc)]
mod mbedtls {
    use core::ffi::c_void;
    use esp_idf_svc::sys;

    unsafe extern "C" {
        fn mbedtls_platform_set_calloc_free(
            calloc: Option<unsafe extern "C" fn(usize, usize) -> *mut c_void>,
            free: Option<unsafe extern "C" fn(*mut c_void)>,
        ) -> i32;
    }

    unsafe extern "C" fn calloc(n: usize, size: usize) -> *mut c_void {
        let (psram, internal) = (sys::MALLOC_CAP_SPIRAM | sys::MALLOC_CAP_8BIT, sys::MALLOC_CAP_INTERNAL | sys::MALLOC_CAP_8BIT);
        unsafe { sys::heap_caps_calloc_prefer(n, size, 2, psram, internal) }
    }

    unsafe extern "C" fn free(ptr: *mut c_void) {
        unsafe { sys::heap_caps_free(ptr) }
    }

    pub fn init() {
        unsafe { mbedtls_platform_set_calloc_free(Some(calloc), Some(free)) };
    }
}
