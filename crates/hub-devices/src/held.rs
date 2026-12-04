//! Bytes that stay as they are while held ([`Held`]): a catalog bank, a
//! fetched definition or the installed manifest read in place from
//! `hubdata`, without a copy on the ESP hubs (memory-mapped flash) and
//! without one on the host (a buffer the store owns).
//!
//! Whoever hands out a [`Held`] promises that its bytes neither change nor
//! go away while it, a clone or a slice of it lives: `hub_app::catalog::data`
//! gives each view of `hubdata` a lease that makes a write or an erase of
//! the region fail until the last holder drops it. Owned bytes
//! ([`Held::from`]) hold themselves.

use std::fmt;
use std::ops::{Deref, Range};
use std::sync::Arc;

/// What a region's memory belongs to: a lease on a `hubdata` region, or
/// the owned bytes themselves.
pub type Keep = Box<dyn Send + Sync>;

/// One region: its memory and what keeps it as it is.
struct Region {
    ptr: *const u8,
    _keep: Keep,
}

// SAFETY: the region is only read, and its memory stays valid and unchanged
// while `_keep` lives (`Held::new`'s contract); `_keep` is `Send + Sync`.
unsafe impl Send for Region {}
// SAFETY: as above: shared reads of unchanging memory.
unsafe impl Sync for Region {}

/// Bytes of a region, held: cheap to clone and slice (one reference count),
/// read as a `&[u8]`.
#[derive(Clone)]
pub struct Held {
    region: Arc<Region>,
    start: usize,
    len: usize,
}

impl Held {
    /// `len` bytes at `ptr`, held by `keep`.
    ///
    /// # Safety
    ///
    /// `ptr..ptr + len` must be readable and must not change (no write by
    /// anyone, through any pointer) until `keep` is dropped, and `keep`
    /// must not move or free that memory before.
    pub unsafe fn new(ptr: *const u8, len: usize, keep: Keep) -> Self {
        Held {
            region: Arc::new(Region { ptr, _keep: keep }),
            start: 0,
            len,
        }
    }

    /// No bytes.
    pub fn empty() -> Self {
        Held::from(Vec::new())
    }

    /// The bytes of `range` (relative to these), held by the same holder.
    /// Panics outside them.
    pub fn slice(&self, range: Range<usize>) -> Held {
        assert!(
            range.start <= range.end && range.end <= self.len,
            "Held::slice out of range"
        );
        Held {
            region: self.region.clone(),
            start: self.start + range.start,
            len: range.end - range.start,
        }
    }

    /// Where `part` (a slice of these bytes) starts in them, if it is one.
    pub fn offset_of(&self, part: &[u8]) -> Option<usize> {
        let at = (part.as_ptr() as usize).checked_sub(self.as_ptr() as usize)?;
        (at + part.len() <= self.len).then_some(at)
    }
}

impl Deref for Held {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        if self.len == 0 {
            return &[];
        }
        // SAFETY: inside the region (`slice` checks), which stays readable
        // and unchanged while `self.region` (and so its keep) lives.
        unsafe { std::slice::from_raw_parts(self.region.ptr.add(self.start), self.len) }
    }
}

impl AsRef<[u8]> for Held {
    fn as_ref(&self) -> &[u8] {
        self
    }
}

/// Owned bytes, reached only through the raw pointer from
/// `Box::into_raw` (moving a `Box` would assert unique access to them).
struct Owned {
    ptr: *mut u8,
    len: usize,
}

// SAFETY: plain bytes, only read while owned.
unsafe impl Send for Owned {}
// SAFETY: as above.
unsafe impl Sync for Owned {}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: from `Box::into_raw` of a boxed slice of `len` bytes in
        // `Held::from`, freed only here.
        drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(self.ptr, self.len)) });
    }
}

impl From<Vec<u8>> for Held {
    /// Owned bytes, holding themselves.
    fn from(v: Vec<u8>) -> Held {
        let len = v.len();
        let ptr = Box::into_raw(v.into_boxed_slice()) as *mut u8;
        // SAFETY: the allocation is freed only when `Owned` drops, and
        // nothing writes it before.
        unsafe { Held::new(ptr, len, Box::new(Owned { ptr, len })) }
    }
}

impl fmt::Debug for Held {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Held({} B)", self.len)
    }
}

impl PartialEq for Held {
    fn eq(&self, other: &Held) -> bool {
        **self == **other
    }
}

impl Eq for Held {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Counts the holders dropped.
    struct Count(Arc<AtomicUsize>);

    impl Drop for Count {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn slices_and_clones_share_one_holder() {
        let dropped = Arc::new(AtomicUsize::new(0));
        static MEM: [u8; 5] = [1, 2, 3, 4, 5];
        // SAFETY: a static, never written.
        let h = unsafe { Held::new(MEM.as_ptr(), MEM.len(), Box::new(Count(dropped.clone()))) };
        let s = h.slice(1..4);
        let t = s.slice(1..3);
        assert_eq!((&*s, &*t), (&[2u8, 3, 4][..], &[3u8, 4][..]));
        assert_eq!((h.offset_of(&t), h.offset_of(&[9u8][..])), (Some(2), None));
        let c = t.clone();
        drop((h, s, t));
        assert_eq!(dropped.load(Ordering::SeqCst), 0, "a clone still holds it");
        assert_eq!(&*c, &[3u8, 4]);
        drop(c);
        assert_eq!(dropped.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn owned_bytes_hold_themselves() {
        let h = Held::from(vec![7u8; 3]);
        let s = h.slice(3..3);
        drop(h);
        assert!(s.is_empty());
        assert_eq!(Held::from(vec![1, 2]), Held::from(vec![1, 2]));
        assert!(Held::empty().is_empty());
        assert_eq!(format!("{:?}", Held::from(vec![0; 9])), "Held(9 B)");
    }

    #[test]
    #[should_panic(expected = "out of range")]
    fn slices_stay_inside() {
        let _ = Held::from(vec![1, 2]).slice(1..3);
    }
}
