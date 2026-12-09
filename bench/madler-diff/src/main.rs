//! Byte-for-byte differential of `rusty_zlib::compat::madler` against real madler zlib 1.3.2
//! (libz-sys 1.1.32, bundled source built statically) and against CPython's `zlib`.
//!
//! ```text
//! cargo run --release                      # libz-sys differential (one-shot + streaming)
//! cargo run --release -- write-inputs DIR  # write the Python-oracle inputs to DIR/inputs
//! python -I py_oracle.py DIR TAG           # CPython writes its outputs to DIR/out-TAG
//! cargo run --release -- check-oracle DIR TAG [OS_CODE]
//! cargo run --release -- speed             # rough speed vs C at L6/L9
//! ```
//!
//! gzip: madler writes its compile-time OS_CODE into the gzip header (byte 9): 10 for this
//! Windows build of libz-sys, 3 for CPython on Linux. The libz-sys differential sets the same OS
//! code on the Rust side (`OS_CODE_HOST` below), so all bytes are compared, byte 9 included. The
//! oracle check takes the OS code of the Python build as an argument (default 3).

use std::ffi::CStr;
use std::os::raw::{c_int, c_uint};
use std::path::{Path, PathBuf};
use std::time::Instant;

use libz_sys as z;
use rz::compat::madler::{self as m, Config, Deflate, Flush, Status, Strategy};

#[cfg(windows)]
const OS_CODE_HOST: u8 = 10;
#[cfg(target_vendor = "apple")]
const OS_CODE_HOST: u8 = 19;
#[cfg(not(any(windows, target_vendor = "apple")))]
const OS_CODE_HOST: u8 = 3;

const SILESIA: &str = "F:/coding/rusty_zlib/silesia-small.tar";
const PNG_RAW: &str = "C:/Users/talmo/AppData/Local/Temp/claude/094da6f685f6918d/6ad23890-d968-474b-ac1e-f3ed932dfb9e/scratchpad/imgcorpus/png.raw";
const PNG_FALLBACK: &str = "F:/coding/FFai/.tools-bench/det_compare_055.png";

// ---------------------------------------------------------------- C side

extern "C" fn zalloc(_: z::voidpf, items: z::uInt, size: z::uInt) -> z::voidpf {
    unsafe { libc::calloc(items as usize, size as usize) }
}
extern "C" fn zfree(_: z::voidpf, p: z::voidpf) {
    unsafe { libc::free(p) }
}

struct CDeflate {
    strm: Box<z::z_stream>,
}

impl CDeflate {
    fn new(level: i32, wbits: i32, mem: i32, strategy: i32) -> Option<Self> {
        let mut strm = Box::new(z::z_stream {
            next_in: std::ptr::null_mut(),
            avail_in: 0,
            total_in: 0,
            next_out: std::ptr::null_mut(),
            avail_out: 0,
            total_out: 0,
            msg: std::ptr::null_mut(),
            state: std::ptr::null_mut(),
            zalloc,
            zfree,
            opaque: std::ptr::null_mut(),
            data_type: 0,
            adler: 0,
            reserved: 0,
        });
        let rc = unsafe {
            z::deflateInit2_(
                &mut *strm,
                level,
                z::Z_DEFLATED,
                wbits,
                mem,
                strategy,
                z::zlibVersion(),
                std::mem::size_of::<z::z_stream>() as c_int,
            )
        };
        (rc == z::Z_OK).then_some(Self { strm })
    }

    /// One deflate() call: (rc, consumed, written)
    fn deflate(&mut self, input: &[u8], out: &mut [u8], flush: i32) -> (i32, usize, usize) {
        self.strm.next_in = input.as_ptr() as *mut u8;
        self.strm.avail_in = input.len() as c_uint;
        self.strm.next_out = out.as_mut_ptr();
        self.strm.avail_out = out.len() as c_uint;
        let rc = unsafe { z::deflate(&mut *self.strm, flush) };
        let consumed = input.len() - self.strm.avail_in as usize;
        let written = out.len() - self.strm.avail_out as usize;
        (rc, consumed, written)
    }

