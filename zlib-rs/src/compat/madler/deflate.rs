// Rust port of madler zlib 1.3.2 deflate.c/trees.c (Copyright (C) 1995-2024 Jean-loup Gailly
// and Mark Adler), zlib licence.
//
// This file ports deflate.c: the stream state machine (`deflate()`), the window and hash
// (`fill_window`, `UPDATE_HASH`, `INSERT_STRING`, `slide_hash`), `longest_match`, and the five
// block functions `deflate_stored`, `deflate_fast`, `deflate_slow`, `deflate_rle` and
// `deflate_huff`. Default build only (all of these change the output if switched):
// - not FASTEST (lazy matching, hash chains), TOO_FAR = 4096, no UNALIGNED_OK (the byte-wise
//   `longest_match`), no LIT_MEM (3-byte symbols in `sym_buf`, `sym_end = (lit_bufsize-1)*3`);
// - GZIP on (window bits + 16 selects the gzip wrapper); the gzip header is the one deflate()
//   writes with no `gz_header` set, with a configurable OS byte (C: the compile-time OS_CODE).
//
// Not ported (no effect on the bytes of a stream that does not use them): deflateParams,
// deflateTune, deflatePrime, deflateSetHeader, deflateCopy, deflateBound, `strm->data_type`,
// `bi_used`/deflateUsed, and the 16-bit-int branch of fill_window.

use alloc::vec;
use alloc::vec::Vec;

use super::trees::{self, Pending, Trees, MAX_MATCH, MIN_MATCH};

pub(super) const Z_NO_FLUSH: i32 = 0;
pub(super) const Z_PARTIAL_FLUSH: i32 = 1;
pub(super) const Z_FULL_FLUSH: i32 = 3;
pub(super) const Z_FINISH: i32 = 4;
pub(super) const Z_BLOCK: i32 = 5;

pub(super) const Z_OK: i32 = 0;
pub(super) const Z_STREAM_END: i32 = 1;
pub(super) const Z_STREAM_ERROR: i32 = -2;
pub(super) const Z_BUF_ERROR: i32 = -5;

pub(super) const Z_FILTERED: i32 = 1;
pub(super) const Z_HUFFMAN_ONLY: i32 = 2;
pub(super) const Z_RLE: i32 = 3;
pub(super) const Z_FIXED: i32 = 4;

const INIT_STATE: i32 = 42;
const GZIP_STATE: i32 = 57;
const BUSY_STATE: i32 = 113;
const FINISH_STATE: i32 = 666;

const MIN_LOOKAHEAD: usize = MAX_MATCH + MIN_MATCH + 1;
const WIN_INIT: usize = MAX_MATCH;
const TOO_FAR: usize = 4096;
const MAX_STORED: usize = 65535;
const PRESET_DICT: u32 = 0x20;

#[derive(Clone, Copy, PartialEq, Eq)]
enum BlockState {
    NeedMore,
    BlockDone,
    FinishStarted,
    FinishDone,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Func {
    Stored,
    Fast,
    Slow,
}

struct Config {
    good_length: u16,
    max_lazy: u16,
    nice_length: u16,
    max_chain: u16,
    func: Func,
}

const fn cfg(
    good_length: u16,
    max_lazy: u16,
    nice_length: u16,
    max_chain: u16,
    func: Func,
) -> Config {
    Config {
        good_length,
        max_lazy,
        nice_length,
        max_chain,
        func,
    }
}

#[rustfmt::skip]
static CONFIGURATION_TABLE: [Config; 10] = [
    /*      good lazy nice chain */
    /* 0 */ cfg(0,    0,   0,    0, Func::Stored), /* store only */
    /* 1 */ cfg(4,    4,   8,    4, Func::Fast),   /* max speed, no lazy matches */
    /* 2 */ cfg(4,    5,  16,    8, Func::Fast),
    /* 3 */ cfg(4,    6,  32,   32, Func::Fast),
    /* 4 */ cfg(4,    4,  16,   16, Func::Slow),   /* lazy matches */
    /* 5 */ cfg(8,   16,  32,   32, Func::Slow),
    /* 6 */ cfg(8,   16, 128,  128, Func::Slow),
    /* 7 */ cfg(8,   32, 128,  256, Func::Slow),
    /* 8 */ cfg(32, 128, 258, 1024, Func::Slow),
    /* 9 */ cfg(32, 258, 258, 4096, Func::Slow),   /* max compression */
];

/// `RANK(f)`: ranks Z_BLOCK between Z_NO_FLUSH and Z_PARTIAL_FLUSH.
#[inline]
fn rank(f: i32) -> i32 {
    (f * 2) - if f > 4 { 9 } else { 0 }
}

/// The per-call part of `z_stream`: `next_in`/`avail_in` and `next_out`/`avail_out`.
pub(super) struct Strm<'i, 'o> {
    pub(super) input: &'i [u8],
    pub(super) next_in: usize,
    pub(super) output: &'o mut [u8],
    pub(super) next_out: usize,
}

impl Strm<'_, '_> {
    #[inline(always)]
    fn avail_in(&self) -> usize {
        self.input.len() - self.next_in
    }
    #[inline(always)]
    fn avail_out(&self) -> usize {
        self.output.len() - self.next_out
    }
}

/// `deflate_state` plus the persistent `z_stream` fields (`total_in`, `total_out`, `adler`).
pub(super) struct State {
    pub(super) total_in: u64,
    pub(super) total_out: u64,
    adler: u32,

