// Rust port of madler zlib 1.3.2 deflate.c/trees.c (Copyright (C) 1995-2024 Jean-loup Gailly
// and Mark Adler), zlib licence.
//
// This file is the public API around the port in deflate.rs and trees.rs.

//! madler-zlib-compatible DEFLATE compression (feature `madler-compat`).
//!
//! A safe-Rust port of the compressor of [madler zlib](https://github.com/madler/zlib) 1.3.2
//! (`deflate.c` and `trees.c`, default build). Its output is byte-for-byte identical to madler
//! zlib's for every level (0-9), strategy, window size (8-15) and memLevel (1-9), for raw
//! deflate, zlib and gzip streams, and for any sequence of streaming calls and flushes.
//!
//! madler zlib is the zlib that CPython's `zlib` module links, so this module reproduces
//! `zlib.compress`, `zlib.compressobj`, `gzip.compress` and `zipfile` output. The crate's default
//! compressor ([`crate::Deflate`], [`crate::compress_slice`]) produces zlib-ng's output instead,
//! which differs from madler's on inputs above a few KB (different match finder).
//!
//! `gzip.compress(data, level)` and `zipfile` write their own container around a raw deflate
//! stream that CPython gets from zlib: that stream is `compress_to_vec(data, level, Format::Raw)`.
//! madler zlib 1.4 (CPython 3.12 on Linux) produces the same deflate bytes as 1.3.2.
//!
//! # One-shot
//!
//! [`compress_to_vec`] is `zlib.compress(data, level, wbits)`: memLevel 8, the default strategy,
//! and the same `deflate()` call sequence as CPython (one `Z_FINISH` call per output block, with
//! CPython's output block sizes), so even level 0 matches CPython byte for byte.
//!
//! ```
//! use rusty_zlib::compat::madler::{compress_to_vec, Format};
//! let z = compress_to_vec(b"Hello, Hello, Hello!", 6, Format::Zlib);
//! assert_eq!(&z[..2], &[0x78, 0x9c]);
//! ```
//!
//! # Streaming
//!
//! [`Deflate`] is a `z_stream` after `deflateInit2`. [`Deflate::compress`] is one `deflate()`
//! call with zlib's semantics and return codes. [`Deflate::compress_like_cpython`] is one call of
//! a CPython `compressobj`'s `compress(data)` (with [`Flush::NoFlush`]) or `flush(mode)`.
//!
//! ```
//! use rusty_zlib::compat::madler::{Deflate, Flush, Strategy};
//! // zlib.compressobj(9, zlib.DEFLATED, -15, 8, 0)
//! let mut d = Deflate::new(9, -15, 8, Strategy::Default).unwrap();
//! let mut out = d.compress_like_cpython(b"part one, ", Flush::NoFlush).unwrap();
//! out.extend(d.compress_like_cpython(b"part two", Flush::NoFlush).unwrap());
//! out.extend(d.compress_like_cpython(b"", Flush::Finish).unwrap());
//! ```
//!
//! # Output space can change the bytes
//!
//! As in zlib itself, the compressed bytes can depend on how much output space each `deflate()`
//! call gets, not only on the input and flushes. Level 0 (stored blocks) depends on it directly:
//! stored blocks are cut to fit `avail_out`. To reproduce another program's bytes, reproduce its
//! call pattern: the input split, the flush per call, and the output space per call.
//! [`compress_to_vec`] and [`Deflate::compress_like_cpython`] reproduce CPython's.
//!
//! # Not included
//!
//! deflateParams, deflateTune, deflatePrime, deflateCopy, deflateBound, a custom gzip header
//! (`deflateSetHeader`) and `strm->data_type`. Decompress with any inflate, for example
//! [`crate::decompress_slice`] or [`crate::Inflate`].
#![forbid(unsafe_code)]

use alloc::vec::Vec;
use core::fmt;

mod deflate;
mod trees;

use deflate::{State, Strm};