    fn set_dictionary(&mut self, d: &[u8]) -> i32 {
        unsafe { z::deflateSetDictionary(&mut *self.strm, d.as_ptr(), d.len() as c_uint) }
    }

    fn reset(&mut self) -> i32 {
        unsafe { z::deflateReset(&mut *self.strm) }
    }
}

impl Drop for CDeflate {
    fn drop(&mut self) {
        unsafe {
            z::deflateEnd(&mut *self.strm);
        }
    }
}

const BLOCKS: [usize; 17] = {
    const KB: usize = 1024;
    const MB: usize = 1024 * KB;
    [
        32 * KB, 64 * KB, 256 * KB, MB, 4 * MB, 8 * MB, 16 * MB, 16 * MB, 32 * MB, 32 * MB,
        32 * MB, 32 * MB, 64 * MB, 64 * MB, 128 * MB, 128 * MB, 256 * MB,
    ]
};

/// CPython's zlib.compress / compressobj method loop, on the C side.
fn c_cpython_call(c: &mut CDeflate, input: &[u8], flush: i32) -> Vec<u8> {
    let mut out = Vec::new();
    let (mut consumed, mut pos, mut blocks) = (0, 0, 0);
    loop {
        if pos == out.len() {
            out.resize(out.len() + BLOCKS[blocks.min(BLOCKS.len() - 1)], 0);
            blocks += 1;
        }
        let (rc, i, o) = c.deflate(&input[consumed..], &mut out[pos..], flush);
        assert_ne!(rc, z::Z_STREAM_ERROR);
        consumed += i;
        pos += o;
        if pos != out.len() {
            break;
        }
    }
    out.truncate(pos);
    out
}

// ---------------------------------------------------------------- inputs

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// JSON / HTTP-body-like text: API responses with nested objects, arrays, ids, timestamps,
/// repeated keys, free text and some escapes.
fn json_body(seed: u64, target: usize) -> Vec<u8> {
    let mut r = Rng(seed | 1);
    let words = [
        "alpha", "beta", "gamma", "delta", "status", "ok", "error", "pending", "user", "admin",
        "the", "quick", "brown", "fox", "jumps", "over", "lazy", "dog", "lorem", "ipsum",
        "dolor", "sit", "amet", "consectetur", "https://example.com/api/v2/items",
        "application/json", "Mozilla/5.0", "\\u00e9t\\u00e9", "line\\nbreak", "tab\\there",
    ];
    let mut s = String::from("{\"data\":[");
    let mut i = 0u64;
    while s.len() < target {
        if i > 0 {
            s.push(',');
            if r.below(4) == 0 {
                s.push_str("\n  ");
            }
        }
        let id = r.next() % 1_000_000;
        s.push_str(&format!(
            "{{\"id\":{id},\"uuid\":\"{:016x}-{:04x}\",\"name\":\"{} {}\",\"score\":{}.{:02},\"active\":{},\"created_at\":\"2026-{:02}-{:02}T{:02}:{:02}:{:02}Z\",\"tags\":[",
            r.next(),
            r.next() & 0xffff,
            words[r.below(words.len())],
            words[r.below(words.len())],
            r.below(1000),
            r.below(100),
            r.below(2) == 0,
            1 + r.below(12),
            1 + r.below(28),
            r.below(24),
            r.below(60),
            r.below(60)
        ));
        for t in 0..r.below(5) {
            if t > 0 {
                s.push(',');
            }
            s.push_str(&format!("\"{}\"", words[r.below(words.len())]));
        }
        s.push_str("],\"meta\":{\"page\":");
        s.push_str(&(i / 20).to_string());
        s.push_str(",\"note\":\"");
        for _ in 0..r.below(12) {
            s.push_str(words[r.below(words.len())]);
            s.push(' ');
        }
        s.push_str("\"}}");
        i += 1;
    }
    s.push_str("],\"next\":null}");
    s.into_bytes()
}

