use core::{ffi::c_uint, mem::MaybeUninit};

use crate::deflate::DeflateConfig;
use crate::inflate::InflateConfig;
use crate::ReturnCode;
pub use crate::{DeflateFlush, InflateFlush};

/// Possible status results of compressing some data or successfully
/// decompressing a block of data.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Status {
    /// Indicates success.
    ///
    /// Means that more input may be needed but isn't available
    /// and/or there's more output to be written but the output buffer is full.
    Ok,

    /// Indicates that forward progress is not possible due to input or output
    /// buffers being empty.
    ///
    /// For compression it means the input buffer needs some more data or the
    /// output buffer needs to be freed up before trying again.
    ///
    /// For decompression this means that more input is needed to continue or
    /// the output buffer isn't large enough to contain the result. The function
    /// can be called again after fixing both.
    BufError,

    /// Indicates that all input has been consumed and all output bytes have
    /// been written. Decompression/compression should not be called again.
    ///
    /// For decompression with zlib streams the adler-32 of the decompressed
    /// data has also been verified.
    StreamEnd,
}

/// Errors that can occur when decompressing.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
#[repr(i32)]
pub enum InflateError {
    /// Decompressing this input requires a dictionary.
    NeedDict { dict_id: u32 } = 2,
    /// The [`Inflate`] is in an inconsistent state, most likely
    /// due to an invalid configuration parameter.
    StreamError = -2,
    /// The input is not a valid deflate stream.
    DataError = -3,
    /// A memory allocation failed.
    MemError = -4,
}

impl From<InflateError> for ReturnCode {
    fn from(value: InflateError) -> Self {
        match value {
            InflateError::NeedDict { .. } => ReturnCode::NeedDict,
            InflateError::StreamError => ReturnCode::StreamError,
            InflateError::DataError => ReturnCode::DataError,
            InflateError::MemError => ReturnCode::MemError,
        }
    }
}

impl InflateError {
    pub fn as_str(self) -> &'static str {
        ReturnCode::from(self).error_message_str()
    }
}

/// The state that is used to decompress an input.
pub struct Inflate {
    // A `z_stream` rather than an `InflateStream`, because the latter holds a `&mut State`. That
    // reference is protected while an `Inflate` is passed by value, which makes the deallocation
    // in `inflate::end` undefined behavior. A raw pointer is not retagged, so no protector exists.
    inner: crate::c_api::z_stream,
    total_in: u64,
    total_out: u64,
    /// The window lacks output of `decompress_vec_after`.
    window_behind: bool,
}

// SAFETY: `Inflate` exclusively owns its state and uses a thread-safe default allocator.
// Input/output buffers are only accessed during calls borrowing them.
unsafe impl Send for Inflate {}
// SAFETY: Shared access only reads counters and a static error message. Mutating or freeing
// the state requires exclusive access through `&mut self`.
unsafe impl Sync for Inflate {}

