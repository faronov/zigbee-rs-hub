//! ESP-IDF error codes (`esp_err_t`) as hex text for images built without
//! ESP-IDF's name table (`CONFIG_ESP_ERR_TO_NAME_LOOKUP=n`, the 4 MB
//! images): `esp_err_to_name` then names every code `UNKNOWN ERROR`, and
//! the firmware's wrapper of it (zrh-espapp `errname`) gives the code
//! instead (`0x105`, `-0x1` for `ESP_FAIL`).
//!
//! The text of a code is written once into a slot of a fixed table and
//! stays there: callers keep the pointer `esp_err_to_name` returned (C
//! logs, `EspError`'s `Display`), from any task, without a lock or heap.
//!
//! A caller takes a slot by writing its code into it (the first free slot,
//! compare-and-set), then its text, then marks it ready. Slots are taken in
//! order and never freed, so a code has at most one slot: a caller with the
//! same code finds it, even while its text is being written. That caller
//! waits a bounded time (`SPIN` checks) for the text and else gets `None`
//! for this call (the firmware then shows ESP-IDF's own text): an unbounded
//! wait could spin forever on FreeRTOS while a lower-priority writer is
//! preempted on the same core.

use core::cell::UnsafeCell;
use core::ffi::CStr;
use core::sync::atomic::{AtomicBool, AtomicI32, Ordering};

/// `-0x80000000` and the NUL.
const TEXT: usize = 12;
/// A slot nobody has taken (`ESP_OK`, 0, has no slot).
const FREE: i32 = 0;
/// Checks of a slot whose text another caller is writing (a few
/// instructions' work) before giving up for this call.
const SPIN: usize = 64;

/// `N` codes' texts, each written once.
pub struct ErrTexts<const N: usize> {
    codes: [AtomicI32; N],
    ready: [AtomicBool; N],
    texts: [UnsafeCell<[u8; TEXT]>; N],
}

// SAFETY: a slot's text is written only by the one caller whose
// compare-and-set took the slot, and read only after that caller set
// `ready` (Release / Acquire); a ready slot never changes.
unsafe impl<const N: usize> Sync for ErrTexts<N> {}

impl<const N: usize> Default for ErrTexts<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> ErrTexts<N> {
    pub const fn new() -> Self {
        Self {
            codes: [const { AtomicI32::new(FREE) }; N],
            ready: [const { AtomicBool::new(false) }; N],
            texts: [const { UnsafeCell::new([0; TEXT]) }; N],
        }
    }

    /// `code` as hex text, NUL-terminated, the same for as long as `self`
    /// lives; `None` for 0, when every slot holds another code, or when
    /// another caller is still writing this code's text after `SPIN`
    /// checks.
    pub fn get(&self, code: i32) -> Option<&CStr> {
        if code == FREE {
            return None;
        }
        for i in 0..N {
            let slot = &self.codes[i];
            let mut c = slot.load(Ordering::Acquire);
            if c == FREE {
                match slot.compare_exchange(FREE, code, Ordering::Acquire, Ordering::Acquire) {
                    Ok(_) => {
                        // SAFETY: this caller took the slot; nobody reads its text before `ready`.
                        unsafe { *self.texts[i].get() = hex(code) };
                        self.ready[i].store(true, Ordering::Release);
                        return Some(self.read(i));
                    }
                    // Taken meanwhile, maybe for this code.
                    Err(now) => c = now,
                }
            }
            if c == code {
                for _ in 0..SPIN {
                    if self.ready[i].load(Ordering::Acquire) {
                        return Some(self.read(i));
                    }
                    core::hint::spin_loop();
                }
                return None;
            }
        }
        None
    }

    fn read(&self, i: usize) -> &CStr {
        // SAFETY: ready, never written again.
        let bytes = unsafe { &*self.texts[i].get() };
        CStr::from_bytes_until_nul(bytes).unwrap_or(c"?")
    }

    /// Slots taken (each by one code).
    #[cfg(test)]
    fn taken(&self) -> usize {
        self.codes.iter().filter(|c| c.load(Ordering::Acquire) != FREE).count()
    }
}

/// `0x105`, `-0x1`; NUL-terminated.
fn hex(code: i32) -> [u8; TEXT] {
    let mut out = [0u8; TEXT];
    let mut n = 0;
    if code < 0 {
        out[0] = b'-';
        n = 1;
    }
    out[n..n + 2].copy_from_slice(b"0x");
    n += 2;
    let v = code.unsigned_abs();
    let digits = (32 - v.leading_zeros()).div_ceil(4).max(1);
    for i in (0..digits).rev() {
        out[n] = b"0123456789ABCDEF"[((v >> (i * 4)) & 0xF) as usize];
        n += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::vec::Vec;

    #[test]
    fn codes_as_hex() {
        let t = ErrTexts::<8>::new();
        assert_eq!(t.get(0x105), Some(c"0x105"));
        assert_eq!(t.get(-1), Some(c"-0x1"));
        assert_eq!(t.get(0x3001), Some(c"0x3001"));
        assert_eq!(t.get(i32::MAX), Some(c"0x7FFFFFFF"));
        assert_eq!(t.get(i32::MIN + 1), Some(c"-0x7FFFFFFF"));
        assert_eq!(t.get(i32::MIN), Some(c"-0x80000000"));
        assert_eq!(t.get(0), None);
    }

    #[test]
    fn a_code_keeps_its_text_and_a_full_table_says_none() {
        let t = ErrTexts::<2>::new();
        let first = t.get(0x101).unwrap().as_ptr();
        assert_eq!(t.get(0x102), Some(c"0x102"));
        assert_eq!(t.get(0x101).unwrap().as_ptr(), first);
        assert_eq!(t.get(0x103), None);
        assert_eq!(t.get(0x102), Some(c"0x102"));
        assert_eq!(t.taken(), 2);
    }

    /// A code being written by another caller: its slot, not a second one;
    /// `None` for this call once the bounded wait is over.
    #[test]
    fn a_code_being_written_is_waited_for_not_taken_again() {
        let t = ErrTexts::<4>::new();
        t.codes[0].store(0x105, Ordering::Release);
        assert_eq!(t.get(0x105), None);
        assert_eq!(t.get(0x106), Some(c"0x106"));
        assert_eq!(t.taken(), 2);
        unsafe { *t.texts[0].get() = hex(0x105) };
        t.ready[0].store(true, Ordering::Release);
        assert_eq!(t.get(0x105), Some(c"0x105"));
        assert_eq!(t.taken(), 2);
    }

    /// Threads bringing the same new codes at once: each code takes one
    /// slot, so 12 codes fit 12 slots; a text, when given, is whole.
    #[test]
    fn threads_at_once_take_one_slot_per_code() {
        for _ in 0..20 {
            let t = Arc::new(ErrTexts::<12>::new());
            let threads: Vec<_> = (0..8)
                .map(|i| {
                    let t = t.clone();
                    std::thread::spawn(move || {
                        for n in 0..1000 {
                            let code = 0x100 + (i + n) % 12;
                            // None: another thread was still writing it (bounded wait).
                            if let Some(text) = t.get(code) {
                                assert_eq!(text.to_str().unwrap(), std::format!("0x{code:X}"));
                            }
                        }
                    })
                })
                .collect();
            for th in threads {
                th.join().unwrap();
            }
            assert_eq!(t.taken(), 12);
            for code in 0x100..0x10C {
                assert_eq!(t.get(code).unwrap().to_str().unwrap(), std::format!("0x{code:X}"));
            }
        }
    }
}