    status: i32,
    p: Pending,
    pending_buf_size: usize,
    wrap: i32,
    os_code: u8,
    last_flush: i32,

    w_size: usize,
    w_bits: usize,
    w_mask: usize,
    window: Vec<u8>,
    window_size: usize,
    prev: Vec<u16>,
    head: Vec<u16>,

    ins_h: usize,
    hash_size: usize,
    hash_mask: usize,
    hash_shift: usize,

    block_start: isize,
    match_length: usize,
    prev_match: usize,
    match_available: bool,
    strstart: usize,
    match_start: usize,
    lookahead: usize,
    prev_length: usize,
    max_chain_length: usize,
    max_lazy_match: usize,
    level: i32,
    strategy: i32,
    good_match: usize,
    nice_match: usize,

    t: Trees,

    lit_bufsize: usize,
    sym_end: usize,
    insert: usize,
    high_water: usize,
}

impl State {
    /// `deflateInit2_` (the parameters are validated as in C; `None` is Z_STREAM_ERROR).
    /// `level` -1 is Z_DEFAULT_COMPRESSION (6).
    pub(super) fn new(
        mut level: i32,
        mut window_bits: i32,
        mem_level: i32,
        strategy: i32,
        os_code: u8,
    ) -> Option<Self> {
        let mut wrap = 1;
        if level == -1 {
            level = 6;
        }
        if window_bits < 0 {
            wrap = 0;
            if window_bits < -15 {
                return None;
            }
            window_bits = -window_bits;
        } else if window_bits > 15 {
            wrap = 2;
            window_bits -= 16;
        }
        if !(1..=9).contains(&mem_level)
            || !(8..=15).contains(&window_bits)
            || !(0..=9).contains(&level)
            || !(0..=Z_FIXED).contains(&strategy)
            || (window_bits == 8 && wrap != 1)
        {
            return None;
        }
        if window_bits == 8 {
            window_bits = 9; // until 256-byte window bug fixed
        }
        let w_bits = window_bits as usize;
        let w_size = 1usize << w_bits;
        let hash_bits = mem_level as usize + 7;
        let hash_size = 1usize << hash_bits;
        let lit_bufsize = 1usize << (mem_level + 6);

        let mut s = State {
            total_in: 0,
            total_out: 0,
            adler: 0,
            status: INIT_STATE,
            p: Pending {
                buf: vec![0u8; lit_bufsize * 4],
                pending: 0,
                pending_out: 0,
                bi_buf: 0,
                bi_valid: 0,
            },
            pending_buf_size: lit_bufsize * 4,
            wrap,
            os_code,
            last_flush: 0,
            w_size,
            w_bits,
            w_mask: w_size - 1,
            window: vec![0u8; w_size * 2],
            window_size: 0,
            prev: vec![0u16; w_size],
            head: vec![0u16; hash_size],
            ins_h: 0,
            hash_size,
            hash_mask: hash_size - 1,
            hash_shift: hash_bits.div_ceil(MIN_MATCH),
            block_start: 0,
            match_length: 0,
            prev_match: 0,
            match_available: false,
            strstart: 0,
            match_start: 0,
            lookahead: 0,
            prev_length: 0,
            max_chain_length: 0,
            max_lazy_match: 0,
            level,
            strategy,
            good_match: 0,
            nice_match: 0,
            t: Trees::new(),
            lit_bufsize,
            sym_end: (lit_bufsize - 1) * 3,
            insert: 0,
            high_water: 0,
        };
        s.reset();
        Some(s)
    }

    /// `deflateReset` = `deflateResetKeep` + `lm_init`. As in C, the window contents and
    /// `high_water` survive a reset.
    pub(super) fn reset(&mut self) {
        self.total_in = 0;
        self.total_out = 0;
        self.p.pending = 0;
        self.p.pending_out = 0;
        if self.wrap < 0 {
            self.wrap = -self.wrap;
        }
        self.status = if self.wrap == 2 {
            GZIP_STATE
        } else {
            INIT_STATE
        };
        self.adler = if self.wrap == 2 { 0 } else { 1 };
        self.last_flush = -2;

        // _tr_init
        self.p.bi_buf = 0;
        self.p.bi_valid = 0;
        self.t.init_block();

        // lm_init
        self.window_size = 2 * self.w_size;
        self.clear_hash();
        let c = &CONFIGURATION_TABLE[self.level as usize];
        self.max_lazy_match = c.max_lazy as usize;
        self.good_match = c.good_length as usize;
        self.nice_match = c.nice_length as usize;
        self.max_chain_length = c.max_chain as usize;
        self.strstart = 0;
        self.block_start = 0;
        self.lookahead = 0;
        self.insert = 0;
        self.match_length = MIN_MATCH - 1;
        self.prev_length = MIN_MATCH - 1;
        self.match_available = false;
        self.ins_h = 0;
    }

