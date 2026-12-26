//! Speed of rusty_zlib against zlib-rs, miniz_oxide and the previous release, in one process.
//!
//!   versus <file>...
//!
//! Every round runs all four on the same data within some tens of milliseconds, in turns forwards
//! and backwards, so that drift and other work on the machine hit them alike. A number is the
//! median over the rounds of (their time / our time), followed by the rounds we won. `noise` is the
//! same for our code against itself. Compression is checked by decompressing with zlib-rs.
use std::hint::black_box;
use std::time::Instant;

const ROUNDS: usize = 25;

macro_rules! arm {
    ($name:ident, $krate:ident) => {
        mod $name {
            use ::$krate::*;
            pub fn compress(level: i32, data: &[u8], out: &mut [u8]) -> usize {
                let config = DeflateConfig { level, ..Default::default() };
                let (z, rc) = compress_slice(out, data, config);
                assert!(rc == ReturnCode::Ok);
                z.len()
            }
            pub fn decompress(_: i32, data: &[u8], out: &mut [u8]) -> usize {
                let (d, rc) = decompress_slice(out, data, InflateConfig::default());
                assert!(rc == ReturnCode::Ok);
                d.len()
            }
        }
    };
}
arm!(ours, rusty_zlib);
arm!(prev, previous);
arm!(zrs, zlib_rs);

mod miniz {
    use miniz_oxide::{deflate, inflate};
    pub fn compress(level: i32, data: &[u8], _: &mut [u8]) -> usize {
        deflate::compress_to_vec_zlib(data, level as u8).len()
    }
    pub fn decompress(_: i32, data: &[u8], out: &mut [u8]) -> usize {
        inflate::decompress_slice_iter_to_slice(out, std::iter::once(data), true, false).unwrap()
    }
}

type Codec = fn(i32, &[u8], &mut [u8]) -> usize;

fn row(name: &str, arms: [Codec; 4], level: i32, streams: &[Vec<u8>], out: &mut [u8]) {
    let mut run = |f: Codec, times: usize| {
        let start = Instant::now();
        let mut size = 0;
        for _ in 0..times {
            size = streams.iter().map(|s| black_box(f(level, s, out))).sum();
        }
        (start.elapsed().as_secs_f64() / times as f64, size)
    };
    let sizes = arms.map(|f| run(f, 1).1);
    let times = (0.012 / run(arms[0], 1).0).ceil().max(1.0) as usize;
    let mut ratios = [const { Vec::new() }; 4];
    let mut best = f64::MAX;
    for round in 0..ROUNDS {
        let mut t = [0.0; 4];
        let first = run(arms[0], times).0;
        for i in 1..4 {
            let i = if round % 2 == 0 { i } else { 4 - i };
            t[i] = run(arms[i], times).0;
        }
        let last = run(arms[0], times).0;
        let us = (first + last) / 2.0;
        best = best.min(first).min(last);
        ratios[0].push(first / last);
        (1..4).for_each(|i| ratios[i].push(t[i] / us));
    }
    let cell = |v: &mut Vec<f64>| {
        let wins = v.iter().filter(|r| **r > 1.0).count();
        v.sort_by(f64::total_cmp);
        format!("{:.2}x ({wins}/{ROUNDS})", v[ROUNDS / 2])
    };
    let raw: usize = if name.starts_with('L') { streams.iter().map(Vec::len).sum() } else { sizes[0] };
    let [noise, zrs, miniz, prev] = &mut ratios;
    println!(
        "{name:<26} {:>6.0} MB/s | {:>14} | {:>14} | {:>14} | noise {:.3} | size {} / miniz {}",
        raw as f64 / best / 1e6, cell(zrs), cell(miniz), cell(prev),
        { noise.sort_by(f64::total_cmp); noise[ROUNDS / 2] }, sizes[0], sizes[2],
    );
}

fn main() {
    println!("{:<26} {:>11} | {:>14} | {:>14} | {:>14} |", "", "ours", "vs zlib-rs", "vs miniz_oxide", "vs 0.1.5");
    for path in std::env::args().skip(1) {
        let data = std::fs::read(&path).unwrap();
        let data = &data[..data.len().min(3 << 20)];
        let name = path.rsplit(['/', '\\']).next().unwrap();
        for chunk in [data.len(), 4096] {
            let parts: Vec<Vec<u8>> = data.chunks(chunk).take(256).map(<[u8]>::to_vec).collect();
            let mut out = vec![0; chunk * 2 + 4096];
            let unit = if chunk == 4096 { " 4 KiB each" } else { "" };
            for level in if chunk == 4096 { &[1, 6][..] } else { &[1, 3, 6, 9] } {
                row(&format!("L{level} {name}{unit}"), [ours::compress, zrs::compress, miniz::compress, prev::compress], *level, &parts, &mut out);
            }
            let packed: Vec<Vec<u8>> = parts.iter().map(|p| {
                let n = ours::compress(6, p, &mut out);
                let z = out[..n].to_vec();
                let mut back = vec![0; p.len()];
                assert!(zrs::decompress(0, &z, &mut back) == p.len() && back == *p);
                z
            }).collect();
            row(&format!("decode {name}{unit}"), [ours::decompress, zrs::decompress, miniz::decompress, prev::decompress], 0, &packed, &mut out);
        }
    }
}
