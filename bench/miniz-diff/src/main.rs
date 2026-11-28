//! Byte-for-byte differential: `rusty_zlib::compat::miniz` vs the real `miniz_oxide` 0.8.9.
//!
//! Every comparison against 0.8.9 is asserted. A parallel comparison of 0.8.9 against 0.9.1 is
//! counted and reported only.
//!
//! usage: miniz-diff [silesia.tar] [png.raw] [--quick]

use std::time::Instant;

use m8::deflate::core as c8;
use rz::compat::miniz as rm;
use rz::compat::miniz::core as cr;

struct Ctx {
    cases: u64,
    bytes: u64,
    v09_cases: u64,
    v09_diffs: u64,
    v09_diff_examples: Vec<String>,
    v09_by_level: [(u64, u64); 11], // (cases, diffs) per level
    v09_header_only: u64,           // diffs confined to the 2-byte zlib header
    v09_same_len: u64,              // diffs with equal length
}

impl Ctx {
    fn oneshot(&mut self, label: &str, data: &[u8], levels: &[u8]) {
        for &lvl in levels {
            let a = rm::compress_to_vec(data, lvl);
            let b = m8::deflate::compress_to_vec(data, lvl);
            assert!(
                a == b,
                "raw mismatch: {label} len={} level={lvl}",
                data.len()
            );
            let a = rm::compress_to_vec_zlib(data, lvl);
            let b8 = m8::deflate::compress_to_vec_zlib(data, lvl);
            assert!(
                a == b8,
                "zlib mismatch: {label} len={} level={lvl}",
                data.len()
            );
            self.cases += 2;
            self.bytes += 2 * data.len() as u64;

            // 0.8.9 vs 0.9.1 (report only)
            let b9 = m9::deflate::compress_to_vec_zlib(data, lvl);
            self.v09_cases += 1;
            self.v09_by_level[lvl as usize].0 += 1;
            if b8 != b9 {
                self.v09_diffs += 1;
                self.v09_by_level[lvl as usize].1 += 1;
                if b8.len() == b9.len() {
                    self.v09_same_len += 1;
                    if b8[2..] == b9[2..] {
                        self.v09_header_only += 1;
                    }
                }
                if self.v09_diff_examples.len() < 8 {
                    self.v09_diff_examples.push(format!(
                        "{label} len={} level={lvl}: 0.8.9 {} bytes, 0.9.1 {} bytes",
                        data.len(),
                        b8.len(),
                        b9.len()
                    ));
                }
            }
        }
    }
}

/// xorshift64*
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545F4914F6CDD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            0
        } else {
            (self.next() % n as u64) as usize
        }
    }
}

fn m8_code(s: &Result<m8::MZStatus, m8::MZError>) -> i32 {
    match s {
        Ok(v) => *v as i32,
        Err(e) => *e as i32,
    }
}
fn rm_code(s: &Result<rm::MZStatus, rm::MZError>) -> i32 {
    match s {
        Ok(v) => *v as i32,
        Err(e) => *e as i32,
    }
}

