//! `large-region`: runs of a shared region through `AllocCore` (P654 design
//! sections 2.2 to 2.4). Regions exist on 64-bit Linux and Windows.
#![cfg(all(
    feature = "large-region",
    feature = "internals",
    feature = "bench-internals",
    not(feature = "hardened"),
    not(feature = "numa-aware"),
    any(target_os = "linux", windows),
    target_pointer_width = "64"
))]

use core::alloc::Layout;

use sefer_alloc::{
    AllocCore, CachedPayloadDecommit, LargeCacheConfig, LargeRegionConfig, LargeRegionMode,
};

const MIB: usize = 1 << 20;
const WINDOW: usize = 4 * MIB;
const REGION: usize = 64 * MIB;

fn config(mode: LargeRegionMode) -> LargeCacheConfig {
    LargeCacheConfig::new(CachedPayloadDecommit::Keep)
        .large_region(LargeRegionConfig::new().mode(mode).region_bytes(REGION))
}

fn core() -> AllocCore {
    AllocCore::new_with_config(config(LargeRegionMode::Always)).expect("primordial")
}

/// 21 slots: two of these share a 4 MiB window.
fn layout() -> Layout {
    Layout::from_size_align(MIB + MIB / 4, 16).unwrap()
}

fn alloc(core: &mut AllocCore, layout: Layout) -> *mut u8 {
    let p = core.alloc(layout);
    assert!(!p.is_null());
    p
}

fn free(core: &mut AllocCore, p: *mut u8, layout: Layout) {
    // SAFETY: a block of this core with this layout.
    unsafe { core.dealloc(p, layout) };
}

/// First and last byte of a live block.
fn mark(p: *mut u8, layout: Layout, byte: u8) {
    // SAFETY: a live block of `layout.size()` bytes.
    unsafe {
        p.write(byte);
        p.add(layout.size() - 1).write(byte);
    }
}

fn marked(p: *mut u8, layout: Layout, byte: u8) -> bool {
    // SAFETY: a live block whose ends `mark` wrote.
    unsafe { p.read() == byte && p.add(layout.size() - 1).read() == byte }
}

/// Rejects: a lookup by the 4 MiB window key only, which finds neither run.
#[test]
fn two_runs_of_one_window_are_found_and_freed_in_both_orders() {
    let mut core = core();
    for swapped in [false, true] {
        let before = core.dbg_large_region();
        let a = alloc(&mut core, layout());
        let b = alloc(&mut core, layout());
        assert_eq!(a.addr() % 65_536, 4096);
        assert_eq!(b.addr() % 65_536, 4096);
        assert_eq!(a.addr() / WINDOW, b.addr() / WINDOW);
        mark(a, layout(), 1);
        mark(b, layout(), 2);
        assert!(marked(a, layout(), 1) && marked(b, layout(), 2));
        let (first, second) = if swapped { (b, a) } else { (a, b) };
        free(&mut core, first, layout());
        free(&mut core, second, layout());
        let after = core.dbg_large_region();
        assert_eq!(after.runs_carved - before.runs_carved, 2);
        assert_eq!(after.runs_freed - before.runs_freed, 2);
        assert_eq!(after.live_bytes, 0);
    }
}

/// Rejects: a start bit that survives a free, so a second free is accepted.
#[test]
fn a_second_free_is_rejected() {
    let mut core = core();
    let a = alloc(&mut core, layout());
    let b = alloc(&mut core, layout());
    mark(b, layout(), 7);
    free(&mut core, a, layout());
    free(&mut core, a, layout());
    assert_eq!(core.dbg_large_region().runs_freed, 1);
    assert!(marked(b, layout(), 7));
    let c = alloc(&mut core, layout());
    let d = alloc(&mut core, layout());
    assert_ne!(c, d);
    assert!(c != b && d != b);
    for p in [b, c, d] {
        free(&mut core, p, layout());
    }
}

/// Rejects: a run that keeps no slot free on the 4 MiB boundaries.
#[test]
fn no_payload_sits_at_a_window_start() {
    let mut core = core();
    let blocks: Vec<_> = (0..20).map(|_| alloc(&mut core, layout())).collect();
    for &p in &blocks {
        assert_ne!(p.addr() % WINDOW, 4096);
    }
    for p in blocks {
        free(&mut core, p, layout());
    }
}

