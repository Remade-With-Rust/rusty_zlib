#![forbid(unsafe_code)]

use super::flush_block;
use crate::deflate::compare256::first_chunk;
use crate::{
    deflate::{
        fill_window, flush_block_only, BlockState, DeflateStream, Strategy, H3_BITS, H3_MAX_DIST,
        H3_SIZE, MIN_LOOKAHEAD, STD_MIN_MATCH, WANT_MIN_MATCH,
    },
    DeflateFlush,
};

pub fn deflate_slow(stream: &mut DeflateStream, flush: DeflateFlush) -> BlockState {
    let mut hash_head; /* head of hash chain */
    let mut bflush; /* set if current block must be flushed */
    let mut dist;
    let mut match_len;

    let use_longest_match_slow = stream.state.max_chain_length > 1024;

    // House delta: dense levels also look for 3-byte matches (see `h3_probe`).
    let use_h3 = stream.state.config().hash3 && stream.state.strategy == Strategy::Default;
    if use_h3 {
        stream.state.init_h3();
    }
    let max_dist = stream.state.max_dist();

    let mut match_available = stream.state.match_available;

    /* Process the input block. */
    loop {
        /* Make sure that we always have enough lookahead, except
         * at the end of the input file. We need STD_MAX_MATCH bytes
         * for the next match, plus WANT_MIN_MATCH bytes to insert the
         * string following the next match.
         */
        if stream.state.lookahead < MIN_LOOKAHEAD {
            fill_window(stream);
            if stream.state.lookahead < MIN_LOOKAHEAD && flush == DeflateFlush::NoFlush {
                return BlockState::NeedMore;
            }

            if stream.state.lookahead == 0 {
                break; /* flush the current block */
            }
        }

        let state = &mut stream.state;

        /* Insert the string window[strstart .. strstart+2] in the
         * dictionary, and set hash_head to the head of the hash chain:
         */
        hash_head = if state.lookahead >= WANT_MIN_MATCH {
            state.quick_insert_string(state.strstart)
        } else {
            0
        };

        // Find the longest match, discarding those <= prev_length.
        state.prev_match = state.match_start;
        match_len = STD_MIN_MATCH - 1;
        dist = state.strstart as isize - hash_head as isize;

        // `1 <= dist <= max_dist` as one unsigned compare: dist <= 0 wraps to a huge value.
        if (dist as usize).wrapping_sub(1) < max_dist
            && state.prev_length < state.max_lazy_match
            && hash_head != 0
        {
            // To simplify the code, we prevent matches with the string
            // of window index 0 (in particular we have to avoid a match
            // of the string with itself at the start of the input file).
            (match_len, state.match_start) = if use_longest_match_slow {
                crate::deflate::longest_match::longest_match_slow(state, hash_head)
            } else {
                crate::deflate::longest_match::longest_match(state, hash_head)
            };

            if match_len <= 5 && (state.strategy == Strategy::Filtered) {
                /* If prev_match is also WANT_MIN_MATCH, match_start is garbage
                 * but we will ignore the current match anyway.
                 */
                match_len = STD_MIN_MATCH - 1;
            }
        }

        if use_h3 && state.lookahead >= WANT_MIN_MATCH {
            if let Some(cand) = h3_probe(state) {
                if match_len < STD_MIN_MATCH && (state.prev_length as usize) < STD_MIN_MATCH {
                    match_len = STD_MIN_MATCH;
                    state.match_start = cand as u16;
                }
            }
        }

        // If there was a match at the previous step and the current
        // match is not better, output the previous match:
        if state.prev_length as usize >= STD_MIN_MATCH && match_len <= state.prev_length as usize {
            let max_insert = state.strstart + state.lookahead - STD_MIN_MATCH;
            /* Do not insert strings in hash table beyond this. */

            // check_match(s, state.strstart-1, state.prev_match, state.prev_length);

            bflush = state.tally_dist(
                state.strstart - 1 - state.prev_match as usize,
                state.prev_length as usize - STD_MIN_MATCH,
            );

            /* Insert in hash table all strings up to the end of the match.
             * strstart-1 and strstart are already inserted. If there is not
             * enough lookahead, the last two strings are not inserted in
             * the hash table.
             */
            state.prev_length -= 1;
            state.lookahead -= state.prev_length as usize;

            let mov_fwd = state.prev_length as usize - 1;
            if max_insert > state.strstart {
                let insert_cnt = Ord::min(mov_fwd, max_insert - state.strstart);
                state.insert_string(state.strstart + 1, insert_cnt);
                if use_h3 {
                    h3_insert_run(state, state.strstart + 1, insert_cnt);
                }
            }
            state.prev_length = 0;
            state.match_available = false;
            match_available = false;
            state.strstart += mov_fwd + 1;

            if bflush {
                flush_block!(stream, false);
            }
        } else if match_available {
            // If there was no match at the previous position, output a
            // single literal. If there was a match but the current match
            // is longer, truncate the previous match to a single literal.
            let lc = state.window.filled()[state.strstart - 1];
            bflush = state.tally_lit(lc);
            if bflush {
                flush_block_only(stream, false);
            }

            stream.state.prev_length = match_len as u16;
            stream.state.strstart += 1;
            stream.state.lookahead -= 1;
            if stream.avail_out == 0 {
                return BlockState::NeedMore;
            }
        } else {
            // There is no previous match to compare with, wait for
            // the next step to decide.
            state.prev_length = match_len as u16;
            state.match_available = true;
            match_available = true;
            state.strstart += 1;
            state.lookahead -= 1;
        }
    }

    assert_ne!(flush, DeflateFlush::NoFlush, "no flush?");

    let state = &mut stream.state;

    if state.match_available {
        let lc = state.window.filled()[state.strstart - 1];
        let _ = state.tally_lit(lc);
        state.match_available = false;
    }

    state.insert = Ord::min(state.strstart, STD_MIN_MATCH - 1);

    if flush == DeflateFlush::Finish {
        flush_block!(stream, true);
        return BlockState::FinishDone;
    }

    if !stream.state.sym_buf.is_empty() {
        flush_block!(stream, false);
    }

    BlockState::BlockDone
}

