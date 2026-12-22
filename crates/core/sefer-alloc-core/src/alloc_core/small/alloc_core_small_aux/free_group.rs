//! Lever C (throwaway arm): grouped per-class free lists.
//!
//! A group head `g0` with `n` stored words (`1..=7`, `4 * n <= size - 8`):
//!
//! ```text
//! +0        link = addr(g1) | n
//! +8        u32 offset(g2)
//! ...
//! +4+4*n    u32 offset(gn)
//! +8+4*n-4  (last word) u32 offset(T), or FREE_LIST_NULL
//! ```
//!
//! so words are `g2..=gn, T`. `g1..=gn` keep ordinary links; `T` follows `gn`.
//! The marker is the low bits of the head's own link word: every push rewrites
//! the pushed block's link word, so it cannot survive a reissue.
#![allow(unsafe_code)]

use core::ptr::NonNull;

use crate::alloc_core::config::continuation_bounds::ContinuationBounds;
use crate::alloc_core::fatal::fatal;
use crate::alloc_core::node::{Node, NODE_SIZE};
use crate::alloc_core::segment_header::FREE_LIST_NULL;
use crate::alloc_core::size_classes::MIN_BLOCK;

/// Low bits of a link word; free in every ordinary link (16 B blocks).
pub(in crate::alloc_core) const TAG_MASK: usize = MIN_BLOCK - 1;
const MAX_WORDS: usize = 7;
const WORD: usize = core::mem::size_of::<u32>();

#[inline(always)]
fn max_words(block_size: usize) -> usize {
    ((block_size - NODE_SIZE) / WORD).min(MAX_WORDS)
}

/// The ordinary link of any free block, group head or not.
#[inline(always)]
pub(in crate::alloc_core) fn untag(next: *mut u8) -> *mut u8 {
    next.map_addr(|a| a & !TAG_MASK)
}

#[inline(always)]
fn prefetch_write(p: *mut u8) {
    #[cfg(all(target_arch = "x86_64", not(miri)))]
    // SAFETY: a prefetch hint has no architectural memory effect and does not fault.
    unsafe {
        core::arch::asm!(
            "prefetchw byte ptr [{p}]",
            p = in(reg) p,
            options(nostack, preserves_flags, nomem)
        );
    }
    #[cfg(all(target_arch = "aarch64", not(miri)))]
    // SAFETY: a prefetch hint has no architectural memory effect and does not fault.
    unsafe {
        core::arch::asm!(
            "prfm pstl1keep, [{p}]",
            p = in(reg) p,
            options(nostack, preserves_flags, nomem)
        );
    }
    #[cfg(any(miri, not(any(target_arch = "x86_64", target_arch = "aarch64"))))]
    let _ = p;
}

/// Shortest run that lever C2 groups.
#[cfg(feature = "lever-c2")]
pub(in crate::alloc_core) const MIN_RUN: usize = 4;

/// Lever C2: turn an already linked run (`run[0]` linked first, onto `old_head`)
/// into groups, from the top of the list down. Every link word is already an
/// ordinary one; only group heads are rewritten.
#[cfg(feature = "lever-c2")]
#[inline(always)]
pub(in crate::alloc_core) fn seal_run(
    base: *mut u8,
    run: &[*mut u8],
    block_size: usize,
    old_head: u32,
) {
    let cap = max_words(block_size) + 1;
    let off = |i: usize| run[i].addr().wrapping_sub(base.addr()) as u32;
    let mut hi = run.len();
    while hi >= 2 {
        let m = cap.min(hi);
        let n = m - 1;
        let head = Node::deref(base, off(hi - 1) as usize);
        let put = |i: usize, v: u32| {
            // SAFETY: `head` is a free block of this class linked by this same
            // flush; `i < n <= max_words(size)`, so the word lies inside it.
            unsafe {
                head.add(NODE_SIZE + WORD * i)
                    .cast::<u32>()
                    .write_unaligned(v);
            }
        };
        for i in 0..n - 1 {
            put(i, off(hi - 3 - i));
        }
        put(n - 1, if hi > m { off(hi - m - 1) } else { old_head });
        if let Some(head) = NonNull::new(head) {
            let g1 = Node::deref(base, off(hi - 2) as usize);
            Node::write_next(head, g1.map_addr(|a| a | n));
        }
        hi -= m;
    }
}