fn png_records() -> Vec<Vec<u8>> {
    if let Ok(raw) = std::fs::read(PNG_RAW) {
        let mut v = Vec::new();
        let mut p = 0;
        while p + 4 <= raw.len() {
            let n = u32::from_le_bytes(raw[p..p + 4].try_into().unwrap()) as usize;
            p += 4;
            if p + n > raw.len() {
                break;
            }
            v.push(raw[p..p + n].to_vec());
            p += n;
        }
        eprintln!("png.raw: {} records", v.len());
        return v;
    }
    // Fallback: the inflated IDAT (filtered scanlines) of a PNG on disk.
    let Ok(png) = std::fs::read(PNG_FALLBACK) else {
        eprintln!("png.raw and {PNG_FALLBACK} missing: no image input");
        return Vec::new();
    };
    let mut idat = Vec::new();
    let mut p = 8;
    while p + 8 <= png.len() {
        let n = u32::from_be_bytes(png[p..p + 4].try_into().unwrap()) as usize;
        if &png[p + 4..p + 8] == b"IDAT" {
            idat.extend_from_slice(&png[p + 8..p + 8 + n]);
        }
        p += 12 + n;
    }
    let mut out = vec![0u8; 64 << 20];
    let (o, rc) = rz::decompress_slice(&mut out, &idat, rz::InflateConfig::default());
    if rc != rz::ReturnCode::Ok {
        eprintln!("could not inflate {PNG_FALLBACK}: no image input");
        return Vec::new();
    }
    eprintln!("png.raw missing; image input = inflated IDAT of {PNG_FALLBACK} ({} B)", o.len());
    vec![o.to_vec()]
}

fn silesia() -> Vec<u8> {
    std::fs::read(SILESIA).expect("silesia-small.tar")
}

/// The named inputs of the one-shot matrix.
fn inputs(tar: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut v = Vec::new();
    for &n in &[0usize, 1, 2, 3, 100, 4096, 4500, 12800, 65536, 300000] {
        v.push((format!("silesia-{n}"), tar[..n].to_vec()));
    }
    let mut r = Rng(0x9e3779b97f4a7c15);
    v.push(("random-70000".into(), (0..70000).map(|_| r.next() as u8).collect()));
    v.push(("zeros-100000".into(), vec![0u8; 100000]));
    v.push((
        "repetitive-90000".into(),
        b"abcabcabd0123456789".iter().cycle().take(90000).copied().collect(),
    ));
    for (i, n) in [4500usize, 12800, 70000, 300000].into_iter().enumerate() {
        v.push((format!("json-{n}"), json_body(100 + i as u64, n)));
    }
    v
}

// ---------------------------------------------------------------- one-shot matrix

const STRATEGIES: [Strategy; 5] = [
    Strategy::Default,
    Strategy::Filtered,
    Strategy::HuffmanOnly,
    Strategy::Rle,
    Strategy::Fixed,
];

fn config(level: i32, wbits: i32, mem: i32, strategy: Strategy) -> Config {
    Config {
        level,
        window_bits: wbits,
        mem_level: mem,
        strategy,
        os_code: OS_CODE_HOST,
    }
}

fn one_shot(data: &[u8], c: Config) -> bool {
    let mut cd = CDeflate::new(c.level, c.window_bits, c.mem_level, c.strategy as i32).unwrap();
    let want = c_cpython_call(&mut cd, data, z::Z_FINISH);
    let got = m::compress_to_vec_with(data, c).unwrap();
    if want != got {
        return false;
    }
    // and with a single deflate(Z_FINISH) call into one big buffer
    let mut cd = CDeflate::new(c.level, c.window_bits, c.mem_level, c.strategy as i32).unwrap();
    let mut a = vec![0u8; data.len() + data.len() / 8 + 1024];
    let (rc, _, n) = cd.deflate(data, &mut a, z::Z_FINISH);
    let mut d = Deflate::with_config(c).unwrap();
    let mut b = vec![0u8; a.len()];
    let st = d.compress(data, &mut b, Flush::Finish).unwrap();
    rc == z::Z_STREAM_END && st == Status::StreamEnd && a[..n] == b[..d.total_out() as usize]
}

