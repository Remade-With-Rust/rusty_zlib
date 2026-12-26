//! One-shot helpers that size their own output (house delta, rusty_zlib).
#![forbid(unsafe_code)]

use alloc::vec::Vec;

use crate::{compress_bound, Deflate, DeflateFlush, Inflate, InflateError, InflateFlush, Status};

/// How hard a compressor works, from 0 (store only) to 9 (smallest output).
///
/// The same shape as flate2's `Compression`. Levels above 9 are treated as 9.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Compression(u32);

impl Compression {
    /// A level from 0 to 9; anything higher becomes 9.
    pub const fn new(level: u32) -> Self {
        Self(if level > 9 { 9 } else { level })
    }

    /// Level 0: no compression.
    pub const fn none() -> Self {
        Self(0)
    }

    /// Level 1: the fastest compression.
    pub const fn fast() -> Self {
        Self(1)
    }

    /// Level 9: the smallest output.
    pub const fn best() -> Self {
        Self(9)
    }

    /// The level as a number from 0 to 9.
    pub const fn level(self) -> u32 {
        self.0
    }
}

/// Level 6.
impl Default for Compression {
    fn default() -> Self {
        Self(6)
    }
}

/// Why a `decompress_to_vec*` call failed.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DecompressErrorKind {
    /// The input ended before the stream did.
    Truncated,
    /// The stream decompresses to more bytes than the limit allows.
    LimitExceeded,
    /// The input is not a valid stream, or its checksum does not match.
    Corrupt,
    /// The stream needs a preset dictionary.
    NeedsDictionary,
    /// The output could not be allocated.
    OutOfMemory,
}

/// The error of the `decompress_to_vec*` functions.
#[derive(Clone, PartialEq, Eq)]
pub struct DecompressError {
    /// What went wrong.
    pub kind: DecompressErrorKind,
    /// The bytes that were decompressed before the error. Useful for salvaging a damaged file;
    /// they have not been verified by a checksum.
    pub output: Vec<u8>,
}

impl core::fmt::Debug for DecompressError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // The output can be large; its length is what is useful in a log.
        f.debug_struct("DecompressError")
            .field("kind", &self.kind)
            .field("output_len", &self.output.len())
            .finish()
    }
}

impl core::fmt::Display for DecompressError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self.kind {
            DecompressErrorKind::Truncated => "the compressed stream is incomplete",
            DecompressErrorKind::LimitExceeded => "the decompressed data exceeds the size limit",
            DecompressErrorKind::Corrupt => "the compressed stream is corrupt",
            DecompressErrorKind::NeedsDictionary => "the compressed stream needs a dictionary",
            DecompressErrorKind::OutOfMemory => "out of memory for the decompressed data",
        })
    }
}

#[cfg(feature = "std")]
impl std::error::Error for DecompressError {}

/// Decompress a raw deflate stream into a new vector.
///
/// Bytes after the end of the stream are ignored. For input you do not trust, use
/// [`decompress_to_vec_with_limit`]: deflate can expand its input about 1000 times.
pub fn decompress_to_vec(input: &[u8]) -> Result<Vec<u8>, DecompressError> {
    decompress(input, false, usize::MAX)
}

/// Decompress a zlib stream into a new vector, and verify its checksum.
///
/// Bytes after the end of the stream are ignored. For input you do not trust, use
/// [`decompress_to_vec_zlib_with_limit`].
pub fn decompress_to_vec_zlib(input: &[u8]) -> Result<Vec<u8>, DecompressError> {
    decompress(input, true, usize::MAX)
}

/// Like [`decompress_to_vec`], but fails with [`DecompressErrorKind::LimitExceeded`] instead of
/// producing more than `limit` bytes. Never asks the allocator for more than `limit` bytes of
/// output. A stream of exactly `limit` bytes succeeds.
pub fn decompress_to_vec_with_limit(
    input: &[u8],
    limit: usize,
) -> Result<Vec<u8>, DecompressError> {
    decompress(input, false, limit)
}

