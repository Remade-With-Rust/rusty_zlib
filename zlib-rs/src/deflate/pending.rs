use core::{marker::PhantomData, mem::MaybeUninit, slice::ChunksExactMut};

use crate::weak_slice::WeakSliceMut;

pub struct Pending<'a> {
    /// start of the allocation
    buf: WeakSliceMut<'a, MaybeUninit<u8>>,
    /// next pending byte to output to the stream
    out: usize,
    /// number of bytes in the pending buffer
    pub(crate) pending: usize,
    /// semantically we're storing a mutable slice of bytes
    _marker: PhantomData<&'a mut [u8]>,
}

impl<'a> Pending<'a> {
    pub fn reset_keep(&mut self) {
        // keep the buffer as it is
        self.pending = 0;
        self.out = 0;
    }

    pub fn pending(&self) -> &[u8] {
        let slice = &self.buf.as_slice()[self.out..][..self.pending];
        // SAFETY: the slice contains initialized bytes.
        unsafe { &*(slice as *const [MaybeUninit<u8>] as *const [u8]) }
    }

    /// Number of bytes that can be added to the pending buffer until it is full
    pub(crate) fn remaining(&self) -> usize {
        self.buf.len() - (self.out + self.pending)
    }

    /// Total number of bytes that can be stored in the pending buffer
    pub(crate) fn capacity(&self) -> usize {
        self.buf.len()
    }

    #[inline(always)]
    #[track_caller]
    /// Mark a number of pending bytes as no longer pending
    pub fn advance(&mut self, number_of_bytes: usize) {
        debug_assert!(self.pending >= number_of_bytes);

        self.out = self.out.wrapping_add(number_of_bytes);
        self.pending -= number_of_bytes;

        if self.pending == 0 {
            self.out = 0;
        }
    }

    #[inline(always)]
    #[track_caller]
    pub fn rewind(&mut self, n: usize) {
        assert!(n <= self.pending, "rewinding past then start");

        self.pending -= n;

        if self.pending == 0 {
            self.out = 0;
        }
    }

    #[inline(always)]
    #[track_caller]
    pub fn extend(&mut self, buf: &[u8]) {
        assert!(
            self.remaining() >= buf.len(),
            "buf.len() must fit in remaining()"
        );

        // SAFETY: [u8] is valid [MaybeUninit<u8>]
        let buf = unsafe { &*(buf as *const [u8] as *const [MaybeUninit<u8>]) };

        self.buf.as_mut_slice()[self.out + self.pending..][..buf.len()].copy_from_slice(buf);

        self.pending += buf.len();
    }

    /// Append the 8 little-endian bytes of `value`: the bit writer's full-word flush.
    ///
    /// House delta (rusty_zlib): `extend(&value.to_le_bytes())` paid the `remaining()`
    /// assert and then two slice bounds checks for a length that is a constant 8. One
    /// checked sub-slice proves the same range and the store is a single 8-byte write.
    #[inline(always)]
    #[track_caller]
    pub fn extend_u64_le(&mut self, value: u64) {
        let start = self.out + self.pending;
        let dst = &mut self.buf.as_mut_slice()[start..][..8];
        // SAFETY: `dst` is exactly 8 elements long (the indexing above checked it), and a
        // `[u8; 8]` is a valid value for 8 `MaybeUninit<u8>`, which have alignment 1.
        unsafe {
            core::ptr::write_unaligned(dst.as_mut_ptr().cast::<[u8; 8]>(), value.to_le_bytes())
        };
        self.pending += 8;
    }

    /// Free space as 8-byte words, for a loop that appends many. Follow with
    /// [`Self::add_words`]; until then nothing written here is pending.
    #[inline(always)]
    pub(crate) fn words(&mut self) -> Words<'_> {
        self.words_until(usize::MAX)
    }

    /// [`Self::words`], ending with the word that brings `pending` to `limit` or above.
    #[inline(always)]
    pub(crate) fn words_until(&mut self, limit: usize) -> Words<'_> {
        let start = self.out + self.pending;
        let max_words = limit.saturating_sub(self.pending).div_ceil(8);
        let free = &mut self.buf.as_mut_slice()[start..];
        let len = Ord::min(free.len() / 8, max_words) * 8;
        let chunks = free[..len].chunks_exact_mut(8);
        Words {
            available: chunks.len(),
            chunks,
        }
    }

    #[inline(always)]
    pub(crate) fn add_words(&mut self, words: usize) {
        self.pending += words * 8;
    }

    pub(crate) unsafe fn from_raw_parts(ptr: *mut MaybeUninit<u8>, len: usize) -> Self {
        let buf = unsafe { WeakSliceMut::from_raw_parts_mut(ptr, len) };

        Self {
            buf,
            out: 0,
            pending: 0,
            _marker: PhantomData,
        }
    }

    pub(crate) unsafe fn clone_to(&self, ptr: *mut u8) -> Self {
        let ptr = ptr.cast::<MaybeUninit<u8>>();
        unsafe { ptr.copy_from_nonoverlapping(self.buf.as_ptr(), self.buf.len()) };
        Self {
            buf: unsafe { WeakSliceMut::from_raw_parts_mut(ptr, self.buf.len()) },
            out: self.out,
            pending: self.pending,
            _marker: PhantomData,
        }
    }
}

pub(crate) struct Words<'a> {
    chunks: ChunksExactMut<'a, MaybeUninit<u8>>,
    available: usize,
}

impl Words<'_> {
    #[inline(always)]
    #[track_caller]
    pub(crate) fn push(&mut self, value: u64) {
        let dst = self.chunks.next().expect("the pending buffer is full");
        dst.copy_from_slice(&value.to_le_bytes().map(MaybeUninit::new));
    }

    #[inline(always)]
    pub(crate) fn is_full(&self) -> bool {
        self.chunks.len() == 0
    }

    /// Number of words pushed.
    #[inline(always)]
    pub(crate) fn written(&self) -> usize {
        self.available - self.chunks.len()
    }
}