fn run_one_shot(tar: &[u8], pngs: &[Vec<u8>]) -> (usize, usize) {
    let ins = inputs(tar);
    let mut cases = 0;
    let mut bad = 0;
    let mut wbits_set = vec![-15, 15, 31, -9];
    wbits_set.extend(9..=14);
    for (name, data) in &ins {
        for level in 0..=9 {
            for &s in &STRATEGIES {
                for &wb in &wbits_set {
                    for mem in [1, 8, 9] {
                        cases += 1;
                        if !one_shot(data, config(level, wb, mem, s)) {
                            bad += 1;
                            if bad < 20 {
                                println!("MISMATCH one-shot {name} L{level} {s:?} wbits {wb} mem {mem}");
                            }
                        }
                    }
                }
            }
        }
        eprint!(".");
    }
    // window bits 8 (zlib only; madler maps it to 9) and the rejected raw/gzip 8
    for (name, data) in ins.iter().take(12) {
        for level in [1, 6, 9] {
            cases += 1;
            if !one_shot(data, config(level, 8, 8, Strategy::Default)) {
                bad += 1;
                println!("MISMATCH wbits 8 {name} L{level}");
            }
            for wb in [-8, 24] {
                cases += 1;
                let c_ok = CDeflate::new(level, wb, 8, 0).is_some();
                let r_ok = Deflate::with_config(config(level, wb, 8, Strategy::Default)).is_ok();
                if c_ok || r_ok {
                    bad += 1;
                    println!("MISMATCH init acceptance wbits {wb}");
                }
            }
        }
    }
    // the whole tar at L1/6/9
    for level in [1, 6, 9] {
        for wb in [-15, 15, 31] {
            cases += 1;
            if !one_shot(tar, config(level, wb, 8, Strategy::Default)) {
                bad += 1;
                println!("MISMATCH whole tar L{level} wbits {wb}");
            }
        }
    }
    // image data: every level and strategy, raw and zlib, memLevel 8 and 9
    for (i, p) in pngs.iter().enumerate() {
        for level in 0..=9 {
            for &s in &STRATEGIES {
                for wb in [-15, 15] {
                    for mem in [8, 9] {
                        cases += 1;
                        if !one_shot(p, config(level, wb, mem, s)) {
                            bad += 1;
                            println!("MISMATCH image {i} L{level} {s:?} wbits {wb} mem {mem}");
                        }
                    }
                }
            }
        }
    }
    eprintln!();
    (cases, bad)
}

// ---------------------------------------------------------------- streaming

const FLUSHES: [(i32, Flush); 6] = [
    (z::Z_NO_FLUSH, Flush::NoFlush),
    (z::Z_PARTIAL_FLUSH, Flush::PartialFlush),
    (z::Z_SYNC_FLUSH, Flush::SyncFlush),
    (z::Z_FULL_FLUSH, Flush::FullFlush),
    (z::Z_FINISH, Flush::Finish),
    (z::Z_BLOCK, Flush::Block),
];

fn status_code(r: Result<Status, m::Error>) -> i32 {
    match r {
        Ok(Status::Ok) => z::Z_OK,
        Ok(Status::StreamEnd) => z::Z_STREAM_END,
        Ok(Status::BufError) => z::Z_BUF_ERROR,
        Err(_) => z::Z_STREAM_ERROR,
    }
}

