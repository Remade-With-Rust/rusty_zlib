//! rusty_zlib's reader and writer types against flate2 (zlib-rs backend), on real files.
//!
//!   flate2-diff decode <list>...   every stream in the listed files, whole, cut short and damaged
//!   flate2-diff encode <list>...   the decompressed streams, compressed again: same bytes?
//!   flate2-diff time <list>...     in-process timing, alternating order, with a null arm
//!
//! A list is a text file with one path per line. PNG, PDF, ZIP (and Office files) and gzip (and
//! `.crate`) are recognised by content.
use std::io::{ErrorKind, Read, Write};
use std::time::Instant;

#[derive(Copy, Clone, Debug, PartialEq)]
enum Format {
    Raw,
    Zlib,
    Gzip,
}

struct Stream {
    kind: &'static str,
    format: Format,
    data: Vec<u8>,
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn le(b: &[u8], at: usize, n: usize) -> Option<usize> {
    let b = b.get(at..at + n)?;
    Some(b.iter().rev().fold(0, |v, &x| v << 8 | x as usize))
}

/// The compressed streams inside a file.
fn streams(file: &[u8], out: &mut Vec<Stream>) {
    if file.starts_with(b"\x89PNG") {
        let (mut at, mut data) = (8, Vec::new());
        while let Some(len) = file.get(at..at + 4) {
            let len = u32::from_be_bytes(len.try_into().unwrap()) as usize;
            let Some(body) = file.get(at + 8..at + 8 + len) else { break };
            if &file[at + 4..at + 8] == b"IDAT" {
                data.extend_from_slice(body);
            }
            at += 12 + len;
        }
        out.push(Stream { kind: "png", format: Format::Zlib, data });
    } else if file.starts_with(b"\x1f\x8b") {
        out.push(Stream { kind: "gzip", format: Format::Gzip, data: file.to_vec() });
    } else if file.starts_with(b"PK") {
        let Some(end) = file.windows(4).rposition(|w| w == b"PK\x05\x06") else { return };
        let mut at = le(file, end + 16, 4).unwrap_or(usize::MAX - 64);
        while file.get(at..at + 4) == Some(b"PK\x01\x02") {
            let f = |o, n| le(file, at + o, n).unwrap_or(0);
            let (method, size, local) = (f(10, 2), f(20, 4), f(42, 4));
            let start = local + 30 + le(file, local + 26, 2).unwrap_or(0) + le(file, local + 28, 2).unwrap_or(0);
            if let (8, Some(d)) = (method, file.get(start..start + size)) {
                out.push(Stream { kind: "zip", format: Format::Raw, data: d.to_vec() });
            }
            at += 46 + f(28, 2) + f(30, 2) + f(32, 2);
        }
    } else if file.starts_with(b"%PDF") {
        let mut rest = file;
        while let Some(i) = find(rest, b"stream") {
            rest = &rest[i + 6..];
            let body = rest.strip_prefix(b"\r\n").or(rest.strip_prefix(b"\n"));
            let Some(body) = body else { continue };
            let Some(end) = find(body, b"endstream") else { break };
            // A zlib header: method 8, and a multiple of 31. Damaged data after it is welcome.
            if end > 2 && body[0] & 15 == 8 && (body[0] as usize * 256 + body[1] as usize) % 31 == 0 {
                out.push(Stream { kind: "pdf", format: Format::Zlib, data: body[..end].to_vec() });
            }
            rest = &body[end + 9..];
        }
    }
}

type Outcome = (Vec<u8>, Option<ErrorKind>);

macro_rules! arm {
    ($m:ident, $c:ident) => {
        mod $m {
            use super::*;
            use ::$c::{bufread, read, write, Compression};

            fn pull(mut r: impl Read, step: usize) -> Outcome {
                let (mut out, mut buf) = (Vec::new(), vec![0; step]);
                loop {
                    match r.read(&mut buf) {
                        Ok(0) => return (out, None),
                        Ok(n) => out.extend_from_slice(&buf[..n]),
                        Err(e) => return (out, Some(e.kind())),
                    }
                }
            }
            fn push<W: Write>(d: &mut W, data: &[u8], step: usize) -> Option<ErrorKind> {
                for part in data.chunks(step) {
                    if let Err(e) = d.write_all(part) {
                        // Data after the end of a stream is refused.
                        return (e.kind() != ErrorKind::WriteZero).then(|| e.kind());
                    }
                }
                None
            }
            /// Every way in: read, bufread (and what is left over), write.
            pub fn decode(f: Format, data: &[u8], step: usize) -> (Outcome, Outcome, usize, Outcome) {
                macro_rules! go {
                    ($d:ident) => {{
                        let a = pull(read::$d::new(data), step);
                        let mut b = bufread::$d::new(data);
                        let o = pull(&mut b, step);
                        // After an error, where the reader stands is of no use to anyone.
                        let left = if o.1.is_none() { b.get_ref().len() } else { 0 };
                        let mut w = write::$d::new(Vec::new());
                        let e = push(&mut w, data, step);
                        let e = e.or(w.try_finish().err().map(|e| e.kind()));
                        (a, o, left, (w.get_ref().clone(), e))
                    }};
                }
                match f {
                    Format::Raw => go!(DeflateDecoder),
                    Format::Zlib => go!(ZlibDecoder),
                    Format::Gzip => go!(MultiGzDecoder),
                }
            }
            pub fn decode_fast(f: Format, data: &[u8], out: &mut Vec<u8>) {
                out.clear();
                let _ = match f {
                    Format::Raw => read::DeflateDecoder::new(data).read_to_end(out),
                    Format::Zlib => read::ZlibDecoder::new(data).read_to_end(out),
                    Format::Gzip => read::MultiGzDecoder::new(data).read_to_end(out),
                };
            }
            /// `step` bytes per write; a flush after every `flush` writes.
            pub fn encode(f: Format, data: &[u8], level: u32, step: usize, flush: usize) -> Vec<u8> {
                macro_rules! go {
                    ($e:ident) => {{
                        let mut e = write::$e::new(Vec::new(), Compression::new(level));
                        for (i, part) in data.chunks(step).enumerate() {
                            e.write_all(part).unwrap();
                            if i % flush == flush - 1 {
                                e.flush().unwrap();
                            }
                        }
                        e.finish().unwrap()
                    }};
                }
                match f {
                    Format::Raw => go!(DeflateEncoder),
                    Format::Zlib => go!(ZlibEncoder),
                    Format::Gzip => go!(GzEncoder),
                }
            }
        }
    };
}
arm!(ours, rusty_zlib);
arm!(theirs, flate2);

struct Rng(u64);
impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n.max(1) as u64) as usize
    }
}

