//! Differential test: `rusty_zlib::compat::fdeflate` must be byte-identical to fdeflate 0.3.7.

use std::io::Cursor;
use std::time::Instant;

use rusty_zlib::compat::fdeflate as rz;

const PNG_RAW: &str = r"C:\Users\talmo\AppData\Local\Temp\claude\094da6f685f6918d\6ad23890-d968-474b-ac1e-f3ed932dfb9e\scratchpad\imgcorpus\png.raw";
const SILESIA: &str = r"F:\coding\rusty_zlib\silesia-small.tar";

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// png.raw: u32 LE length-prefixed records of filtered scanline data.
fn records(buf: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut p = 0;
    while p + 4 <= buf.len() {
        let n = u32::from_le_bytes(buf[p..p + 4].try_into().unwrap()) as usize;
        p += 4;
        out.push(&buf[p..p + n]);
        p += n;
    }
    assert_eq!(p, buf.len(), "png.raw framing");
    out
}

/// Chunk-size schedules for the streaming compressors.
fn schedules(len: usize, rng: &mut Rng) -> Vec<Vec<usize>> {
    let mut all = Vec::new();
    // Random sizes with frequent 0- and 1-byte writes.
    let mut v = Vec::new();
    let mut left = len;
    while left > 0 {
        let n = match rng.below(6) {
            0 => 0,
            1 => 1,
            2 => rng.below(9),
            3 => rng.below(64),
            _ => rng.below(left.min(70_000) + 1),
        }
        .min(left);
        v.push(n);
        left -= n;
    }
    v.push(0);
    all.push(v);
    if len <= 200_000 {
        all.push(vec![1; len]); // every byte its own write
    }
    for c in [7usize, 8, 13, 4096] {
        let mut v = vec![c; len / c];
        v.push(len % c);
        all.push(v);
    }
    all
}

struct Stats {
    cases: u64,
    bytes: u64,
}

fn check(data: &[u8], rng: &mut Rng, st: &mut Stats, label: &str) {
    let want = fdeflate::compress_to_vec(data);
    let got = rz::compress_to_vec(data);
    assert!(
        got == want,
        "compress_to_vec mismatch: {label} len={}",
        data.len()
    );
    st.cases += 1;
    st.bytes += data.len() as u64;

    for sched in schedules(data.len(), rng) {
        let mut a = fdeflate::Compressor::new(Vec::new()).unwrap();
        let mut b = rz::Compressor::new(Vec::new()).unwrap();
        let mut p = 0;
        for &n in &sched {
            a.write_data(&data[p..p + n]).unwrap();
            b.write_data(&data[p..p + n]).unwrap();
            p += n;
        }
        assert_eq!(p, data.len());
        let (a, b) = (a.finish().unwrap(), b.finish().unwrap());
        assert!(
            a == b,
            "Compressor mismatch: {label} len={} chunks={}",
            data.len(),
            sched.len()
        );
        st.cases += 1;

        let mut a = fdeflate::StoredOnlyCompressor::new(Cursor::new(Vec::new())).unwrap();
        let mut b = rz::StoredOnlyCompressor::new(Cursor::new(Vec::new())).unwrap();
        let mut p = 0;
        for &n in &sched {
            a.write_data(&data[p..p + n]).unwrap();
            b.write_data(&data[p..p + n]).unwrap();
            p += n;
        }
        let (a, b) = (
            a.finish().unwrap().into_inner(),
            b.finish().unwrap().into_inner(),
        );
        assert!(
            a == b,
            "StoredOnlyCompressor mismatch: {label} len={}",
            data.len()
        );
        assert_eq!(
            rz::StoredOnlyCompressor::<()>::compressed_size(data.len()),
            fdeflate::StoredOnlyCompressor::<()>::compressed_size(data.len())
        );
        st.cases += 1;
    }
}

