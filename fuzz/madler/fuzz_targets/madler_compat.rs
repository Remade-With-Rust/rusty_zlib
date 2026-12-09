#![no_main]
//! Differential: `rusty_zlib::compat::madler` must be byte-identical to madler zlib 1.3.2
//! (libz-sys, bundled source) for one-shot compression (CPython's zlib.compress call sequence)
//! and for an arbitrary sequence of deflate() calls (input chunk, output space, flush), with
//! every call's return code and consumed/written counts equal. Every Rust output is also
//! inflated by rusty_zlib's own inflate when the stream finished.
use libfuzzer_sys::arbitrary::{self, Arbitrary};
use libfuzzer_sys::fuzz_target;
use std::os::raw::{c_int, c_uint};

use libz_sys as z;
use rusty_zlib::compat::madler::{self as m, Config, Deflate, Flush, Status, Strategy};

#[derive(Debug, Arbitrary)]
struct Step {
    n_in: u16,
    n_out: u16,
    flush: u8,
}

#[derive(Debug, Arbitrary)]
struct Case {
    level: u8,
    wbits: u8,
    mem: u8,
    strategy: u8,
    /// > 0: tile `data` (with a varying xor) up to `expand % 65` KiB, to reach multi-block inputs
    expand: u8,
    steps: Vec<Step>,
    data: Vec<u8>,
}

extern "C" fn zalloc(_: z::voidpf, items: z::uInt, size: z::uInt) -> z::voidpf {
    unsafe { libc::calloc(items as usize, size as usize) }
}
extern "C" fn zfree(_: z::voidpf, p: z::voidpf) {
    unsafe { libc::free(p) }
}

struct CDeflate(Box<z::z_stream>);

impl CDeflate {
    fn new(c: &Config) -> Option<Self> {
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
                c.level,
                z::Z_DEFLATED,
                c.window_bits,
                c.mem_level,
                c.strategy as i32,
                z::zlibVersion(),
                std::mem::size_of::<z::z_stream>() as c_int,
            )
        };
        (rc == z::Z_OK).then_some(Self(strm))
    }
    fn deflate(&mut self, input: &[u8], out: &mut [u8], flush: i32) -> (i32, usize, usize) {
        self.0.next_in = input.as_ptr() as *mut u8;
        self.0.avail_in = input.len() as c_uint;
        self.0.next_out = out.as_mut_ptr();
        self.0.avail_out = out.len() as c_uint;
        let rc = unsafe { z::deflate(&mut *self.0, flush) };
        (
            rc,
            input.len() - self.0.avail_in as usize,
            out.len() - self.0.avail_out as usize,
        )
    }
}

impl Drop for CDeflate {
    fn drop(&mut self) {
        unsafe {
            z::deflateEnd(&mut *self.0);
        }
    }
}

const BLOCKS: [usize; 3] = [32 << 10, 64 << 10, 256 << 10];

fn c_cpython(c: &mut CDeflate, input: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let (mut consumed, mut pos, mut blocks) = (0, 0, 0);
    loop {
        if pos == out.len() {
            out.resize(out.len() + BLOCKS[blocks.min(2)], 0);
            blocks += 1;
        }
        let (rc, i, o) = c.deflate(&input[consumed..], &mut out[pos..], z::Z_FINISH);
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

fn inflate_check(z: &[u8], window_bits: i32, data: &[u8]) {
    let wb = if window_bits == 8 { 9 } else { window_bits };
    let mut out = vec![0u8; data.len() + 1];
    let (o, rc) = rusty_zlib::decompress_slice(
        &mut out,
        z,
        rusty_zlib::InflateConfig { window_bits: wb },
    );
    assert_eq!(rc, rusty_zlib::ReturnCode::Ok);
    assert_eq!(o, data);
}

const FLUSH: [(i32, Flush); 6] = [
    (z::Z_NO_FLUSH, Flush::NoFlush),
    (z::Z_PARTIAL_FLUSH, Flush::PartialFlush),
    (z::Z_SYNC_FLUSH, Flush::SyncFlush),
    (z::Z_FULL_FLUSH, Flush::FullFlush),
    (z::Z_FINISH, Flush::Finish),
    (z::Z_BLOCK, Flush::Block),
];

fuzz_target!(|case: Case| {
    let wbits_set = [-15, 15, 31, -9, 9, 8, 12, -11, 26];
    let strategies = [
        Strategy::Default,
        Strategy::Filtered,
        Strategy::HuffmanOnly,
        Strategy::Rle,
        Strategy::Fixed,
    ];
    let c = Config {
        level: (case.level % 11) as i32 - 1, // -1..=9
        window_bits: wbits_set[case.wbits as usize % wbits_set.len()],
        mem_level: 1 + (case.mem % 9) as i32,
        strategy: strategies[case.strategy as usize % 5],
        os_code: 3, // libz-sys on Linux: OS_CODE 3
    };

    let mut owned;
    let mut data = &case.data[..];
    if case.expand > 0 && !data.is_empty() {
        let target = (case.expand as usize % 65) << 10;
        owned = Vec::with_capacity(target);
        let mut k = 0u8;
        while owned.len() < target {
            owned.extend(data.iter().map(|b| b ^ (k & 3)));
            k = k.wrapping_add(1);
        }
        owned.truncate(target);
        data = &owned;
    }

    // one-shot
    let Some(mut cd) = CDeflate::new(&c) else {
        assert!(Deflate::with_config(c).is_err());
        return;
    };
    let want = c_cpython(&mut cd, data);
    let got = m::compress_to_vec_with(data, c).unwrap();
    assert_eq!(want, got, "one-shot");
    inflate_check(&got, c.window_bits, data);

    // streaming
    let mut cd = CDeflate::new(&c).unwrap();
    let mut rd = Deflate::with_config(c).unwrap();
    let (mut pos, mut ended) = (0, false);
    let mut out = Vec::new();
    let (mut a, mut b) = (vec![0u8; 70_000], vec![0u8; 70_000]);
    let mut steps = case.steps.iter().chain(std::iter::repeat(&Step {
        n_in: u16::MAX,
        n_out: 4096,
        flush: 4,
    }));
    for _ in 0..100_000 {
        let s = steps.next().unwrap();
        let n_in = (s.n_in as usize).min(data.len() - pos);
        let n_out = s.n_out as usize % 70_000;
        let (fc, fr) = FLUSH[s.flush as usize % 6];
        let input = &data[pos..pos + n_in];
        let x = cd.deflate(input, &mut a[..n_out], fc);
        let (ti, to) = (rd.total_in(), rd.total_out());
        let r = rd.compress(input, &mut b[..n_out], fr);
        let rc = match r {
            Ok(Status::Ok) => z::Z_OK,
            Ok(Status::StreamEnd) => z::Z_STREAM_END,
            Ok(Status::BufError) => z::Z_BUF_ERROR,
            Err(_) => z::Z_STREAM_ERROR,
        };
        let y = (
            rc,
            (rd.total_in() - ti) as usize,
            (rd.total_out() - to) as usize,
        );
        assert_eq!(x, y, "call result");
        assert_eq!(a[..x.2], b[..y.2], "call bytes");
        out.extend_from_slice(&b[..y.2]);
        pos += x.1;
        if x.0 == z::Z_STREAM_END {
            ended = true;
            break;
        }
    }
    if ended {
        // a Finish step with partial input ends the stream early: compare with what was consumed
        inflate_check(&out, c.window_bits, &data[..pos]);
    }
});
