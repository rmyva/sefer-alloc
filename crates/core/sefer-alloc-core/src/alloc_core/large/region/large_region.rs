//! [`LargeRegion`]: one shared mapping and the state of its slots.

use super::RunMap;

/// 2 MiB pages of the largest region.
const PAGES: usize = RunMap::MAX_SLOTS / RunMap::PAGE_SLOTS;

/// One region of a set. All-zero bytes are a valid unmapped one.
pub(super) struct LargeRegion {
    /// 4 MiB aligned usable base; null while unmapped.
    pub(super) base: *mut u8,
    pub(super) reservation: *mut u8,
    pub(super) reservation_len: usize,
    pub(super) map: RunMap,
    /// Free sequence number of the last run that left each page idle.
    pub(super) stamp: [u64; PAGES],
    /// Windows: pages a purge decommitted, one bit each; a run over one
    /// commits it first.
    #[cfg(windows)]
    pub(super) decommitted: [u64; PAGES / 64],
}

impl LargeRegion {
    #[cfg(windows)]
    pub(super) fn is_decommitted(&self, page: usize) -> bool {
        self.decommitted[page / 64] & (1 << (page % 64)) != 0
    }

    #[cfg(windows)]
    pub(super) fn set_decommitted(&mut self, pages: core::ops::Range<usize>, out: bool) {
        for page in pages {
            let bit = 1 << (page % 64);
            if out {
                self.decommitted[page / 64] |= bit;
            } else {
                self.decommitted[page / 64] &= !bit;
            }
        }
    }

    pub(super) fn is_mapped(&self) -> bool {
        !self.base.is_null()
    }

    /// Mapped and without a live run.
    pub(super) fn is_empty(&self) -> bool {
        self.is_mapped() && self.map.free_slots() == self.map.slots()
    }
}
