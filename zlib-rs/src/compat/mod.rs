//! Byte-identical compatibility modes with other deflate encoders (house delta, rusty_zlib).

#[cfg(feature = "fdeflate-compat")]
pub mod fdeflate;
