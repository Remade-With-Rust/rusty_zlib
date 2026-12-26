use crate::deflate::compare256::first_chunk;
use crate::deflate::{Pos, State, MIN_LOOKAHEAD, STD_MAX_MATCH, STD_MIN_MATCH};

const EARLY_EXIT_TRIGGER_LEVEL: i8 = 5;

/// `ACCEPT_MASK[n]` covers the low `n + 1` bytes of a little-endian u64: a candidate beats a
/// best length `n < 8` exactly when those bytes of `scan ^ match` are all zero.
const ACCEPT_MASK: [u64; 8] = {
    let mut t = [0u64; 8];
    let mut n = 0;
    while n < 8 {
        t[n] = if n == 7 {
            u64::MAX
        } else {
            (1u64 << (8 * (n + 1))) - 1
        };
        n += 1;
    }
    t
};

/// Find the (length, offset) in the window of the longest match for the string
/// at offset cur_match
#[inline]
pub fn longest_match(state: &crate::deflate::State, cur_match: u16) -> (usize, u16) {
    // The early-exit rule is a per-level constant: resolve it once per call so each level
    // class gets its own body (and register allocation) with the test folded away.
    if state.level < EARLY_EXIT_TRIGGER_LEVEL {
        longest_match_help::<false, true>(state, cur_match)
    } else {
        longest_match_help::<false, false>(state, cur_match)
    }
}

// Out of line on purpose: inlined into deflate_slow, the walk's invariants (mbase_start, prev,
// wmask, limit) were spilled to that big frame and reloaded on every chain candidate. Its own
// frame costs one call + prologue per walk (4.5M walks on c9) and keeps them in registers:
// c9 -131.2M Ir (-4.15%).
#[inline(never)]
pub fn longest_match_slow(state: &crate::deflate::State, cur_match: u16) -> (usize, u16) {
    longest_match_help::<true, false>(state, cur_match)
}