    /// `CLEAR_HASH`
    fn clear_hash(&mut self) {
        self.head.fill(0);
    }

    #[inline(always)]
    fn update_hash(&self, h: usize, c: u8) -> usize {
        ((h << self.hash_shift) ^ c as usize) & self.hash_mask
    }

    /// `INSERT_STRING`; returns the previous head of the chain.
    #[inline(always)]
    fn insert_string(&mut self, s: usize) -> usize {
        self.ins_h = self.update_hash(self.ins_h, self.window[s + (MIN_MATCH - 1)]);
        let h = self.head[self.ins_h];
        self.prev[s & self.w_mask] = h;
        self.head[self.ins_h] = s as u16;
        h as usize
    }

    /// `slide_hash`
    fn slide_hash(&mut self) {
        let wsize = self.w_size;
        for p in self.head.iter_mut() {
            let m = *p as usize;
            *p = if m >= wsize { (m - wsize) as u16 } else { 0 };
        }
        for p in self.prev.iter_mut() {
            let m = *p as usize;
            *p = if m >= wsize { (m - wsize) as u16 } else { 0 };
        }
    }

    #[inline(always)]
    fn update_check(&mut self, data: &[u8]) {
        if self.wrap == 1 {
            self.adler = crate::adler32::adler32(self.adler, data);
        } else if self.wrap == 2 {
            self.adler = crate::crc32::crc32(self.adler, data);
        }
    }

    /// `read_buf` into the window at `dst`.
    fn read_buf_window(&mut self, strm: &mut Strm, dst: usize, size: usize) -> usize {
        let len = strm.avail_in().min(size);
        if len == 0 {
            return 0;
        }
        let src = &strm.input[strm.next_in..strm.next_in + len];
        self.window[dst..dst + len].copy_from_slice(src);
        if self.wrap == 1 {
            self.adler = crate::adler32::adler32(self.adler, src);
        } else if self.wrap == 2 {
            self.adler = crate::crc32::crc32(self.adler, src);
        }
        strm.next_in += len;
        self.total_in += len as u64;
        len
    }

    /// `read_buf` straight into `next_out` (deflate_stored). Does not advance `next_out`.
    fn read_buf_out(&mut self, strm: &mut Strm, size: usize) -> usize {
        let len = strm.avail_in().min(size);
        if len == 0 {
            return 0;
        }
        let (i, o) = (strm.next_in, strm.next_out);
        strm.output[o..o + len].copy_from_slice(&strm.input[i..i + len]);
        self.update_check(&strm.input[i..i + len]);
        strm.next_in += len;
        self.total_in += len as u64;
        len
    }

    /// `fill_window`
    fn fill_window(&mut self, strm: &mut Strm) {
        let wsize = self.w_size;
        loop {
            let mut more = self.window_size - self.lookahead - self.strstart;

            if self.strstart >= wsize + (wsize - MIN_LOOKAHEAD) {
                self.window.copy_within(wsize..wsize + (wsize - more), 0);
                self.match_start = self.match_start.wrapping_sub(wsize);
                self.strstart -= wsize;
                self.block_start -= wsize as isize;
                if self.insert > self.strstart {
                    self.insert = self.strstart;
                }
                self.slide_hash();
                more += wsize;
            }
            if strm.avail_in() == 0 {
                break;
            }

            let n = self.read_buf_window(strm, self.strstart + self.lookahead, more);
            self.lookahead += n;

            if self.lookahead + self.insert >= MIN_MATCH {
                let mut str = self.strstart - self.insert;
                self.ins_h = self.window[str] as usize;
                self.ins_h = self.update_hash(self.ins_h, self.window[str + 1]);
                while self.insert != 0 {
                    self.ins_h = self.update_hash(self.ins_h, self.window[str + MIN_MATCH - 1]);
                    self.prev[str & self.w_mask] = self.head[self.ins_h];
                    self.head[self.ins_h] = str as u16;
                    str += 1;
                    self.insert -= 1;
                    if self.lookahead + self.insert < MIN_MATCH {
                        break;
                    }
                }
            }

            if !(self.lookahead < MIN_LOOKAHEAD && strm.avail_in() != 0) {
                break;
            }
        }

        if self.high_water < self.window_size {
            let curr = self.strstart + self.lookahead;
            if self.high_water < curr {
                let init = (self.window_size - curr).min(WIN_INIT);
                self.window[curr..curr + init].fill(0);
                self.high_water = curr + init;
            } else if self.high_water < curr + WIN_INIT {
                let init =
                    (curr + WIN_INIT - self.high_water).min(self.window_size - self.high_water);
                self.window[self.high_water..self.high_water + init].fill(0);
                self.high_water += init;
            }
        }
    }

