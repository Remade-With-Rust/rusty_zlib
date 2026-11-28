//! Allocation census (codec-allocations-knockout). A counting global allocator in a
//! DELIVERABLE (never the library). Counts calls/bytes/reallocs only while ON is set,
//! after the input is read, per phase, with the out_len+FNV work anchor printed beside it.
//!
//! usage: allocs <corpus>   (runs one-shot compress at L1/L6/L9 + decompress, then the
//!        same on 1 KiB / 64 KiB slices to show the per-call fixed cost)
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use zlib_rs::{compress_bound, compress_slice, decompress_slice, DeflateConfig, InflateConfig, ReturnCode};

struct Counting;
static ON: AtomicBool = AtomicBool::new(false);
static CALLS: AtomicUsize = AtomicUsize::new(0);
static BYTES: AtomicUsize = AtomicUsize::new(0);
static ZEROED: AtomicUsize = AtomicUsize::new(0);
static REALLOCS: AtomicUsize = AtomicUsize::new(0);

#[allow(unsafe_code)]
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if ON.load(Relaxed) { CALLS.fetch_add(1, Relaxed); BYTES.fetch_add(l.size(), Relaxed); }
        unsafe { System.alloc(l) }
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        if ON.load(Relaxed) { CALLS.fetch_add(1, Relaxed); BYTES.fetch_add(l.size(), Relaxed); ZEROED.fetch_add(l.size(), Relaxed); }
        unsafe { System.alloc_zeroed(l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        if ON.load(Relaxed) { REALLOCS.fetch_add(1, Relaxed); BYTES.fetch_add(n, Relaxed); }
        unsafe { System.realloc(p, l, n) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) { unsafe { System.dealloc(p, l) } }
}
#[global_allocator]
static A: Counting = Counting;

fn fnv(b: &[u8]) -> u64 { b.iter().fold(0xcbf29ce484222325u64, |h, &x| (h ^ x as u64).wrapping_mul(0x100000001b3)) }

fn phase(name: &str, calls: usize, f: impl FnOnce() -> (usize, u64)) {
    CALLS.store(0, Relaxed); BYTES.store(0, Relaxed); ZEROED.store(0, Relaxed); REALLOCS.store(0, Relaxed);
    ON.store(true, Relaxed);
    let (len, h) = f();
    ON.store(false, Relaxed);
    let c = CALLS.load(Relaxed);
    println!("{name:<22} ops={calls:<6} allocs={c:<6} per_op={:<5.1} bytes={:<11} zeroed={:<10} reallocs={} | out_len={len} fnv={h:016x}",
        c as f64 / calls as f64, BYTES.load(Relaxed), ZEROED.load(Relaxed), REALLOCS.load(Relaxed));
}

fn main() {
    let input = std::fs::read(std::env::args().nth(1).expect("corpus")).unwrap();
    let mut out = vec![0u8; compress_bound(input.len())];
    let mut back = vec![0u8; input.len()];
    for level in [1, 6, 9] {
        phase(&format!("compress L{level} whole"), 1, || {
            let (o, rc) = compress_slice(&mut out, &input, DeflateConfig::new(level));
            assert_eq!(rc, ReturnCode::Ok); (o.len(), fnv(o))
        });
    }
    let (c6, _) = compress_slice(&mut out, &input, DeflateConfig::new(6));
    let c6 = c6.to_vec();
    phase("decompress whole", 1, || {
        let (o, rc) = decompress_slice(&mut back, &c6, InflateConfig::default());
        assert_eq!(rc, ReturnCode::Ok); (o.len(), fnv(o))
    });
    for chunk in [1024usize, 65536] {
        let n = 256;
        let pieces: Vec<&[u8]> = input.chunks(chunk).take(n).collect();
        let mut packed = Vec::new();
        phase(&format!("compress L6 {}K x{n}", chunk / 1024), n, || {
            let mut h = 0u64; let mut len = 0;
            for p in &pieces {
                let (o, rc) = compress_slice(&mut out, p, DeflateConfig::new(6));
                assert_eq!(rc, ReturnCode::Ok); len += o.len(); h ^= fnv(o);
            }
            (len, h)
        });
        for p in &pieces { let (o, _) = compress_slice(&mut out, p, DeflateConfig::new(6)); packed.push(o.to_vec()); }
        phase(&format!("decompress {}K x{n}", chunk / 1024), n, || {
            let mut h = 0u64; let mut len = 0;
            for c in &packed {
                let (o, rc) = decompress_slice(&mut back, c, InflateConfig::default());
                assert_eq!(rc, ReturnCode::Ok); len += o.len(); h ^= fnv(o);
            }
            (len, h)
        });
    }
}