/// The gzip header OS byte of a Unix build of madler zlib (`OS_CODE` 3), as written by CPython on
/// Linux. The default. (Windows builds write 10, [`OS_CODE_WINDOWS`]; builds with `__APPLE__`
/// defined write 19.)
pub const OS_CODE_UNIX: u8 = 3;
/// The gzip header OS byte of a Windows build of madler zlib (`OS_CODE` 10).
pub const OS_CODE_WINDOWS: u8 = 10;

/// The stream wrapper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// Raw deflate, no header or trailer (`wbits` -15).
    Raw,
    /// zlib header and Adler-32 trailer (`wbits` 15).
    Zlib,
    /// gzip header and CRC-32/ISIZE trailer (`wbits` 31). The header is the one deflate() writes
    /// when no `gz_header` is set: no name, mtime 0, the XFL byte from the level, and
    /// [`Config::os_code`] as the OS byte.
    Gzip,
}

impl Format {
    /// The `windowBits` argument of `deflateInit2` for a 32 KiB window in this format.
    pub const fn window_bits(self) -> i32 {
        match self {
            Format::Raw => -15,
            Format::Zlib => 15,
            Format::Gzip => 31,
        }
    }
}

/// The `strategy` argument of `deflateInit2`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Strategy {
    /// `Z_DEFAULT_STRATEGY`
    #[default]
    Default = 0,
    /// `Z_FILTERED`
    Filtered = 1,
    /// `Z_HUFFMAN_ONLY`
    HuffmanOnly = 2,
    /// `Z_RLE`
    Rle = 3,
    /// `Z_FIXED`
    Fixed = 4,
}

/// The `flush` argument of `deflate()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flush {
    /// `Z_NO_FLUSH`
    NoFlush = 0,
    /// `Z_PARTIAL_FLUSH`
    PartialFlush = 1,
    /// `Z_SYNC_FLUSH`
    SyncFlush = 2,
    /// `Z_FULL_FLUSH`
    FullFlush = 3,
    /// `Z_FINISH`
    Finish = 4,
    /// `Z_BLOCK`
    Block = 5,
}

/// The non-error return codes of `deflate()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// `Z_OK`: progress was made (or there is more output to collect).
    Ok,
    /// `Z_STREAM_END`: all input consumed and all output written after [`Flush::Finish`].
    StreamEnd,
    /// `Z_BUF_ERROR`: no progress was possible (no output space, or nothing to do). Not fatal.
    BufError,
}

/// `Z_STREAM_ERROR`: an invalid parameter, or a call that is invalid in the stream's state (for
/// example more input or a flush other than [`Flush::Finish`] after finishing).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Error;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("stream error")
    }
}

#[cfg(feature = "std")]
impl std::error::Error for Error {}

/// `deflateInit2` parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    /// 0-9, or -1 for the default (6).
    pub level: i32,
    /// As in `deflateInit2`: 8..=15 for zlib, -15..=-8 for raw deflate, 24..=31 for gzip. Raw and
    /// gzip with 8 are rejected; zlib 8 is turned into 9 as madler does.
    pub window_bits: i32,
    /// 1..=9 (zlib's default is 8).
    pub mem_level: i32,
    /// The compression strategy.
    pub strategy: Strategy,
    /// The gzip header's OS byte (byte 9). madler zlib writes its compile-time `OS_CODE`; the
    /// default here is [`OS_CODE_UNIX`] (3), which is what CPython on Linux writes.
    pub os_code: u8,
}

impl Config {
    /// `level` with a 32 KiB window in `format`, memLevel 8 and the default strategy: what
    /// `zlib.compress(data, level, wbits)` uses.
    pub const fn new(level: i32, format: Format) -> Self {
        Self {
            level,
            window_bits: format.window_bits(),
            mem_level: 8,
            strategy: Strategy::Default,
            os_code: OS_CODE_UNIX,
        }
    }
}

/// Compress `input` in one go, byte-identical to CPython's `zlib.compress(input, level, wbits)`
/// with `wbits` from `format` (and so to madler zlib with memLevel 8 and the default strategy).
///
/// # Panics
///
/// If `level` is not in -1..=9.
pub fn compress_to_vec(input: &[u8], level: i32, format: Format) -> Vec<u8> {
    compress_to_vec_with(input, Config::new(level, format)).expect("level must be -1..=9")
}