    /// `deflateSetDictionary`
    pub(super) fn set_dictionary(&mut self, mut dictionary: &[u8]) -> i32 {
        let wrap = self.wrap;
        if wrap == 2 || (wrap == 1 && self.status != INIT_STATE) || self.lookahead != 0 {
            return Z_STREAM_ERROR;
        }
        if wrap == 1 {
            self.adler = crate::adler32::adler32(self.adler, dictionary);
        }
        self.wrap = 0;

        if dictionary.len() >= self.w_size {
            if wrap == 0 {
                self.clear_hash();
                self.strstart = 0;
                self.block_start = 0;
                self.insert = 0;
            }
            dictionary = &dictionary[dictionary.len() - self.w_size..];
        }

        let mut empty = [0u8; 0];
        let mut strm = Strm {
            input: dictionary,
            next_in: 0,
            output: &mut empty,
            next_out: 0,
        };
        self.fill_window(&mut strm);
        while self.lookahead >= MIN_MATCH {
            let mut str = self.strstart;
            let mut n = self.lookahead - (MIN_MATCH - 1);
            loop {
                self.ins_h = self.update_hash(self.ins_h, self.window[str + MIN_MATCH - 1]);
                self.prev[str & self.w_mask] = self.head[self.ins_h];
                self.head[self.ins_h] = str as u16;
                str += 1;
                n -= 1;
                if n == 0 {
                    break;
                }
            }
            self.strstart = str;
            self.lookahead = MIN_MATCH - 1;
            self.fill_window(&mut strm);
        }
        self.strstart += self.lookahead;
        self.block_start = self.strstart as isize;
        self.insert = self.lookahead;
        self.lookahead = 0;
        self.match_length = MIN_MATCH - 1;
        self.prev_length = MIN_MATCH - 1;
        self.match_available = false;
        self.wrap = wrap;
        Z_OK
    }

    /// `flush_pending`
    fn flush_pending(&mut self, strm: &mut Strm) {
        self.p.bi_flush();
        let len = self.p.pending.min(strm.avail_out());
        if len == 0 {
            return;
        }
        let (o, po) = (strm.next_out, self.p.pending_out);
        strm.output[o..o + len].copy_from_slice(&self.p.buf[po..po + len]);
        strm.next_out += len;
        self.p.pending_out += len;
        self.total_out += len as u64;
        self.p.pending -= len;
        if self.p.pending == 0 {
            self.p.pending_out = 0;
        }
    }

    /// `deflate()`
    pub(super) fn deflate(&mut self, strm: &mut Strm, flush: i32) -> i32 {
        if !(0..=Z_BLOCK).contains(&flush) {
            return Z_STREAM_ERROR;
        }
        if self.status == FINISH_STATE && flush != Z_FINISH {
            return Z_STREAM_ERROR;
        }
        if strm.avail_out() == 0 {
            return Z_BUF_ERROR;
        }

        let old_flush = self.last_flush;
        self.last_flush = flush;

        if self.p.pending != 0 {
            self.flush_pending(strm);
            if strm.avail_out() == 0 {
                self.last_flush = -1;
                return Z_OK;
            }
        } else if strm.avail_in() == 0 && rank(flush) <= rank(old_flush) && flush != Z_FINISH {
            return Z_BUF_ERROR;
        }

        if self.status == FINISH_STATE && strm.avail_in() != 0 {
            return Z_BUF_ERROR;
        }

        if self.status == INIT_STATE && self.wrap == 0 {
            self.status = BUSY_STATE;
        }
        if self.status == INIT_STATE {
            let mut header = (8 + ((self.w_bits as u32 - 8) << 4)) << 8;
            let level_flags = if self.strategy >= Z_HUFFMAN_ONLY || self.level < 2 {
                0
            } else if self.level < 6 {
                1
            } else if self.level == 6 {
                2
            } else {
                3
            };
            header |= level_flags << 6;
            if self.strstart != 0 {
                header |= PRESET_DICT;
            }
            header += 31 - (header % 31);
            self.p.put_short_msb(header);
            if self.strstart != 0 {
                self.p.put_short_msb(self.adler >> 16);
                self.p.put_short_msb(self.adler & 0xffff);
            }
            self.adler = 1;
            self.status = BUSY_STATE;

            self.flush_pending(strm);
            if self.p.pending != 0 {
                self.last_flush = -1;
                return Z_OK;
            }
        }
        if self.status == GZIP_STATE {
            self.adler = 0;
            for b in [31u8, 139, 8, 0, 0, 0, 0, 0] {
                self.p.put_byte(b);
            }
            let xfl = if self.level == 9 {
                2
            } else if self.strategy >= Z_HUFFMAN_ONLY || self.level < 2 {
                4
            } else {
                0
            };
            self.p.put_byte(xfl);
            self.p.put_byte(self.os_code);
            self.status = BUSY_STATE;

            self.flush_pending(strm);
            if self.p.pending != 0 {
                self.last_flush = -1;
                return Z_OK;
            }
        }

        if strm.avail_in() != 0
            || self.lookahead != 0
            || (flush != Z_NO_FLUSH && self.status != FINISH_STATE)
        {
            let bstate = if self.level == 0 {
                self.deflate_stored(strm, flush)
            } else if self.strategy == Z_HUFFMAN_ONLY {
                self.deflate_huff(strm, flush)
            } else if self.strategy == Z_RLE {
                self.deflate_rle(strm, flush)
            } else {
                match CONFIGURATION_TABLE[self.level as usize].func {
                    Func::Stored => self.deflate_stored(strm, flush),
                    Func::Fast => self.deflate_fast(strm, flush),
                    Func::Slow => self.deflate_slow(strm, flush),
                }
            };

            if bstate == BlockState::FinishStarted || bstate == BlockState::FinishDone {
                self.status = FINISH_STATE;
            }
            if bstate == BlockState::NeedMore || bstate == BlockState::FinishStarted {
                if strm.avail_out() == 0 {
                    self.last_flush = -1;
                }
                return Z_OK;
            }
            if bstate == BlockState::BlockDone {
                if flush == Z_PARTIAL_FLUSH {
                    self.p.align();
                } else if flush != Z_BLOCK {
                    self.p.stored_block(&[], false);
                    if flush == Z_FULL_FLUSH {
                        self.clear_hash();
                        if self.lookahead == 0 {
                            self.strstart = 0;
                            self.block_start = 0;
                            self.insert = 0;
                        }
                    }
                }
                self.flush_pending(strm);
                if strm.avail_out() == 0 {
                    self.last_flush = -1;
                    return Z_OK;
                }
            }
        }

        if flush != Z_FINISH {
            return Z_OK;
        }
        if self.wrap <= 0 {
            return Z_STREAM_END;
        }

        if self.wrap == 2 {
            let a = self.adler;
            let t = self.total_in as u32;
            for b in a.to_le_bytes().into_iter().chain(t.to_le_bytes()) {
                self.p.put_byte(b);
            }
        } else {
            self.p.put_short_msb(self.adler >> 16);
            self.p.put_short_msb(self.adler & 0xffff);
        }
        self.flush_pending(strm);
        if self.wrap > 0 {
            self.wrap = -self.wrap;
        }
        if self.p.pending != 0 {
            Z_OK
        } else {
            Z_STREAM_END
        }
    }