/// Like [`decompress_to_vec_zlib`], but fails with [`DecompressErrorKind::LimitExceeded`] instead
/// of producing more than `limit` bytes. Never asks the allocator for more than `limit` bytes of
/// output. A stream of exactly `limit` bytes succeeds.
///
/// ```
/// use rusty_zlib::{compress_to_vec_zlib, decompress_to_vec_zlib_with_limit, DecompressErrorKind};
///
/// let compressed = compress_to_vec_zlib(&[0; 1_000_000], 6);
/// let error = decompress_to_vec_zlib_with_limit(&compressed, 10_000).unwrap_err();
/// assert_eq!(error.kind, DecompressErrorKind::LimitExceeded);
/// assert_eq!(error.output.len(), 10_000);
/// ```
pub fn decompress_to_vec_zlib_with_limit(
    input: &[u8],
    limit: usize,
) -> Result<Vec<u8>, DecompressError> {
    decompress(input, true, limit)
}

fn decompress(mut input: &[u8], zlib: bool, limit: usize) -> Result<Vec<u8>, DecompressError> {
    let mut inflate = Inflate::new(zlib, 15);
    let mut output = Vec::new();
    // The first guess. It doubles from here, and never goes past `limit`.
    let mut capacity = input.len().saturating_mul(4).max(256).min(limit);

    let kind = loop {
        if output.try_reserve_exact(capacity - output.len()).is_err() {
            break DecompressErrorKind::OutOfMemory;
        }

        // The vector may have more room than was asked for; `capacity` is what counts.
        let before = inflate.total_in();
        let result =
            inflate.decompress_vec_after(input, &mut output, 0, capacity, InflateFlush::Finish);
        let consumed = (inflate.total_in() - before) as usize;
        input = &input[consumed..];

        match result {
            Ok(Status::StreamEnd) => return Ok(output),
            Ok(_) => {}
            Err(error) => break error_kind(error),
        }

        if output.len() < capacity {
            // There was room for more, so the input is what ran out. Only an input of more than
            // `c_uint::MAX` bytes, which is taken in parts, has some left.
            if input.is_empty() || consumed == 0 {
                break DecompressErrorKind::Truncated;
            }
        } else if capacity < limit {
            capacity = capacity.saturating_mul(2).min(limit);
        } else {
            // Exactly at the limit, and the stream has not ended. See if another byte follows.
            inflate.extend_window(&output);
            let result = inflate.decompress(input, &mut [0u8; 1], InflateFlush::Finish);
            break match result {
                _ if inflate.total_out() > output.len() as u64 => {
                    DecompressErrorKind::LimitExceeded
                }
                Ok(_) => DecompressErrorKind::Truncated,
                Err(error) => error_kind(error),
            };
        }
    };

    Err(DecompressError { kind, output })
}

fn error_kind(error: InflateError) -> DecompressErrorKind {
    match error {
        InflateError::NeedDict { .. } => DecompressErrorKind::NeedsDictionary,
        InflateError::MemError => DecompressErrorKind::OutOfMemory,
        InflateError::DataError | InflateError::StreamError => DecompressErrorKind::Corrupt,
    }
}

/// Compress `input` as a raw deflate stream. `level` is 0 to 9; anything higher becomes 9.
pub fn compress_to_vec(input: &[u8], level: u8) -> Vec<u8> {
    compress(input, level, false)
}

/// Compress `input` as a zlib stream. `level` is 0 to 9; anything higher becomes 9.
pub fn compress_to_vec_zlib(input: &[u8], level: u8) -> Vec<u8> {
    compress(input, level, true)
}

