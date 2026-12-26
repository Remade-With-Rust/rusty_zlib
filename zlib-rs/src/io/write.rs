//! Encoders and decoders that write their output to a [`Write`].
//!
//! Call `finish` when all data has been written: it completes the stream and reports errors.
//! Dropping one of these types also completes the stream, but any error is then lost.

use std::fmt;
use std::io::{self, Write};

use super::{after_stream_end, corrupt, truncated, Position, BUF_SIZE};
use crate::{Compression, Crc, Deflate, DeflateFlush, Inflate, InflateFlush, Status};

/// The writer, and output on its way to it.
struct Sink<W> {
    /// `None` once `finish` has given the writer back.
    inner: Option<W>,
    buf: Vec<u8>,
    /// How much of `buf` the writer has taken.
    written: usize,
}

impl<W: Write> Sink<W> {
    fn new(inner: W) -> Self {
        Self {
            inner: Some(inner),
            buf: Vec::with_capacity(BUF_SIZE),
            written: 0,
        }
    }

    /// Hand everything in `buf` to the writer. After an error, a retry continues where it stopped.
    fn drain(&mut self) -> io::Result<()> {
        let inner = self.inner.as_mut().expect(PRESENT);
        while self.written < self.buf.len() {
            match inner.write(&self.buf[self.written..]) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => self.written += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        self.buf.clear();
        self.written = 0;
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.drain()?;
        self.inner.as_mut().expect(PRESENT).flush()
    }
}

const PRESENT: &str = "the writer is only taken by `finish`, which consumes `self`";

#[derive(Copy, Clone, PartialEq, Eq)]
enum Phase {
    Open,
    /// The deflate stream is complete, a gzip trailer may still be missing.
    Deflated,
    Complete,
}

struct Encoder<W: Write> {
    sink: Sink<W>,
    deflate: Deflate,
    /// Present for gzip.
    crc: Option<Crc>,
    phase: Phase,
}

fn deflate_failed(error: crate::DeflateError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, error.as_str())
}

impl<W: Write> Encoder<W> {
    fn new(inner: W, deflate: Deflate) -> Self {
        Self {
            sink: Sink::new(inner),
            deflate,
            crc: None,
            phase: Phase::Open,
        }
    }

    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }
        if self.phase != Phase::Open {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the stream is already finished",
            ));
        }
        loop {
            self.sink.drain()?;
            let before = self.deflate.total_in();
            self.deflate
                .compress_vec(data, &mut self.sink.buf, DeflateFlush::NoFlush)
                .map_err(deflate_failed)?;
            let consumed = (self.deflate.total_in() - before) as usize;
            // Nothing consumed but output produced: there was no room. Drain and try again.
            if consumed != 0 || self.sink.buf.is_empty() {
                if let Some(crc) = &mut self.crc {
                    crc.update(&data[..consumed]);
                }
                return Ok(consumed);
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.phase == Phase::Open {
            loop {
                self.sink.drain()?;
                self.deflate
                    .compress_vec(&[], &mut self.sink.buf, DeflateFlush::SyncFlush)
                    .map_err(deflate_failed)?;
                // A full buffer can mean that the flush did not fit.
                if self.sink.buf.len() < self.sink.buf.capacity() {
                    break;
                }
            }
        }
        self.sink.flush()
    }

    fn try_finish(&mut self) -> io::Result<()> {
        while self.phase == Phase::Open {
            self.sink.drain()?;
            let status = self
                .deflate
                .compress_vec(&[], &mut self.sink.buf, DeflateFlush::Finish)
                .map_err(deflate_failed)?;
            if status == Status::StreamEnd {
                self.phase = Phase::Deflated;
            }
        }
        if self.phase == Phase::Deflated {
            self.sink.drain()?;
            if let Some(crc) = &self.crc {
                self.sink.buf.extend_from_slice(&crc.sum().to_le_bytes());
                self.sink.buf.extend_from_slice(&crc.amount().to_le_bytes());
            }
            self.phase = Phase::Complete;
        }
        self.sink.drain()
    }
}