    /// `longest_match` (the default, not-UNALIGNED_OK version)
    fn longest_match(&mut self, mut cur_match: usize) -> usize {
        let mut chain_length = self.max_chain_length;
        let win = &self.window[..];
        let scan = self.strstart;
        let mut best_len = self.prev_length;
        let mut nice_match = self.nice_match;
        let max_dist = self.w_size - MIN_LOOKAHEAD;
        let limit = self.strstart.saturating_sub(max_dist);
        let prev = &self.prev[..];
        let wmask = self.w_mask;

        // The scan reads up to scan + MAX_MATCH (C's strend); this slice bounds-checks it once.
        let scan_win = &win[scan..scan + MAX_MATCH + 1];
        let mut scan_end1 = scan_win[best_len - 1];
        let mut scan_end = scan_win[best_len];
        let (scan0, scan1) = (scan_win[0], scan_win[1]);

        if self.prev_length >= self.good_match {
            chain_length >>= 2;
        }
        if nice_match > self.lookahead {
            nice_match = self.lookahead;
        }

        let mut match_start = self.match_start;
        loop {
            let m = &win[cur_match..cur_match + MAX_MATCH + 1];
            if m[best_len] == scan_end
                && m[best_len - 1] == scan_end1
                && m[0] == scan0
                && m[1] == scan1
            {
                // scan[2] and match[2] are not compared (equal by the hash, as C assumes).
                // C compares from offset 3 on and stops at the first difference or at offset
                // MAX_MATCH (strend): len is that offset.
                let len = match_len(scan_win, m);
                if len > best_len {
                    match_start = cur_match;
                    best_len = len;
                    if len >= nice_match {
                        break;
                    }
                    scan_end1 = scan_win[best_len - 1];
                    scan_end = scan_win[best_len];
                }
            }
            cur_match = prev[cur_match & wmask] as usize;
            if cur_match <= limit {
                break;
            }
            chain_length -= 1;
            if chain_length == 0 {
                break;
            }
        }
        self.match_start = match_start;

        if best_len <= self.lookahead {
            best_len
        } else {
            self.lookahead
        }
    }

    #[inline(always)]
    fn tally_lit(&mut self, c: u8) -> bool {
        let i = self.lit_bufsize + self.t.sym_next;
        self.p.buf[i] = 0;
        self.p.buf[i + 1] = 0;
        self.p.buf[i + 2] = c;
        self.t.sym_next += 3;
        self.t.count_lit(c);
        self.t.sym_next == self.sym_end
    }

    /// `_tr_tally_dist`; `len` is the match length - MIN_MATCH.
    #[inline(always)]
    fn tally_dist(&mut self, dist: usize, len: usize) -> bool {
        let i = self.lit_bufsize + self.t.sym_next;
        self.p.buf[i] = dist as u8;
        self.p.buf[i + 1] = (dist >> 8) as u8;
        self.p.buf[i + 2] = len as u8;
        self.t.sym_next += 3;
        self.t.count_dist(dist, len as u8);
        self.t.sym_next == self.sym_end
    }

