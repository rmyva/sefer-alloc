//! `small-lane-batch`: write-prefetch of the block the next magazine pop of a
//! class returns.

use crate::alloc_core::prefetch_for_write;
use crate::registry::heap_core::state::tcache::TCACHE_CAP;
use crate::registry::heap_core::HeapCore;

impl HeapCore {
    /// Prefetch the first and the last line of the block below the one just
    /// issued from class `c`, whose magazine now holds `new_cnt` blocks. The last
    /// line comes from `PerClass::tail`, not the size table (P631 `q2`).
    ///
    /// No branch: an empty magazine prefetches a stale or null slot, which a
    /// hint tolerates, and a block of at most 64 B repeats its first line.
    #[inline(always)]
    pub(super) fn prefetch_next_issue(&self, c: usize, new_cnt: usize) {
        let next = self.tcache.slots[c][new_cnt.wrapping_sub(1) & (TCACHE_CAP - 1)];
        prefetch_for_write(next);
        prefetch_for_write(next.wrapping_add(usize::from(self.tcache.classes[c].tail) * 8));
    }
}