impl Inflate {
    fn stream(&mut self) -> &mut crate::inflate::InflateStream<'static> {
        // SAFETY: `Inflate::new` initialized `self.inner` with `inflate::init`.
        unsafe { crate::inflate::InflateStream::from_stream_mut(&mut self.inner) }.unwrap()
    }

    /// The amount of bytes consumed from the input so far.
    pub fn total_in(&self) -> u64 {
        self.total_in
    }

    /// The amount of decompressed bytes that have been written to the output thus far.
    pub fn total_out(&self) -> u64 {
        self.total_out
    }

    /// The error message if the previous operation failed.
    pub fn error_message(&self) -> Option<&'static str> {
        if self.inner.msg.is_null() {
            None
        } else {
            unsafe { core::ffi::CStr::from_ptr(self.inner.msg).to_str() }.ok()
        }
    }

    /// Create a new instance. This function allocates, and so it is recommended to re-use this
    /// state when possible, using [`Inflate::reset`] as needed.
    ///
    /// This function will:
    ///
    /// - decode a raw deflate stream when `expect_header = false` and `window_bits` is in the
    ///   range `8..=15`
    /// - decode a zlib header followed by a deflate stream when `expect_header = true` and
    ///   `window_bits` is in the range `8..=15`
    /// - decode a gzip header followed by a deflate stream when `expect_header = true` and
    ///   `window_bits` is in the range `16 + 8..=16 + 15`
    /// - decode either a zlib or a gzip header, followed by a deflate stream when
    ///   `expect_header = true` and `window_bits` is in the range `32 + 8..=32 + 15`
    ///
    /// `window_bits` can also be 0 to request that inflate use the window size in the
    /// zlib header of the compressed stream when using zlib.
    ///
    /// Note that when deflating a value of `window_bits = 8` is silently converted to
    /// `window_bits = 9` in most zlib implementations, and hence should be inflated using
    /// `window_bits = 9`.
    ///
    /// # Panics
    ///
    /// This function may panic when the `window_bits` and `expect_header` have values not listed above.
    pub fn new(expect_header: bool, window_bits: u8) -> Self {
        let config = InflateConfig {
            window_bits: if expect_header {
                i32::from(window_bits)
            } else {
                -i32::from(window_bits)
            },
        };

        let mut inner = crate::c_api::z_stream::default();
        let ret = crate::inflate::init(&mut inner, config);
        assert_eq!(ret, ReturnCode::Ok);

        Self {
            inner,
            total_in: 0,
            total_out: 0,
            window_behind: false,
        }
    }

    /// Reset the state to allow handling a new stream.
    pub fn reset(&mut self, zlib_header: bool) {
        let mut config = InflateConfig::default();

        if !zlib_header {
            config.window_bits = -config.window_bits;
        }

        self.total_in = 0;
        self.total_out = 0;
        self.window_behind = false;

        crate::inflate::reset_with_config(self.stream(), config);
    }

    /// Get ready for another stream of the same format, for the next member of a gzip file.
    /// [`Inflate::reset`] can only choose between zlib and raw deflate.
    #[cfg(feature = "std")]
    pub(crate) fn reset_keep_config(&mut self) {
        self.total_in = 0;
        self.total_out = 0;
        self.window_behind = false;

        crate::inflate::reset(self.stream());
    }

    /// Decompress `input` and write all decompressed bytes into `output`,
    /// with `flush` defining some details about this.
    pub fn decompress(
        &mut self,
        input: &[u8],
        output: &mut [u8],
        flush: InflateFlush,
    ) -> Result<Status, InflateError> {
        self.decompress_uninit(
            input,
            unsafe { &mut *(output as *mut _ as *mut [MaybeUninit<u8>]) },
            flush,
        )
    }

    /// Decompress `input` and write all decompressed bytes into a potentially uninitialized `output`,
    /// with `flush` defining some details about this.
    pub fn decompress_uninit(
        &mut self,
        input: &[u8],
        output: &mut [MaybeUninit<u8>],
        flush: InflateFlush,
    ) -> Result<Status, InflateError> {
        if self.window_behind {
            // Only after a panic between `decompress_vec_after` and `extend_window`.
            return Err(InflateError::StreamError);
        }

        // SAFETY: the pointer and length are those of a slice.
        unsafe { self.run(input, output.as_mut_ptr().cast(), output.len(), None, flush) }
    }

    /// # Safety
    ///
    /// `room` bytes at `next_out` must be writable. With a `history`, that many bytes before
    /// `next_out` must be initialized and part of the same allocation, with a pointer that may
    /// access both.
    unsafe fn run(
        &mut self,
        input: &[u8],
        next_out: *mut u8,
        room: usize,
        history: Option<usize>,
        flush: InflateFlush,
    ) -> Result<Status, InflateError> {
        // Limit the length of the input and output to the maximum value of a c_uint. For larger
        // inputs, this will either complete or signal that more input and output is needed. The
        // caller should be able to handle this regardless.
        self.inner.avail_in = Ord::min(input.len(), c_uint::MAX as usize) as c_uint;
        self.inner.avail_out = Ord::min(room, c_uint::MAX as usize) as c_uint;

        // This cast_mut is unfortunate, that is just how the types are.
        self.inner.next_in = input.as_ptr().cast_mut();
        self.inner.next_out = next_out;

        let start_in = self.inner.next_in;
        let start_out = self.inner.next_out;

        let stream = self.stream();
        // SAFETY: the inflate state was properly initialized; the caller vouches for the output.
        let ret = unsafe {
            match history {
                None => crate::inflate::inflate(stream, flush),
                Some(history) => crate::inflate::inflate_after(stream, flush, history),
            }
        };

        self.total_in += (self.inner.next_in as usize - start_in as usize) as u64;
        self.total_out += (self.inner.next_out as usize - start_out as usize) as u64;

        match ret {
            ReturnCode::Ok => Ok(Status::Ok),
            ReturnCode::StreamEnd => Ok(Status::StreamEnd),
            ReturnCode::NeedDict => Err(InflateError::NeedDict {
                dict_id: self.inner.adler as u32,
            }),
            ReturnCode::ErrNo => unreachable!("the rust API does not use files"),
            ReturnCode::StreamError => Err(InflateError::StreamError),
            ReturnCode::DataError => Err(InflateError::DataError),
            ReturnCode::MemError => Err(InflateError::MemError),
            ReturnCode::BufError => Ok(Status::BufError),
            ReturnCode::VersionError => unreachable!("the rust API does not use the version"),
        }
    }

    /// Decompress `input`, appending the output to `output` (house delta, rusty_zlib).
    ///
    /// Writes into the vector's spare capacity, `output.capacity() - output.len()` bytes, and
    /// extends its length by the number of bytes produced. It never reallocates; reserve
    /// capacity first. The semantics match flate2's `Decompress::decompress_vec`. The
    /// uninitialised-memory handling stays inside this crate, so callers that forbid `unsafe` get
    /// it without zero-filling the buffer first.
    #[cfg(any(feature = "rust-allocator", feature = "c-allocator"))]
    pub fn decompress_vec(
        &mut self,
        input: &[u8],
        output: &mut alloc::vec::Vec<u8>,
        flush: InflateFlush,
    ) -> Result<Status, InflateError> {
        let len = output.len();
        let before = self.total_out;
        let result = self.decompress_uninit(input, output.spare_capacity_mut(), flush);
        let written = (self.total_out - before) as usize;
        // SAFETY: inflate initialised exactly the first `written` bytes of the spare capacity
        // (`total_out` advanced by the bytes it wrote through `next_out`), and `written` is at
        // most the spare capacity it was given. This holds on error too: those bytes were written.
        unsafe { output.set_len(len + written) };
        result
    }

    /// [`Inflate::decompress_vec`] for output that stays in `output`: matches read it there, which
    /// saves copying it to the window at the end of every call. It also stops when `output` is
    /// `max_len` bytes long.
    ///
    /// `output[start..]` must be all that this stream produced since the window was last up to
    /// date, or the result is wrong. Pass it to [`Inflate::extend_window`] before any other method
    /// decompresses more of this stream.
    #[cfg(any(feature = "rust-allocator", feature = "c-allocator"))]
    pub(crate) fn decompress_vec_after(
        &mut self,
        input: &[u8],
        output: &mut alloc::vec::Vec<u8>,
        start: usize,
        max_len: usize,
        flush: InflateFlush,
    ) -> Result<Status, InflateError> {
        let len = output.len();
        let before = self.total_out;
        let room = Ord::min(output.capacity(), max_len).saturating_sub(len);
        let history = len.checked_sub(start).expect("start is in the output");
        if self.window_behind && history == 0 {
            return Err(InflateError::StreamError); // see `decompress_uninit`
        }
        // SAFETY: `len` is at most the capacity, so the pointer is in bounds; it comes from the
        // whole vector. After it are `capacity - len >= room` writable bytes, and before it `len
        // >= history` initialized ones.
        let result = unsafe {
            let next_out = output.as_mut_ptr().add(len);
            self.run(input, next_out, room, Some(history), flush)
        };
        let written = (self.total_out - before) as usize;
        self.window_behind |= written != 0;
        // SAFETY: as in `decompress_vec`.
        unsafe { output.set_len(len + written) };
        result
    }

    /// Whether the window holds as much as a distance can reach. If not, a match can refer to output
    /// that has left the window. [`Inflate::decompress`] rejects that, as zlib does, unless the
    /// output is from the same call; [`Inflate::decompress_vec_after`] accepts it.
    #[cfg(feature = "std")]
    pub(crate) fn has_full_window(&mut self) -> bool {
        crate::inflate::window_size(self.stream()) == 1 << crate::MAX_WBITS
    }

    /// Give the window what [`Inflate::decompress_vec_after`] produced.
    #[cfg(any(feature = "rust-allocator", feature = "c-allocator"))]
    pub(crate) fn extend_window(&mut self, output: &[u8]) {
        // Nothing to give does not repair a window that is behind.
        if !output.is_empty() {
            crate::inflate::extend_window(self.stream(), output);
            self.window_behind = false;
        }
    }

    /// Turn checksum validation (Adler-32 for zlib, CRC-32 for gzip) on or off for this stream
    /// (house delta, rusty_zlib). On by default. Turning it off matches libpng's and fdeflate's
    /// `ignore_adler32`. Header and data errors are still reported.
    pub fn set_validate_checksum(&mut self, validate: bool) {
        let _ = crate::inflate::validate(self.stream(), validate);
    }

    pub fn set_dictionary(&mut self, dictionary: &[u8]) -> Result<u32, InflateError> {
        match crate::inflate::set_dictionary(self.stream(), dictionary) {
            ReturnCode::Ok => Ok(self.inner.adler as u32),
            ReturnCode::StreamError => Err(InflateError::StreamError),
            ReturnCode::DataError => Err(InflateError::DataError),
            other => unreachable!("set_dictionary does not return {other:?}"),
        }
    }
}

