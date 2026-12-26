use crate::weak_slice::WeakSliceMut;

/// How far past the input the bytes must be initialized: the compress loops view
/// `MIN_LOOKAHEAD` (262) bytes from `strstart`, and `longest_match` loads whole words.
const READ_AHEAD: usize = 512;

/// House delta (rusty_zlib): only a prefix of the allocation is initialized, and only that prefix
/// is ever exposed. Upstream zeroed all `2 * w_size` bytes (64 KiB) for every stream. The prefix
/// grows with the input and is at any time either the whole window or reaches at least
/// `READ_AHEAD` bytes past the input. zlib does the same with its `high_water` mark.
#[derive(Debug)]
pub struct Window<'a> {
    // the initialized prefix of the allocation. The allocation is longer than w_size so that
    // operations don't need to perform bounds checks.
    buf: WeakSliceMut<'a, u8>,

    window_bits: usize,
}

impl<'a> Window<'a> {
    /// # Safety
    ///
    /// `ptr` must be valid for reads and writes of `2 << window_bits` bytes for `'a`, and the
    /// first `initialized` of them, at most all, must be initialized.
    pub unsafe fn from_raw_parts(ptr: *mut u8, window_bits: usize, initialized: usize) -> Self {
        debug_assert!(initialized <= 2 << window_bits);
        let buf = unsafe { WeakSliceMut::from_raw_parts_mut(ptr, initialized) };

        Self { buf, window_bits }
    }

    pub fn as_ptr(&self) -> *const u8 {
        self.buf.as_ptr()
    }

    pub fn capacity(&self) -> usize {
        2 * (1 << self.window_bits)
    }

    /// Returns a shared reference to the initialized prefix of the buffer.
    #[inline]
    pub fn filled(&self) -> &[u8] {
        self.buf.as_slice()
    }

    /// Returns a mutable reference to the initialized prefix of the buffer.
    #[inline]
    pub fn filled_mut(&mut self) -> &mut [u8] {
        self.buf.as_mut_slice()
    }

    /// Extend the initialized prefix to `end` bytes (or the capacity) with zeros.
    pub fn initialize_to(&mut self, end: usize) {
        let end = Ord::min(end, self.capacity());
        let len = self.buf.len();

        if end > len {
            // SAFETY: `len < end <= capacity`, and the allocation is valid for `capacity` bytes
            // (contract of `from_raw_parts`). After the write its first `end` bytes are
            // initialized: `..len` were before, the rest is zero.
            unsafe {
                let ptr = self.buf.as_mut_ptr();
                ptr.add(len).write_bytes(0, end - len);
                self.buf = WeakSliceMut::from_raw_parts_mut(ptr, end);
            }
        }
    }

    /// # Safety
    ///
    /// `src` must point to `range.end - range.start` valid (initialized!) bytes
    pub unsafe fn copy_and_initialize(&mut self, range: core::ops::Range<usize>, src: *const u8) {
        let (start, end) = (range.start, range.end);
        assert!(start <= end && end <= self.capacity());

        // Input is appended, so this writes nothing. It keeps the prefix free of holes.
        self.initialize_to(start);

        // SAFETY: `start <= end <= capacity`, and the allocation is valid for `capacity` bytes.
        // `..start` is initialized by the line above and `start..end` by the copy, so the prefix
        // may reach `end`.
        unsafe {
            let ptr = self.buf.as_mut_ptr();
            core::ptr::copy_nonoverlapping(src, ptr.add(start), end - start);
            if end > self.buf.len() {
                self.buf = WeakSliceMut::from_raw_parts_mut(ptr, end);
            }
        }

        self.initialize_to(end + READ_AHEAD);
    }
}
