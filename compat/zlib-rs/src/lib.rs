//! House compat shim: `zlib-rs` 0.6.9 is `rusty_zlib`, re-exported whole.
//!
//! Exists only so that `[patch.crates-io] zlib-rs = { git = ..., tag = ... }` can swap
//! rusty_zlib in under crates that depend on `zlib-rs ^0.6` (flate2's `zlib-rs` backend).
//! It is never published.
#![no_std]
pub use rusty_zlib::*;
