//! `small-lane-batch`: write-prefetch of the block the next magazine pop of a
//! class returns.

use crate::alloc_core::prefetch_for_write;
use crate::registry::heap_core::HeapCore;

impl HeapCore {
    /// Prefetch the first and the last line of `next`, the slot below the
    /// block just issued from class `c`. The last line comes from
    /// `PerClass::tail`, not the size table (P631 `q2`).
    ///
    /// No branch: an empty magazine gives a stale or null slot, which a hint
    /// tolerates, and a block of at most 64 B repeats its first line.
    #[inline(always)]
    pub(super) fn prefetch_next_issue(&self, c: usize, next: *mut u8) {
        prefetch_for_write(next);
        prefetch_for_write(next.wrapping_add(usize::from(self.tcache.classes[c].tail) * 8));
    }
}