/// Rejects: a recycled run reported as fresh zeroed memory, and a moving
/// realloc that loses contents or the old run.
#[test]
fn recycled_runs_are_zeroed_and_realloc_moves() {
    let mut core = core();
    let a = alloc(&mut core, layout());
    // SAFETY: a live block of `layout()`.
    unsafe { a.write_bytes(0xAB, 8192) };
    free(&mut core, a, layout());
    let z = core.alloc_zeroed(layout());
    assert_eq!(z, a, "the run is reused");
    // SAFETY: a live zeroed block.
    assert!(unsafe { core::slice::from_raw_parts(z, 8192) }
        .iter()
        .all(|&b| b == 0));
    mark(z, layout(), 9);
    let grown = Layout::from_size_align(3 * MIB, 16).unwrap();
    // SAFETY: `z` is live with `layout()`.
    let q = unsafe { core.realloc(z, layout(), grown.size()) };
    assert!(!q.is_null() && q != z);
    // SAFETY: the prefix of the old block was copied.
    assert_eq!(unsafe { q.read() }, 9);
    // Windows with `windows-large-spans`: the destination is no run.
    let runs = if cfg!(all(windows, feature = "windows-large-spans")) {
        0
    } else {
        49 * 65_536
    };
    assert_eq!(core.dbg_large_region().live_bytes, runs);
    free(&mut core, q, grown);
}

/// Rejects: a block over the limit or over-aligned placed in a region, and
/// `Auto` carving a run while its gate is closed.
#[test]
fn ineligible_blocks_keep_their_own_mapping() {
    let mut core = core();
    let wide = Layout::from_size_align(MIB, 8192).unwrap();
    let big = Layout::from_size_align(33 * MIB, 16).unwrap();
    for layout in [wide, big] {
        let p = alloc(&mut core, layout);
        free(&mut core, p, layout);
    }
    assert_eq!(core.dbg_large_region().runs_carved, 0);
    let mut auto = AllocCore::new_with_config(config(LargeRegionMode::Auto)).expect("primordial");
    let p = alloc(&mut auto, layout());
    free(&mut auto, p, layout());
    assert_eq!(auto.dbg_large_region().runs_carved, 0);
}

/// Rejects: a teardown that faults on live runs.
#[test]
fn a_core_drops_with_live_runs() {
    let mut core = core();
    let p = alloc(&mut core, layout());
    mark(p, layout(), 3);
    drop(core);
}

/// `VirtualQuery` states.
#[cfg(windows)]
mod memory {
    pub const COMMIT: u32 = 0x1000;
    pub const RESERVE: u32 = 0x2000;

    #[repr(C)]
    struct Information {
        base_address: usize,
        allocation_base: usize,
        allocation_protect: u32,
        partition_id: u16,
        region_size: usize,
        state: u32,
        protect: u32,
        kind: u32,
    }

    extern "system" {
        fn VirtualQuery(address: usize, info: *mut Information, len: usize) -> usize;
    }

    pub fn state(address: usize) -> u32 {
        // SAFETY: zero is a valid value of this plain struct.
        let mut info: Information = unsafe { core::mem::zeroed() };
        // SAFETY: `info` is writable and of the length passed.
        let got = unsafe { VirtualQuery(address, &mut info, size_of_val(&info)) };
        assert_ne!(got, 0);
        info.state
    }
}

/// Rejects: idle pages kept committed, a run over returned pages that commits
/// nothing (the write faults) or only its first page, and a purge that returns
/// pages of a live run.
#[cfg(windows)]
#[test]
fn a_run_commits_exactly_the_returned_pages_it_covers() {
    const PAGE: usize = 2 * MIB;
    let region = LargeRegionConfig::new()
        .mode(LargeRegionMode::Always)
        .region_bytes(REGION)
        .idle_bytes(0);
    let config = LargeCacheConfig::new(CachedPayloadDecommit::Keep).large_region(region);
    let mut core = AllocCore::new_with_config(config).expect("primordial");
    core.dbg_set_decay_config(1000, 3_600_000, 256 * MIB);
    // Slots 1..66 (pages 0, 1, 2), then 66..87 keeping page 2 live.
    let big = Layout::from_size_align(4 * MIB, 16).unwrap();
    let a = alloc(&mut core, big);
    let b = alloc(&mut core, layout());
    mark(b, layout(), 5);
    let base = a.addr() - 65_536 - 4096;
    let state = |page: usize| memory::state(base + page * PAGE);
    free(&mut core, a, big);
    assert_eq!(
        [state(0), state(1), state(2), state(3)],
        [
            memory::RESERVE,
            memory::RESERVE,
            memory::COMMIT,
            memory::COMMIT
        ]
    );
    assert!(marked(b, layout(), 5));
    // Over returned pages 0 and 1, up to the slot before `b`.
    let z = core.alloc_zeroed(big);
    assert_eq!(z, a);
    assert_eq!([state(0), state(1)], [memory::COMMIT, memory::COMMIT]);
    // SAFETY: a live zeroed block of `big.size()` bytes.
    let bytes = unsafe { core::slice::from_raw_parts_mut(z, big.size()) };
    assert!(bytes.iter().all(|&x| x == 0));
    bytes.fill(0xC3);
    assert!(bytes.iter().all(|&x| x == 0xC3));
    free(&mut core, z, big);
    free(&mut core, b, layout());
    assert_eq!(state(2), memory::RESERVE);
    // Larger than what was used: returned and never-returned pages in one run.
    let wide = Layout::from_size_align(12 * MIB, 16).unwrap();
    let w = alloc(&mut core, wide);
    assert_eq!(w, a);
    // SAFETY: a live block of `wide.size()` bytes.
    unsafe { w.write_bytes(9, wide.size()) };
    // SAFETY: just written.
    assert!(unsafe { core::slice::from_raw_parts(w, wide.size()) }
        .iter()
        .all(|&x| x == 9));
    free(&mut core, w, wide);
}