impl<W: Write> Drop for Encoder<W> {
    fn drop(&mut self) {
        if self.sink.inner.is_some() {
            let _ = self.try_finish();
        }
    }
}

struct Decoder<W: Write> {
    sink: Sink<W>,
    inflate: Inflate,
    position: Position,
    multi: bool,
}

impl<W: Write> Decoder<W> {
    fn new(inner: W, inflate: Inflate, multi: bool) -> Self {
        Self {
            sink: Sink::new(inner),
            inflate,
            position: Position::InStream,
            multi,
        }
    }

    /// One step of decompression. Returns the number of bytes consumed.
    fn step(&mut self, data: &[u8], flush: InflateFlush) -> io::Result<usize> {
        self.sink.drain()?;
        let before = self.inflate.total_in();
        let result = self.inflate.decompress_vec(data, &mut self.sink.buf, flush);
        match result {
            Ok(Status::StreamEnd) => self.position = after_stream_end(self.multi),
            Ok(_) => {}
            Err(error) => return Err(corrupt(&self.inflate, error)),
        }
        Ok((self.inflate.total_in() - before) as usize)
    }

    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }
        if self.position == Position::BetweenMembers {
            self.inflate.reset_keep_config();
            self.position = Position::InStream;
        }
        while self.position == Position::InStream {
            let consumed = self.step(data, InflateFlush::NoFlush)?;
            if consumed != 0 || self.sink.buf.is_empty() {
                return Ok(consumed);
            }
        }
        // The stream has ended, so nothing after it is taken.
        Ok(0)
    }

    /// Write out everything that the input so far decompresses to.
    fn decode_pending(&mut self, flush: InflateFlush) -> io::Result<()> {
        while self.position == Position::InStream {
            self.step(&[], flush)?;
            if self.sink.buf.is_empty() {
                break;
            }
        }
        self.sink.drain()
    }

    fn flush(&mut self) -> io::Result<()> {
        self.decode_pending(InflateFlush::SyncFlush)?;
        self.sink.flush()
    }

    fn try_finish(&mut self) -> io::Result<()> {
        self.decode_pending(InflateFlush::Finish)?;
        if self.position == Position::InStream {
            return Err(truncated());
        }
        Ok(())
    }
}

impl<W: Write> Drop for Decoder<W> {
    fn drop(&mut self) {
        if self.sink.inner.is_some() {
            let _ = self.try_finish();
        }
    }
}

macro_rules! writer {
    ($(#[$doc:meta])* $name:ident, $core:ident, $finish:literal) => {
        $(#[$doc])*
        pub struct $name<W: Write>($core<W>);

        impl<W: Write> $name<W> {
            /// The underlying writer. It may not have received all output yet.
            pub fn get_ref(&self) -> &W {
                self.0.sink.inner.as_ref().expect(PRESENT)
            }

            /// The underlying writer. Writing to it directly can corrupt the output.
            pub fn get_mut(&mut self) -> &mut W {
                self.0.sink.inner.as_mut().expect(PRESENT)
            }

            #[doc = $finish]
            ///
            /// It is safe to call this again after an error; it continues where it stopped.
            pub fn try_finish(&mut self) -> io::Result<()> {
                self.0.try_finish()
            }

            #[doc = $finish]
            /// Then gives the writer back.
            pub fn finish(mut self) -> io::Result<W> {
                self.0.try_finish()?;
                Ok(self.0.sink.inner.take().expect(PRESENT))
            }
        }

        impl<W: Write> Write for $name<W> {
            fn write(&mut self, data: &[u8]) -> io::Result<usize> {
                self.0.write(data)
            }

            fn flush(&mut self) -> io::Result<()> {
                self.0.flush()
            }
        }

        impl<W: Write + fmt::Debug> fmt::Debug for $name<W> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_struct(stringify!($name))
                    .field("inner", self.get_ref())
                    .finish_non_exhaustive()
            }
        }
    };
}

