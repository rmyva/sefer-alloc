//! `large-region`: idle memory, purge, share, trim and drop (P654 design
//! sections 2.6 and 2.8). Regions exist on 64-bit
//! Linux and Windows.
#![cfg(all(
    feature = "large-region",
    feature = "alloc-global",
    feature = "internals",
    feature = "bench-internals",
    not(feature = "hardened"),
    not(feature = "numa-aware"),
    any(target_os = "linux", windows),
    target_pointer_width = "64",
    not(miri)
))]

use core::alloc::Layout;
use std::sync::{Mutex, MutexGuard};

use sefer_alloc::alloc_core::policy::large_thp_runtime::PeakRetentionBudget as Budget;
use sefer_alloc::{
    AllocCore, CachedPayloadDecommit, LargeCacheConfig, LargeRegionConfig, LargeRegionMode,
};

const MIB: usize = 1 << 20;

/// The budget is process-wide: one test at a time.
static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|p| p.into_inner())
}

fn core(region: LargeRegionConfig) -> AllocCore {
    let config = LargeCacheConfig::new(CachedPayloadDecommit::Keep)
        .large_region(region.mode(LargeRegionMode::Always).region_bytes(64 * MIB));
    let mut core = AllocCore::new_with_config(config).expect("primordial");
    // No decay step unless a test asks for it.
    core.dbg_set_decay_config(1000, 3_600_000, config.resolved_headroom_bytes());
    core
}

fn layout(size: usize) -> Layout {
    Layout::from_size_align(size, 16).unwrap()
}

fn alloc(core: &mut AllocCore, size: usize) -> *mut u8 {
    let p = core.alloc(layout(size));
    assert!(!p.is_null());
    p
}

fn free(core: &mut AllocCore, p: *mut u8, size: usize) {
    // SAFETY: a block of this core with this size.
    unsafe { core.dealloc(p, layout(size)) };
}

/// Rejects: a purge range rounded outward onto a page with a live slot.
#[test]
fn a_purge_spares_every_page_with_a_live_slot() {
    let mut core = core(LargeRegionConfig::new().idle_bytes(0));
    // Slots 1..66 and 66..87: they share the third page.
    let a = alloc(&mut core, 4 * MIB);
    let b = alloc(&mut core, MIB + MIB / 4);
    // SAFETY: a live block.
    unsafe { b.write_bytes(0x5A, MIB + MIB / 4) };
    free(&mut core, a, 4 * MIB);
    let stats = core.dbg_large_region();
    assert_eq!(stats.purged_bytes, 4 * MIB as u64);
    assert_eq!(stats.idle_bytes, 0);
    // SAFETY: still live.
    assert!(unsafe { core::slice::from_raw_parts(b, MIB + MIB / 4) }
        .iter()
        .all(|&x| x == 0x5A));
    free(&mut core, b, MIB + MIB / 4);
}

/// Rejects: a purge that decommits (the next write then faults on Windows), and
/// a run on purged pages reported as fresh zeroed memory.
#[test]
fn a_purged_run_is_written_read_and_zeroed_again() {
    const SIZE: usize = 4 * MIB;
    let mut core = core(LargeRegionConfig::new().idle_bytes(0));
    // Keeps the region mapped.
    let keep = alloc(&mut core, MIB + MIB / 4);
    let a = alloc(&mut core, SIZE);
    // SAFETY: a live block of `SIZE` bytes.
    unsafe { a.write_bytes(0xAB, SIZE) };
    free(&mut core, a, SIZE);
    for round in 1..=3 {
        let purged = core.dbg_large_region().purged_bytes;
        assert_eq!(purged, round * 4 * MIB as u64);
        let z = core.alloc_zeroed(layout(SIZE));
        assert_eq!(z, a, "the purged pages are reused");
        // SAFETY: a live zeroed block of `SIZE` bytes.
        assert!(unsafe { core::slice::from_raw_parts(z, SIZE) }
            .iter()
            .all(|&x| x == 0));
        // SAFETY: as above.
        unsafe { z.write_bytes(0xAB, SIZE) };
        // SAFETY: as above, just written.
        assert!(unsafe { core::slice::from_raw_parts(z, SIZE) }
            .iter()
            .all(|&x| x == 0xAB));
        free(&mut core, z, SIZE);
    }
    let p = alloc(&mut core, SIZE);
    assert_eq!(p, a);
    // SAFETY: a live block of `SIZE` bytes, written before it is read.
    unsafe {
        p.write_bytes(0x3C, SIZE);
        assert_eq!(p.add(SIZE - 1).read(), 0x3C);
    }
    free(&mut core, p, SIZE);
    free(&mut core, keep, MIB + MIB / 4);
}

