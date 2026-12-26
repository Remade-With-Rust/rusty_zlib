#![forbid(unsafe_code)]

use super::flush_block;
use crate::deflate::hash_calc::{HashCalcVariant, StandardHashCalc};
use crate::{
    deflate::{
        fill_window, BlockState, DeflateStream, State, MIN_LOOKAHEAD, STD_MIN_MATCH, WANT_MIN_MATCH,
    },
    DeflateFlush,
};

pub fn deflate_medium(stream: &mut DeflateStream, flush: DeflateFlush) -> BlockState {
    // For levels below 5, don't check the next position for a better match
    if stream.state.level < 5 {
        deflate_medium_help::<true>(stream, flush)
    } else {
        deflate_medium_help::<false>(stream, flush)
    }
}

fn deflate_medium_help<const EARLY_EXIT: bool>(
    stream: &mut DeflateStream,
    flush: DeflateFlush,
) -> BlockState {
    // The match at the current position, if the previous round already looked for it.
    // `match_length == 0` means that it did not.
    let mut next_match = Match::literal(0);
    next_match.match_length = 0;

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

            next_match.match_length = 0;
        }

        // Only `fill_window` and `flush_block` need the whole stream, so everything up to the
        // next one of those works on the state directly.
        let state = &mut *stream.state;
        let mut lookahead = state.lookahead;

        /* If we already have a future match from a previous round, just use that */
        let mut current_match = if !EARLY_EXIT && next_match.match_length > 0 {
            next_match
        } else if lookahead >= WANT_MIN_MATCH {
            let hash_head = StandardHashCalc::quick_insert_string(state, state.strstart);
            find_match(state, state.strstart, hash_head)
        } else {
            Match::literal(state.strstart)
        };

        let bflush = loop {
            // A literal has no strings inside to insert and no end to give to the next match, so
            // it takes a short round. Window positions fit in 16 bits; the mask says so, which
            // proves the reads below in bounds.
            let start = current_match.strstart & 0xFFFF;
            if !EARLY_EXIT
                && current_match.match_length == 1
                && lookahead > MIN_LOOKAHEAD
                && start + 1 + MIN_LOOKAHEAD < state.window.filled().len()
            {
                let literal = state.window.filled()[start];

                state.strstart = start + 1;
                let hash_head = StandardHashCalc::quick_insert_string(state, start + 1);
                let following = find_match(state, start + 1, hash_head);

                let bflush = state.tally_lit(literal);
                lookahead -= 1;
                state.lookahead = lookahead;

                if bflush || lookahead <= MIN_LOOKAHEAD {
                    next_match = following;
                    break bflush;
                }

                current_match = following;
                continue;
            }

            if current_match.match_length >= WANT_MIN_MATCH {
                insert_match(state, lookahead, current_match);
            }

            /* now, look ahead one */
            // The mask is the identity when there is lookahead left, see above.
            let next_start = (current_match.strstart + current_match.match_length) & 0xFFFF;
            let look_ahead = !EARLY_EXIT
                && lookahead > MIN_LOOKAHEAD
                && next_start + MIN_LOOKAHEAD < state.window.filled().len();
            if look_ahead {
                state.strstart = next_start;
                let hash_head = StandardHashCalc::quick_insert_string(state, next_start);
                next_match = find_match(state, next_start, hash_head);

                if next_match.match_length >= WANT_MIN_MATCH {
                    fizzle_matches(
                        state.window.filled(),
                        state.max_dist(),
                        &mut current_match,
                        &mut next_match,
                    );
                }
            } else {
                next_match.match_length = 0;
            }

            /* now emit the current match, and move the "cursor" forward */
            let bflush = emit_match(state, current_match);
            state.strstart = current_match.strstart + current_match.match_length;
            lookahead -= current_match.match_length;
            state.lookahead = lookahead;

            if bflush || !look_ahead || lookahead <= MIN_LOOKAHEAD {
                break bflush;
            }

            current_match = next_match;
        };

        if bflush {
            flush_block!(stream, false);
        }
    }

    stream.state.insert = Ord::min(stream.state.strstart, STD_MIN_MATCH - 1);

    if flush == DeflateFlush::Finish {
        flush_block!(stream, true);
        return BlockState::FinishDone;
    }

    if !stream.state.sym_buf.is_empty() {
        flush_block!(stream, false);
    }

    BlockState::BlockDone
}

#[derive(Debug, Clone, Copy)]
struct Match {
    match_start: usize,
    match_length: usize,
    strstart: usize,
    orgstart: usize,
}

impl Match {
    /// A 1 byte literal.
    #[inline(always)]
    fn literal(strstart: usize) -> Self {
        Self {
            match_start: 0,
            match_length: 1,
            strstart,
            orgstart: strstart,
        }
    }
}