fn decode(all: &[Stream]) {
    let mut rng = Rng(0x9E3779B97F4A7C15);
    let (mut cases, mut bytes, mut errors, mut differ) = (0u64, 0u64, 0u64, 0u64);
    for (n, s) in all.iter().enumerate() {
        let mut variants = vec![s.data.clone(), s.data[..rng.below(s.data.len())].to_vec()];
        for _ in 0..2 {
            let mut d = s.data.clone();
            if !d.is_empty() {
                let at = rng.below(d.len());
                d[at] ^= 1 << rng.below(8);
            }
            variants.push(d);
        }
        for (v, data) in variants.iter().enumerate() {
            let step = [1 << 16, 4096, 509][rng.below(3)];
            let (a, b) = (ours::decode(s.format, data, step), theirs::decode(s.format, data, step));
            cases += 3;
            bytes += a.0 .0.len() as u64;
            errors += a.0 .1.is_some() as u64;
            // The one-shot helper must agree with the reader on what the data is.
            if s.format != Format::Gzip {
                let one = match s.format {
                    Format::Raw => rusty_zlib::decompress_to_vec(data),
                    _ => rusty_zlib::decompress_to_vec_zlib(data),
                };
                cases += 1;
                if one.is_ok() != a.0 .1.is_none() || one.as_ref().is_ok_and(|o| *o != a.0 .0) {
                    differ += 1;
                    println!("DIFF one-shot: stream {n} ({}) variant {v}", s.kind);
                }
            }
            // flate2 waits for a whole gzip header before it looks at it, so of less than that it
            // says "too short" where we say "not gzip".
            let short_header = s.format == Format::Gzip && data.len() < 10 && a.0 .1.is_some() && b.0 .1.is_some();
            if a != b && !short_header {
                differ += 1;
                let show = |o: &Outcome| format!("{} bytes, {:?}", o.0.len(), o.1);
                println!("DIFF {} stream {n} variant {v} step {step} in {}:\n  ours   {} | {} left {} | {}\n  flate2 {} | {} left {} | {}",
                    s.kind, data.len(), show(&a.0), show(&a.1), a.2, show(&a.3), show(&b.0), show(&b.1), b.2, show(&b.3));
                if differ > 12 { std::process::exit(1) }
            }
        }
    }
    println!("decode: {cases} cases on {} streams, {:.0} MB decompressed, {errors} error cases, {differ} differences", all.len(), bytes as f64 / 1e6);
}

fn contents(all: &[Stream], cap: usize) -> Vec<(&'static str, Vec<u8>)> {
    let mut out = Vec::new();
    let mut total = 0;
    for s in all {
        let mut d = Vec::new();
        ours::decode_fast(s.format, &s.data, &mut d);
        if d.is_empty() || total + d.len() > cap { continue }
        total += d.len();
        out.push((s.kind, d));
    }
    out
}

