#![no_main]
//! Differential: `rusty_zlib::compat::miniz` must be byte-identical to miniz_oxide 0.8.9 for
//! one-shot raw and zlib compression at any level, and for the streaming API under an arbitrary
//! sequence of input chunk sizes, output buffer sizes and flushes.
use libfuzzer_sys::arbitrary::{self, Arbitrary};
use libfuzzer_sys::fuzz_target;

use miniz_oxide::deflate::core as c8;
use zlib_rs::compat::miniz as rm;
use zlib_rs::compat::miniz::core as cr;

#[derive(Debug, Arbitrary)]
struct Step {
    n_in: u16,
    n_out: u16,
    flush: u8,
}

#[derive(Debug, Arbitrary)]
struct Case {
    level: u8,
    raw: bool,
    strategy: u8,
    steps: Vec<Step>,
    data: Vec<u8>,
}

fn m8_code(s: &Result<miniz_oxide::MZStatus, miniz_oxide::MZError>) -> i32 {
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

fuzz_target!(|case: Case| {
    let level = case.level % 11;
    let data = &case.data[..];

    // one-shot
    assert_eq!(
        rm::compress_to_vec(data, level),
        miniz_oxide::deflate::compress_to_vec(data, level)
    );
    assert_eq!(
        rm::compress_to_vec_zlib(data, level),
        miniz_oxide::deflate::compress_to_vec_zlib(data, level)
    );

    // streaming
    let wb = if case.raw { -15 } else { 15 };
    let strategy = i32::from(case.strategy % 5);
    let flags = c8::create_comp_flags_from_zip_params(i32::from(level), wb, strategy);
    assert_eq!(
        flags,
        cr::create_comp_flags_from_zip_params(i32::from(level), wb, strategy)
    );
    let mut r = Box::new(cr::CompressorOxide::new(flags));
    let mut m = Box::new(c8::CompressorOxide::new(flags));
    let mut buf_r = vec![0u8; 1 << 16];
    let mut buf_m = vec![0u8; 1 << 16];
    let mut out_r = Vec::new();
    let mut pos = 0usize;
    let mut steps = case.steps.iter();
    let mut iterations = 0usize;
    loop {
        iterations += 1;
        // After the scripted steps run out, finish with a mid-sized buffer.
        let (n_in, n_out, flush) = match steps.next() {
            Some(s) => (
                usize::from(s.n_in),
                usize::from(s.n_out).max(1),
                s.flush % 8,
            ),
            None => (usize::MAX, 4096, 4),
        };
        assert!(iterations < 10_000_000, "no progress");
        let n_in = n_in.min(data.len() - pos);
        let n_out = n_out.min(buf_r.len());
        let (fr, fm) = match flush {
            1 => (rm::MZFlush::Partial, miniz_oxide::MZFlush::Partial),
            2 => (rm::MZFlush::Sync, miniz_oxide::MZFlush::Sync),
            3 => (rm::MZFlush::Full, miniz_oxide::MZFlush::Full),
            4 => (rm::MZFlush::Finish, miniz_oxide::MZFlush::Finish),
            _ => (rm::MZFlush::None, miniz_oxide::MZFlush::None),
        };
        let input = &data[pos..pos + n_in];
        let a = rm::stream::deflate(&mut r, input, &mut buf_r[..n_out], fr);
        let b = miniz_oxide::deflate::stream::deflate(&mut m, input, &mut buf_m[..n_out], fm);
        assert_eq!(a.bytes_consumed, b.bytes_consumed);
        assert_eq!(a.bytes_written, b.bytes_written);
        assert_eq!(rm_code(&a.status), m8_code(&b.status));
        assert_eq!(&buf_r[..a.bytes_written], &buf_m[..b.bytes_written]);
        out_r.extend_from_slice(&buf_r[..a.bytes_written]);
        pos += a.bytes_consumed;
        if a.status == Ok(rm::MZStatus::StreamEnd) && pos == data.len() {
            break;
        }
        if a.status == Ok(rm::MZStatus::StreamEnd) {
            // a scripted Finish ended the stream early; nothing more can be fed
            return;
        }
        if a.status == Err(rm::MZError::Param) {
            // A non-Finish flush after a Finish is a sticky BadParam in miniz (both agree,
            // asserted above); the stream cannot continue.
            return;
        }
    }

    // round trip through rusty_zlib's own inflate (level 0 included)
    let mut dec = vec![0u8; data.len() + 1];
    let (res, rc) =
        zlib_rs::decompress_slice(&mut dec, &out_r, zlib_rs::InflateConfig { window_bits: wb });
    assert_eq!(rc, zlib_rs::ReturnCode::Ok);
    assert_eq!(res, data);
});
