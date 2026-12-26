use crate::deflate::compare256::first_chunk;
use crate::deflate::hash_calc::StandardHashCalc;
use crate::deflate::{H3_BITS, H3_MAX_DIST, H3_SIZE};
use crate::{
    deflate::{BlockState, DeflateStream, Strategy},
    DeflateFlush,
};

use self::{huff::deflate_huff, rle::deflate_rle, stored::deflate_stored};

mod fast;
mod huff;
mod medium;
mod quick;
mod quick_dyn;
mod rle;
mod slow;
mod stored;

macro_rules! flush_block {
    ($stream:expr, $is_last_block:expr) => {
        $crate::deflate::flush_block_only($stream, $is_last_block);

        if $stream.avail_out == 0 {
            return match $is_last_block {
                true => BlockState::FinishStarted,
                false => BlockState::NeedMore,
            };
        }
    };
}
pub(crate) use flush_block;

pub fn run(stream: &mut DeflateStream, flush: DeflateFlush) -> BlockState {
    match stream.state.strategy {
        _ if stream.state.level == 0 => deflate_stored(stream, flush),
        Strategy::HuffmanOnly => deflate_huff(stream, flush),
        Strategy::Rle => deflate_rle(stream, flush),
        Strategy::Default | Strategy::Filtered | Strategy::Fixed => {
            (stream.state.config().func)(stream, flush)
        }
    }
}

type CompressFunc = fn(&mut DeflateStream, flush: DeflateFlush) -> BlockState;

pub struct Config {
    pub good_length: u16, /* reduce lazy search above this match length */
    pub max_lazy: u16,    /* do not perform lazy search above this match length */
    pub nice_length: u16, /* quit search above this match length */
    pub max_chain: u16,
    pub func: CompressFunc,
    /// House delta: use the 3-byte rolling hash even when `max_chain <= 1024`. The 4-byte hash
    /// never offers a 3-byte match, and text is full of them. Only the dense table sets it.
    pub force_roll: bool,
    /// House delta: also consult the 3-byte match table when the hash chain finds nothing of
    /// length 4 or more (`deflate_slow` only). Only the dense table sets it.
    pub hash3: bool,
}

impl Config {
    const fn new(
        good_length: u16,
        max_lazy: u16,
        nice_length: u16,
        max_chain: u16,
        func: CompressFunc,
    ) -> Self {
        Self {
            good_length,
            max_lazy,
            nice_length,
            max_chain,
            func,
            force_roll: false,
            hash3: false,
        }
    }

    const fn hash3(mut self) -> Self {
        self.hash3 = true;
        self
    }

    const fn roll(mut self) -> Self {
        self.force_roll = true;
        self
    }
}

pub static CONFIGURATION_TABLE: [Config; 10] = {
    [
        Config::new(0, 0, 0, 0, stored::deflate_stored), // 0 /* store only */
        Config::new(0, 0, 0, 0, quick::deflate_quick),   // 1
        Config::new(4, 4, 8, 4, fast::deflate_fast),     // 2 /* max speed, no lazy matches */
        Config::new(4, 6, 16, 6, medium::deflate_medium), // 3
        Config::new(4, 12, 32, 24, medium::deflate_medium), // 4 /* lazy matches */
        Config::new(8, 16, 32, 32, medium::deflate_medium), // 5
        Config::new(8, 16, 128, 128, medium::deflate_medium), // 6
        Config::new(8, 32, 128, 256, slow::deflate_slow), // 7
        Config::new(32, 128, 258, 1024, slow::deflate_slow), // 8
        Config::new(32, 258, 258, 4096, slow::deflate_slow), // 9 /* max compression */
    ]
};