/// One random streaming session; returns the number of deflate() calls compared, or Err.
fn stream_case(r: &mut Rng, data: &[u8], c: Config) -> Result<usize, String> {
    let mut cd = CDeflate::new(c.level, c.window_bits, c.mem_level, c.strategy as i32).unwrap();
    let mut rd = Deflate::with_config(c).unwrap();
    let mut calls = 0;
    let sessions = if r.below(4) == 0 { 2 } else { 1 };
    for session in 0..sessions {
        if session == 1 {
            // deflateReset keeps the window (and high_water) in C and here
            if cd.reset() != z::Z_OK {
                return Err("reset".into());
            }
            rd.reset();
        }
        if c.window_bits <= 15 && r.below(5) == 0 {
            let start = r.below(data.len().max(1));
            let dict = &data[start..data.len().min(start + r.below(40000))];
            let a = cd.set_dictionary(dict);
            let b = rd.set_dictionary(dict).map(|_| z::Z_OK).unwrap_or(z::Z_STREAM_ERROR);
            if a != b {
                return Err(format!("set_dictionary rc {a} vs {b}"));
            }
        }
        let tiny = r.below(3) == 0;
        let mut pos = 0;
        let mut finishing = false;
        let mut out_c = Vec::new();
        let mut out_r = Vec::new();
        loop {
            let chunk = if finishing {
                0
            } else {
                match r.below(6) {
                    0 => 0,
                    1 => 1.min(data.len() - pos),
                    2 => r.below(7).min(data.len() - pos),
                    _ => r.below(if tiny { 300 } else { 40000 }).min(data.len() - pos),
                }
            };
            let osize = match r.below(8) {
                0 => 1,
                1 => 7,
                2 => 0,
                3 => 13,
                4 => 65536,
                _ => 1 + r.below(if tiny { 64 } else { 20000 }),
            };
            let (fc, fr) = if finishing || (pos == data.len() && r.below(3) == 0) {
                finishing = true;
                FLUSHES[4]
            } else {
                match r.below(10) {
                    0..=5 => FLUSHES[0],
                    6 => FLUSHES[1],
                    7 => FLUSHES[2],
                    8 => FLUSHES[3 + 2 * r.below(2)], // full or block
                    _ => FLUSHES[r.below(6)],
                }
            };
            if fc == z::Z_FINISH {
                finishing = true;
            }
            let input = &data[pos..pos + chunk];
            let mut ob = vec![0u8; osize];
            let (rc_c, i_c, o_c) = cd.deflate(input, &mut ob, fc);
            out_c.extend_from_slice(&ob[..o_c]);
            let (ti, to) = (rd.total_in(), rd.total_out());
            let mut ob = vec![0u8; osize];
            let rc_r = status_code(rd.compress(input, &mut ob, fr));
            let (i_r, o_r) = ((rd.total_in() - ti) as usize, (rd.total_out() - to) as usize);
            out_r.extend_from_slice(&ob[..o_r]);
            calls += 1;
            if (rc_c, i_c, o_c) != (rc_r, i_r, o_r) || out_c != out_r {
                return Err(format!(
                    "call {calls}: flush {fc} in {chunk} out {osize}: C ({rc_c},{i_c},{o_c}) Rust ({rc_r},{i_r},{o_r}) bytes {}",
                    if out_c == out_r { "same" } else { "differ" }
                ));
            }
            pos += i_c;
            if rc_c == z::Z_STREAM_END {
                // one more Finish call after the end, as callers do
                let mut a = [0u8; 16];
                let mut b = [0u8; 16];
                let x = cd.deflate(&[], &mut a, z::Z_FINISH);
                let (to,) = (rd.total_out(),);
                let y = status_code(rd.compress(&[], &mut b, Flush::Finish));
                if x.0 != y || x.2 != (rd.total_out() - to) as usize {
                    return Err("post-end call".into());
                }
                break;
            }
            if rc_c == z::Z_STREAM_ERROR {
                break;
            }
            if calls > 2_000_000 {
                return Err("no progress".into());
            }
        }
        if cd.strm.total_in != rd.total_in() as _ || cd.strm.total_out != rd.total_out() as _ {
            return Err("totals".into());
        }
    }
    Ok(calls)
}

fn run_streaming(tar: &[u8], pngs: &[Vec<u8>], n: usize) -> (usize, usize, usize) {
    let mut r = Rng(0xdead_beef_1234_5678);
    let mut sources: Vec<Vec<u8>> = inputs(tar).into_iter().map(|x| x.1).collect();
    sources.extend(pngs.iter().map(|p| p[..p.len().min(400_000)].to_vec()));
    let mut wbits_set = vec![-15, 15, 31, -9, 8];
    wbits_set.extend(9..=14);
    let (mut cases, mut bad, mut calls) = (0, 0, 0);
    for i in 0..n {
        let src = &sources[r.below(sources.len())];
        let start = r.below(src.len().max(1));
        let len = r.below(src.len() - start.min(src.len()) + 1);
        let data = &src[start.min(src.len())..start.min(src.len()) + len];
        let level = r.below(10) as i32;
        let s = STRATEGIES[if r.below(2) == 0 { 0 } else { r.below(5) }];
        let wb = wbits_set[r.below(wbits_set.len())];
        let mem = [1, 8, 9, 2, 5][r.below(5)];
        let c = config(level, wb, mem, s);
        cases += 1;
        match stream_case(&mut r, data, c) {
            Ok(k) => calls += k,
            Err(e) => {
                bad += 1;
                if bad < 20 {
                    println!("MISMATCH stream #{i} L{level} {s:?} wbits {wb} mem {mem} len {len}: {e}");
                }
            }
        }
        if i % 500 == 0 {
            eprint!("s");
        }
    }
    eprintln!();
    (cases, bad, calls)
}