macro_rules! encoder {
    ($(#[$doc:meta])* $name:ident) => {
        writer!($(#[$doc])* $name, Encoder, "Compresses what is left and completes the stream.");

        impl<W: Write> $name<W> {
            /// Uncompressed bytes taken so far.
            pub fn total_in(&self) -> u64 {
                self.0.deflate.total_in()
            }

            /// Bytes of deflate output so far, without any gzip header and trailer. The writer may
            /// not have received them all yet.
            pub fn total_out(&self) -> u64 {
                self.0.deflate.total_out()
            }
        }
    };
}

macro_rules! decoder {
    ($(#[$doc:meta])* $name:ident, $inflate:expr, $multi:expr) => {
        writer!(
            $(#[$doc])* $name, Decoder,
            "Writes out what is left, and fails with `UnexpectedEof` if the input was incomplete."
        );

        impl<W: Write> $name<W> {
            /// Write the decompressed form of what is written to this decoder to `inner`.
            pub fn new(inner: W) -> Self {
                Self(Decoder::new(inner, $inflate, $multi))
            }
        }
    };
}

encoder!(
    /// Compresses to a raw deflate stream, as used in ZIP entries.
    DeflateEncoder
);
encoder!(
    /// Compresses to a zlib stream.
    ZlibEncoder
);
encoder!(
    /// Compresses to a gzip file with one member, no file name and no modification time.
    GzEncoder
);
decoder!(
    /// Decompresses a raw deflate stream. Input after its end is not taken: `write` returns 0.
    DeflateDecoder,
    Inflate::new(false, 15),
    false
);
decoder!(
    /// Decompresses a zlib stream. Input after its end is not taken: `write` returns 0.
    ZlibDecoder,
    Inflate::new(true, 15),
    false
);
decoder!(
    /// Decompresses the first member of a gzip file. Input after its end is not taken: `write`
    /// returns 0.
    GzDecoder,
    Inflate::new(true, 16 + 15),
    false
);
decoder!(
    /// Decompresses every member of a gzip file.
    MultiGzDecoder,
    Inflate::new(true, 16 + 15),
    true
);

impl<W: Write> DeflateEncoder<W> {
    /// Write the compressed form of what is written to this encoder to `inner`.
    pub fn new(inner: W, level: Compression) -> Self {
        Self::new_with_compress(inner, Deflate::new(level.level() as i32, false, 15))
    }

    /// Compress with a [`Deflate`] that was set up by the caller, for example one with another
    /// strategy or level table.
    pub fn new_with_compress(inner: W, deflate: Deflate) -> Self {
        Self(Encoder::new(inner, deflate))
    }
}

impl<W: Write> ZlibEncoder<W> {
    /// Write the compressed form of what is written to this encoder to `inner`.
    pub fn new(inner: W, level: Compression) -> Self {
        Self::new_with_compress(inner, Deflate::new(level.level() as i32, true, 15))
    }

    /// Compress with a [`Deflate`] that was set up by the caller, for example one with another
    /// strategy or level table.
    pub fn new_with_compress(inner: W, deflate: Deflate) -> Self {
        Self(Encoder::new(inner, deflate))
    }
}

impl<W: Write> GzEncoder<W> {
    /// Write the compressed form of what is written to this encoder to `inner`.
    pub fn new(inner: W, level: Compression) -> Self {
        let extra_flags = match level.level() {
            9 => 2,     // smallest
            0 | 1 => 4, // fastest
            _ => 0,
        };
        let mut encoder = Encoder::new(inner, Deflate::new(level.level() as i32, false, 15));
        encoder.crc = Some(Crc::new());
        // Magic, method 8 (deflate), no flags, no modification time, unknown operating system.
        let header = [0x1f, 0x8b, 8, 0, 0, 0, 0, 0, extra_flags, 255];
        encoder.sink.buf.extend_from_slice(&header);
        Self(encoder)
    }
}