impl Drop for Inflate {
    fn drop(&mut self) {
        let _ = crate::inflate::end(self.stream());
    }
}

/// Errors that can occur when compressing.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum DeflateError {
    /// The [`Deflate`] is in an inconsistent state, most likely
    /// due to an invalid configuration parameter.
    StreamError = -2,
    /// The input is not a valid deflate stream.
    DataError = -3,
    /// A memory allocation failed.
    MemError = -4,
}

impl From<DeflateError> for ReturnCode {
    fn from(value: DeflateError) -> Self {
        match value {
            DeflateError::StreamError => ReturnCode::StreamError,
            DeflateError::DataError => ReturnCode::DataError,
            DeflateError::MemError => ReturnCode::MemError,
        }
    }
}

impl DeflateError {
    pub fn as_str(self) -> &'static str {
        ReturnCode::from(self).error_message_str()
    }
}

impl From<ReturnCode> for Result<Status, DeflateError> {
    fn from(value: ReturnCode) -> Self {
        match value {
            ReturnCode::Ok => Ok(Status::Ok),
            ReturnCode::StreamEnd => Ok(Status::StreamEnd),
            ReturnCode::NeedDict => unreachable!("compression does not use dictionary"),
            ReturnCode::ErrNo => unreachable!("the rust API does not use files"),
            ReturnCode::StreamError => Err(DeflateError::StreamError),
            ReturnCode::DataError => Err(DeflateError::DataError),
            ReturnCode::MemError => Err(DeflateError::MemError),
            ReturnCode::BufError => Ok(Status::BufError),
            ReturnCode::VersionError => unreachable!("the rust API does not use the version"),
        }
    }
}