// ---------------------------------------------------------------- CPython oracle

const ORACLE_LEVELS: [i32; 4] = [0, 1, 6, 9];
const ORACLE_WBITS: [i32; 3] = [-15, 15, 31];
/// compressobj().compress() chunk sizes cycled by the chunked variant (py_oracle.py too).
const CHUNKS: [usize; 6] = [1, 7, 4500, 65536, 100000, 3];

fn oracle_inputs(tar: &[u8], pngs: &[Vec<u8>]) -> Vec<(String, Vec<u8>)> {
    let mut v = inputs(tar);
    v.push(("silesia-2000000".into(), tar[1_000_000..3_000_000].to_vec()));
    for (i, n) in [4608usize, 9000, 33000, 150_000, 1_000_000, 3_000_000].into_iter().enumerate() {
        v.push((format!("jsonb-{n}"), json_body(900 + i as u64, n)));
    }
    let mut r = Rng(77);
    v.push(("random-2000000".into(), (0..2_000_000).map(|_| r.next() as u8).collect()));
    for (i, p) in pngs.iter().enumerate() {
        v.push((format!("image-{i}"), p[..p.len().min(3_000_000)].to_vec()));
    }
    v
}

fn write_inputs(dir: &Path) {
    let tar = silesia();
    let pngs = png_records();
    let d = dir.join("inputs");
    std::fs::create_dir_all(&d).unwrap();
    for (name, data) in oracle_inputs(&tar, &pngs) {
        std::fs::write(d.join(format!("{name}.bin")), data).unwrap();
    }
    println!("wrote inputs to {}", d.display());
}

