//! `try_discard`: the pages stay usable without a recommit.
#![cfg(not(miri))]

use aligned_vmem::{page_size, try_discard, DecommitOutcome, Reservation};

const MIB: usize = 1 << 20;
const SPAN: usize = 4 * MIB;

#[cfg(feature = "fault-injection")]
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The fault hooks are process-wide.
#[cfg(feature = "fault-injection")]
fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|p| p.into_inner())
}

fn filled(r: &Reservation, byte: u8) -> *mut u8 {
    let base = r.as_ptr();
    // SAFETY: the whole span is committed and exclusively owned.
    unsafe { base.write_bytes(byte, SPAN) };
    base
}

fn discard(base: *mut u8, start: usize, end: usize) -> DecommitOutcome {
    // SAFETY: inside a live committed reservation of `SPAN` bytes; no
    // reference into the range is live and its contents are not relied on.
    unsafe { try_discard(base, start, end) }.expect("a well-formed range")
}

/// SAFETY: `[start, end)` is inside a live committed span at `base`.
unsafe fn all(base: *mut u8, start: usize, end: usize, byte: u8) -> bool {
    // SAFETY: the caller's contract; the bytes were written by this test.
    (start..end).all(|i| unsafe { base.add(i).read() } == byte)
}

/// Discard the middle half, then check the edges and reuse the middle.
/// Rejects: a range rounded outward, and a discard that decommits (the write
/// then faults on Windows).
fn discard_and_reuse(r: &Reservation) {
    let base = filled(r, 0xA5);
    assert!(discard(base, MIB, 3 * MIB).is_advised());
    // SAFETY: outside the discarded range, written above.
    assert!(unsafe { all(base, 0, MIB, 0xA5) && all(base, 3 * MIB, SPAN, 0xA5) });
    // SAFETY: inside the live span, still committed.
    unsafe {
        base.add(MIB).write_bytes(0x5A, 2 * MIB);
        assert!(all(base, MIB, 3 * MIB, 0x5A));
    }
}

#[test]
fn a_discarded_range_is_written_and_read_again() {
    #[cfg(feature = "fault-injection")]
    let _serial = serial();
    let r = aligned_vmem::reserve_aligned(SPAN, SPAN).expect("reserve");
    for _ in 0..3 {
        discard_and_reuse(&r);
    }
}

#[cfg(feature = "windows-64k-pages")]
#[test]
fn whole_64k_pages_are_discarded() {
    #[cfg(feature = "fault-injection")]
    let _serial = serial();
    let r = aligned_vmem::try_reserve_aligned_prefer_64k_pages(SPAN, SPAN).expect("reserve");
    discard_and_reuse(&r);
}

#[test]
fn bad_and_empty_ranges_touch_nothing() {
    let r = aligned_vmem::reserve_aligned(SPAN, SPAN).expect("reserve");
    let base = filled(&r, 7);
    let page = page_size();
    assert_eq!(discard(base, page, page), DecommitOutcome::Skipped);
    // SAFETY: rejected before any system call.
    assert!(unsafe { try_discard(base, 1, page) }.is_err());
    // SAFETY: as above.
    assert!(unsafe { try_discard(base, page, 0) }.is_err());
    // SAFETY: written above.
    assert!(unsafe { all(base, 0, SPAN, 7) });
}

/// Rejects: a refusal reported as done, or one that reached the system.
#[cfg(all(feature = "fault-injection", not(aligned_vmem_mock)))]
#[test]
fn a_refused_discard_keeps_the_contents() {
    let _serial = serial();
    let r = aligned_vmem::reserve_aligned(SPAN, SPAN).expect("reserve");
    let base = filled(&r, 9);
    aligned_vmem::fault_injection::arm_fail_next_decommit(1);
    let outcome = discard(base, 0, SPAN);
    aligned_vmem::fault_injection::arm_fail_next_decommit(0);
    assert!(outcome.is_refused());
    // SAFETY: written above.
    assert!(unsafe { all(base, 0, SPAN, 9) });
}

/// Rejects: no `MEM_RESET` fallback (the call is then refused).
#[cfg(all(windows, feature = "fault-injection"))]
#[test]
fn mem_reset_takes_over_when_discard_is_refused() {
    let _serial = serial();
    let r = aligned_vmem::reserve_aligned(SPAN, SPAN).expect("reserve");
    aligned_vmem::fault_injection::arm_fail_next_discard(3);
    discard_and_reuse(&r);
    aligned_vmem::fault_injection::arm_fail_next_discard(0);
}