    /// `_tr_flush_block`, with the window slice C would pass.
    fn tr_flush_block(&mut self, buf: Option<usize>, stored_len: usize, last: bool) {
        let stored = buf.map(|b| &self.window[b..b + stored_len]);
        trees::flush_block(
            &mut self.p,
            &mut self.t,
            self.lit_bufsize,
            stored,
            stored_len,
            last,
            self.level,
            self.strategy == Z_FIXED,
        );
    }

    /// `FLUSH_BLOCK_ONLY`
    fn flush_block_only(&mut self, strm: &mut Strm, last: bool) {
        let buf = if self.block_start >= 0 {
            Some(self.block_start as usize)
        } else {
            None
        };
        let stored_len = (self.strstart as isize - self.block_start) as usize;
        self.tr_flush_block(buf, stored_len, last);
        self.block_start = self.strstart as isize;
        self.flush_pending(strm);
    }

    /// `deflate_stored`
    fn deflate_stored(&mut self, strm: &mut Strm, flush: i32) -> BlockState {
        let mut min_block = (self.pending_buf_size - 5).min(self.w_size);

        let mut last = false;
        let mut used = strm.avail_in();
        loop {
            let mut len = MAX_STORED;
            let mut have = (self.p.bi_valid as usize + 42) >> 3;
            if strm.avail_out() < have {
                break;
            }
            have = strm.avail_out() - have;
            let mut left = (self.strstart as isize - self.block_start) as usize;
            if len > left + strm.avail_in() {
                len = left + strm.avail_in();
            }
            if len > have {
                len = have;
            }

            if len < min_block
                && ((len == 0 && flush != Z_FINISH)
                    || flush == Z_NO_FLUSH
                    || len != left + strm.avail_in())
            {
                break;
            }

            last = flush == Z_FINISH && len == left + strm.avail_in();
            self.p.stored_block(&[], last);

            let pe = self.p.pending;
            self.p.buf[pe - 4] = len as u8;
            self.p.buf[pe - 3] = (len >> 8) as u8;
            self.p.buf[pe - 2] = !len as u8;
            self.p.buf[pe - 1] = (!len >> 8) as u8;

            self.flush_pending(strm);

            if left != 0 {
                if left > len {
                    left = len;
                }
                let bs = self.block_start as usize;
                let o = strm.next_out;
                strm.output[o..o + left].copy_from_slice(&self.window[bs..bs + left]);
                strm.next_out += left;
                self.total_out += left as u64;
                self.block_start += left as isize;
                len -= left;
            }

            if len != 0 {
                self.read_buf_out(strm, len);
                strm.next_out += len;
                self.total_out += len as u64;
            }
            if last {
                break;
            }
        }

        used -= strm.avail_in();
        if used != 0 {
            if used >= self.w_size {
                self.t.matches = 2;
                let start = strm.next_in - self.w_size;
                self.window[..self.w_size].copy_from_slice(&strm.input[start..strm.next_in]);
                self.strstart = self.w_size;
                self.insert = self.strstart;
            } else {
                if self.window_size - self.strstart <= used {
                    self.strstart -= self.w_size;
                    self.window
                        .copy_within(self.w_size..self.w_size + self.strstart, 0);
                    if self.t.matches < 2 {
                        self.t.matches += 1;
                    }
                    if self.insert > self.strstart {
                        self.insert = self.strstart;
                    }
                }
                let start = strm.next_in - used;
                self.window[self.strstart..self.strstart + used]
                    .copy_from_slice(&strm.input[start..strm.next_in]);
                self.strstart += used;
                self.insert += used.min(self.w_size - self.insert);
            }
            self.block_start = self.strstart as isize;
        }
        if self.high_water < self.strstart {
            self.high_water = self.strstart;
        }

        if last {
            return BlockState::FinishDone;
        }

        if flush != Z_NO_FLUSH
            && flush != Z_FINISH
            && strm.avail_in() == 0
            && self.strstart as isize == self.block_start
        {
            return BlockState::BlockDone;
        }

        let mut have = self.window_size - self.strstart;
        if strm.avail_in() > have && self.block_start >= self.w_size as isize {
            self.block_start -= self.w_size as isize;
            self.strstart -= self.w_size;
            self.window
                .copy_within(self.w_size..self.w_size + self.strstart, 0);
            if self.t.matches < 2 {
                self.t.matches += 1;
            }
            have += self.w_size;
            if self.insert > self.strstart {
                self.insert = self.strstart;
            }
        }
        if have > strm.avail_in() {
            have = strm.avail_in();
        }
        if have != 0 {
            self.read_buf_window(strm, self.strstart, have);
            self.strstart += have;
            self.insert += have.min(self.w_size - self.insert);
        }
        if self.high_water < self.strstart {
            self.high_water = self.strstart;
        }

        let have = (self.p.bi_valid as usize + 42) >> 3;
        let have = (self.pending_buf_size - have).min(MAX_STORED);
        min_block = have.min(self.w_size);
        let left = (self.strstart as isize - self.block_start) as usize;
        if left >= min_block
            || ((left != 0 || flush == Z_FINISH)
                && flush != Z_NO_FLUSH
                && strm.avail_in() == 0
                && left <= have)
        {
            let len = left.min(have);
            last = flush == Z_FINISH && strm.avail_in() == 0 && len == left;
            let bs = self.block_start as usize;
            self.p.stored_block(&self.window[bs..bs + len], last);
            self.block_start += len as isize;
            self.flush_pending(strm);
        }

        if last {
            BlockState::FinishStarted
        } else {
            BlockState::NeedMore
        }
    }

