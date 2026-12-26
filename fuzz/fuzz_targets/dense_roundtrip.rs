#![no_main]
//! House target (rusty_zlib): the opt-in dense level table must always produce a valid stream.
//! Compress with `LevelTable::Dense` at any level, strategy, window, memLevel, flush sequence and
//! output-buffer stepping. Then decode with zlib-ng's inflate (an independent decoder) and require
//! the original bytes back.
use libfuzzer_sys::fuzz_target;
use zlib_rs::{Deflate, DeflateConfig, DeflateFlush, LevelTable, Status, Strategy};

/// Level, strategy, window, memLevel, output step, flush points, data.
type Input<'a> = (u8, u8, u8, u8, u16, Vec<(u16, u8)>, &'a [u8]);

fuzz_target!(|input: Input| {
    let (level, strat, wb, mem, out_step, cuts, data) = input;
    let level = (level % 10) as i32;
    let strategy = [
        Strategy::Default,
        Strategy::Filtered,
        Strategy::HuffmanOnly,
        Strategy::Rle,
        Strategy::Fixed,
    ][strat as usize % 5];
    let window_bits = [15, 9, 12, -15, -9, 31][wb as usize % 6];
    let mem_level = 1 + (mem % 9) as i32;
    let out_step = 1 + (out_step as usize % 4096);
    let cfg = DeflateConfig {
        level,
        window_bits,
        mem_level,
        strategy,
        ..DeflateConfig::default()
    };
    let mut d = Deflate::new_with_config(cfg);
    d.set_level_table(LevelTable::Dense).unwrap();

    let mut z = Vec::new();
    let mut pos = 0;
    let mut cut_list: Vec<(usize, DeflateFlush)> = cuts
        .iter()
        .map(|&(c, f)| {
            (
                c as usize,
                [
                    DeflateFlush::NoFlush,
                    DeflateFlush::SyncFlush,
                    DeflateFlush::FullFlush,
                    DeflateFlush::PartialFlush,
                    DeflateFlush::Block,
                ][f as usize % 5],
            )
        })
        .collect();
    cut_list.push((data.len(), DeflateFlush::Finish));
    for (c, flush) in cut_list {
        let end = if flush == DeflateFlush::Finish {
            data.len()
        } else {
            Ord::min(pos + c, data.len())
        };
        let mut guard = 0;
        loop {
            z.reserve(out_step);
            let spare = z.capacity() - z.len();
            let (bi, bo) = (d.total_in(), d.total_out());
            let st = d.compress_vec(&data[pos..end], &mut z, flush).unwrap();
            pos += (d.total_in() - bi) as usize;
            let wrote = (d.total_out() - bo) as usize;
            if st == Status::StreamEnd {
                break;
            }
            if flush != DeflateFlush::Finish && pos == end && wrote < spare {
                break;
            }
            guard += 1;
            assert!(guard < 10_000_000, "no progress");
        }
    }

    // Decode with zlib-ng.
    let mut out = vec![0u8; data.len() + 1];
    let mut strm = libz_ng_sys::z_stream {
        next_in: z.as_ptr() as *mut u8,
        avail_in: z.len() as _,
        total_in: 0,
        next_out: out.as_mut_ptr(),
        avail_out: out.len() as _,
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
    unsafe {
        let r = libz_ng_sys::inflateInit2_(
            &mut strm,
            window_bits,
            libz_ng_sys::zlibVersion(),
            core::mem::size_of::<libz_ng_sys::z_stream>() as i32,
        );
        assert_eq!(r, 0);
        let r = libz_ng_sys::inflate(&mut strm, libz_ng_sys::Z_FINISH);
        let n = strm.total_out as usize;
        libz_ng_sys::inflateEnd(&mut strm);
        assert_eq!(r, libz_ng_sys::Z_STREAM_END, "zlib-ng rejected a dense stream (level {level}, {strategy:?}, wbits {window_bits}, mem {mem_level})");
        assert!(
            &out[..n] == data,
            "dense round trip mismatch (level {level}, {strategy:?}, wbits {window_bits})"
        );
    }
});