/// The state that is used to compress an input.
pub struct Deflate {
    // See the note on `Inflate::inner`.
    inner: crate::c_api::z_stream,
    total_in: u64,
    total_out: u64,
}

// SAFETY: `Deflate` exclusively owns its state and uses a thread-safe default allocator.
// Input/output buffers are only accessed during calls borrowing them.
unsafe impl Send for Deflate {}
// SAFETY: Shared access only reads counters and a static error message. Mutating or freeing
// the state requires exclusive access through `&mut self`.
unsafe impl Sync for Deflate {}

impl Deflate {
    fn stream(&mut self) -> &mut crate::deflate::DeflateStream<'static> {
        // SAFETY: `Deflate::new` initialized `self.inner` with `deflate::init`.
        unsafe { crate::deflate::DeflateStream::from_stream_mut(&mut self.inner) }.unwrap()
    }

    /// The number of bytes that were read from the input.
    pub fn total_in(&self) -> u64 {
        self.total_in
    }

    /// The number of compressed bytes that were written to the output.
    pub fn total_out(&self) -> u64 {
        self.total_out
    }

    /// The error message if the previous operation failed.
    pub fn error_message(&self) -> Option<&'static str> {
        if self.inner.msg.is_null() {
            None
        } else {
            unsafe { core::ffi::CStr::from_ptr(self.inner.msg).to_str() }.ok()
        }
    }

    /// Create a new instance - this allocates so should be done with care.
    ///
    /// The `window_bits` must be in the range `8..=15`, with `15` being most common.
    pub fn new(level: i32, zlib_header: bool, window_bits: u8) -> Self {
        let config = DeflateConfig {
            window_bits: if zlib_header {
                i32::from(window_bits)
            } else {
                -i32::from(window_bits)
            },
            level,
            ..DeflateConfig::default()
        };

        Self::new_with_config(config)
    }

    /// Create a new instance with the provided [`DeflateConfig`].
    ///
    /// In most cases it is recommended to use the standard [`Deflate::new`] constructor unless
    /// tweaking `mem_level` or `strategy` is desired.
    ///
    /// This allocates, so should be done with care.
    pub fn new_with_config(config: DeflateConfig) -> Self {
        let mut inner = crate::c_api::z_stream::default();
        let ret = crate::deflate::init(&mut inner, config);
        assert_eq!(ret, ReturnCode::Ok);

        Self {
            inner,
            total_in: 0,
            total_out: 0,
        }
    }

    /// Prepare the instance for a new stream.
    pub fn reset(&mut self) {
        self.total_in = 0;
        self.total_out = 0;

        crate::deflate::reset(self.stream());
    }

    /// Compress `input` and write compressed bytes to `output`,
    /// with `flush` controlling additional characteristics.
    pub fn compress(
        &mut self,
        input: &[u8],
        output: &mut [u8],
        flush: DeflateFlush,
    ) -> Result<Status, DeflateError> {
        self.compress_uninit(
            input,
            unsafe { &mut *(output as *mut _ as *mut [MaybeUninit<u8>]) },
            flush,
        )
    }

    /// Compress `input` and write compressed bytes to a potentially uninitialized `output`,
    /// with `flush` controlling additional characteristics.
    pub fn compress_uninit(
        &mut self,
        input: &[u8],
        output: &mut [MaybeUninit<u8>],
        flush: DeflateFlush,
    ) -> Result<Status, DeflateError> {
        // Limit the length of the input and output to the maximum value of a c_uint. For larger
        // inputs, this will either complete or signal that more input and output is needed. The
        // caller should be able to handle this regardless.
        self.inner.avail_in = Ord::min(input.len(), c_uint::MAX as usize) as c_uint;
        self.inner.avail_out = Ord::min(output.len(), c_uint::MAX as usize) as c_uint;

        // This cast_mut is unfortunate, that is just how the types are.
        self.inner.next_in = input.as_ptr().cast_mut();
        self.inner.next_out = output.as_mut_ptr().cast();

        let start_in = self.inner.next_in;
        let start_out = self.inner.next_out;

        let ret = crate::deflate::deflate(self.stream(), flush).into();

        self.total_in += (self.inner.next_in as usize - start_in as usize) as u64;
        self.total_out += (self.inner.next_out as usize - start_out as usize) as u64;

        // Clear these pointers so there can be no use after free.
        self.inner.next_in = core::ptr::null_mut();
        self.inner.next_out = core::ptr::null_mut();

        self.inner.avail_in = 0;
        self.inner.avail_out = 0;

        ret
    }

    /// Choose this stream's level table (house delta, rusty_zlib). Must be called before any
    /// input has been compressed: returns `Err(DeflateError::StreamError)` and changes nothing
    /// afterwards. [`LevelTable::Dense`](crate::LevelTable) gives smaller output; see its docs.
    pub fn set_level_table(&mut self, table: crate::LevelTable) -> Result<(), DeflateError> {
        if crate::deflate::set_level_table(self.stream(), table) {
            Ok(())
        } else {
            Err(DeflateError::StreamError)
        }
    }

    /// Compress `input`, appending the output to `output` (house delta, rusty_zlib).
    ///
    /// Writes into the vector's spare capacity and extends its length by the bytes produced. It
    /// never reallocates. The semantics match flate2's `Compress::compress_vec`.
    ///
    /// **Reproducible bytes:** as in zlib-ng, the compressed bytes can depend on how much output
    /// space each call gets, not only on the input and the flush sequence. The output stays valid
    /// either way. To reproduce another writer's bytes exactly (content hashes, golden files),
    /// use its call pattern too. flate2's `write::ZlibEncoder` gives each call a 32 KiB buffer
    /// and drains it between calls; one `Finish` call into a `compress_bound`-sized buffer can
    /// differ on large inputs.
    #[cfg(any(feature = "rust-allocator", feature = "c-allocator"))]
    pub fn compress_vec(
        &mut self,
        input: &[u8],
        output: &mut alloc::vec::Vec<u8>,
        flush: DeflateFlush,
    ) -> Result<Status, DeflateError> {
        let len = output.len();
        let before = self.total_out;
        let result = self.compress_uninit(input, output.spare_capacity_mut(), flush);
        let written = (self.total_out - before) as usize;
        // SAFETY: deflate initialised exactly the first `written` bytes of the spare capacity.
        unsafe { output.set_len(len + written) };
        result
    }

    /// Specifies the compression dictionary to use.
    ///
    /// Returns the Adler-32 checksum of the dictionary.
    pub fn set_dictionary(&mut self, dictionary: &[u8]) -> Result<u32, DeflateError> {
        match crate::deflate::set_dictionary(self.stream(), dictionary) {
            ReturnCode::Ok => Ok(self.inner.adler as u32),
            ReturnCode::StreamError => Err(DeflateError::StreamError),
            other => unreachable!("set_dictionary does not return {other:?}"),
        }
    }

    /// Dynamically updates the compression level.
    ///
    /// This can be used to switch between compression levels for different
    /// kinds of data, or it can be used in conjunction with a call to [`Deflate::reset`]
    /// to reuse the compressor.
    ///
    /// This may return an error if there wasn't enough output space to complete
    /// the compression of the available input data before changing the
    /// compression level. Flushing the stream before calling this method
    /// ensures that the function will succeed on the first call.
    pub fn set_level(&mut self, level: i32) -> Result<Status, DeflateError> {
        // Clear the input pointer so there can be no use after free. Keep a
        // non-null empty output buffer: `deflate` (called by `params` to flush
        // remaining output with the previous compression level) rejects a null
        // `next_out` with StreamError before it can report BufError for
        // `avail_out == 0`, which is what C callers pass when changing levels
        // after a flush.
        self.inner.next_in = core::ptr::null_mut();
        // FIXME: Use core::ptr::dangling_mut() once MSRV is raised beyond 1.84
        self.inner.next_out = core::ptr::NonNull::dangling().as_ptr();

        self.inner.avail_in = 0;
        self.inner.avail_out = 0;

        let rc = crate::deflate::params(self.stream(), level, Default::default());

        // Actually clear the output pointer as well, so that any attempt to
        // use it will fail with an error
        self.inner.next_out = core::ptr::null_mut();

        match rc {
            ReturnCode::Ok => Ok(Status::Ok),
            ReturnCode::StreamError => Err(DeflateError::StreamError),
            ReturnCode::BufError => Ok(Status::BufError),
            other => unreachable!("set_level does not return {other:?}"),
        }
    }
}

