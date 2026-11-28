//! flate2 backend comparison: the same source built with miniz_oxide (`--features miniz`) or
//! with zlib-rs patched to rusty_zlib 0.1.2 (`--features zrs`). One Compress/Decompress per
//! stream, as flate2 users write it. Output line is abba.ps1-compatible: out_len + fnv are the
//! work-parity anchor (raw bytes + FNV of the round-tripped data, identical across backends
//! when both are correct); csize is the compressed size, which legitimately differs.
use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};
use std::time::Instant;

fn fnv(b: &[u8]) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for &x in b { h ^= x as u64; h = h.wrapping_mul(0x100000001b3); }
    h
}
fn comp(level: u32, input: &[u8], out: &mut Vec<u8>) {
    out.clear();
    let mut c = Compress::new(Compression::new(level), true);
    let st = c.compress_vec(input, out, FlushCompress::Finish).unwrap();
    assert_eq!(st, Status::StreamEnd, "output buffer too small");
}
fn decomp(input: &[u8], out: &mut Vec<u8>) {
    out.clear();
    let mut d = Decompress::new(true);
    let st = d.decompress_vec(input, out, FlushDecompress::Finish).unwrap();
    assert_eq!(st, Status::StreamEnd, "output buffer too small");
}
fn streams(input: &[u8], chunk: usize) -> Vec<&[u8]> { input[..2 << 20].chunks(chunk).collect() }
fn backend() -> &'static str { if cfg!(feature = "zrs") { "rusty_zlib" } else { "miniz_oxide" } }

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let mode = a[1].as_str();
    let mut t = Vec::new();
    let (mut len, mut h, mut csize) = (0usize, 0u64, 0usize);
    match mode {
        // mk <level> <input> <out>: one zlib stream of the whole file
        "mk" => {
            let input = std::fs::read(&a[3]).unwrap();
            let mut o = Vec::with_capacity(input.len() + 1024);
            comp(a[2].parse().unwrap(), &input, &mut o);
            std::fs::write(&a[4], o).unwrap();
            return;
        }
        // mkp <chunk> <input> <out>: L6 streams of <chunk> bytes, length-prefixed
        "mkp" => {
            let chunk: usize = a[2].parse().unwrap();
            let input = std::fs::read(&a[3]).unwrap();
            let mut file = Vec::new();
            let mut o = Vec::with_capacity(chunk * 2 + 1024);
            for s in streams(&input, chunk) {
                comp(6, s, &mut o);
                file.extend_from_slice(&(o.len() as u32).to_le_bytes());
                file.extend_from_slice(&o);
            }
            std::fs::write(&a[4], file).unwrap();
            return;
        }
        // c <level> <iters> <input>: whole file
        "c" => {
            let level: u32 = a[2].parse().unwrap();
            let input = std::fs::read(&a[4]).unwrap();
            let mut o = Vec::with_capacity(input.len() + 1024);
            let mut back = Vec::with_capacity(input.len());
            for _ in 0..a[3].parse::<usize>().unwrap() {
                let s = Instant::now();
                comp(level, &input, &mut o);
                t.push(s.elapsed().as_secs_f64() * 1e3);
            }
            decomp(&o, &mut back);
            assert!(back == input, "round trip failed");
            (len, h, csize) = (input.len(), fnv(&back), o.len());
        }
        // d <iters> <zlib>
        "d" => {
            let input = std::fs::read(&a[3]).unwrap();
            let mut o = Vec::with_capacity(64 << 20);
            for _ in 0..a[2].parse::<usize>().unwrap() {
                let s = Instant::now();
                decomp(&input, &mut o);
                t.push(s.elapsed().as_secs_f64() * 1e3);
            }
            (len, h, csize) = (o.len(), fnv(&o), input.len());
        }
        // p <level> <chunk> <iters> <input>: many small streams, compress
        "p" => {
            let level: u32 = a[2].parse().unwrap();
            let chunk: usize = a[3].parse().unwrap();
            let input = std::fs::read(&a[5]).unwrap();
            let ss = streams(&input, chunk);
            let mut o = Vec::with_capacity(chunk * 2 + 1024);
            let mut back = Vec::with_capacity(chunk);
            for _ in 0..a[4].parse::<usize>().unwrap() {
                csize = 0;
                let s = Instant::now();
                for x in &ss { comp(level, x, &mut o); csize += o.len(); }
                t.push(s.elapsed().as_secs_f64() * 1e3);
            }
            h = 0;
            for x in &ss { comp(level, x, &mut o); decomp(&o, &mut back); assert!(&back[..] == *x); h = h.rotate_left(5) ^ fnv(&back); }
            len = 2 << 20;
        }
        // pd <iters> <packfile from mkp>: many small streams, decompress
        "pd" => {
            let file = std::fs::read(&a[3]).unwrap();
            let mut ss = Vec::new();
            let mut i = 0;
            while i < file.len() {
                let n = u32::from_le_bytes(file[i..i + 4].try_into().unwrap()) as usize;
                ss.push(&file[i + 4..i + 4 + n]);
                i += 4 + n;
            }
            let mut o = Vec::with_capacity(64 << 10);
            for _ in 0..a[2].parse::<usize>().unwrap() {
                len = 0; h = 0;
                let s = Instant::now();
                for x in &ss { decomp(x, &mut o); len += o.len(); h = h.rotate_left(5) ^ fnv(&o); }
                t.push(s.elapsed().as_secs_f64() * 1e3);
            }
            csize = file.len();
        }
        m => panic!("bad mode {m}"),
    }
    t.sort_by(|x, y| x.partial_cmp(y).unwrap());
    println!("{mode} {} loops={} min_ms={:.3} med_ms={:.3} out_len={len} fnv={h:016x} csize={csize}",
        backend(), t.len(), t[0], t[t.len() / 2]);
}