/// The longest match for `strstart`, which is also `state.strstart`: at least `WANT_MIN_MATCH`
/// long, or a literal.
#[inline(always)]
fn find_match(state: &mut State, strstart: usize, hash_head: u16) -> Match {
    let mut m = Match::literal(strstart);

    /* Find the longest match, discarding those <= prev_length.
     * At this point we have always match_length < WANT_MIN_MATCH
     */

    // A distance of 0, or below, wraps around and is too large.
    let dist = strstart.wrapping_sub(hash_head as usize);
    if hash_head != 0 && dist.wrapping_sub(1) < state.max_dist() {
        /* To simplify the code, we prevent matches with the string
         * of window index 0 (in particular we have to avoid a match
         * of the string with itself at the start of the input file).
         */
        let (match_length, match_start) =
            crate::deflate::longest_match::longest_match(state, hash_head);
        state.match_start = match_start;

        /* match_start >= strstart can happen due to some restarts */
        if match_length >= WANT_MIN_MATCH && (match_start as usize) < strstart {
            m.match_length = match_length;
            m.match_start = match_start as usize;
        }
    }

    m
}

/// Record a match of at least `WANT_MIN_MATCH`, or at most one literal, and return whether the
/// block is full.
#[inline(always)]
fn emit_match(state: &mut State, m: Match) -> bool {
    match m.match_length {
        // `fizzle_matches` gave all of the match away
        0 => false,
        1 => state.tally_lit(state.window.filled()[m.strstart]),
        match_length => {
            debug_assert!(match_length >= WANT_MIN_MATCH);
            // check_match(s, m.strstart, m.match_start, m.match_length);

            // `1 <= dist <= max_dist < 2^15` and `match_length <= STD_MAX_MATCH`, so both masks
            // are the identity; they let LLVM prove the `d_code` and `LENGTH_CODE` lookups in
            // range.
            let dist = ((m.strstart - m.match_start).wrapping_sub(1) & 0x7FFF) + 1;
            let len = (match_length - STD_MIN_MATCH) & 0xFF;
            state.tally_dist(dist, len)
        }
    }
}

/// Insert the strings inside of a match of at least `WANT_MIN_MATCH`. The one at its start is
/// already in the table.
#[inline(always)]
fn insert_match(state: &mut State, lookahead: usize, m: Match) {
    let match_length = m.match_length;
    if lookahead <= match_length + WANT_MIN_MATCH {
        return;
    }

    let end = m.strstart + match_length;

    // Insert new strings in the hash table only if the match length
    // is not too large. This saves time but degrades compression.
    if match_length <= 16 * state.max_insert_length() {
        // The strings before `orgstart` were inserted before `fizzle_matches` moved the start.
        let start = Ord::max(m.strstart + 1, m.orgstart);
        if start < end {
            // The levels of this algorithm never use the rolling hash.
            debug_assert!(matches!(state.hash_calc_variant, HashCalcVariant::Standard));
            StandardHashCalc::insert_string(state, start, end - start);
        }
    } else {
        StandardHashCalc::quick_insert_string(state, end + 2 - STD_MIN_MATCH);

        /* If lookahead < WANT_MIN_MATCH, ins_h is garbage, but it does not
         * matter since it will be recomputed at next deflate call.
         */
    }
}

#[inline(always)]
fn fizzle_matches(window: &[u8], max_dist: usize, current: &mut Match, next: &mut Match) {
    /* step zero: sanity checks */

    if current.match_length <= 1 {
        return;
    }

    if current.match_length > 1 + next.match_start {
        return;
    }

    if current.match_length > 1 + next.strstart {
        return;
    }

    // Both offsets are non-negative after the checks above. Only the first byte of each is
    // read, so fetch those bytes directly instead of building two tail slices.
    let m = (next.match_start + 1) - current.match_length;
    let orig = (next.strstart + 1) - current.match_length;

    /* quick exit check.. if this fails then don't bother with anything else */
    if window[m] != window[orig] {
        return;
    }

    fizzle_walk(window, max_dist, current, next);
}

// Out of line on purpose: few pairs of matches get past the quick exit check, and inlined this
// takes registers from the main loop.
#[inline(never)]
fn fizzle_walk(window: &[u8], max_dist: usize, current: &mut Match, next: &mut Match) {
    /* step one: try to move the "next" match to the left as much as possible */
    let limit = next.strstart.saturating_sub(max_dist);

    let mut c = *current;
    let mut n = *next;

    let m = &window[..n.match_start];
    let orig = &window[..n.strstart];

    let mut m = m.iter().rev();
    let mut orig = orig.iter().rev();

    let mut changed = 0;

    while m.next() == orig.next() {
        if c.match_length < 1 {
            break;
        }
        if n.strstart <= limit {
            break;
        }
        if n.match_length >= 256 {
            break;
        }
        if n.match_start <= 1 {
            break;
        }

        n.strstart -= 1;
        n.match_start -= 1;
        n.match_length += 1;
        c.match_length -= 1;
        changed += 1;
    }

    if changed == 0 {
        return;
    }

    if c.match_length <= 1 && n.match_length != 2 {
        n.orgstart += 1;
        *current = c;
        *next = n;
    }
}
