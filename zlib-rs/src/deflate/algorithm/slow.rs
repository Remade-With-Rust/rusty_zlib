#![forbid(unsafe_code)]

use super::{flush_block, h3_insert, h3_matches, h3_reach, insert_run_h3};
use crate::deflate::hash_calc::StandardHashCalc;
use crate::{
    deflate::{
        fill_window, flush_block_only, BlockState, DeflateStream, Strategy, MIN_LOOKAHEAD,
        STD_MIN_MATCH, WANT_MIN_MATCH,
    },
    DeflateFlush,
};

pub fn deflate_slow(stream: &mut DeflateStream, flush: DeflateFlush) -> BlockState {
    // House delta: dense levels also take 3-byte matches (see `h3_probe`). The choice is a const
    // parameter, so the zlib-ng table's instantiation compiles to the upstream loop with no
    // 3-byte-table code in it at all.
    if stream.state.config().hash3 && stream.state.strategy == Strategy::Default {
        stream.state.init_h3();
        deflate_slow_impl::<true>(stream, flush)
    } else {
        deflate_slow_impl::<false>(stream, flush)
    }
}

#[inline(always)]
fn deflate_slow_impl<const H3: bool>(
    stream: &mut DeflateStream,
    flush: DeflateFlush,
) -> BlockState {
    let mut hash_head; /* head of hash chain */
    let mut bflush; /* set if current block must be flushed */
    let mut dist;
    let mut match_len;

    let use_longest_match_slow = stream.state.max_chain_length > 1024;

    let use_h3 = H3;
    let max_dist = stream.state.max_dist();
    let h3_reach = h3_reach(&stream.state);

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
        // The 4 bytes at strstart and the 3-byte table's candidate for them (`use_h3` only).
        let mut val = 0;
        let mut h3_cand = 0;
        hash_head = if state.lookahead >= WANT_MIN_MATCH {
            let strstart = state.strstart;
            if use_h3 {
                // One load feeds both tables; a stream with a 3-byte table uses the standard hash.
                val = u32::from_le_bytes(
                    state.window.filled()[strstart..strstart + 4]
                        .try_into()
                        .unwrap(),
                );
                h3_cand = h3_insert(state, strstart, val);
                StandardHashCalc::quick_insert_value(state, strstart, val)
            } else {
                state.quick_insert_string(strstart)
            }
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

            if !use_h3 && match_len <= 5 && (state.strategy == Strategy::Filtered) {
                /* If prev_match is also WANT_MIN_MATCH, match_start is garbage
                 * but we will ignore the current match anyway.
                 */
                match_len = STD_MIN_MATCH - 1;
            }
        }

        // The candidate only counts when neither this position nor the last has a match, so do not
        // even look at its bytes otherwise.
        if use_h3
            && match_len < STD_MIN_MATCH
            && (state.prev_length as usize) < STD_MIN_MATCH
            && h3_matches(
                state.window.filled(),
                h3_cand,
                state.strstart,
                val,
                h3_reach,
            )
        {
            match_len = STD_MIN_MATCH;
            state.match_start = h3_cand as u16;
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
                if use_h3 {
                    insert_run_h3(state, state.strstart + 1, insert_cnt);
                } else {
                    state.insert_string(state.strstart + 1, insert_cnt);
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