fn check_oracle(dir: &Path, tag: &str, os_code: u8) {
    let out = dir.join(format!("out-{tag}"));
    let mut names: Vec<PathBuf> = std::fs::read_dir(dir.join("inputs"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    names.sort();
    let version = std::fs::read_to_string(out.join("VERSION")).unwrap_or_default();
    println!("oracle {tag}: {}", version.trim());
    let (mut cases, mut bad, mut l69, mut l69_big) = (0usize, 0usize, 0usize, 0usize);
    let mut check = |what: &str, name: &str, level: i32, wb: i32, ours: &[u8], file: PathBuf, big: bool| {
        let want = std::fs::read(&file).unwrap_or_else(|_| panic!("missing {}", file.display()));
        cases += 1;
        if level == 6 || level == 9 {
            l69 += 1;
            if big {
                l69_big += 1;
            }
        }
        if want != ours {
            bad += 1;
            println!("MISMATCH {what} {name} L{level} wbits {wb} ({} vs {} B)", want.len(), ours.len());
        }
    };
    for p in &names {
        let name = p.file_stem().unwrap().to_str().unwrap().to_string();
        let data = std::fs::read(p).unwrap();
        let big = data.len() >= 4500;
        for level in ORACLE_LEVELS {
            for wb in ORACLE_WBITS {
                let c = Config {
                    level,
                    window_bits: wb,
                    mem_level: 8,
                    strategy: Strategy::Default,
                    os_code,
                };
                // zlib.compress(data, level, wbits)
                let ours = m::compress_to_vec_with(&data, c).unwrap();
                check("compress", &name, level, wb, &ours, out.join(format!("{name}.{level}.{wb}.compress")), big);
                // compressobj(level, DEFLATED, wbits, 8, 0): compress(data) + flush()
                let mut d = Deflate::with_config(c).unwrap();
                let mut ours = d.compress_like_cpython(&data, Flush::NoFlush).unwrap();
                ours.extend(d.compress_like_cpython(&[], Flush::Finish).unwrap());
                check("cobj", &name, level, wb, &ours, out.join(format!("{name}.{level}.{wb}.cobj")), big);
                // the same, with compress() called on chunks
                let mut d = Deflate::with_config(c).unwrap();
                let (mut ours, mut pos, mut k) = (Vec::new(), 0, 0);
                while pos < data.len() {
                    let n = CHUNKS[k % CHUNKS.len()].min(data.len() - pos);
                    ours.extend(d.compress_like_cpython(&data[pos..pos + n], Flush::NoFlush).unwrap());
                    pos += n;
                    k += 1;
                }
                ours.extend(d.compress_like_cpython(&[], Flush::Finish).unwrap());
                check("cobj-chunked", &name, level, wb, &ours, out.join(format!("{name}.{level}.{wb}.chunked")), big);
            }
            // gzip.compress(data, level, mtime=0) minus its 10-byte header and 8-byte trailer
            if level == 6 || level == 9 {
                let ours = m::compress_to_vec(&data, level, m::Format::Raw);
                check("gzip.compress payload", &name, level, -15, &ours, out.join(format!("{name}.{level}.gzpayload")), big);
            }
        }
    }
    println!(
        "oracle {tag}: {cases} cases, {bad} mismatches; levels 6/9: {l69} cases ({l69_big} on inputs >= 4.5 KB)"
    );
    if bad != 0 {
        std::process::exit(1);
    }
}

// ---------------------------------------------------------------- speed

fn speed() {
    let tar = silesia();
    let pngs = png_records();
    let mut sets = vec![("silesia-small.tar".to_string(), tar)];
    if let Some(p) = pngs.first() {
        sets.push(("image".to_string(), p.clone()));
    }
    for (name, data) in &sets {
        for level in [6, 9] {
            let c = config(level, 15, 8, Strategy::Default);
            let mut best_c = f64::MAX;
            let mut best_r = f64::MAX;
            for _ in 0..5 {
                let t = Instant::now();
                let mut cd = CDeflate::new(level, 15, 8, 0).unwrap();
                let a = c_cpython_call(&mut cd, data, z::Z_FINISH);
                best_c = best_c.min(t.elapsed().as_secs_f64());
                let t = Instant::now();
                let b = m::compress_to_vec_with(data, c).unwrap();
                best_r = best_r.min(t.elapsed().as_secs_f64());
                assert_eq!(a, b);
            }
            println!(
                "{name} ({} B) L{level}: C {:.1} ms, Rust {:.1} ms, Rust/C {:.2}x",
                data.len(),
                best_c * 1e3,
                best_r * 1e3,
                best_r / best_c
            );
        }
    }
}

fn main() {
    let v = unsafe { CStr::from_ptr(z::zlibVersion()) }.to_str().unwrap().to_string();
    println!("libz-sys zlibVersion() = {v}");
    assert_eq!(v, "1.3.2", "libz-sys did not build the bundled madler zlib 1.3.2");
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(|s| s.as_str()) {
        Some("write-inputs") => write_inputs(Path::new(&args[2])),
        Some("check-oracle") => check_oracle(
            Path::new(&args[2]),
            &args[3],
            args.get(4).map(|s| s.parse().unwrap()).unwrap_or(3),
        ),
        Some("speed") => speed(),
        _ => {
            let tar = silesia();
            let pngs = png_records();
            let n_stream: usize = std::env::var("STREAM_CASES")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(6000);
            let (c1, b1) = run_one_shot(&tar, &pngs);
            println!("one-shot: {c1} cases, {b1} mismatches");
            let (c2, b2, calls) = run_streaming(&tar, &pngs, n_stream);
            println!("streaming: {c2} sessions ({calls} deflate() calls compared), {b2} mismatches");
            if b1 + b2 == 0 {
                println!("identical: {} cases", c1 + c2);
            } else {
                std::process::exit(1);
            }
        }
    }
}