/// Drive `stream::deflate` on both implementations with one random call sequence (random input
/// chunk sizes, output buffer sizes and None/Sync/Full/Partial flushes, then Finish). Every call's
/// StreamResult and output bytes are asserted equal. Returns the compressed stream.
fn stream_case(data: &[u8], level: u8, window_bits: i32, strategy: i32, rng: &mut Rng) -> Vec<u8> {
    let flags_r = cr::create_comp_flags_from_zip_params(level as i32, window_bits, strategy);
    let flags_m = c8::create_comp_flags_from_zip_params(level as i32, window_bits, strategy);
    assert_eq!(flags_r, flags_m);
    let (mut r, mut m) = if strategy == 0 && rng.below(4) == 0 {
        // Default + set_format_and_level path
        let mut r = Box::<cr::CompressorOxide>::default();
        let mut m = Box::<c8::CompressorOxide>::default();
        if window_bits > 0 {
            r.set_format_and_level(rm::DataFormat::Zlib, level);
            m.set_format_and_level(m8::DataFormat::Zlib, level);
        } else {
            r.set_format_and_level(rm::DataFormat::Raw, level);
            m.set_format_and_level(m8::DataFormat::Raw, level);
        }
        (r, m)
    } else {
        (
            Box::new(cr::CompressorOxide::new(flags_r)),
            Box::new(c8::CompressorOxide::new(flags_m)),
        )
    };
    let max_in = [1usize, 7, 64, 1000, 4096, 70000, 1 << 20][rng.below(7)];
    let max_out = [1usize, 2, 13, 300, 4096, 65536, 1 << 20][rng.below(7)];
    let mut out_r = Vec::new();
    let mut out_m = Vec::new();
    let mut pos = 0;
    let mut buf_r = vec![0u8; max_out];
    let mut buf_m = vec![0u8; max_out];
    let mut finishing = false;
    let mut guard = 0u64;
    loop {
        guard += 1;
        assert!(guard < 100_000_000, "no progress");
        let mut n_in = rng.below(max_in + 1).min(data.len() - pos);
        let n_out = 1 + rng.below(max_out);
        if finishing {
            n_in = data.len() - pos; // Finish must see the rest of the input
        }
        let all_in = pos + n_in == data.len();
        if all_in && !finishing && rng.below(3) != 0 {
            finishing = true;
        }
        let (fr, fm) = if finishing {
            (rm::MZFlush::Finish, m8::MZFlush::Finish)
        } else {
            match rng.below(16) {
                0 => (rm::MZFlush::Sync, m8::MZFlush::Sync),
                1 => (rm::MZFlush::Full, m8::MZFlush::Full),
                2 => (rm::MZFlush::Partial, m8::MZFlush::Partial),
                _ => (rm::MZFlush::None, m8::MZFlush::None),
            }
        };
        let input = &data[pos..pos + n_in];
        let a = rm::stream::deflate(&mut r, input, &mut buf_r[..n_out], fr);
        let b = m8::deflate::stream::deflate(&mut m, input, &mut buf_m[..n_out], fm);
        assert_eq!(a.bytes_consumed, b.bytes_consumed, "consumed");
        assert_eq!(a.bytes_written, b.bytes_written, "written");
        assert_eq!(rm_code(&a.status), m8_code(&b.status), "status");
        assert_eq!(
            &buf_r[..a.bytes_written],
            &buf_m[..b.bytes_written],
            "chunk bytes"
        );
        assert_eq!(r.adler32(), m.adler32());
        out_r.extend_from_slice(&buf_r[..a.bytes_written]);
        out_m.extend_from_slice(&buf_m[..b.bytes_written]);
        pos += a.bytes_consumed;
        if a.status == Ok(rm::MZStatus::StreamEnd) {
            break;
        }
    }
    // A further Finish after the end must also agree (StreamEnd, nothing written).
    let a = rm::stream::deflate(&mut r, &[], &mut buf_r[..1], rm::MZFlush::Finish);
    let b = m8::deflate::stream::deflate(&mut m, &[], &mut buf_m[..1], m8::MZFlush::Finish);
    assert_eq!(rm_code(&a.status), m8_code(&b.status));
    assert_eq!(a.bytes_written, b.bytes_written);
    assert_eq!(pos, data.len());
    assert!(out_r == out_m);
    out_r
}

