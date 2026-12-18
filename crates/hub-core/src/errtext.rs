//! ESP-IDF error codes (`esp_err_t`) as hex text for images built without
//! ESP-IDF's name table (`CONFIG_ESP_ERR_TO_NAME_LOOKUP=n`, the 4 MB
//! images): `esp_err_to_name` then names every code `UNKNOWN ERROR`, and
//! the firmware's wrapper of it (zrh-espapp `errname`) gives the code
//! instead (`0x105`, `-0x1` for `ESP_FAIL`).
//!
//! The text of a code is written once into a slot of a fixed table and
//! stays there: callers keep the pointer `esp_err_to_name` returned (C
//! logs, `EspError`'s `Display`), from any task, without a lock or heap.

use core::cell::UnsafeCell;
use core::ffi::CStr;
use core::sync::atomic::{AtomicI32, Ordering};

/// `-0x80000000` and the NUL.
const TEXT: usize = 12;
/// A slot nobody has taken (`ESP_OK`, 0, has no slot).
const FREE: i32 = 0;
/// A slot being written (`i32::MIN` has no slot).
const WRITING: i32 = i32::MIN;

/// `N` codes' texts, each written once.
pub struct ErrTexts<const N: usize> {
    codes: [AtomicI32; N],
    texts: [UnsafeCell<[u8; TEXT]>; N],
}

// SAFETY: a slot's text is written only by the one caller that moved its
// code from FREE to WRITING, and read only after its code was published
// (Release / Acquire); a published slot never changes.
unsafe impl<const N: usize> Sync for ErrTexts<N> {}

impl<const N: usize> Default for ErrTexts<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> ErrTexts<N> {
    pub const fn new() -> Self {
        Self { codes: [const { AtomicI32::new(FREE) }; N], texts: [const { UnsafeCell::new([0; TEXT]) }; N] }
    }

    /// `code` as hex text, NUL-terminated, the same for as long as `self`
    /// lives; `None` for 0 and `i32::MIN`, or when every slot holds another
    /// code. Two callers that bring a new code at once may each take a slot
    /// for it.
    pub fn get(&self, code: i32) -> Option<&CStr> {
        if code == FREE || code == WRITING {
            return None;
        }
        for (slot, text) in self.codes.iter().zip(&self.texts) {
            loop {
                match slot.load(Ordering::Acquire) {
                    c if c == code => return Some(Self::read(text)),
                    FREE => {
                        if slot.compare_exchange(FREE, WRITING, Ordering::Acquire, Ordering::Relaxed).is_err() {
                            // Taken meanwhile, maybe for this code: again.
                            continue;
                        }
                        // SAFETY: this caller owns the slot until it publishes the code.
                        unsafe { *text.get() = hex(code) };
                        slot.store(code, Ordering::Release);
                        return Some(Self::read(text));
                    }
                    // Another code's, or being written.
                    _ => break,
                }
            }
        }
        None
    }

    fn read(text: &UnsafeCell<[u8; TEXT]>) -> &CStr {
        // SAFETY: published, never written again.
        let bytes = unsafe { &*text.get() };
        CStr::from_bytes_until_nul(bytes).unwrap_or(c"?")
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
        assert_eq!(t.get(0), None);
        assert_eq!(t.get(i32::MIN), None);
    }

    #[test]
    fn a_code_keeps_its_text_and_a_full_table_says_none() {
        let t = ErrTexts::<2>::new();
        let first = t.get(0x101).unwrap().as_ptr();
        assert_eq!(t.get(0x102), Some(c"0x102"));
        assert_eq!(t.get(0x101).unwrap().as_ptr(), first);
        assert_eq!(t.get(0x103), None);
        assert_eq!(t.get(0x102), Some(c"0x102"));
    }

    #[test]
    fn threads_at_once_get_whole_texts() {
        let t = Arc::new(ErrTexts::<16>::new());
        let threads: Vec<_> = (0..8)
            .map(|i| {
                let t = t.clone();
                std::thread::spawn(move || {
                    for n in 0..1000 {
                        let code = 0x100 + (i + n) % 12;
                        let want = std::format!("0x{code:X}");
                        assert_eq!(t.get(code).unwrap().to_str().unwrap(), want);
                    }
                })
            })
            .collect();
        for th in threads {
            th.join().unwrap();
        }
    }
}
