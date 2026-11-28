//! Rough single-process timing: compat::miniz vs miniz_oxide 0.8.9, `compress_to_vec_zlib`
//! per record of png.raw (length-prefixed u32 LE records), at L4 and L9. ABBA order, best of
//! 3 per arm. usage: speed <png.raw>
use std::time::Instant;

fn records(raw: &[u8]) -> Vec<&[u8]> {
    let mut v = Vec::new();
    let mut p = 0;
    while p + 4 <= raw.len() {
        let n = u32::from_le_bytes(raw[p..p + 4].try_into().unwrap()) as usize;
        p += 4;
        if p + n > raw.len() {
            break;
        }
        v.push(&raw[p..p + n]);
        p += n;
    }
    v
}

fn run(recs: &[&[u8]], level: u8, compat: bool) -> (f64, usize) {
    let t = Instant::now();
    let mut out = 0;
    for r in recs {
        out += if compat {
            rz::compat::miniz::compress_to_vec_zlib(r, level).len()
        } else {
            m8::deflate::compress_to_vec_zlib(r, level).len()
        };
    }
    (t.elapsed().as_secs_f64(), out)
}

fn main() {
    let path = std::env::args().nth(1).expect("png.raw path");
    let raw = std::fs::read(path).unwrap();
    let recs = records(&raw);
    let total: usize = recs.iter().map(|r| r.len()).sum();
    println!("{} records, {:.1} MB", recs.len(), total as f64 / 1e6);
    for level in [4u8, 9] {
        let mut best = [f64::MAX; 2];
        let mut sizes = [0usize; 2];
        for order in [
            [true, false],
            [false, true],
            [false, true],
            [true, false],
            [true, false],
            [false, true],
        ] {
            for compat in order {
                let (s, n) = run(&recs, level, compat);
                let i = compat as usize;
                best[i] = best[i].min(s);
                sizes[i] = n;
            }
        }
        assert_eq!(sizes[0], sizes[1]);
        println!(
            "L{level}: miniz_oxide 0.8.9 {:.3} s ({:.1} MB/s), compat::miniz {:.3} s ({:.1} MB/s), ratio compat/real {:.3}, out {} bytes",
            best[0],
            total as f64 / 1e6 / best[0],
            best[1],
            total as f64 / 1e6 / best[1],
            best[1] / best[0],
            sizes[0]
        );
    }
}