/// Rejects: a refused commit that faults, loses the slots or leaves the pages
/// recorded as committed, and one that the next request tries again at once.
#[cfg(all(windows, feature = "lazy-commit-fault-injection"))]
#[test]
fn a_refused_commit_takes_an_ordinary_span() {
    let region = LargeRegionConfig::new()
        .mode(LargeRegionMode::Always)
        .region_bytes(REGION)
        .idle_bytes(0);
    let config = LargeCacheConfig::new(CachedPayloadDecommit::Keep).large_region(region);
    let mut core = AllocCore::new_with_config(config).expect("primordial");
    core.dbg_set_decay_config(1000, 3_600_000, 256 * MIB);
    let keep = alloc(&mut core, layout());
    let big = Layout::from_size_align(4 * MIB, 16).unwrap();
    let a = alloc(&mut core, big);
    free(&mut core, a, big);
    let carved = core.dbg_large_region().runs_carved;
    aligned_vmem::fault_injection::arm_fail_next(1);
    let p = alloc(&mut core, big);
    let refused = core.dbg_large_region();
    assert_eq!(refused.commit_refused, 1, "{refused:?}");
    assert_eq!(refused.runs_carved, carved);
    assert_ne!(p, a);
    mark(p, big, 1);
    // `MAP_WAIT` requests make no attempt: an attempt would take this failure.
    aligned_vmem::fault_injection::arm_fail_next(1);
    for waiting in 0..64 {
        let q = alloc(&mut core, big);
        assert_ne!(q, a, "request {waiting}");
        free(&mut core, q, big);
    }
    let waited = core.dbg_large_region();
    assert_eq!((waited.commit_refused, waited.runs_carved), (1, carved));
    aligned_vmem::fault_injection::arm_fail_next(0);
    let again = alloc(&mut core, big);
    assert_eq!(again, a, "the slots were lost");
    mark(again, big, 2);
    assert!(marked(p, big, 1) && marked(again, big, 2));
    for (q, l) in [(p, big), (again, big), (keep, layout())] {
        free(&mut core, q, l);
    }
}

/// Rejects: a `realloc` destination carved from a region, which then has no
/// room to grow in place.
#[cfg(all(windows, feature = "windows-large-spans"))]
#[test]
fn a_moving_realloc_takes_a_span_with_room() {
    let mut core = core();
    let a = alloc(&mut core, layout());
    mark(a, layout(), 4);
    let carved = core.dbg_large_region().runs_carved;
    // SAFETY: `a` is live with `layout()`.
    let q = unsafe { core.realloc(a, layout(), 5 * MIB) };
    assert!(!q.is_null() && q != a);
    // SAFETY: the prefix was copied.
    assert_eq!(unsafe { q.read() }, 4);
    let stats = core.dbg_large_region();
    assert_eq!((stats.runs_carved, stats.live_bytes), (carved, 0));
    let five = Layout::from_size_align(5 * MIB, 16).unwrap();
    // SAFETY: `q` is live with `five`.
    let r = unsafe { core.realloc(q, five, 7 * MIB) };
    assert_eq!(r, q, "no room to grow");
    free(&mut core, r, Layout::from_size_align(7 * MIB, 16).unwrap());
}