/// House delta (rusty_zlib): the opt-in dense level table (`LevelTable::Dense`).
///
/// It aims at miniz_oxide's output size, or smaller, at each level, while staying faster than
/// miniz_oxide at that level. Every entry was measured that way; see docs/house/dense-levels.md.
/// The zlib-ng table above stays the default, and its output is identical to upstream.
pub static DENSE_TABLE: [Config; 10] = {
    [
        Config::new(0, 0, 0, 0, stored::deflate_stored), // 0 /* store only */
        Config::new(0, 0, 0, 0, quick_dyn::deflate_quick_dyn), // 1
        Config::new(4, 6, 8, 4, fast::deflate_fast).hash3(), // 2
        Config::new(4, 8, 32, 16, slow::deflate_slow).hash3(), // 3
        Config::new(8, 16, 32, 32, slow::deflate_slow).hash3(), // 4
        Config::new(8, 16, 64, 64, slow::deflate_slow).hash3(), // 5
        Config::new(8, 16, 128, 128, slow::deflate_slow).hash3(), // 6
        Config::new(8, 32, 128, 256, slow::deflate_slow).hash3(), // 7
        Config::new(32, 128, 258, 1024, slow::deflate_slow).hash3(), // 8
        Config::new(32, 258, 258, 4096, slow::deflate_slow), // 9 /* = zlib-ng 9 */
    ]
};

/// House delta (rusty_zlib): the dense levels' 3-byte match table.
///
/// zlib-ng's hash chains are keyed on 4 bytes, so they never offer a match of length 3, and text
/// is full of them. This table maps a hash of the 3 bytes at a position to the most recent
/// position with that hash. It is consulted only when the chain found nothing of length 4 or more.
/// The candidate is verified byte by byte, and only accepted within `H3_MAX_DIST`, past which a
/// 3-byte match costs more than 3 literals.
///
/// `val` is the 4 little-endian bytes at the position; the last one is ignored.
#[inline(always)]
fn h3_index(val: u32) -> usize {
    let v = val & 0xFF_FFFF;
    (v.wrapping_mul(0x9E37_79B1) >> (32 - H3_BITS)) as usize
}

/// Record position `p`, whose 4 bytes are `val`, and return the previous position with the same
/// 3-byte hash (0 if there is none). It is only a candidate: check it with [`h3_matches`].
#[inline(always)]
pub(super) fn h3_insert(state: &mut crate::deflate::State<'_>, p: usize, val: u32) -> usize {
    let Some(h3) = state.h3.as_mut() else {
        return 0;
    };
    let slot = &mut h3.as_mut_slice()[h3_index(val) & (H3_SIZE - 1)];
    usize::from(core::mem::replace(slot, p as u16))
}

/// How far back a 3-byte match may reach.
#[inline(always)]
pub(super) fn h3_reach(state: &crate::deflate::State<'_>) -> usize {
    Ord::min(H3_MAX_DIST, state.max_dist())
}

/// Whether `cand` (from [`h3_insert`]) is a real 3-byte match for the bytes `val` at `p`, at most
/// `reach` back.
#[inline(always)]
pub(super) fn h3_matches(window: &[u8], cand: usize, p: usize, val: u32, reach: usize) -> bool {
    // `1 <= p - cand <= reach` as one unsigned compare. `cand + 4 <= p + 3` is then in the window.
    cand != 0
        && p.wrapping_sub(cand).wrapping_sub(1) < reach
        && first_chunk(&window[cand..]).is_some_and(|b| (u32::from_le_bytes(*b) ^ val) << 8 == 0)
}

/// `StandardHashCalc::insert_string` and the 3-byte table's inserts in one walk over
/// `start..start + count` (the body of an emitted match): both hashes come from the same 4 bytes.
/// Only for streams with a 3-byte table; those always use the standard hash (see `DENSE_TABLE`).
pub(super) fn insert_run_h3(state: &mut crate::deflate::State<'_>, start: usize, count: usize) {
    let window = &state.window.filled()[start..];
    let window = &window[..Ord::min(window.len(), count + 3)];
    let head = state.head.as_mut_slice();
    let prev = state.prev.as_mut_slice();
    let w_mask = state.w_size - 1;
    let Some(h3) = state.h3.as_mut() else { return };
    let h3 = &mut h3.as_mut_slice()[..H3_SIZE];

    for (i, w) in window.windows(4).enumerate() {
        let idx = start as u16 + i as u16;
        let val = u32::from_le_bytes(w.try_into().unwrap());

        let hm = StandardHashCalc::update_hash(0, val) as usize;
        let h = head[hm];
        if h != idx {
            prev[idx as usize & w_mask] = h;
            head[hm] = idx;
        }
        h3[h3_index(val) & (H3_SIZE - 1)] = idx;
    }
}
