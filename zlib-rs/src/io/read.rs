//! Decoders that read from any [`Read`].
//!
//! They buffer their input, so they may take bytes from the reader that lie after the compressed
//! stream. Use [`bufread`](crate::bufread) when those bytes matter.
//!
//! ```
//! use rusty_zlib::{read::ZlibDecoder, write::ZlibEncoder, Compression};
//! use std::io::{Read, Write};
//!
//! let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
//! encoder.write_all(b"hello")?;
//! let compressed = encoder.finish()?;
//!
//! let mut text = String::new();
//! ZlibDecoder::new(&compressed[..]).read_to_string(&mut text)?;
//! assert_eq!(text, "hello");
//! # Ok::<(), std::io::Error>(())
//! ```
//!
//! To limit how much untrusted input may decompress to, use [`Read::take`].

use std::fmt;
use std::io::{self, BufReader, Read};

use super::{bufread, BUF_SIZE};
use crate::Inflate;

macro_rules! decoder {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        pub struct $name<R>(bufread::$name<BufReader<R>>);

        impl<R: Read> $name<R> {
            /// Decompress what `inner` gives. Nothing is read until the first `read`.
            pub fn new(inner: R) -> Self {
                Self(bufread::$name::new(BufReader::with_capacity(BUF_SIZE, inner)))
            }
        }

        impl<R> $name<R> {
            /// The underlying reader.
            pub fn get_ref(&self) -> &R {
                self.0.get_ref().get_ref()
            }

            /// The underlying reader. Reading from it directly loses compressed data.
            pub fn get_mut(&mut self) -> &mut R {
                self.0.get_mut().get_mut()
            }

            /// Give the underlying reader back. Input that was buffered is lost.
            pub fn into_inner(self) -> R {
                self.0.into_inner().into_inner()
            }

            /// Compressed bytes consumed so far, not counting input that is only buffered.
            pub fn total_in(&self) -> u64 {
                self.0.total_in()
            }

            /// Decompressed bytes produced so far.
            pub fn total_out(&self) -> u64 {
                self.0.total_out()
            }
        }

        impl<R: Read> Read for $name<R> {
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
                self.0.fmt(f)
            }
        }
    };
}

decoder!(
    /// Decompresses a raw deflate stream, as found in ZIP entries.
    DeflateDecoder
);
decoder!(
    /// Decompresses a zlib stream and verifies its checksum.
    ZlibDecoder
);
decoder!(
    /// Decompresses the first member of a gzip file and verifies its checksum and length.
    ///
    /// Most gzip files have one member. Use [`MultiGzDecoder`] to read them all.
    GzDecoder
);
decoder!(
    /// Decompresses every member of a gzip file, as `gunzip` does, and verifies each one's
    /// checksum and length. Anything other than another member after a member is an error.
    MultiGzDecoder
);

impl<R: Read> DeflateDecoder<R> {
    /// Decompress with an [`Inflate`] that was set up by the caller.
    pub fn new_with_decompress(inner: R, inflate: Inflate) -> Self {
        Self(bufread::DeflateDecoder::new_with_decompress(
            BufReader::with_capacity(BUF_SIZE, inner),
            inflate,
        ))
    }
}

impl<R: Read> ZlibDecoder<R> {
    /// Decompress with an [`Inflate`] that was set up by the caller, for example one that does
    /// not validate the checksum.
    pub fn new_with_decompress(inner: R, inflate: Inflate) -> Self {
        Self(bufread::ZlibDecoder::new_with_decompress(
            BufReader::with_capacity(BUF_SIZE, inner),
            inflate,
        ))
    }
}