/// Compress `input` in one go with explicit `deflateInit2` parameters, using CPython's
/// `zlib.compress` call sequence (see [`Deflate::compress_like_cpython`]).
pub fn compress_to_vec_with(input: &[u8], config: Config) -> Result<Vec<u8>, Error> {
    let mut d = Deflate::with_config(config)?;
    d.compress_like_cpython(input, Flush::Finish)
}

/// A deflate stream: madler zlib's `z_stream` after `deflateInit2`.
pub struct Deflate {
    state: alloc::boxed::Box<State>,
}

impl fmt::Debug for Deflate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Deflate")
            .field("total_in", &self.total_in())
            .field("total_out", &self.total_out())
            .finish_non_exhaustive()
    }
}

/// CPython's output buffer block sizes (`BUFFER_BLOCK_SIZE` in
/// Include/internal/pycore_blocks_output_buffer.h, CPython 3.10 and later): the n-th block of a
/// growing output buffer, the last size repeating.
const CPYTHON_BLOCKS: [usize; 17] = {
    const KB: usize = 1024;
    const MB: usize = 1024 * KB;
    [
        32 * KB,
        64 * KB,
        256 * KB,
        MB,
        4 * MB,
        8 * MB,
        16 * MB,
        16 * MB,
        32 * MB,
        32 * MB,
        32 * MB,
        32 * MB,
        64 * MB,
        64 * MB,
        128 * MB,
        128 * MB,
        256 * MB,
    ]
};

impl Deflate {
    /// `deflateInit2(level, Z_DEFLATED, window_bits, mem_level, strategy)`. `level` -1 means 6.
    /// The gzip OS byte is [`OS_CODE_UNIX`]; see [`Deflate::with_config`] to change it.
    pub fn new(
        level: i32,
        window_bits: i32,
        mem_level: i32,
        strategy: Strategy,
    ) -> Result<Self, Error> {
        Self::with_config(Config {
            level,
            window_bits,
            mem_level,
            strategy,
            os_code: OS_CODE_UNIX,
        })
    }

    /// `deflateInit2` with the parameters in `config`.
    pub fn with_config(config: Config) -> Result<Self, Error> {
        let state = State::new(
            config.level,
            config.window_bits,
            config.mem_level,
            config.strategy as i32,
            config.os_code,
        )
        .ok_or(Error)?;
        Ok(Self {
            state: alloc::boxed::Box::new(state),
        })
    }

    /// One `deflate(strm, flush)` call with `next_in`/`avail_in` = `input` and
    /// `next_out`/`avail_out` = `output`. How much was consumed and written is the change in
    /// [`Deflate::total_in`] and [`Deflate::total_out`].
    pub fn compress(
        &mut self,
        input: &[u8],
        output: &mut [u8],
        flush: Flush,
    ) -> Result<Status, Error> {
        let mut strm = Strm {
            input,
            next_in: 0,
            output,
            next_out: 0,
        };
        match self.state.deflate(&mut strm, flush as i32) {
            deflate::Z_OK => Ok(Status::Ok),
            deflate::Z_STREAM_END => Ok(Status::StreamEnd),
            deflate::Z_BUF_ERROR => Ok(Status::BufError),
            _ => Err(Error),
        }
    }

    /// [`Deflate::compress`] into the spare capacity of `output` (`capacity - len` bytes of
    /// output space), extending its length by the bytes written. It does not grow `output`: the
    /// output space of the `deflate()` call is exactly the spare capacity, and as in zlib that
    /// space can change the bytes (see the module docs).
    pub fn compress_vec(
        &mut self,
        input: &[u8],
        output: &mut Vec<u8>,
        flush: Flush,
    ) -> Result<Status, Error> {
        let len = output.len();
        let cap = output.capacity();
        output.resize(cap, 0);
        let before = self.total_out();
        let r = self.compress(input, &mut output[len..], flush);
        let written = (self.total_out() - before) as usize;
        output.truncate(len + written);
        r
    }