fn speed(png: &[u8]) {
    let recs = records(png);
    let total: usize = recs.iter().map(|r| r.len()).sum();
    let mut best = [f64::MAX; 2];
    let mut sizes = [0usize; 2];
    for round in 0..9 {
        // Alternate order each round (ABBA-ish).
        for which in [round % 2, 1 - round % 2] {
            let t = Instant::now();
            let mut out = 0;
            for r in &recs {
                out += if which == 0 {
                    fdeflate::compress_to_vec(r).len()
                } else {
                    rz::compress_to_vec(r).len()
                };
            }
            let dt = t.elapsed().as_secs_f64();
            best[which] = best[which].min(dt);
            sizes[which] = out;
        }
    }
    assert_eq!(sizes[0], sizes[1]);
    let mb = total as f64 / 1e6;
    println!(
        "speed on {} records, {:.1} MB in -> {:.1} MB out (best of 9):",
        recs.len(),
        mb,
        sizes[0] as f64 / 1e6
    );
    println!(
        "  fdeflate 0.3.7     {:8.2} ms  {:7.0} MB/s",
        best[0] * 1e3,
        mb / best[0]
    );
    println!(
        "  rusty_zlib compat  {:8.2} ms  {:7.0} MB/s  ({:+.1}%)",
        best[1] * 1e3,
        mb / best[1],
        (best[1] / best[0] - 1.0) * 100.0
    );
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--speed") {
        let png = std::fs::read(args.get(1).map(String::as_str).unwrap_or(PNG_RAW)).unwrap();
        speed(&png);
        return;
    }
    let png = std::fs::read(args.first().map(String::as_str).unwrap_or(PNG_RAW)).unwrap();
    let sil = std::fs::read(args.get(1).map(String::as_str).unwrap_or(SILESIA)).unwrap();
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut st = Stats { cases: 0, bytes: 0 };

    // 1. PNG filtered scanlines.
    let recs = records(&png);
    for r in &recs {
        check(r, &mut rng, &mut st, "png");
        // Plus random sub-slices (row-sized and larger) at random offsets.
        for _ in 0..40 {
            let len = rng.below(r.len().min(65_536) + 1);
            let off = rng.below(r.len() - len + 1);
            check(&r[off..off + len], &mut rng, &mut st, "png-slice");
        }
    }
    println!("png records: {} (cases so far {})", recs.len(), st.cases);

    // 2. Silesia slices of many sizes at several offsets, and the whole file once.
    for &len in &[
        0usize,
        1,
        2,
        3,
        4,
        5,
        7,
        8,
        9,
        15,
        16,
        17,
        100,
        255,
        256,
        257,
        4096,
        65535,
        65536,
        65537,
        1 << 20,
    ] {
        for _ in 0..4 {
            let off = rng.below(sil.len() - len + 1);
            check(&sil[off..off + len], &mut rng, &mut st, "silesia");
        }
    }
    check(&sil, &mut rng, &mut st, "silesia-whole");
    println!("silesia done (cases so far {})", st.cases);

    // 3. Random bytes, zeros, constant, repetitive and sparse data.
    for &len in &[
        0usize,
        1,
        2,
        3,
        7,
        8,
        9,
        63,
        64,
        65,
        258,
        259,
        1000,
        4096,
        65536,
        100_003,
        1 << 20,
    ] {
        let random: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        check(&random, &mut rng, &mut st, "random");
        check(&vec![0u8; len], &mut rng, &mut st, "zeros");
        check(&vec![0xAAu8; len], &mut rng, &mut st, "const");
        let rep: Vec<u8> = (0..len).map(|i| b"abcabcabd"[i % 9]).collect();
        check(&rep, &mut rng, &mut st, "repetitive");
        // Zero runs of random length 0..600 separated by literals: exercises write_run.
        let mut sparse = Vec::new();
        while sparse.len() < len {
            let run = rng.below(600);
            sparse.extend(std::iter::repeat(0).take(run));
            sparse.push(1 + rng.below(255) as u8);
        }
        sparse.truncate(len);
        check(&sparse, &mut rng, &mut st, "sparse");
        let mostly0: Vec<u8> = (0..len)
            .map(|_| {
                if rng.below(10) == 0 {
                    rng.next() as u8
                } else {
                    0
                }
            })
            .collect();
        check(&mostly0, &mut rng, &mut st, "mostly-zero");
    }
    // Every exact zero-run length 1..=2000 bracketed by literals, at every alignment mod 8.
    for run in 1..=2000usize {
        let pre = run % 8;
        let mut v = vec![7u8; pre];
        v.extend(std::iter::repeat(0).take(run));
        v.push(9);
        check(&v, &mut rng, &mut st, "exact-run");
    }

    println!(
        "OK: {} cases, {} input bytes (one-shot), all byte-identical to fdeflate 0.3.7",
        st.cases, st.bytes
    );
}
