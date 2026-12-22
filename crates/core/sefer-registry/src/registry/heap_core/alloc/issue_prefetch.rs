//! #571 lever-w: write-prefetch of the blocks a magazine pop hands out.

/// Cache line size the prefetches assume.
const LINE: usize = 64;

/// `prefetchw` on the line holding `p`. Does nothing off x86_64.
///
/// Raw `asm!`: `_mm_prefetch` with the ET0 hint may lower to `prefetcht0`
/// without the `prfchw` target feature.
#[inline(always)]
#[allow(unsafe_code)]
fn prefetch_line_for_write(p: *mut u8) {
    #[cfg(all(target_arch = "x86_64", not(any(miri, kani))))]
    // SAFETY: `prefetchw` is a hint: for any address it does not fault,
    // reads and changes no memory contents, no register and no flag.
    unsafe {
        ::core::arch::asm!(
            "prefetchw [{p}]",
            p = in(reg) p,
            options(nostack, preserves_flags, nomem)
        );
    }
    #[cfg(not(all(target_arch = "x86_64", not(any(miri, kani)))))]
    let _ = p;
}

/// Prefetch the first line of the `size`-byte block at `p` and, for blocks
/// longer than one line, the line of its last byte.
#[inline(always)]
pub(super) fn prefetch_block_for_write(p: *mut u8, size: usize) {
    prefetch_line_for_write(p);
    // Under w2/w3 a second prefetch of the same line replaces a branch that
    // mispredicts on mixed sizes.
    if cfg!(any(feature = "lever-w2", feature = "lever-w3")) || size > LINE {
        prefetch_line_for_write(p.wrapping_add(size - 1));
    }
}
