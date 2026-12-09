//! Output-compatible alternative encoders.
//!
//! Each submodule reproduces another library's compressed output byte for byte, for consumers
//! whose output is pinned to that library. Each sits behind its own cargo feature.

#[cfg(feature = "miniz-compat")]
pub mod miniz;

#[cfg(feature = "madler-compat")]
pub mod madler;

#[cfg(feature = "fdeflate-compat")]
pub mod fdeflate;