fn encode(all: &[Stream]) {
    let mut rng = Rng(0xD1B54A32D192ED03);
    let (mut cases, mut bytes, mut differ) = (0u64, 0u64, 0u64);
    for (kind, data) in contents(all, 60 << 20) {
        for level in 0..=9 {
            let format = [Format::Raw, Format::Zlib, Format::Gzip][rng.below(3)];
            let step = [100, 4096, 40_000, usize::MAX >> 1][rng.below(4)];
            let flush = [3, 50, usize::MAX][rng.below(3)];
            let a = ours::encode(format, &data, level, step, flush);
            let b = theirs::encode(format, &data, level, step, flush);
            cases += 1;
            bytes += a.len() as u64;
            if a != b {
                differ += 1;
                println!("DIFF encode {kind} {} bytes {format:?} level {level} step {step} flush {flush}: {} vs {}", data.len(), a.len(), b.len());
                if differ > 12 { std::process::exit(1) }
            }
        }
    }
    println!("encode: {cases} cases, {:.0} MB of compressed output, {differ} differences", bytes as f64 / 1e6);
}

/// Paired timing of `a` against `b`: prints how many times faster `b` is.
fn versus(label: &str, mut a: impl FnMut(), mut b: impl FnMut()) {
    let mut time = |f: &mut dyn FnMut()| { let t = Instant::now(); f(); t.elapsed().as_secs_f64() };
    time(&mut a);
    time(&mut b);
    let (mut ratio, mut null, mut wins) = (Vec::new(), Vec::new(), 0);
    const ROUNDS: usize = 15;
    for i in 0..ROUNDS {
        let (x, y, z);
        if i % 2 == 0 { x = time(&mut a); y = time(&mut b); z = time(&mut a); }
        else { z = time(&mut a); y = time(&mut b); x = time(&mut a); }
        ratio.push((x + z) / 2.0 / y);
        null.push(x / z);
        wins += (y < (x + z) / 2.0) as usize;
    }
    ratio.sort_by(f64::total_cmp);
    null.sort_by(f64::total_cmp);
    println!("{label:<44} {:.3}x  wins {wins}/{ROUNDS}  null {:.3}", ratio[ROUNDS / 2], null[ROUNDS / 2]);
}

fn time(all: &[Stream]) {
    for kind in ["png", "pdf", "zip", "gzip"] {
        // Only sound streams, about 30 MB of output, so a round takes a fraction of a second.
        let mut set: Vec<&Stream> = Vec::new();
        let (mut total, mut buf) = (0, Vec::new());
        for s in all.iter().filter(|s| s.kind == kind) {
            let r = ours::decode(s.format, &s.data, 1 << 16);
            if r.0 .1.is_none() && total < 30 << 20 { total += r.0 .0.len(); set.push(s); }
        }
        if set.is_empty() { continue }
        println!("-- {kind}: {} streams, {:.1} MB", set.len(), total as f64 / 1e6);
        let mut buf2 = Vec::new();
        versus("decode: flate2 reader -> our reader",
            || for s in &set { theirs::decode_fast(s.format, &s.data, &mut buf) },
            || for s in &set { ours::decode_fast(s.format, &s.data, &mut buf2) });
        if kind != "gzip" {
            let zlib = kind != "zip";
            versus("decode: miniz_oxide to_vec -> our to_vec",
                || for s in &set { let _ = if zlib { miniz_oxide::inflate::decompress_to_vec_zlib(&s.data) } else { miniz_oxide::inflate::decompress_to_vec(&s.data) }; },
                || for s in &set { let _ = if zlib { rusty_zlib::decompress_to_vec_zlib(&s.data) } else { rusty_zlib::decompress_to_vec(&s.data) }; });
        }
        let owned: Vec<Stream> = set.iter().map(|s| Stream { kind: s.kind, format: s.format, data: s.data.clone() }).collect();
        let raw = contents(&owned, 8 << 20);
        for level in [1, 6, 9] {
            let f = owned[0].format;
            versus(&format!("encode level {level}: flate2 writer -> our writer"),
                || for (_, d) in &raw { theirs::encode(f, d, level, 1 << 16, usize::MAX); },
                || for (_, d) in &raw { ours::encode(f, d, level, 1 << 16, usize::MAX); });
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut all = Vec::new();
    for list in &args[2..] {
        for path in std::fs::read_to_string(list).unwrap().lines() {
            if let Ok(file) = std::fs::read(path) { streams(&file, &mut all) }
        }
    }
    all.retain(|s| s.data.len() < 20 << 20);
    match args[1].as_str() {
        "decode" => decode(&all),
        "encode" => encode(&all),
        "time" => time(&all),
        m => panic!("unknown mode {m}"),
    }
}
