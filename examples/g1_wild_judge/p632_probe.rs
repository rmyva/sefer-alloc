//! P632 temporary probe: optional heap padding before the run, address dump
//! after it. Nothing here runs inside the judge's timed region.

/// `P632_HEAP_PAD=<bytes>` leaks one allocation of that size before the run.
pub(super) fn heap_pad() {
    let n: usize = std::env::var("P632_HEAP_PAD")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if n > 0 {
        std::hint::black_box(Box::leak(vec![1u8; n].into_boxed_slice()));
    }
}

/// With `P632` set, print one `P632 {json}` line of addresses to stderr.
pub(super) fn dump() {
    if std::env::var_os("P632").is_none() {
        return;
    }
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let tail = stat.rsplit_once(')').map_or("", |x| x.1);
    let fields: Vec<&str> = tail.split_whitespace().collect();
    // `fields[0]` is field 3: startstack is field 28, processor field 39.
    let field = |n: usize| {
        fields
            .get(n - 3)
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0)
    };
    let exe = std::env::current_exe().unwrap_or_default();
    let exe = exe.to_str().unwrap_or("");
    let maps = std::fs::read_to_string("/proc/self/maps").unwrap_or_default();
    // Lowest start of: the binary, [heap], libc, libm, anonymous >= 64 KiB.
    let mut base = [0u64; 5];
    for line in maps.lines() {
        let mut it = line.split_whitespace();
        let Some((lo, hi)) = it.next().and_then(|r| r.split_once('-')) else {
            continue;
        };
        let (Ok(lo), Ok(hi)) = (u64::from_str_radix(lo, 16), u64::from_str_radix(hi, 16)) else {
            continue;
        };
        let path = it.nth(4).unwrap_or("");
        let slot = if path.is_empty() {
            if hi - lo < 64 << 10 {
                continue;
            }
            4
        } else if path == exe {
            0
        } else if path == "[heap]" {
            1
        } else if path.contains("/libc.so") {
            2
        } else if path.contains("/libm.so") {
            3
        } else {
            continue;
        };
        if base[slot] == 0 {
            base[slot] = lo;
        }
    }
    eprintln!(
        "P632 {{\"startstack\":{},\"processor\":{},\"exe\":{},\"heap\":{},\"libc\":{},\"libm\":{},\"anon\":{}}}",
        field(28),
        field(39),
        base[0],
        base[1],
        base[2],
        base[3],
        base[4]
    );
}
