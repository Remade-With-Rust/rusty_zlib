//! Decoders that read from a [`BufRead`].
//!
//! They consume exactly the compressed stream and nothing after it, so whatever follows the stream
//! (a ZIP data descriptor, the next section of a file) is still there in the reader afterwards.

use std::fmt;
use std::io::{self, BufRead, Read};

use super::{after_stream_end, corrupt, trailer_mismatch, truncated, Position};
use crate::{Inflate, InflateError, InflateFlush, Status};

/// The least room worth decompressing into. `std` uses the same number for the same purpose.
const PROBE_SIZE: usize = 32;

pub(super) struct Decoder<R> {
    inner: R,
    inflate: Inflate,
    position: Position,
    gzip: bool,
    multi: bool,
    total_in: u64,
    total_out: u64,
}

impl<R> Decoder<R> {
    fn new(inner: R, inflate: Inflate, gzip: bool, multi: bool) -> Self {
        Self {
            inner,
            inflate,
            position: Position::InStream,
            gzip,
            multi,
            total_in: 0,
            total_out: 0,
        }
    }
}

impl<R: BufRead> Decoder<R> {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        if dst.is_empty() {
            return Ok(0);
        }
        self.read_with(|inflate, input, flush| inflate.decompress(input, dst, flush))
    }

    /// `Read::read_to_end`, but straight into the spare capacity of `out`. The default method has
    /// to fill that with zeros first, because all it can use is `read`.
    ///
    /// It grows `out` the same way. After an error, `out` holds everything decompressed before it.
    fn read_to_end(&mut self, out: &mut Vec<u8>) -> io::Result<usize> {
        let (start_len, start_capacity) = (out.len(), out.capacity());
        // Where the output starts that is only in `out` and not in the window of `inflate`.
        let mut start = out.len();
        let result = loop {
            let result = if out.capacity() - out.len() >= PROBE_SIZE {
                self.read_with(|inflate, input, flush| {
                    if inflate.total_out() == 0 {
                        start = out.len(); // a gzip member does not refer to the one before it
                    }
                    if inflate.has_full_window() {
                        inflate.decompress_vec_after(input, out, start, usize::MAX, flush)
                    } else {
                        // `out` reaches further back than the window that the caller chose, so
                        // matches in it would hide a distance that is too far back.
                        inflate.extend_window(&out[start..]);
                        let result = inflate.decompress_vec(input, out, flush);
                        start = out.len();
                        result
                    }
                })
            } else if out.capacity() == start_capacity {
                // The caller may have reserved exactly enough, so see if anything follows first.
                self.inflate.extend_window(&out[start..]);
                let mut probe = [0; PROBE_SIZE];
                let before = self.total_out;
                let result = self.read(&mut probe);
                // Not what `result` says: an error can come after some output.
                out.extend_from_slice(&probe[..(self.total_out - before) as usize]);
                start = out.len();
                result
            } else if out.try_reserve(PROBE_SIZE).is_err() {
                break Err(io::ErrorKind::OutOfMemory.into());
            } else {
                continue;
            };

            match result {
                Ok(0) => break Ok(out.len() - start_len),
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => break Err(e),
            }
        };
        if self.position != Position::Done {
            self.inflate.extend_window(&out[start..]);
        }
        result
    }

    /// `Read::read_to_string` on top of [`Self::read_to_end`]. As with the default method, `out`
    /// is unchanged when the data is not UTF-8.
    fn read_to_string(&mut self, out: &mut String) -> io::Result<usize> {
        // Reusing the allocation is only cheap for an empty string: any text in it would have to
        // be validated again.
        let empty = out.is_empty();
        let mut bytes = if empty {
            std::mem::take(out).into_bytes()
        } else {
            Vec::new()
        };
        let result = self.read_to_end(&mut bytes);
        match String::from_utf8(bytes) {
            Ok(text) if empty => *out = text,
            Ok(text) => out.push_str(&text),
            Err(e) => {
                if empty {
                    let mut bytes = e.into_bytes();
                    bytes.clear();
                    *out = String::from_utf8(bytes).unwrap_or_default();
                }
                return result.and(Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "stream did not contain valid UTF-8",
                )));
            }
        }
        result
    }

    /// Decompress until there is output, with `decompress`, which must have room for some.
    fn read_with(
        &mut self,
        mut decompress: impl FnMut(&mut Inflate, &[u8], InflateFlush) -> Result<Status, InflateError>,
    ) -> io::Result<usize> {
        while self.position != Position::Done {
            let input = self.inner.fill_buf()?;
            let eof = input.is_empty();

            if self.position == Position::BetweenMembers {
                if eof {
                    self.position = Position::Done;
                    break;
                }
                self.inflate.reset_keep_config();
                self.position = Position::InStream;
            }

            let flush = if eof {
                InflateFlush::Finish
            } else {
                InflateFlush::NoFlush
            };
            let (before_in, before_out) = (self.inflate.total_in(), self.inflate.total_out());
            let result = decompress(&mut self.inflate, input, flush);
            let consumed = (self.inflate.total_in() - before_in) as usize;
            let produced = (self.inflate.total_out() - before_out) as usize;

            self.inner.consume(consumed);
            self.total_in += consumed as u64;
            self.total_out += produced as u64;

            match result {
                Ok(Status::StreamEnd) => self.position = after_stream_end(self.multi),
                Ok(_) if produced == 0 && eof => return Err(truncated()),
                Ok(_) => {}
                // The data is complete and only its checksum is wrong. For gzip, flate2 hands over
                // the data first and reports this on the next read, so that a damaged file can be
                // salvaged. The error state is kept, so the next `decompress` returns it again.
                Err(_) if self.gzip && produced != 0 && trailer_mismatch(&self.inflate) => {}
                Err(error) => return Err(corrupt(&self.inflate, error)),
            }

            // `Ok(0)` means end of file to the caller, so only return it when that is true.
            if produced != 0 {
                return Ok(produced);
            }
        }

        Ok(0)
    }
}

