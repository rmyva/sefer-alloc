//! `small-lane-batch`: write-prefetch of the block the next magazine pop of a
//! class returns.

#[cfg(not(feature = "lever-x"))]
use crate::alloc_core::prefetch_for_write;
#[cfg(not(any(feature = "lever-q", feature = "lever-x")))]
use crate::alloc_core::size_classes::SIZE_CLASS_TABLE;
#[cfg(not(feature = "lever-x"))]
use crate::registry::heap_core::state::tcache::TCACHE_CAP;
use crate::registry::heap_core::HeapCore;

impl HeapCore {
    /// Prefetch the first and last line of the block below the one just issued
    /// from class `c`, whose magazine now holds `new_cnt` blocks.
    ///
    /// No branch: an empty magazine prefetches a stale or null slot, which a
    /// hint tolerates.
    ///
    /// P631: `lever-q` prefetches the first line only; `lever-x` nothing;
    /// `lever-q2` adds the last line from `PerClass::tail` (no size table).
    #[inline(always)]
    pub(super) fn prefetch_next_issue(&self, c: usize, new_cnt: usize) {
        #[cfg(not(feature = "lever-x"))]
        {
            #[cfg(not(feature = "lever-q"))]
            let size = SIZE_CLASS_TABLE[c];
            let next = self.tcache.classes[c].slots[new_cnt.wrapping_sub(1) & (TCACHE_CAP - 1)];
            prefetch_for_write(next);
            #[cfg(feature = "lever-q2")]
            prefetch_for_write(next.wrapping_add(usize::from(self.tcache.classes[c].tail) * 8));
            #[cfg(not(feature = "lever-q"))]
            prefetch_for_write(next.wrapping_add(size - 1));
        }
        #[cfg(feature = "lever-x")]
        let _ = (c, new_cnt);
    }
}