impl Drop for Deflate {
    fn drop(&mut self) {
        let _ = crate::deflate::end(self.stream());
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::Strategy;

    #[test]
    fn send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}

        assert_send_sync::<Inflate>();
        assert_send_sync::<Deflate>();
    }

    #[test]
    #[cfg_attr(miri, ignore = "too slow")]
    fn vec_append_round_trip_in_small_steps() {
        // Data large enough for several blocks, fed through 7-byte capacity steps so every
        // resume path is used; the Vec APIs must append and never touch existing bytes.
        let data: Vec<u8> = (0..200_000u32)
            .map(|i| (i * 7 % 251) as u8 ^ (i >> 9) as u8)
            .collect();
        let mut d = Deflate::new(6, true, 15);
        let mut z = b"prefix".to_vec();
        let mut consumed = 0;
        loop {
            z.reserve(7);
            let before = d.total_in() as usize;
            let st = d
                .compress_vec(&data[consumed..], &mut z, DeflateFlush::Finish)
                .unwrap();
            consumed += d.total_in() as usize - before;
            if st == Status::StreamEnd {
                break;
            }
        }
        assert_eq!(&z[..6], b"prefix");
        assert_eq!(z.len() - 6, d.total_out() as usize);
        // The same 7-byte stepping through the slice API must give the same bytes.
        let mut d2 = Deflate::new(6, true, 15);
        let mut via_slice = Vec::new();
        let mut consumed = 0;
        loop {
            let mut step = [0u8; 7];
            let (bi, bo) = (d2.total_in() as usize, d2.total_out() as usize);
            let st = d2
                .compress(&data[consumed..], &mut step, DeflateFlush::Finish)
                .unwrap();
            consumed += d2.total_in() as usize - bi;
            via_slice.extend_from_slice(&step[..d2.total_out() as usize - bo]);
            if st == Status::StreamEnd {
                break;
            }
        }
        assert!(z[6..] == via_slice[..], "same bytes as the slice API");

        let mut inf = Inflate::new(true, 15);
        let mut out = b"keep".to_vec();
        let mut used = 6;
        loop {
            out.reserve(7);
            let before = inf.total_in() as usize;
            let st = inf
                .decompress_vec(&z[used..], &mut out, InflateFlush::NoFlush)
                .unwrap();
            used += inf.total_in() as usize - before;
            if st == Status::StreamEnd {
                break;
            }
        }
        assert_eq!(&out[..4], b"keep");
        assert!(out[4..] == data[..]);
    }

    #[test]
    fn vec_append_with_no_spare_capacity_writes_nothing() {
        let z = compress(INPUT);
        let mut inf = Inflate::new(true, 15);
        let mut out = Vec::new();
        out.shrink_to_fit();
        let st = inf
            .decompress_vec(&z, &mut out, InflateFlush::NoFlush)
            .unwrap();
        assert!(out.is_empty());
        assert_ne!(st, Status::StreamEnd);
    }

    #[test]
    fn checksum_validation_can_be_turned_off() {
        let mut z = compress(INPUT);
        let last = z.len() - 1;
        z[last] ^= 0xff; // corrupt the Adler-32 trailer
        let mut out = Vec::with_capacity(256);
        assert!(Inflate::new(true, 15)
            .decompress_vec(&z, &mut out, InflateFlush::Finish)
            .is_err());
        let mut inf = Inflate::new(true, 15);
        inf.set_validate_checksum(false);
        out.clear();
        assert_eq!(
            inf.decompress_vec(&z, &mut out, InflateFlush::Finish)
                .unwrap(),
            Status::StreamEnd
        );
        assert_eq!(out, INPUT);
    }

    /// Text-like and binary-like bytes, so both hash variants see their hard cases.
    fn mixed_data(n: usize) -> Vec<u8> {
        let words: [&[u8]; 8] = [
            b"the ",
            b"quick ",
            b"brown ",
            b"fox ",
            b"jumps ",
            b"over ",
            b"a ",
            b"lazy dog. ",
        ];
        let mut v = Vec::with_capacity(n);
        let mut x = 0x9E3779B97F4A7C15u64;
        while v.len() < n {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            if (x >> 60) < 11 {
                v.extend_from_slice(words[(x % 8) as usize]);
            } else {
                for _ in 0..(x % 40) {
                    v.push((x >> 8) as u8 ^ v.len() as u8);
                }
            }
        }
        v.truncate(n);
        v
    }

    fn inflate_all(z: &[u8], wbits: i32, expect: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(expect + 1);
        let mut inf = if wbits < 0 {
            Inflate::new(false, (-wbits) as u8)
        } else {
            Inflate::new(true, wbits as u8)
        };
        let st = inf
            .decompress_vec(z, &mut out, InflateFlush::Finish)
            .unwrap();
        assert_eq!(st, Status::StreamEnd);
        out
    }

    #[test]
    #[cfg_attr(miri, ignore = "too slow")]
    fn dense_round_trips_every_level_strategy_and_flush() {
        let data = mixed_data(150_000);
        let strategies = [
            Strategy::Default,
            Strategy::Filtered,
            Strategy::HuffmanOnly,
            Strategy::Rle,
            Strategy::Fixed,
        ];
        let mut x = 12345u64;
        for level in 0..=9 {
            for &strategy in &strategies {
                for wbits in [15, -15, 9] {
                    let cfg = DeflateConfig {
                        level,
                        window_bits: wbits,
                        strategy,
                        ..DeflateConfig::default()
                    };
                    let mut d = Deflate::new_with_config(cfg);
                    d.set_level_table(crate::LevelTable::Dense).unwrap();
                    let mut z = Vec::new();
                    let mut pos = 0;
                    while pos < data.len() {
                        x ^= x << 13;
                        x ^= x >> 7;
                        x ^= x << 17;
                        let end = (pos + 1 + (x % 40_000) as usize).min(data.len());
                        let flush = match x % 4 {
                            0 => DeflateFlush::SyncFlush,
                            1 => DeflateFlush::FullFlush,
                            2 => DeflateFlush::PartialFlush,
                            _ => DeflateFlush::NoFlush,
                        };
                        loop {
                            z.reserve(97); // small output steps exercise the resume paths
                            let bi = d.total_in() as usize;
                            d.compress_vec(&data[pos..end], &mut z, flush).unwrap();
                            pos += d.total_in() as usize - bi;
                            if pos == end && z.capacity() > z.len() {
                                break;
                            }
                        }
                    }
                    loop {
                        z.reserve(4096);
                        if d.compress_vec(&[], &mut z, DeflateFlush::Finish).unwrap()
                            == Status::StreamEnd
                        {
                            break;
                        }
                    }
                    let back = inflate_all(&z, wbits, data.len());
                    assert!(
                        back == data,
                        "dense round trip failed: level {level} {strategy:?} wbits {wbits}"
                    );
                }
            }
        }
    }

    fn dense_deflate(d: &mut Deflate, input: &[u8], flush: DeflateFlush) -> Vec<u8> {
        let mut z = Vec::with_capacity(crate::compress_bound(input.len()) + 64);
        d.compress_vec(input, &mut z, flush).unwrap();
        assert!(z.len() < z.capacity());
        z
    }

    fn new_dense(level: i32) -> Deflate {
        let mut d = Deflate::new(level, false, 15);
        d.set_level_table(crate::LevelTable::Dense).unwrap();
        d
    }

    // Both inputs hold three bytes that the compressor has not indexed itself, at a position where
    // the earlier data left an index entry for them. Using that entry gives valid output, but not
    // the output that a new stream gives.

    #[test]
    fn dense_reset_and_full_flush_forget_the_3_byte_table() {
        let earlier = b"0123456789zzyyxxwwijQ123";
        let input = b"abcdefghijabcdefghijQ--------ijQz";
        let expect = dense_deflate(&mut new_dense(2), input, DeflateFlush::Finish);

        let mut d = new_dense(2);
        dense_deflate(&mut d, earlier, DeflateFlush::FullFlush);
        let after_flush = dense_deflate(&mut d, input, DeflateFlush::Finish);
        assert_eq!(after_flush, expect, "full flush");

        d.reset();
        dense_deflate(&mut d, earlier, DeflateFlush::Finish);
        d.reset();
        let after_reset = dense_deflate(&mut d, input, DeflateFlush::Finish);
        assert_eq!(after_reset, expect, "reset");
    }

    #[test]
    fn dense_reset_before_a_dictionary_forgets_the_3_byte_table() {
        let dictionary = b"the quick brown fox jumps over";
        let input = b"quiz foxy juma";
        let mut d = new_dense(6);
        d.set_dictionary(dictionary).unwrap();
        let expect = dense_deflate(&mut d, input, DeflateFlush::Finish);

        let mut d = new_dense(6);
        dense_deflate(&mut d, dictionary, DeflateFlush::Finish);
        d.reset();
        d.set_dictionary(dictionary).unwrap();
        assert_eq!(dense_deflate(&mut d, input, DeflateFlush::Finish), expect);
    }

    #[test]
    #[cfg_attr(miri, ignore = "too slow")]
    fn dense_level_one_is_in_effect_and_smaller() {
        let data = mixed_data(200_000);
        let mut sizes = [0usize; 2];
        for (i, table) in [crate::LevelTable::ZlibNg, crate::LevelTable::Dense]
            .into_iter()
            .enumerate()
        {
            let mut d = Deflate::new(1, true, 15);
            d.set_level_table(table).unwrap();
            let mut z = Vec::with_capacity(crate::compress_bound(data.len()));
            assert_eq!(
                d.compress_vec(&data, &mut z, DeflateFlush::Finish).unwrap(),
                Status::StreamEnd
            );
            assert!(inflate_all(&z, 15, data.len()) == data);
            sizes[i] = z.len();
        }
        assert!(
            sizes[1] < sizes[0],
            "dense L1 {} should be smaller than zlib-ng L1 {}",
            sizes[1],
            sizes[0]
        );
    }

    #[test]
    fn level_table_is_fixed_once_input_is_consumed() {
        let mut d = Deflate::new(6, true, 15);
        let mut z = Vec::with_capacity(1024);
        d.compress_vec(INPUT, &mut z, DeflateFlush::NoFlush)
            .unwrap();
        assert_eq!(
            d.set_level_table(crate::LevelTable::Dense),
            Err(DeflateError::StreamError)
        );
        assert_eq!(
            crate::default_level_table(),
            if cfg!(feature = "dense-levels") {
                crate::LevelTable::Dense
            } else {
                crate::LevelTable::ZlibNg
            }
        );
    }

    const INPUT: &[u8] = b"scatter scatter scatter, gather gather gather, scatter gather";

    fn compress(input: &[u8]) -> Vec<u8> {
        let mut deflate = Deflate::new(6, true, 15);
        let mut output = vec![0u8; 256];

        let status = deflate
            .compress(input, &mut output, DeflateFlush::Finish)
            .unwrap();

        assert_eq!(status, Status::StreamEnd);
        output.truncate(deflate.total_out() as usize);

        output
    }

    fn decompress(input: &[u8]) -> Vec<u8> {
        let mut inflate = Inflate::new(true, 15);
        let mut output = vec![0u8; 256];

        let status = inflate
            .decompress(input, &mut output, InflateFlush::Finish)
            .unwrap();

        assert_eq!(status, Status::StreamEnd);
        output.truncate(inflate.total_out() as usize);

        output
    }

    #[test]
    fn round_trip() {
        assert_eq!(decompress(&compress(INPUT)), INPUT);
    }

    #[test]
    fn reuse_after_reset() {
        let compressed = compress(INPUT);

        let mut inflate = Inflate::new(true, 15);
        let mut output = vec![0u8; 256];

        for _ in 0..2 {
            inflate.reset(true);

            let status = inflate
                .decompress(&compressed, &mut output, InflateFlush::Finish)
                .unwrap();

            assert_eq!(status, Status::StreamEnd);
            assert_eq!(&output[..inflate.total_out() as usize], INPUT);
        }
    }

    #[test]
    fn reuse_after_error() {
        let mut compressed = compress(INPUT);
        let last = compressed.len() - 1;
        compressed[last] ^= 0xff;

        let mut inflate = Inflate::new(true, 15);
        let mut output = vec![0u8; 256];

        assert!(inflate
            .decompress(&compressed, &mut output, InflateFlush::Finish)
            .is_err());

        inflate.reset(true);

        let compressed = compress(INPUT);
        let status = inflate
            .decompress(&compressed, &mut output, InflateFlush::Finish)
            .unwrap();

        assert_eq!(status, Status::StreamEnd);
        assert_eq!(&output[..inflate.total_out() as usize], INPUT);
    }

    /// The state now lives behind a raw pointer, so moving the value must not invalidate it.
    #[test]
    fn usable_after_being_moved() {
        let mut boxed = Box::new(Inflate::new(true, 15));
        let mut output = vec![0u8; 256];

        let inflate = &mut *boxed;
        let compressed = compress(INPUT);
        let status = inflate
            .decompress(&compressed, &mut output, InflateFlush::Finish)
            .unwrap();

        assert_eq!(status, Status::StreamEnd);
        assert_eq!(&output[..inflate.total_out() as usize], INPUT);
    }

    /// Passing a value to a function by value retags the references reachable from it and
    /// protects them for the duration of the call. Storing the state as a `&mut State` meant the
    /// drop glue then freed the allocation that protected reference points into, which miri
    /// rejects under both Stacked Borrows and Tree Borrows.
    #[test]
    fn drop_by_value() {
        drop(Inflate::new(true, 15));
        drop(Deflate::new(6, true, 15));
    }

    /// The retag is recursive, so burying the value in a field does not avoid the protector.
    #[test]
    fn drop_nested_by_value() {
        struct Wrapper {
            _inflate: Option<Inflate>,
            _deflate: Box<Deflate>,
        }

        drop(Wrapper {
            _inflate: Some(Inflate::new(true, 15)),
            _deflate: Box::new(Deflate::new(6, true, 15)),
        });
    }

    /// A value that has been used still has to survive the same drop.
    #[test]
    fn drop_by_value_after_use() {
        let mut inflate = Inflate::new(true, 15);
        let mut output = vec![0u8; 256];

        inflate
            .decompress(&compress(INPUT), &mut output, InflateFlush::Finish)
            .unwrap();

        drop(inflate);
    }

    /// The other drop shapes never created a protector, and must stay that way.
    #[test]
    fn drop_without_being_passed_by_value() {
        let _scope_end = Inflate::new(true, 15);

        let mut vec = vec![Inflate::new(true, 15)];
        vec.clear();

        let mut option = Some(Deflate::new(6, true, 15));
        let _ = option.take();
    }

    #[test]
    fn set_level_after_sync_flush_changes_deflate_function() {
        let input = vec![b'a'; 128];
        let mut out = vec![0u8; 512];

        let mut d = Deflate::new(1, true, 15);
        d.compress(&input, &mut out, DeflateFlush::SyncFlush)
            .unwrap();
        assert_eq!(d.set_level(9), Ok(Status::Ok));
    }

    #[test]
    fn set_level_without_flush_reports_buf_error() {
        let input = vec![b'a'; 128];
        let mut out = vec![0u8; 512];

        let mut d = Deflate::new(1, true, 15);
        d.compress(&input, &mut out, DeflateFlush::NoFlush).unwrap();
        assert_eq!(d.set_level(9), Ok(Status::BufError));
    }
}