#[inline]
fn longest_match_help<const SLOW: bool, const EARLY_EXIT: bool>(
    state: &crate::deflate::State,
    cur_match: u16,
) -> (usize, u16) {
    // Window positions are kept as usize: `prev` and `head` entries are zero-extended by their
    // load, so the walk then has no widening step between one load and the next.
    let mut cur_match = cur_match as usize;
    let mut match_start = state.match_start;

    let strstart = state.strstart;
    let wmask = state.w_mask();
    let window = state.window.filled();

    // The one bounds check for all reads of the current string: it is followed by at least
    // MIN_LOOKAHEAD (258 + 3 + 1) bytes of window, and no match is longer than 258.
    let scan: &[u8; MIN_LOOKAHEAD] = first_chunk(&window[strstart..]).expect("need lookahead");

    // Elide bounds checks in the loop.
    let prev = &state.prev.as_slice()[..=wmask];
    let mut limit: usize;
    let limit_base: usize;

    let mut chain_length: u16;
    let mut best_len: usize;

    let lookahead = state.lookahead;
    let mut match_offset = 0;

    macro_rules! goto_next_in_chain {
        () => {
            // A limit of 0 (deflateTune, or a small limit quartered below) wraps, as in C zlib.
            chain_length = chain_length.wrapping_sub(1);
            // The load is always in bounds (masked index), so doing it before the counter test
            // costs nothing when the walk ends and lets both exits share one path.
            cur_match = prev[cur_match & wmask] as usize;
            if chain_length > 0 && cur_match > limit {
                continue;
            }

            return (best_len, match_start);
        };
    }

    // The code is optimized for STD_MAX_MATCH-2 multiple of 16.
    assert_eq!(STD_MAX_MATCH, 258, "Code too clever");

    // length of the previous match (if any), hence <= STD_MAX_MATCH
    best_len = if state.prev_length > 0 {
        state.prev_length as usize
    } else {
        STD_MIN_MATCH - 1
    };

    let mut mbase_start = window.as_ptr();

    // Don't waste too much time by following a chain if we already have a good match
    chain_length = state.max_chain_length;
    if best_len >= state.good_match as usize {
        chain_length >>= 2;
    }
    let nice_match = state.nice_match;

    // Stop when cur_match becomes <= limit. To simplify the code,
    // we prevent matches with the string of window index 0
    limit = strstart.saturating_sub(state.max_dist());

    // look for a better string offset
    if SLOW {
        limit_base = limit;

        if best_len >= STD_MIN_MATCH {
            /* We're continuing search (lazy evaluation). */
            let mut pos: usize;

            // Find a most distant chain starting from scan with index=1 (index=0 corresponds
            // to cur_match). We cannot use s->prev[strstart+1,...] immediately, because
            // these strings are not yet inserted into the hash table.
            let Some([_cur_match, scan1, scan2, scanrest @ ..]) = scan.get(..best_len + 1) else {
                panic!("invalid scan");
            };

            let mut hash = 0;
            hash = state.update_hash(hash, *scan1 as u32);
            hash = state.update_hash(hash, *scan2 as u32);

            for (i, b) in scanrest.iter().enumerate() {
                hash = state.update_hash(hash, *b as u32);

                /* If we're starting with best_len >= 3, we can use offset search. */
                pos = state.head.as_slice()[hash as usize] as usize;
                if pos < cur_match {
                    match_offset = i + 1;
                    cur_match = pos;
                }
            }

            /* Update offset-dependent variables */
            limit = limit_base + match_offset;
            if cur_match <= limit {
                return break_matching(state, best_len, match_start);
            }

            mbase_start = mbase_start.wrapping_sub(match_offset);
        }
    } else {
        // must initialize this variable
        limit_base = 0;
    }

    let scan_start = scan.as_ptr();

    loop {
        if cur_match >= strstart {
            break;
        }

        // Skip to next match if the match length cannot increase or if the match length is
        // less than 2. Note that the checks below for insufficient lookahead only occur
        // occasionally for performance reasons.
        // Therefore uninitialized memory will be accessed and conditional jumps will be made
        // that depend on those values. However the length of the match is limited to the
        // lookahead, so the output of deflate is not affected by the uninitialized values.

        /// # Safety
        ///
        /// The two pointers must be valid for reads of N bytes.
        #[inline(always)]
        unsafe fn memcmp_n_ptr<const N: usize>(src0: *const u8, src1: *const u8) -> bool {
            unsafe {
                let src0_cmp = core::ptr::read(src0 as *const [u8; N]);
                let src1_cmp = core::ptr::read(src1 as *const [u8; N]);
                src0_cmp == src1_cmp
            }
        }

        /// # Safety
        ///
        /// scan_start and scan_end must be valid for reads of N bytes. mbase_end and mbase_start
        /// must be valid for reads of N + cur_match bytes.
        #[inline(always)]
        unsafe fn is_match<const N: usize>(
            cur_match: usize,
            mbase_start: *const u8,
            mbase_end: *const u8,
            scan_start: *const u8,
            scan_end: *const u8,
        ) -> bool {
            let be = mbase_end.wrapping_add(cur_match);
            let bs = mbase_start.wrapping_add(cur_match);
            unsafe { memcmp_n_ptr::<N>(be, scan_end) && memcmp_n_ptr::<N>(bs, scan_start) }
        }

        // first, do a quick check on the start and end bytes. Go to the next item in the chain if
        // these bytes don't match.
        // SAFETY: we read up to 8 bytes in this block.
        // Note that scan_start >= mbase_start.
        // the surrounding loop breaks before cur_match gets past strstart, which is bounded by
        // `window_size - 258 + 3 + 1` (`window_size - MIN_LOOKAHEAD`).
        //
        // With 262 bytes of space at the end, and 8 byte reads of scan_start is always in-bounds.
        //
        // scan_end is a bit trickier: it is `best_len - 7` past scan_start, and best_len is at most
        // 258, so the 8-byte read ends at most 259 bytes past scan_start.
        // 8 = "the first 8 bytes all match, ask compare256". The short-best arm below sets it to
        // the in-word match length (at most 7) or leaves it at 8; the other arm always leaves 8.
        let mut len = 8;
        unsafe {
            if best_len < core::mem::size_of::<u64>() {
                let scan_val = u64::from_ne_bytes(
                    core::slice::from_raw_parts(scan_start, 8)
                        .try_into()
                        .unwrap(),
                );
                // A candidate can only win if its first `best_len + 1` bytes all match, i.e. the
                // low `8 * (best_len + 1)` bits of the little-endian xor are zero. Testing that
                // mask is the same predicate as `trailing_zeros / 8 > best_len`, but costs one
                // `and` on the reject path (the common one) instead of tzcnt + shift + compare.
                // best_len < 8 in this arm, so the table index is in bounds.
                let accept_mask = ACCEPT_MASK[best_len];
                loop {
                    let bs = mbase_start.wrapping_add(cur_match);
                    let match_val =
                        u64::from_ne_bytes(core::slice::from_raw_parts(bs, 8).try_into().unwrap());
                    let cmp = (scan_val ^ match_val).to_le();
                    if cmp & accept_mask == 0 {
                        // Number of leading bytes that match; 8 when all of them do (the
                        // compare256 sentinel). Below 8 the match is fully contained within
                        // the 8 bytes just compared, so no compare256 is needed. Taking the
                        // zero-safe tzcnt (rather than branching on `cmp != 0` first) keeps
                        // LLVM from rewriting the test as `scan_val == match_val`, which holds
                        // `match_val` live across the reject loop.
                        len = cmp.trailing_zeros() as usize / 8;
                        break;
                    }
                    goto_next_in_chain!();
                }
            } else {
                // The 8 bytes that end with the byte that would extend the match. Only this arm
                // probes the end, so the pointers are made here and not after every improvement.
                assert!(best_len <= STD_MAX_MATCH, "best_len too long");
                let offset = best_len + 1 - core::mem::size_of::<u64>();
                let scan_end = scan_start.wrapping_add(offset);
                let mbase_end = mbase_start.wrapping_add(offset);

                loop {
                    if is_match::<8>(cur_match, mbase_start, mbase_end, scan_start, scan_end) {
                        break;
                    }

                    goto_next_in_chain!();
                }
            }
        }

        // we know that there is at least some match. Now count how many bytes really match
        if len == 8 {
            len = {
                // SAFETY: cur_match is bounded by window_size - MIN_LOOKAHEAD, where MIN_LOOKAHEAD
                // is 258 + 3 + 1, so 258-byte reads of mbase_start are in-bounds.
                let src1 = unsafe {
                    core::slice::from_raw_parts(mbase_start.wrapping_add(cur_match + 2), 256)
                };

                crate::deflate::compare256::compare256_slice(&scan[2..], src1) + 2
            };
        }

        if len > best_len {
            match_start = (cur_match - match_offset) as Pos;

            // Do not look for better matches if the current match reaches
            // or exceeds the end of the input. See also #459.
            if len >= lookahead {
                return (lookahead, match_start);
            }
            best_len = len;
            if best_len >= nice_match as usize {
                return (best_len, match_start);
            }

            // Look for a better string offset
            if SLOW && len > STD_MIN_MATCH && match_start as usize + len < strstart {
                let mut pos: usize;
                // uint32_t i, hash;
                // unsigned char *scan_endstr;

                /* Go back to offset 0 */
                cur_match -= match_offset;
                mbase_start = mbase_start.wrapping_add(match_offset);
                match_offset = 0;
                let mut next_pos = cur_match;

                for i in 0..=len - STD_MIN_MATCH {
                    pos = prev[(cur_match + i) & wmask] as usize;
                    if pos < next_pos {
                        /* Hash chain is more distant, use it */
                        if pos <= limit_base + i {
                            return break_matching(state, best_len, match_start);
                        }
                        next_pos = pos;
                        match_offset = i;
                    }
                }
                /* Switch cur_match to next_pos chain */
                cur_match = next_pos;

                /* Try hash head at len-(STD_MIN_MATCH-1) position to see if we could get
                 * a better cur_match at the end of string. Using (STD_MIN_MATCH-1) lets
                 * us include one more byte into hash - the byte which will be checked
                 * in main loop now, and which allows to grow match by 1.
                 */
                let [scan0, scan1, scan2, ..] = scan[len - (STD_MIN_MATCH + 1)..] else {
                    panic!("index out of bounds");
                };

                let mut hash = 0;
                hash = state.update_hash(hash, scan0 as u32);
                hash = state.update_hash(hash, scan1 as u32);
                hash = state.update_hash(hash, scan2 as u32);

                pos = state.head.as_slice()[hash as usize] as usize;
                if pos < cur_match {
                    match_offset = len - (STD_MIN_MATCH + 1);
                    if pos <= limit_base + match_offset {
                        return break_matching(state, best_len, match_start);
                    }
                    cur_match = pos;
                }

                /* Update offset-dependent variables */
                limit = limit_base + match_offset;
                mbase_start = mbase_start.wrapping_sub(match_offset);
                continue;
            }
        } else if !SLOW && EARLY_EXIT {
            // The probability of finding a match later if we here is pretty low, so for
            // performance it's best to outright stop here for the lower compression levels
            break;
        }

        goto_next_in_chain!();
    }

    (best_len, match_start)
}