/// Rejects: pages marked clean although the system refused the purge.
#[test]
fn a_refused_purge_keeps_the_pages_dirty() {
    let mut core = core(LargeRegionConfig::new().idle_bytes(0));
    let a = alloc(&mut core, 4 * MIB);
    core.dbg_refuse_region_purge(true);
    free(&mut core, a, 4 * MIB);
    let refused = core.dbg_large_region();
    assert!(refused.purge_refused > 0);
    assert_eq!(refused.purged_bytes, 0);
    assert_eq!(refused.idle_bytes, 6 * MIB);
    core.dbg_refuse_region_purge(false);
    core.evict_all();
    let trimmed = core.dbg_large_region();
    assert_eq!(trimmed.purged_bytes, 6 * MIB as u64);
    assert_eq!((trimmed.idle_bytes, trimmed.regions), (0, 0));
}

/// Rejects: a trim that tries a refused page for ever (it would not return),
/// and one that does not try it again next time.
#[test]
fn a_trim_tries_a_refused_page_once() {
    let mut core = core(LargeRegionConfig::new().idle_bytes(0));
    let a = alloc(&mut core, 4 * MIB);
    // Keeps the region mapped and shares the third page with `a`.
    let b = alloc(&mut core, 4 * MIB);
    core.dbg_refuse_region_purge(true);
    free(&mut core, a, 4 * MIB);
    core.evict_all();
    assert_eq!(core.dbg_large_region().idle_bytes, 4 * MIB);
    core.dbg_refuse_region_purge(false);
    core.evict_all();
    let stats = core.dbg_large_region();
    assert_eq!((stats.idle_bytes, stats.purged_bytes), (0, 4 * MIB as u64));
    free(&mut core, b, 4 * MIB);
}

/// 320 MiB of runs, freed: 64 MiB more idle memory than the base limit.
fn fill_and_free(core: &mut AllocCore) {
    let blocks: Vec<_> = (0..40).map(|_| alloc(core, 8 * MIB - 8192)).collect();
    for p in blocks {
        free(core, p, 8 * MIB - 8192);
    }
}

/// Rejects: idle memory above the base without a share, and a share that
/// trim or drop does not return.
#[test]
fn a_share_covers_the_peak_and_returns() {
    let _serial = serial();
    let mut core = core(LargeRegionConfig::new());
    fill_and_free(&mut core);
    let held = core.dbg_large_region();
    assert!(held.idle_bytes > 256 * MIB, "{held:?}");
    assert!(held.share_bytes >= held.idle_bytes - 256 * MIB, "{held:?}");
    assert_eq!(Budget::used(), held.share_bytes);
    core.evict_all();
    assert_eq!(Budget::used(), 0);
    assert_eq!(core.dbg_large_region().regions, 0);
    fill_and_free(&mut core);
    assert_ne!(Budget::used(), 0);
    drop(core);
    assert_eq!(Budget::used(), 0);
}

/// Rejects: a decay step that keeps old pages above the base limit or their
/// share.
#[test]
fn decay_returns_the_share() {
    let _serial = serial();
    let mut core = core(LargeRegionConfig::new());
    fill_and_free(&mut core);
    assert_ne!(Budget::used(), 0);
    core.dbg_set_decay_config(1000, 0, 256 * MIB);
    for _ in 0..200 {
        let p = alloc(&mut core, MIB + MIB / 4);
        free(&mut core, p, MIB + MIB / 4);
    }
    let stats = core.dbg_large_region();
    assert!(stats.idle_bytes <= 256 * MIB, "{stats:?}");
    assert_eq!((stats.share_bytes, Budget::used()), (0, 0));
}

/// Rejects (P693): a free that returns more than 8 MiB, a call that runs two
/// slices, and pages left above the idle limit when only small calls follow.
#[cfg(windows)]
#[test]
fn later_small_calls_return_the_rest_one_slice_at_a_time() {
    const SIZE: usize = 24 * MIB;
    const SLICE: u64 = 8 * MIB as u64;
    let mut core = core(LargeRegionConfig::new().idle_bytes(0));
    let blocks: Vec<_> = (0..4).map(|_| alloc(&mut core, SIZE)).collect();
    assert_eq!(core.dbg_large_region().runs_carved, 4, "precondition");
    let mut purged = 0;
    let mut step = |core: &mut AllocCore| {
        let now = core.dbg_large_region().purged_bytes;
        let returned = now - purged;
        purged = now;
        assert!(returned <= SLICE, "one call returned {returned}");
        returned
    };
    for (at, p) in blocks.into_iter().enumerate() {
        free(&mut core, p, SIZE);
        let returned = step(&mut core);
        if at == 0 {
            assert_eq!(returned, SLICE);
        }
    }
    assert_ne!(core.dbg_large_region().idle_bytes, 0, "precondition");
    // New small segments are the only clock left.
    let mut small = Vec::new();
    while core.dbg_large_region().idle_bytes != 0 {
        assert!(small.len() < 16_384, "{:?}", core.dbg_large_region());
        small.push(alloc(&mut core, 16 * 1024));
        step(&mut core);
    }
    for p in small {
        free(&mut core, p, 16 * 1024);
    }
}