/// Drive `core::compress_to_output` (callback API) and `core::compress` with TDEFLFlush directly.
fn core_case(data: &[u8], level: u8, window_bits: i32, strategy: i32, rng: &mut Rng) {
    let flags = c8::create_comp_flags_from_zip_params(level as i32, window_bits, strategy);
    let mut r = Box::new(cr::CompressorOxide::new(flags));
    let mut m = Box::new(c8::CompressorOxide::new(flags));
    let mut out_r = Vec::new();
    let mut out_m = Vec::new();
    let mut pos = 0;
    while pos < data.len() {
        let n = (1 + rng.below(100_000)).min(data.len() - pos);
        let (fr, fm) = match rng.below(8) {
            0 => (cr::TDEFLFlush::Sync, c8::TDEFLFlush::Sync),
            1 => (cr::TDEFLFlush::Full, c8::TDEFLFlush::Full),
            _ => (cr::TDEFLFlush::None, c8::TDEFLFlush::None),
        };
        let (sa, ia) = cr::compress_to_output(&mut r, &data[pos..pos + n], fr, |o| {
            out_r.extend_from_slice(o);
            true
        });
        let (sb, ib) = c8::compress_to_output(&mut m, &data[pos..pos + n], fm, |o| {
            out_m.extend_from_slice(o);
            true
        });
        assert_eq!(sa as i32, sb as i32);
        assert_eq!(ia, ib);
        pos += ia;
    }
    // Finish with core::compress into small buffers.
    let mut ba = vec![0u8; 1 + rng.below(5000)];
    let mut bb = ba.clone();
    loop {
        let (sa, _, oa) = cr::compress(&mut r, &[], &mut ba, cr::TDEFLFlush::Finish);
        let (sb, _, ob) = c8::compress(&mut m, &[], &mut bb, c8::TDEFLFlush::Finish);
        assert_eq!(sa as i32, sb as i32);
        assert_eq!(oa, ob);
        out_r.extend_from_slice(&ba[..oa]);
        out_m.extend_from_slice(&bb[..ob]);
        if sa == cr::TDEFLStatus::Done {
            break;
        }
        assert_eq!(sa, cr::TDEFLStatus::Okay);
    }
    assert!(
        out_r == out_m,
        "core mismatch level={level} wb={window_bits} strat={strategy}"
    );
}

