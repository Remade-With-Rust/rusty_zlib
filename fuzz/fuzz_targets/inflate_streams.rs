#![no_main]
//! House target (rusty_zlib): differential streaming inflate against zlib-ng.
//!
//! Random bytes are inflated as raw deflate, zlib, gzip or auto-detected (zlib or gzip), with
//! the output handed over in pieces whose size the fuzzer picks (from 1 byte upward). Tiny
//! output buffers keep inflate out of its fast loop and exercise the window, the
//! partial-copy and the resume paths. Both implementations get the identical call sequence,
//! and must agree on every byte they produce and on how the stream ends.
use libfuzzer_sys::fuzz_target;

const WINDOW_BITS: [i32; 6] = [-15, -9, 15, 9, 31, 47];
const OUTPUT_CAP: usize = 1 << 20; // a decompression bomb stops here, identically for both

macro_rules! run {
    ($sys:ident, $stream:expr, $wbits:expr, $data:expr, $chunk:expr) => {{
        let mut stream = $stream;
        let err = unsafe {
            $sys::inflateInit2_(
                &mut stream,
                $wbits,
                $sys::zlibVersion(),
                core::mem::size_of_val(&stream) as i32,
            )
        };
        assert_eq!(err, 0, "inflateInit2_ failed");

        stream.next_in = $data.as_ptr() as *mut u8;
        stream.avail_in = $data.len() as _;

        let mut out = Vec::new();
        let mut buf = vec![0u8; $chunk];
        let end = loop {
            let room = $chunk.min(OUTPUT_CAP - out.len());
            if room == 0 {
                break i32::MIN; // hit the cap
            }
            stream.next_out = buf.as_mut_ptr();
            stream.avail_out = room as _;
            let before_in = stream.avail_in;
            let err = unsafe { $sys::inflate(&mut stream, 0) };
            let produced = room - stream.avail_out as usize;
            out.extend_from_slice(&buf[..produced]);
            match err {
                0 if produced == 0 && stream.avail_in == before_in => break -5, // stalled
                0 => continue,
                e => break e,
            }
        };
        unsafe { $sys::inflateEnd(&mut stream) };
        (end, out)
    }};
}

fuzz_target!(|input: (u8, u8, &[u8])| {
    let (format, chunk, data) = input;
    let wbits = WINDOW_BITS[format as usize % WINDOW_BITS.len()];
    // 1..=4065 bytes, weighted toward the small sizes that defeat the fast loop.
    let chunk = 1 + (chunk as usize * chunk as usize) / 16;

    let ng_stream = libz_ng_sys::z_stream {
        next_in: core::ptr::null_mut(),
        avail_in: 0,
        total_in: 0,
        next_out: core::ptr::null_mut(),
        avail_out: 0,
        total_out: 0,
        msg: core::ptr::null_mut(),
        state: core::ptr::null_mut(),
        zalloc: ::zlib_rs::allocate::C.zalloc,
        zfree: ::zlib_rs::allocate::C.zfree,
        opaque: core::ptr::null_mut(),
        data_type: 0,
        adler: 0,
        reserved: 0,
    };
    let (end_ng, out_ng) = run!(libz_ng_sys, ng_stream, wbits, data, chunk);
    let (end_rs, out_rs) = run!(
        libz_rs_sys,
        libz_rs_sys::z_stream::default(),
        wbits,
        data,
        chunk
    );

    // Ok and BufError both mean "wants more input"; anything else must match exactly.
    let norm = |e: i32| if e == -5 { 0 } else { e };
    assert_eq!(
        norm(end_ng),
        norm(end_rs),
        "end state: ng {end_ng} rs {end_rs} (wbits {wbits}, chunk {chunk})"
    );
    assert!(
        out_ng == out_rs,
        "output differs (wbits {wbits}, chunk {chunk})"
    );
});