macro_rules! decoder {
    ($(#[$doc:meta])* $name:ident, $inflate:expr, $gzip:expr, $multi:expr) => {
        $(#[$doc])*
        pub struct $name<R>(Decoder<R>);

        impl<R: BufRead> $name<R> {
            /// Decompress what `inner` gives. Nothing is read until the first `read`.
            pub fn new(inner: R) -> Self {
                Self(Decoder::new(inner, $inflate, $gzip, $multi))
            }
        }

        impl<R> $name<R> {
            /// The underlying reader.
            pub fn get_ref(&self) -> &R {
                &self.0.inner
            }

            /// The underlying reader. Reading from it directly loses compressed data.
            pub fn get_mut(&mut self) -> &mut R {
                &mut self.0.inner
            }

            /// Give the underlying reader back.
            pub fn into_inner(self) -> R {
                self.0.inner
            }

            /// Compressed bytes consumed so far.
            pub fn total_in(&self) -> u64 {
                self.0.total_in
            }

            /// Decompressed bytes produced so far.
            pub fn total_out(&self) -> u64 {
                self.0.total_out
            }
        }

        impl<R: BufRead> Read for $name<R> {
            fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
                self.0.read(dst)
            }

            fn read_to_end(&mut self, out: &mut Vec<u8>) -> io::Result<usize> {
                self.0.read_to_end(out)
            }

            fn read_to_string(&mut self, out: &mut String) -> io::Result<usize> {
                self.0.read_to_string(out)
            }
        }

        impl<R: fmt::Debug> fmt::Debug for $name<R> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_struct(stringify!($name))
                    .field("inner", &self.0.inner)
                    .field("total_in", &self.0.total_in)
                    .field("total_out", &self.0.total_out)
                    .finish()
            }
        }
    };
}

decoder!(
    /// Decompresses a raw deflate stream, as found in ZIP entries.
    DeflateDecoder,
    Inflate::new(false, 15),
    false,
    false
);
decoder!(
    /// Decompresses a zlib stream and verifies its checksum.
    ZlibDecoder,
    Inflate::new(true, 15),
    false,
    false
);
decoder!(
    /// Decompresses the first member of a gzip file and verifies its checksum and length.
    ///
    /// Most gzip files have one member. Use [`MultiGzDecoder`] to read them all.
    GzDecoder,
    Inflate::new(true, 16 + 15),
    true,
    false
);
decoder!(
    /// Decompresses every member of a gzip file, as `gunzip` does, and verifies each one's
    /// checksum and length. Anything other than another member after a member is an error.
    MultiGzDecoder,
    Inflate::new(true, 16 + 15),
    true,
    true
);

impl<R: BufRead> DeflateDecoder<R> {
    /// Decompress with an [`Inflate`] that was set up by the caller.
    pub fn new_with_decompress(inner: R, inflate: Inflate) -> Self {
        Self(Decoder::new(inner, inflate, false, false))
    }
}

impl<R: BufRead> ZlibDecoder<R> {
    /// Decompress with an [`Inflate`] that was set up by the caller, for example one that does
    /// not validate the checksum.
    pub fn new_with_decompress(inner: R, inflate: Inflate) -> Self {
        Self(Decoder::new(inner, inflate, false, false))
    }
}
