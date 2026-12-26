//! Reader and writer types shaped like flate2's (house delta, rusty_zlib).
//!
//! Moving a caller off flate2 is meant to be a change of `use` lines: the type names, constructors,
//! `io::ErrorKind`s and, for the encoders, the compressed bytes match flate2 on its `zlib-rs`
//! backend. `bench/flate2-diff` checks that.
#![forbid(unsafe_code)]

pub mod bufread;
pub mod read;
pub mod write;

use std::io;

use crate::{Inflate, InflateError};

/// The size of flate2's internal buffers. The compressed bytes can depend on it.
const BUF_SIZE: usize = 32 * 1024;

fn truncated() -> io::Error {
    io::Error::new(io::ErrorKind::UnexpectedEof, "incomplete deflate stream")
}

fn corrupt(inflate: &Inflate, error: InflateError) -> io::Error {
    let detail = match error {
        InflateError::NeedDict { .. } => "a preset dictionary is needed",
        _ => inflate.error_message().unwrap_or(error.as_str()),
    };
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("corrupt deflate stream: {detail}"),
    )
}

/// Whether the last error was a checksum or length that does not match otherwise sound data.
fn trailer_mismatch(inflate: &Inflate) -> bool {
    matches!(
        inflate.error_message(),
        Some("incorrect data check" | "incorrect length check")
    )
}

/// Where a decoder is in its input.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Position {
    /// Inside a stream, or before the first one.
    InStream,
    /// After a gzip member, where another one may follow.
    BetweenMembers,
    /// After the last stream. Nothing more is read.
    Done,
}

fn after_stream_end(multi: bool) -> Position {
    if multi {
        Position::BetweenMembers
    } else {
        Position::Done
    }
}

#[cfg(test)]
mod tests;