/// Flush-side grouping of one same-segment run.
#[cfg(not(feature = "lever-c2"))]
pub(in crate::alloc_core) struct FreeGroupWriter {
    /// `win[0]` = block below the open group; `win[1..=len]` = its members,
    /// oldest first.
    win: [u32; 16],
    len: usize,
    /// Members per full group, head included.
    cap: usize,
}

#[cfg(not(feature = "lever-c2"))]
impl FreeGroupWriter {
    #[inline(always)]
    pub(in crate::alloc_core) fn new(block_size: usize, old_head: u32) -> Self {
        let mut win = [0u32; 16];
        win[0] = old_head;
        Self {
            win,
            len: 0,
            cap: max_words(block_size) + 1,
        }
    }

    /// `block` (at `off`) was just linked on top of the previous one.
    #[inline(always)]
    pub(in crate::alloc_core) fn push(&mut self, base: *mut u8, block: NonNull<u8>, off: u32) {
        self.len += 1;
        self.win[self.len & 15] = off;
        if self.len == self.cap {
            self.seal(base, block);
            self.win[0] = off;
            self.len = 0;
        }
    }

    /// Seal the partial group under the run's last linked block.
    #[inline(always)]
    pub(in crate::alloc_core) fn finish(&self, base: *mut u8, last: *mut u8) {
        if self.len >= 2 {
            if let Some(head) = NonNull::new(last) {
                self.seal(base, head);
            }
        }
    }

    #[inline(always)]
    fn seal(&self, base: *mut u8, head: NonNull<u8>) {
        let m = self.len;
        let n = m - 1;
        for i in 0..n {
            // SAFETY: `head` is a free block of this class that the caller is
            // linking; `n <= max_words(size)`, so the word lies inside it.
            unsafe {
                head.as_ptr()
                    .add(NODE_SIZE + WORD * i)
                    .cast::<u32>()
                    .write_unaligned(self.win[(m - 2 - i) & 15]);
            }
        }
        let g1 = Node::deref(base, self.win[(m - 1) & 15] as usize);
        Node::write_next(head, g1.map_addr(|a| a | n));
    }
}

/// A decoded, fully bounds-checked group below a group head.
pub(in crate::alloc_core) struct FreeGroup {
    /// `g1..=gn`.
    pub(in crate::alloc_core) members: [u32; MAX_WORDS],
    pub(in crate::alloc_core) len: usize,
    /// Block after the group, or `FREE_LIST_NULL`.
    pub(in crate::alloc_core) tail: u32,
}

impl FreeGroup {
    /// Decode the head at `head_off` whose tagged link word is `next`, and
    /// write-prefetch every block it names. Fatal on any bad field.
    #[inline(always)]
    pub(in crate::alloc_core) fn read(
        segment: *mut u8,
        head_off: u32,
        next: *mut u8,
        block_size: usize,
        bump: usize,
        bounds: ContinuationBounds,
    ) -> Self {
        let n = next.addr() & TAG_MASK;
        if n > max_words(block_size) || head_off as usize + block_size > bump {
            fatal(b"node: free-list group header invalid\n");
        }
        let head = Node::deref(segment, head_off as usize);
        let checked = |p: *mut u8| {
            let off = Node::continuation_offset_or_fatal(segment, p, bounds);
            prefetch_write(Node::deref(segment, off as usize));
            off
        };
        // SAFETY: `head + NODE_SIZE + WORD * i` with `i < n <= max_words` is
        // inside this block, which ends at or below `bump`.
        let word = |i: usize| unsafe {
            head.add(NODE_SIZE + WORD * i)
                .cast::<u32>()
                .read_unaligned()
        };
        let mut members = [0u32; MAX_WORDS];
        members[0] = checked(untag(next));
        for (i, member) in members[1..n].iter_mut().enumerate() {
            *member = checked(segment.wrapping_add(word(i) as usize));
        }
        let t = word(n - 1);
        let tail = if t == FREE_LIST_NULL {
            FREE_LIST_NULL
        } else {
            checked(segment.wrapping_add(t as usize))
        };
        Self {
            members,
            len: n,
            tail,
        }
    }
}