    /// `deflate_fast`
    fn deflate_fast(&mut self, strm: &mut Strm, flush: i32) -> BlockState {
        macro_rules! flush_block {
            ($last:expr) => {
                self.flush_block_only(strm, $last);
                if strm.avail_out() == 0 {
                    return if $last {
                        BlockState::FinishStarted
                    } else {
                        BlockState::NeedMore
                    };
                }
            };
        }
        let max_dist = self.w_size - MIN_LOOKAHEAD;
        loop {
            if self.lookahead < MIN_LOOKAHEAD {
                self.fill_window(strm);
                if self.lookahead < MIN_LOOKAHEAD && flush == Z_NO_FLUSH {
                    return BlockState::NeedMore;
                }
                if self.lookahead == 0 {
                    break;
                }
            }

            let mut hash_head = 0;
            if self.lookahead >= MIN_MATCH {
                hash_head = self.insert_string(self.strstart);
            }

            if hash_head != 0 && self.strstart.wrapping_sub(hash_head) <= max_dist {
                self.match_length = self.longest_match(hash_head);
            }
            let bflush;
            if self.match_length >= MIN_MATCH {
                bflush = self.tally_dist(
                    self.strstart - self.match_start,
                    self.match_length - MIN_MATCH,
                );
                self.lookahead -= self.match_length;

                if self.match_length <= self.max_lazy_match && self.lookahead >= MIN_MATCH {
                    self.match_length -= 1;
                    loop {
                        self.strstart += 1;
                        self.insert_string(self.strstart);
                        self.match_length -= 1;
                        if self.match_length == 0 {
                            break;
                        }
                    }
                    self.strstart += 1;
                } else {
                    self.strstart += self.match_length;
                    self.match_length = 0;
                    self.ins_h = self.window[self.strstart] as usize;
                    self.ins_h = self.update_hash(self.ins_h, self.window[self.strstart + 1]);
                }
            } else {
                bflush = self.tally_lit(self.window[self.strstart]);
                self.lookahead -= 1;
                self.strstart += 1;
            }
            if bflush {
                flush_block!(false);
            }
        }
        self.insert = self.strstart.min(MIN_MATCH - 1);
        if flush == Z_FINISH {
            flush_block!(true);
            return BlockState::FinishDone;
        }
        if self.t.sym_next != 0 {
            flush_block!(false);
        }
        BlockState::BlockDone
    }

    /// `deflate_slow`
    fn deflate_slow(&mut self, strm: &mut Strm, flush: i32) -> BlockState {
        macro_rules! flush_block {
            ($last:expr) => {
                self.flush_block_only(strm, $last);
                if strm.avail_out() == 0 {
                    return if $last {
                        BlockState::FinishStarted
                    } else {
                        BlockState::NeedMore
                    };
                }
            };
        }
        let max_dist = self.w_size - MIN_LOOKAHEAD;
        loop {
            if self.lookahead < MIN_LOOKAHEAD {
                self.fill_window(strm);
                if self.lookahead < MIN_LOOKAHEAD && flush == Z_NO_FLUSH {
                    return BlockState::NeedMore;
                }
                if self.lookahead == 0 {
                    break;
                }
            }

            let mut hash_head = 0;
            if self.lookahead >= MIN_MATCH {
                hash_head = self.insert_string(self.strstart);
            }

            self.prev_length = self.match_length;
            self.prev_match = self.match_start;
            self.match_length = MIN_MATCH - 1;

            if hash_head != 0
                && self.prev_length < self.max_lazy_match
                && self.strstart.wrapping_sub(hash_head) <= max_dist
            {
                self.match_length = self.longest_match(hash_head);

                if self.match_length <= 5
                    && (self.strategy == Z_FILTERED
                        || (self.match_length == MIN_MATCH
                            && self.strstart.wrapping_sub(self.match_start) > TOO_FAR))
                {
                    self.match_length = MIN_MATCH - 1;
                }
            }

            if self.prev_length >= MIN_MATCH && self.match_length <= self.prev_length {
                let max_insert = (self.strstart + self.lookahead).wrapping_sub(MIN_MATCH);

                let bflush = self.tally_dist(
                    self.strstart - 1 - self.prev_match,
                    self.prev_length - MIN_MATCH,
                );

                self.lookahead -= self.prev_length - 1;
                self.prev_length -= 2;
                loop {
                    self.strstart += 1;
                    if self.strstart <= max_insert {
                        self.insert_string(self.strstart);
                    }
                    self.prev_length -= 1;
                    if self.prev_length == 0 {
                        break;
                    }
                }
                self.match_available = false;
                self.match_length = MIN_MATCH - 1;
                self.strstart += 1;

                if bflush {
                    flush_block!(false);
                }
            } else if self.match_available {
                let bflush = self.tally_lit(self.window[self.strstart - 1]);
                if bflush {
                    self.flush_block_only(strm, false);
                }
                self.strstart += 1;
                self.lookahead -= 1;
                if strm.avail_out() == 0 {
                    return BlockState::NeedMore;
                }
            } else {
                self.match_available = true;
                self.strstart += 1;
                self.lookahead -= 1;
            }
        }
        if self.match_available {
            self.tally_lit(self.window[self.strstart - 1]);
            self.match_available = false;
        }
        self.insert = self.strstart.min(MIN_MATCH - 1);
        if flush == Z_FINISH {
            flush_block!(true);
            return BlockState::FinishDone;
        }
        if self.t.sym_next != 0 {
            flush_block!(false);
        }
        BlockState::BlockDone
    }