    /// One call of a CPython `zlib.compressobj` object's methods, with CPython's exact sequence
    /// of `deflate()` calls and output space:
    /// - [`Flush::NoFlush`] is `compress(input)`;
    /// - any other flush is `flush(mode)` (pass `input` empty for that; non-empty input is
    ///   compressed with the flush, which CPython's `flush` has no equivalent for);
    /// - [`Flush::Finish`] on a fresh stream with all the input is `zlib.compress(input)`.
    ///
    /// CPython calls `deflate()` with the flush until a call leaves output space unused,
    /// growing its output by blocks of 32 KiB, 64 KiB, 256 KiB, 1 MiB, ... (fresh for each
    /// method call). (CPython's `flush(Z_NO_FLUSH)` returns `b""` without calling `deflate()`;
    /// simply do not call this for it.)
    pub fn compress_like_cpython(&mut self, input: &[u8], flush: Flush) -> Result<Vec<u8>, Error> {
        let mut out = Vec::new();
        let mut consumed = 0usize;
        let mut pos = 0usize;
        let mut blocks = 0usize;
        loop {
            if pos == out.len() {
                let size = CPYTHON_BLOCKS[blocks.min(CPYTHON_BLOCKS.len() - 1)];
                blocks += 1;
                out.resize(out.len() + size, 0);
            }
            let in_before = self.total_in();
            let out_before = self.total_out();
            let r = self.compress(&input[consumed..], &mut out[pos..], flush);
            consumed += (self.total_in() - in_before) as usize;
            pos += (self.total_out() - out_before) as usize;
            r?;
            if pos != out.len() {
                break;
            }
        }
        out.truncate(pos);
        Ok(out)
    }

    /// `deflateSetDictionary`: only before the first [`Deflate::compress`] call for zlib streams,
    /// not for gzip. As in C, the dictionary bytes count into [`Deflate::total_in`].
    pub fn set_dictionary(&mut self, dictionary: &[u8]) -> Result<(), Error> {
        match self.state.set_dictionary(dictionary) {
            deflate::Z_OK => Ok(()),
            _ => Err(Error),
        }
    }

    /// `deflateReset`: start a new stream with the same parameters. As in C, the old window
    /// contents stay (they can influence the bytes exactly as they do in C).
    pub fn reset(&mut self) {
        self.state.reset();
    }

    /// `strm->total_in`: input bytes consumed since init or reset.
    pub fn total_in(&self) -> u64 {
        self.state.total_in
    }