fn break_matching(state: &State, best_len: usize, match_start: u16) -> (usize, u16) {
    (Ord::min(best_len, state.lookahead), match_start)
}

#[cfg(test)]
mod tests {
    use crate::{
        deflate::{deflate, init, tune, DeflateConfig},
        inflate::{decompress_slice, InflateConfig},
        DeflateFlush, ReturnCode,
    };

    /// A chain limit of 0 (from `deflateTune`, or a small limit quartered after a good match)
    /// wraps, as in C zlib: the walk is then bounded by the window only.
    #[test]
    fn chain_length_zero_wraps() {
        let mut input = [0u8; 4096];
        for (i, b) in input.iter_mut().enumerate() {
            *b = (i % 97) as u8 ^ (i / 300) as u8;
        }

        for level in [3, 6, 9] {
            for max_chain in 0..4 {
                let config = DeflateConfig::new(level);
                let mut out = [0u8; 8192];
                let mut strm = crate::c_api::z_stream::default();
                strm.configure_default_rust_allocator();
                assert_eq!(init(&mut strm, config), ReturnCode::Ok);
                let stream = unsafe { crate::deflate::DeflateStream::from_stream_mut(&mut strm) };
                let stream = stream.unwrap();
                assert_eq!(tune(stream, 4, 258, 258, max_chain), ReturnCode::Ok);

                stream.next_in = input.as_mut_ptr();
                stream.avail_in = input.len() as _;
                stream.next_out = out.as_mut_ptr();
                stream.avail_out = out.len() as _;
                assert_eq!(deflate(stream, DeflateFlush::Finish), ReturnCode::StreamEnd);
                let n = stream.total_out as usize;
                assert!(crate::deflate::end(stream).is_ok());

                let mut back = [0u8; 4096];
                let (back, err) = decompress_slice(&mut back, &out[..n], InflateConfig::default());
                assert_eq!(err, ReturnCode::Ok);
                assert_eq!(back, input);
            }
        }
    }
}
