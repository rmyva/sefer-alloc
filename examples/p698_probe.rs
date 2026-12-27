//! Throwaway probe for task #698: where the `aligned_64k` time goes on Windows.
//! Arm name in argv[1]; one line `arm,phase,ns_total,blocks` per phase.

#[cfg(windows)]
fn main() {
    imp::main();
}

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
mod imp {
    use core::ffi::c_void;
    use std::alloc::{GlobalAlloc, Layout};
    use std::time::Instant;

    const N: usize = 64;
    const BLOCK: usize = 256 << 10;
    const ALIGN: usize = 64 << 10;
    const SEG: usize = 4 << 20;
    const COMMIT: u32 = 0x1000;
    const RESERVE: u32 = 0x2000;
    const RELEASE: u32 = 0x8000;
    const RW: u32 = 0x04;

    #[link(name = "kernel32")]
    extern "system" {
        fn VirtualAlloc(a: *mut c_void, s: usize, t: u32, p: u32) -> *mut c_void;
        fn VirtualFree(a: *mut c_void, s: usize, t: u32) -> i32;
        fn GetModuleHandleA(n: *const u8) -> *mut c_void;
        fn GetProcAddress(m: *mut c_void, n: *const u8) -> *mut c_void;
    }

    #[repr(C)]
    struct AddressRequirements {
        low: *mut c_void,
        high: *mut c_void,
        alignment: usize,
    }
    #[repr(C)]
    struct ExtendedParameter {
        kind: u64,
        pointer: *const AddressRequirements,
    }
    type Alloc2 = unsafe extern "system" fn(
        *mut c_void,
        *mut c_void,
        usize,
        u32,
        u32,
        *mut ExtendedParameter,
        u32,
    ) -> *mut c_void;

    static SEFER: sefer_alloc::SeferAlloc =
        sefer_alloc::SeferAlloc::new(sefer_alloc::CachedPayloadDecommit::Keep);
    static MI: mimalloc::MiMalloc = mimalloc::MiMalloc;

    fn line(arm: &str, phase: &str, since: Instant, blocks: usize) {
        println!("{arm},{phase},{},{blocks}", since.elapsed().as_nanos());
    }

    fn touch(p: *mut u8) {
        assert!(!p.is_null());
        // SAFETY: a fresh block of at least one byte.
        unsafe { p.write_volatile(1) };
    }

    fn allocator(arm: &str, g: &dyn GlobalAlloc) {
        let l = Layout::from_size_align(BLOCK, ALIGN).unwrap();
        let mut live = Vec::with_capacity(N);
        let t = Instant::now();
        for _ in 0..N {
            // SAFETY: nonzero valid layout.
            let p = unsafe { g.alloc(l) };
            touch(p);
            live.push(p);
        }
        line(arm, "fill", t, N);
        let t = Instant::now();
        for i in 0..3 * N {
            let k = (i * 37) % N;
            // SAFETY: live block of this layout, replaced at once.
            unsafe { g.dealloc(live[k], l) };
            // SAFETY: nonzero valid layout.
            live[k] = unsafe { g.alloc(l) };
            touch(live[k]);
        }
        line(arm, "churn", t, 3 * N);
        let t = Instant::now();
        for p in live {
            // SAFETY: live block of this layout, freed once.
            unsafe { g.dealloc(p, l) };
        }
        line(arm, "drain", t, N);
    }

    fn release(arm: &str, blocks: Vec<*mut c_void>) {
        let t = Instant::now();
        for p in blocks {
            // SAFETY: base of a region reserved by this arm, released once.
            assert!(unsafe { VirtualFree(p, 0, RELEASE) } != 0);
        }
        line(arm, "drain", t, N);
    }

    fn raw(arm: &str, size: usize, mut one: impl FnMut(usize) -> *mut c_void) {
        let mut live = Vec::with_capacity(N);
        let t = Instant::now();
        for _ in 0..N {
            let p = one(size);
            touch(p.cast());
            live.push(p);
        }
        line(arm, "fill", t, N);
        release(arm, live);
    }

    /// Reserve with slack, release, reserve and commit at the aligned address.
    fn probe3(size: usize) -> *mut c_void {
        for _ in 0..16 {
            // SAFETY: plain reserve, release and re-reserve of our own range.
            unsafe {
                let r = VirtualAlloc(core::ptr::null_mut(), size + SEG, RESERVE, RW);
                assert!(!r.is_null());
                let a = (r as usize).next_multiple_of(SEG) as *mut c_void;
                assert!(VirtualFree(r, 0, RELEASE) != 0);
                let p = VirtualAlloc(a, size, RESERVE | COMMIT, RW);
                if !p.is_null() {
                    return p;
                }
            }
        }
        panic!("probe lost 16 races");
    }

    fn aligned1(f: Alloc2, size: usize) -> *mut c_void {
        let req = AddressRequirements {
            low: core::ptr::null_mut(),
            high: core::ptr::null_mut(),
            alignment: SEG,
        };
        let mut param = ExtendedParameter {
            kind: 1,
            pointer: &req,
        };
        // SAFETY: documented VirtualAlloc2 contract; `req` outlives the call.
        unsafe {
            f(
                core::ptr::null_mut(),
                core::ptr::null_mut(),
                size,
                RESERVE | COMMIT,
                RW,
                &mut param,
                1,
            )
        }
    }

    pub(super) fn main() {
        let arm = std::env::args().nth(1).expect("arm");
        let arm = arm.as_str();
        // SAFETY: NUL-terminated names; the pointer is checked before use.
        let alloc2: Alloc2 = unsafe {
            let m = GetModuleHandleA(b"kernelbase.dll\0".as_ptr());
            let p = GetProcAddress(m, b"VirtualAlloc2\0".as_ptr());
            assert!(!p.is_null());
            core::mem::transmute::<*mut c_void, Alloc2>(p)
        };
        match arm {
            "sefer" => allocator(arm, &SEFER),
            "mimalloc" => allocator(arm, &MI),
            "raw3-320k" => raw(arm, 320 << 10, probe3),
            "raw3-4m" => raw(arm, SEG, probe3),
            "aligned1-320k" => raw(arm, 320 << 10, |s| aligned1(alloc2, s)),
            "aligned1-4m" => raw(arm, SEG, |s| aligned1(alloc2, s)),
            "plain1-320k" => raw(arm, 320 << 10, |s| {
                // SAFETY: plain reserve and commit at a kernel-chosen address.
                unsafe { VirtualAlloc(core::ptr::null_mut(), s, RESERVE | COMMIT, RW) }
            }),
            other => panic!("unknown arm {other}"),
        }
    }
}