    /// `deflate_rle`
    fn deflate_rle(&mut self, strm: &mut Strm, flush: i32) -> BlockState {
        macro_rules! flush_block {
            ($last:expr) => {
                self.flush_block_only(strm, $last);
                if strm.avail_out() == 0 {
                    return if $last {
                        BlockState::FinishStarted
                    } else {
                        BlockState::NeedMore
                    };
                }
            };
        }
        loop {
            if self.lookahead <= MAX_MATCH {
                self.fill_window(strm);
                if self.lookahead <= MAX_MATCH && flush == Z_NO_FLUSH {
                    return BlockState::NeedMore;
                }
                if self.lookahead == 0 {
                    break;
                }
            }

            self.match_length = 0;
            if self.lookahead >= MIN_MATCH && self.strstart > 0 {
                let w = &self.window[self.strstart - 1..self.strstart + MAX_MATCH + 1];
                let prev = w[0];
                if prev == w[1] && prev == w[2] && prev == w[3] {
                    // C scans from strstart + 3 to the first byte != prev, stopping at
                    // strstart + MAX_MATCH (strend).
                    let mut k = 3;
                    while k < MAX_MATCH && w[k + 1] == prev {
                        k += 1;
                    }
                    self.match_length = k.min(self.lookahead);
                }
            }

            let bflush;
            if self.match_length >= MIN_MATCH {
                bflush = self.tally_dist(1, self.match_length - MIN_MATCH);
                self.lookahead -= self.match_length;
                self.strstart += self.match_length;
                self.match_length = 0;
            } else {
                bflush = self.tally_lit(self.window[self.strstart]);
                self.lookahead -= 1;
                self.strstart += 1;
            }
            if bflush {
                flush_block!(false);
            }
        }
        self.insert = 0;
        if flush == Z_FINISH {
            flush_block!(true);
            return BlockState::FinishDone;
        }
        if self.t.sym_next != 0 {
            flush_block!(false);
        }
        BlockState::BlockDone
    }

    /// `deflate_huff`
    fn deflate_huff(&mut self, strm: &mut Strm, flush: i32) -> BlockState {
        macro_rules! flush_block {
            ($last:expr) => {
                self.flush_block_only(strm, $last);
                if strm.avail_out() == 0 {
                    return if $last {
                        BlockState::FinishStarted
                    } else {
                        BlockState::NeedMore
                    };
                }
            };
        }
        loop {
            if self.lookahead == 0 {
                self.fill_window(strm);
                if self.lookahead == 0 {
                    if flush == Z_NO_FLUSH {
                        return BlockState::NeedMore;
                    }
                    break;
                }
            }
            self.match_length = 0;
            let bflush = self.tally_lit(self.window[self.strstart]);
            self.lookahead -= 1;
            self.strstart += 1;
            if bflush {
                flush_block!(false);
            }
        }
        self.insert = 0;
        if flush == Z_FINISH {
            flush_block!(true);
            return BlockState::FinishDone;
        }
        if self.t.sym_next != 0 {
            flush_block!(false);
        }
        BlockState::BlockDone
    }
}

/// The match length `longest_match` computes for a candidate whose first two bytes (and the bytes
/// at the current best length) already agree: the first offset in `3..MAX_MATCH` where the two
/// strings differ, or MAX_MATCH. Offset 2 is not compared, as in C. Both slices are
/// `MAX_MATCH + 1` long.
#[inline(always)]
fn match_len(scan: &[u8], m: &[u8]) -> usize {
    let scan = &scan[..MAX_MATCH + 1];
    let m = &m[..MAX_MATCH + 1];
    // 8 bytes at a time from offset 3: 3 + 8 * 31 = 251, then the byte loop to MAX_MATCH.
    let mut k = 3;
    while k + 8 <= MAX_MATCH {
        let a = u64::from_le_bytes(scan[k..k + 8].try_into().unwrap());
        let b = u64::from_le_bytes(m[k..k + 8].try_into().unwrap());
        let x = a ^ b;
        if x != 0 {
            return k + (x.trailing_zeros() / 8) as usize;
        }
        k += 8;
    }
    while k < MAX_MATCH {
        if scan[k] != m[k] {
            return k;
        }
        k += 1;
    }
    MAX_MATCH
}