    /// `strm->total_out`: output bytes written since init or reset.
    pub fn total_out(&self) -> u64 {
        self.state.total_out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn inflate(data: &[u8], window_bits: i32, expected_len: usize) -> Vec<u8> {
        let mut out = vec![0u8; expected_len + 16];
        let config = crate::inflate::InflateConfig { window_bits };
        let (o, rc) = crate::inflate::decompress_slice(&mut out, data, config);
        assert_eq!(rc, crate::ReturnCode::Ok, "inflate failed");
        o.to_vec()
    }

    fn corpus() -> Vec<Vec<u8>> {
        let mut v = vec![Vec::new(), b"a".to_vec(), b"ab".to_vec(), b"abc".to_vec()];
        let mut x: u32 = 0x1234_5678;
        let mut rnd = Vec::new();
        for _ in 0..70_000 {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            rnd.push(x as u8);
        }
        v.push(rnd.clone());
        v.push(vec![0u8; 100_000]);
        let mut text = Vec::new();
        for i in 0..6000 {
            text.extend_from_slice(
                alloc::format!(
                    "{{\"id\":{i},\"name\":\"item{}\",\"ok\":{}}},",
                    i % 37,
                    i % 3 == 0
                )
                .as_bytes(),
            );
        }
        v.push(text);
        let mut mixed = Vec::new();
        for (i, b) in rnd.iter().enumerate().take(40_000) {
            mixed.push(if i % 5 == 0 { *b } else { (i / 7) as u8 });
        }
        v.push(mixed);
        v
    }

    #[test]
    fn roundtrip_all_levels_strategies_formats() {
        for data in corpus() {
            for level in 0..=9 {
                for strategy in [
                    Strategy::Default,
                    Strategy::Filtered,
                    Strategy::HuffmanOnly,
                    Strategy::Rle,
                    Strategy::Fixed,
                ] {
                    for wb in [-15, 15, 31, -9, 9, 8, 12] {
                        for mem in [1, 8, 9] {
                            let c = Config {
                                level,
                                window_bits: wb,
                                mem_level: mem,
                                strategy,
                                os_code: 3,
                            };
                            let z = compress_to_vec_with(&data, c).unwrap();
                            let ib = if wb == 8 { 9 } else { wb };
                            assert_eq!(inflate(&z, ib, data.len()), data);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn streaming_small_buffers_and_flushes_roundtrip() {
        let data = corpus().pop().unwrap();
        for level in [0, 1, 6, 9] {
            let mut d = Deflate::new(level, 15, 8, Strategy::Default).unwrap();
            let mut out = Vec::new();
            let mut buf = [0u8; 7];
            let flushes = [
                Flush::NoFlush,
                Flush::SyncFlush,
                Flush::PartialFlush,
                Flush::FullFlush,
                Flush::Block,
            ];
            let mut i = 0;
            for (k, chunk) in data.chunks(997).enumerate() {
                let f = flushes[k % flushes.len()];
                let mut off = 0;
                loop {
                    let (ti, to) = (d.total_in(), d.total_out());
                    let r = d.compress(&chunk[off..], &mut buf, f).unwrap();
                    off += (d.total_in() - ti) as usize;
                    let n = (d.total_out() - to) as usize;
                    out.extend_from_slice(&buf[..n]);
                    i += 1;
                    if r == Status::BufError || (off == chunk.len() && n < buf.len()) {
                        break;
                    }
                }
            }
            loop {
                let to = d.total_out();
                let r = d.compress(&[], &mut buf, Flush::Finish).unwrap();
                out.extend_from_slice(&buf[..(d.total_out() - to) as usize]);
                if r == Status::StreamEnd {
                    break;
                }
            }
            assert!(i > 0);
            assert_eq!(inflate(&out, 15, data.len()), data);
        }
    }

    #[test]
    fn compress_vec_and_errors() {
        let data = b"hello hello hello hello".repeat(100);
        let mut d = Deflate::new(6, 15, 8, Strategy::Default).unwrap();
        let mut out = Vec::with_capacity(4096);
        assert_eq!(
            d.compress_vec(&data, &mut out, Flush::Finish).unwrap(),
            Status::StreamEnd
        );
        assert_eq!(out, compress_to_vec(&data, 6, Format::Zlib));
        assert_eq!(d.compress(b"x", &mut [0u8; 8], Flush::NoFlush), Err(Error));
        d.reset();
        let mut out2 = Vec::with_capacity(4096);
        d.compress_vec(&data, &mut out2, Flush::Finish).unwrap();
        assert_eq!(out, out2);
        assert!(Deflate::new(10, 15, 8, Strategy::Default).is_err());
        assert!(Deflate::new(6, -8, 8, Strategy::Default).is_err());
        assert!(Deflate::new(6, 15, 10, Strategy::Default).is_err());
    }

    #[test]
    fn gzip_header_os_code() {
        let z = compress_to_vec(b"abc", 9, Format::Gzip);
        assert_eq!(&z[..10], &[31, 139, 8, 0, 0, 0, 0, 0, 2, 3]);
        let mut c = Config::new(1, Format::Gzip);
        c.os_code = OS_CODE_WINDOWS;
        let z = compress_to_vec_with(b"abc", c).unwrap();
        assert_eq!(&z[..10], &[31, 139, 8, 0, 0, 0, 0, 0, 4, 10]);
    }

    #[test]
    fn dictionary_roundtrip_header() {
        let mut d = Deflate::new(6, 15, 8, Strategy::Default).unwrap();
        d.set_dictionary(b"hello world").unwrap();
        let mut out = Vec::with_capacity(256);
        d.compress_vec(b"hello world hello", &mut out, Flush::Finish)
            .unwrap();
        assert_eq!(out[1] & 0x20, 0x20); // FDICT
    }
}
