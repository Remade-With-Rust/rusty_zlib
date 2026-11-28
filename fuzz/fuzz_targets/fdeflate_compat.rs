#![no_main]
//! `rusty_zlib::compat::fdeflate` must be byte-identical to fdeflate 0.3.7: one-shot, streaming
//! `Compressor` in fuzzer-chosen chunks (including empty and 1-byte writes), and
//! `StoredOnlyCompressor`. The compat output must also inflate back with rusty_zlib.
use libfuzzer_sys::fuzz_target;

use std::io::Cursor;
use zlib_rs::compat::fdeflate as rz;
use zlib_rs::ReturnCode;

fuzz_target!(|input: &[u8]| {
    // First byte picks the chunking scheme; the rest is the payload.
    let (ctl, data) = match input.split_first() {
        Some((&c, d)) => (c, d),
        None => (0, input),
    };

    let want = fdeflate::compress_to_vec(data);
    let got = rz::compress_to_vec(data);
    assert!(got == want, "compress_to_vec mismatch, len {}", data.len());

    // Chunk sizes from a tiny PRNG seeded by the control byte and data length; small sizes are
    // weighted heavily so 0- and 1-byte writes and 8-byte-boundary straddles are common.
    let mut state = (ctl as u64) << 32 | data.len() as u64 | 1;
    let mut sizes = Vec::new();
    let mut left = data.len();
    while left > 0 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let max = match ctl & 3 {
            0 => 2,
            1 => 17,
            2 => 300,
            _ => 70_000,
        };
        let n = ((state >> 8) as usize % (max + 1)).min(left);
        sizes.push(n);
        left -= n;
    }
    sizes.push(0);

    let mut a = fdeflate::Compressor::new(Vec::new()).unwrap();
    let mut b = rz::Compressor::new(Vec::new()).unwrap();
    let mut s1 = fdeflate::StoredOnlyCompressor::new(Cursor::new(Vec::new())).unwrap();
    let mut s2 = rz::StoredOnlyCompressor::new(Cursor::new(Vec::new())).unwrap();
    let mut p = 0;
    for &n in &sizes {
        let chunk = &data[p..p + n];
        a.write_data(chunk).unwrap();
        b.write_data(chunk).unwrap();
        s1.write_data(chunk).unwrap();
        s2.write_data(chunk).unwrap();
        p += n;
    }
    let (a, b) = (a.finish().unwrap(), b.finish().unwrap());
    assert!(
        a == b,
        "Compressor mismatch, len {} chunks {}",
        data.len(),
        sizes.len()
    );
    // No `a == want` check: fdeflate zero runs do not span write_data calls, so a chunked stream
    // legitimately differs from the one-shot stream. Identity is per chunk schedule.
    let (s1, s2) = (
        s1.finish().unwrap().into_inner(),
        s2.finish().unwrap().into_inner(),
    );
    assert!(
        s1 == s2,
        "StoredOnlyCompressor mismatch, len {}",
        data.len()
    );

    // Round trip through rusty_zlib's inflate.
    let mut out = vec![0u8; data.len() + 1];
    let (out, rc) = zlib_rs::inflate::decompress_slice(
        &mut out,
        &got,
        zlib_rs::inflate::InflateConfig { window_bits: 15 },
    );
    assert_eq!(rc, ReturnCode::Ok);
    assert_eq!(out, data);
});