/// House delta (rusty_zlib): the dense levels' 3-byte match table.
///
/// zlib-ng's hash chains are keyed on 4 bytes, so they never offer a match of length 3, and text
/// is full of them. This table maps a hash of the 3 bytes at a position to the most recent
/// position with that hash. It is consulted only when the chain found nothing of length 4 or more.
/// The candidate is verified byte by byte, and only accepted within `H3_MAX_DIST`, past which a
/// 3-byte match costs more than 3 literals.
#[inline(always)]
fn h3_index(b: &[u8; 3]) -> usize {
    let v = u32::from(b[0]) | u32::from(b[1]) << 8 | u32::from(b[2]) << 16;
    (v.wrapping_mul(0x9E37_79B1) >> (32 - H3_BITS)) as usize
}

/// Record `strstart` and return the previous position with the same 3-byte hash, if it is a
/// real 3-byte match within reach.
#[inline(always)]
fn h3_probe(state: &mut crate::deflate::State) -> Option<usize> {
    let p = state.strstart;
    let window = state.window.filled();
    let cur: &[u8; 3] = first_chunk(&window[p..])?;
    let table = state.h3.as_mut()?.as_mut_slice();
    let slot = &mut table[h3_index(cur) & (H3_SIZE - 1)];
    let cand = usize::from(*slot);
    *slot = p as u16;
    let reach = Ord::min(H3_MAX_DIST, state.max_dist());
    if cand != 0 && cand < p && p - cand <= reach && window[cand..cand + 3] == cur[..] {
        Some(cand)
    } else {
        None
    }
}

/// Record the positions `start..start + count` (the body of an emitted match).
#[inline(always)]
fn h3_insert_run(state: &mut crate::deflate::State, start: usize, count: usize) {
    let window = state.window.filled();
    let Some(h3) = state.h3.as_mut() else { return };
    let table = h3.as_mut_slice();
    for q in start..start + count {
        if let Some(b) = first_chunk::<u8, 3>(&window[q..]) {
            table[h3_index(b) & (H3_SIZE - 1)] = q as u16;
        }
    }
}