fn compress(mut input: &[u8], level: u8, zlib: bool) -> Vec<u8> {
    let level = Compression::new(u32::from(level)).level() as i32;
    let mut deflate = Deflate::new(level, zlib, 15);
    let mut output = Vec::with_capacity(compress_bound(input.len()));
    loop {
        let before = deflate.total_in();
        // One call takes at most `c_uint::MAX` bytes; only the last one may finish the stream.
        let flush = if input.len() > core::ffi::c_uint::MAX as usize {
            DeflateFlush::NoFlush
        } else {
            DeflateFlush::Finish
        };
        let status = deflate
            .compress_vec(input, &mut output, flush)
            .expect("a freshly initialised deflate stream accepts any input");
        input = &input[(deflate.total_in() - before) as usize..];
        if status == Status::StreamEnd {
            return output;
        }
        if output.len() == output.capacity() {
            output.reserve(32 * 1024);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(n: usize) -> Vec<u8> {
        (0..n as u64)
            .map(|i| ((i * i / 7) % 251) as u8 ^ (i >> 8) as u8)
            .collect()
    }

    #[test]
    #[cfg_attr(miri, ignore = "too slow")]
    fn round_trips_every_level_and_size() {
        for n in [0, 1, 2, 255, 256, 257, 4096, 70_000] {
            let data = sample(n);
            for level in [0, 1, 6, 9, 200] {
                let raw = compress_to_vec(&data, level);
                assert_eq!(decompress_to_vec(&raw).unwrap(), data);
                let zlib = compress_to_vec_zlib(&data, level);
                assert_eq!(decompress_to_vec_zlib(&zlib).unwrap(), data);
            }
        }
    }

    #[test]
    fn the_limit_is_exact() {
        for n in [0usize, 1, 300, 5000] {
            for level in [0, 6] {
                let data = sample(n);
                let z = compress_to_vec_zlib(&data, level);
                let r = compress_to_vec(&data, level);
                assert_eq!(decompress_to_vec_zlib_with_limit(&z, n).unwrap(), data);
                assert_eq!(decompress_to_vec_with_limit(&r, n).unwrap(), data);
                if n > 0 {
                    let e = decompress_to_vec_zlib_with_limit(&z, n - 1).unwrap_err();
                    assert_eq!(e.kind, DecompressErrorKind::LimitExceeded);
                    assert_eq!(e.output, data[..n - 1]);
                }
            }
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "too slow")]
    fn a_bomb_stops_at_the_limit_without_allocating_past_it() {
        let bomb = compress_to_vec_zlib(&vec![0u8; 50 << 20], 9);
        assert!(bomb.len() < 60_000);
        let e = decompress_to_vec_zlib_with_limit(&bomb, 100_000).unwrap_err();
        assert_eq!(e.kind, DecompressErrorKind::LimitExceeded);
        assert_eq!(e.output.len(), 100_000);
        assert!(e.output.capacity() <= 101_000, "{}", e.output.capacity());
    }

    #[test]
    #[cfg_attr(miri, ignore = "too slow")]
    fn damage_is_an_error_at_every_byte() {
        let data = sample(3000);
        let z = compress_to_vec_zlib(&data, 6);
        for cut in 0..z.len() {
            let e = decompress_to_vec_zlib(&z[..cut]).unwrap_err();
            assert_eq!(e.kind, DecompressErrorKind::Truncated, "cut at {cut}");
            assert!(data.starts_with(&e.output));

            // With the limit at the real size, a cut-off stream is still not "too large".
            let e = decompress_to_vec_zlib_with_limit(&z[..cut], data.len()).unwrap_err();
            assert_eq!(e.kind, DecompressErrorKind::Truncated, "cut at {cut}");
        }
        let mut bad = z.clone();
        *bad.last_mut().unwrap() ^= 1;
        let e = decompress_to_vec_zlib(&bad).unwrap_err();
        assert_eq!(e.kind, DecompressErrorKind::Corrupt);
        assert_eq!(e.output, data, "the data itself is there to salvage");
    }

    #[test]
    fn trailing_bytes_are_ignored() {
        let mut z = compress_to_vec_zlib(b"hello", 6);
        z.extend_from_slice(b"\r\nendstream");
        assert_eq!(decompress_to_vec_zlib(&z).unwrap(), b"hello");
    }
}