fn read_png_records(raw: &[u8]) -> Vec<&[u8]> {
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

fn gen_random(rng: &mut Rng, i: usize) -> (usize, Vec<u8>) {
    let len = match i % 5 {
        0 => rng.below(64),
        1 => rng.below(4096),
        2 => rng.below(70_000),
        3 => rng.below(300_000),
        _ => rng.below(1_200_000),
    };
    let kind = rng.below(6);
    let mut d = vec![0u8; len];
    match kind {
        0 => d.iter_mut().for_each(|b| *b = rng.next() as u8), // incompressible
        1 => {
            let k = 1 + rng.below(8);
            d.iter_mut().for_each(|b| *b = rng.below(k) as u8) // small alphabet
        }
        2 => {} // all zeros
        3 => {
            // repeated pattern with sparse mutations
            let pl = 1 + rng.below(300);
            let pat: Vec<u8> = (0..pl).map(|_| rng.next() as u8).collect();
            for (j, b) in d.iter_mut().enumerate() {
                *b = pat[j % pl];
            }
            for _ in 0..(len / 1000) {
                let j = rng.below(len);
                d[j] = rng.next() as u8;
            }
        }
        4 => {
            // runs
            let mut j = 0;
            while j < len {
                let run = 1 + rng.below(600);
                let v = rng.next() as u8;
                for b in d.iter_mut().skip(j).take(run) {
                    *b = v;
                }
                j += run;
            }
        }
        _ => {
            // long-distance repeats near the 32 KiB window edge
            for j in 0..len {
                d[j] = if j > 40000 && rng.below(64) != 0 {
                    d[j - (32768 - 258 + rng.below(3))]
                } else {
                    rng.next() as u8
                };
            }
        }
    }
    (kind, d)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let quick = args.iter().any(|a| a == "--quick");
    let pos: Vec<&String> = args
        .iter()
        .skip(1)
        .filter(|a| !a.starts_with("--"))
        .collect();
    let silesia_path = pos
        .first()
        .map(|s| s.as_str())
        .unwrap_or("../../silesia-small.tar");
    let png_path = pos.get(1).map(|s| s.as_str());
    let all_levels: Vec<u8> = (0..=10).collect();
    let mut ctx = Ctx {
        cases: 0,
        bytes: 0,
        v09_cases: 0,
        v09_diffs: 0,
        v09_diff_examples: vec![],
        v09_by_level: [(0, 0); 11],
        v09_header_only: 0,
        v09_same_len: 0,
    };
    let t0 = Instant::now();

    // (a) silesia slices
    let sil = std::fs::read(silesia_path).expect("silesia-small.tar");
    let sizes = [0usize, 1, 2, 3, 100, 4096, 12800, 65536, 300000];
    let offsets = [0usize, 1_000_003, 5_000_011, 9_400_000, 15_000_000];
    for &sz in &sizes {
        for &off in &offsets {
            let off = off.min(sil.len() - sz);
            ctx.oneshot(&format!("silesia@{off}"), &sil[off..off + sz], &all_levels);
        }
    }
    let whole_levels: &[u8] = if quick { &[4] } else { &[0, 1, 4, 6, 9, 10] };
    ctx.oneshot("silesia-whole", &sil, whole_levels);
    println!("silesia done: {} cases ({:.1?})", ctx.cases, t0.elapsed());

    // (b) image-like data
    if let Some(p) = png_path {
        let raw = std::fs::read(p).expect("png.raw");
        let recs = read_png_records(&raw);
        println!("png.raw: {} records, {} bytes", recs.len(), raw.len());
        for (i, r) in recs.iter().enumerate() {
            // levels 4 and 9 (the EXR pins) on every record; all levels on every 16th
            if i % 16 == 0 && !quick {
                ctx.oneshot(&format!("png#{i}"), r, &all_levels);
            } else {
                ctx.oneshot(&format!("png#{i}"), r, &[4, 9]);
            }
        }
        // a 4 MiB concatenation, all levels
        ctx.oneshot("png-blob4M", &raw[..raw.len().min(4 << 20)], &all_levels);
        println!("png done: {} cases ({:.1?})", ctx.cases, t0.elapsed());
    }

    // (c) random and repetitive
    let mut rng = Rng(0x9E3779B97F4A7C15);
    let n_rand = if quick { 60 } else { 600 };
    for i in 0..n_rand {
        let (kind, d) = gen_random(&mut rng, i);
        ctx.oneshot(&format!("rand#{i}/k{kind}"), &d, &all_levels);
    }
    println!("random done: {} cases ({:.1?})", ctx.cases, t0.elapsed());

    // streaming
    let oneshot_cases = ctx.cases;
    let n_stream = if quick { 300 } else { 4000 };
    let mut stream_cases = 0u64;
    for i in 0..n_stream {
        let len = [0usize, 1, 100, 5000, 70_000, 400_000][rng.below(6)];
        let len = rng.below(len + 1);
        let data: Vec<u8> = if i % 3 == 0 {
            let off = rng.below(sil.len() - len);
            sil[off..off + len].to_vec()
        } else if i % 3 == 1 {
            let k = 1 + rng.below(20);
            (0..len).map(|_| rng.below(k) as u8).collect()
        } else {
            (0..len)
                .map(|j| {
                    if rng.below(4) == 0 {
                        rng.next() as u8
                    } else {
                        (j / 7) as u8
                    }
                })
                .collect()
        };
        let level = rng.below(11) as u8;
        let wb = if rng.below(2) == 0 { 15 } else { -15 };
        let strategy = if rng.below(3) == 0 {
            rng.below(5) as i32
        } else {
            0
        };
        let out = stream_case(&data, level, wb, strategy, &mut rng);
        if i % 25 == 0 {
            // round-trip the stream through rusty_zlib's own inflate
            let mut dec = vec![0u8; data.len() + 64];
            let (res, rc) =
                rz::decompress_slice(&mut dec, &out, rz::InflateConfig { window_bits: wb });
            assert_eq!(rc, rz::ReturnCode::Ok);
            assert!(res == &data[..]);
        }
        core_case(&data, level, wb, strategy, &mut rng);
        stream_cases += 2;
    }
    ctx.cases += stream_cases;
    println!(
        "streaming done: {stream_cases} streaming cases ({:.1?})",
        t0.elapsed()
    );

    println!(
        "\nPASS: {} cases byte-identical to miniz_oxide 0.8.9 ({} one-shot, {} streaming; {:.1} MB one-shot input per side), {:.1?}",
        ctx.cases,
        oneshot_cases,
        stream_cases,
        ctx.bytes as f64 / 1e6,
        t0.elapsed()
    );
    println!(
        "0.8.9 vs 0.9.1 (zlib one-shot, report only): {} / {} cases differ",
        ctx.v09_diffs, ctx.v09_cases
    );
    println!(
        "  same length: {}, of which only the zlib header differs: {}",
        ctx.v09_same_len, ctx.v09_header_only
    );
    for (l, (c, d)) in ctx.v09_by_level.iter().enumerate() {
        println!("  level {l}: {d} / {c} differ");
    }
    for e in &ctx.v09_diff_examples {
        println!("  {e}");
    }
}
