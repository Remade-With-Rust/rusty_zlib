//! House A/B benchmark. In-memory, fixed WORK (not fixed time), real clock.
//!
//! usage: housebench c <level> <iters> <input>      compress
//!        housebench d <iters> <input.zlib>         decompress
//!        housebench mk <level> <input> <out.zlib>  write a compressed fixture
//!        housebench k <level> <iters> <input>      compress the first 2 MiB as 4 KiB calls
//!        housebench kd <iters> <input>             compress (L6) then time decompressing those calls
//!
//! Prints one line: mode, level, loops, min_ms, med_ms, MB/s(min), out_len, fnv.
//! out_len + fnv are the work-parity anchor: both arms must print the same.
use std::time::Instant;
use zlib_rs::{compress_bound, compress_slice, decompress_slice, DeflateConfig, InflateConfig, ReturnCode};

fn fnv(b: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &x in b {
        h ^= x as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if std::env::var_os("HB_DENSE").is_some() {
        zlib_rs::set_default_level_table(zlib_rs::LevelTable::Dense);
    }
    match a[1].as_str() {
        "mk" => {
            let level: i32 = a[2].parse().unwrap();
            let input = std::fs::read(&a[3]).unwrap();
            let mut out = vec![0u8; compress_bound(input.len())];
            let (o, rc) = compress_slice(&mut out, &input, DeflateConfig::new(level));
            assert_eq!(rc, ReturnCode::Ok);
            std::fs::write(&a[4], o).unwrap();
        }
        "c" => {
            let level: i32 = a[2].parse().unwrap();
            let iters: usize = a[3].parse().unwrap();
            let input = std::fs::read(&a[4]).unwrap();
            let mut out = vec![0u8; compress_bound(input.len())];
            let mut t = Vec::with_capacity(iters);
            let (mut len, mut h) = (0, 0);
            for _ in 0..iters {
                let s = Instant::now();
                let (o, rc) = compress_slice(&mut out, &input, DeflateConfig::new(level));
                let e = s.elapsed().as_secs_f64() * 1e3;
                assert_eq!(rc, ReturnCode::Ok);
                len = o.len();
                h = fnv(o);
                t.push(e);
            }
            report("c", level, &mut t, input.len(), len, h);
        }
        "d" => {
            let iters: usize = a[2].parse().unwrap();
            let input = std::fs::read(&a[3]).unwrap();
            let mut out = vec![0u8; 64 << 20];
            let mut t = Vec::with_capacity(iters);
            let (mut len, mut h) = (0, 0);
            for _ in 0..iters {
                let s = Instant::now();
                let (o, rc) = decompress_slice(&mut out, &input, InflateConfig::default());
                let e = s.elapsed().as_secs_f64() * 1e3;
                assert_eq!(rc, ReturnCode::Ok);
                len = o.len();
                h = fnv(o);
                t.push(e);
            }
            report("d", -1, &mut t, len, len, h);
        }
        // The flate2-shaped reader and writer over the same data: `r <iters> <zlib>` and
        // `w <level> <iters> <input>`.
        "r" | "w" => {
            use std::io::{Read, Write};
            let decode = a[1] == "r";
            let (level, iters, path) = if decode { (0, &a[2], &a[3]) } else { (a[2].parse().unwrap(), &a[3], &a[4]) };
            let input = std::fs::read(path).unwrap();
            let mut t = Vec::new();
            let mut out = Vec::with_capacity(64 << 20);
            for _ in 0..iters.parse::<usize>().unwrap() {
                out.clear();
                let s = Instant::now();
                if decode {
                    zlib_rs::read::ZlibDecoder::new(&input[..]).read_to_end(&mut out).unwrap();
                } else {
                    let mut e = zlib_rs::write::ZlibEncoder::new(&mut out, zlib_rs::Compression::new(level));
                    e.write_all(&input).unwrap();
                    e.finish().unwrap();
                }
                t.push(s.elapsed().as_secs_f64() * 1e3);
            }
            let raw = if decode { out.len() } else { input.len() };
            report(&a[1], level as i32, &mut t, raw, out.len(), fnv(&out));
        }
        // Small-input workloads: per-call fixed cost (init, zeroing) dominates here.
        //   k / kd: 512 streams of 4 KiB.
        //   p / pd: 163 streams of 12,800 bytes, the typical size of a PDF Flate stream
        //           (rusty_pdf's corpus averages ~12.5 KB).
        "k" | "kd" | "p" | "pd" => {
            let decode = a[1].ends_with('d');
            let chunk = if a[1].starts_with('p') { 12_800 } else { 4096 };
            let (level, iters, path) = if decode { (6, &a[2], &a[3]) } else { (a[2].parse().unwrap(), &a[3], &a[4]) };
            let iters: usize = iters.parse().unwrap();
            let input = std::fs::read(path).unwrap();
            let chunks: Vec<&[u8]> = input[..2 << 20].chunks(chunk).collect();
            let mut out = vec![0u8; compress_bound(chunk)];
            let packed: Vec<Vec<u8>> = chunks.iter().map(|c| {
                let (o, rc) = compress_slice(&mut out, c, DeflateConfig::new(level));
                assert_eq!(rc, ReturnCode::Ok);
                o.to_vec()
            }).collect();
            let mut back = vec![0u8; chunk];
            let mut t = Vec::with_capacity(iters);
            let (mut len, mut h) = (0, 0u64);
            for _ in 0..iters {
                len = 0; h = 0;
                let s = Instant::now();
                if decode {
                    for p in &packed {
                        let (o, rc) = decompress_slice(&mut back, p, InflateConfig::default());
                        assert_eq!(rc, ReturnCode::Ok);
                        len += o.len(); h = h.rotate_left(5) ^ fnv(o);
                    }
                } else {
                    for c in &chunks {
                        let (o, rc) = compress_slice(&mut out, c, DeflateConfig::new(level));
                        assert_eq!(rc, ReturnCode::Ok);
                        len += o.len(); h = h.rotate_left(5) ^ fnv(o);
                    }
                }
                t.push(s.elapsed().as_secs_f64() * 1e3);
            }
            report(&a[1], level, &mut t, 2 << 20, len, h);
        }
        m => panic!("bad mode {m}"),
    }
}

fn report(mode: &str, level: i32, t: &mut [f64], raw: usize, len: usize, h: u64) {
    t.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let min = t[0];
    let med = t[t.len() / 2];
    println!(
        "{mode} L{level} loops={} min_ms={min:.3} med_ms={med:.3} MBps={:.1} out_len={len} fnv={h:016x}",
        t.len(),
        raw as f64 / 1e6 / (min / 1e3)
    );
}
