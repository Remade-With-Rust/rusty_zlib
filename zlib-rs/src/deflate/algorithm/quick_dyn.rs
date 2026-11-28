#![forbid(unsafe_code)]
//! House delta (rusty_zlib): dense level 1.
//!
//! deflate_quick's parse (one hash probe, greedy, no chain walk), with the symbols tallied into the
//! sym_buf so that each block is flushed with the cheapest of stored, fixed and dynamic codes.
//! zlib-ng's level 1 always emits fixed codes, which made its output 7.9% larger than miniz_oxide's
//! level 1 on a text corpus and 30% larger on PNG data. Only used by `LevelTable::Dense`.

use super::flush_block;
use crate::deflate::compare256::first_chunk;
use crate::deflate::hash_calc::StandardHashCalc;
use crate::{
    deflate::{
        fill_window, BlockState, DeflateStream, MIN_LOOKAHEAD, STD_MAX_MATCH, STD_MIN_MATCH,
        WANT_MIN_MATCH,
    },
    DeflateFlush,
};

pub fn deflate_quick_dyn(stream: &mut DeflateStream, flush: DeflateFlush) -> BlockState {
    loop {
        if stream.state.lookahead < MIN_LOOKAHEAD {
            fill_window(stream);
            if stream.state.lookahead < MIN_LOOKAHEAD && flush == DeflateFlush::NoFlush {
                return BlockState::NeedMore;
            }
            if stream.state.lookahead == 0 {
                break;
            }
        }

        let state = &mut stream.state;

        let lc = if state.lookahead >= WANT_MIN_MATCH {
            let strstart = state.strstart;
            let window = state.window.filled();
            let cur: &[u8; MIN_LOOKAHEAD] = first_chunk(&window[strstart..]).unwrap();
            let str_val = u32::from_le_bytes([cur[0], cur[1], cur[2], cur[3]]);
            let hash_head = StandardHashCalc::quick_insert_value_in(
                &mut state.head,
                &mut state.prev,
                strstart,
                str_val,
            ) as usize;

            if hash_head < strstart && strstart - hash_head <= state.max_dist() {
                let m: &[u8; STD_MAX_MATCH] = first_chunk(&window[hash_head..]).unwrap();
                if str_val == u32::from_le_bytes([m[0], m[1], m[2], m[3]]) {
                    let mut match_len =
                        crate::deflate::compare256::compare256_quick_slice(&cur[2..], &m[2..]) + 2;
                    if match_len >= WANT_MIN_MATCH {
                        match_len = Ord::min(match_len, state.lookahead);
                        match_len = Ord::min(match_len, STD_MAX_MATCH);
                        let bflush =
                            state.tally_dist(strstart - hash_head, match_len - STD_MIN_MATCH);
                        state.lookahead -= match_len;
                        state.strstart += match_len;
                        if bflush {
                            flush_block!(stream, false);
                        }
                        continue;
                    }
                }
            }
            str_val as u8
        } else {
            state.window.filled()[state.strstart]
        };
        let bflush = state.tally_lit(lc);
        state.lookahead -= 1;
        state.strstart += 1;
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
