// Rust port of madler zlib 1.3.2 deflate.c/trees.c (Copyright (C) 1995-2024 Jean-loup Gailly
// and Mark Adler), zlib licence.
//
// This file ports trees.c (Huffman tree construction, the bit writer and block emission) and the
// parts of deflate.h it needs. Default build only: no LIT_MEM (one 3-byte-per-symbol `sym_buf`
// overlaid on `pending_buf`), no ZLIB_DEBUG, no FORCE_STATIC / FORCE_STORED, no GEN_TREES_H. The
// static tables (`trees.h` in C) are computed at compile time by the same algorithm as
// `tr_static_init`.
//
// C's `ct_data` is a pair of unions (`Freq`/`Code` and `Dad`/`Len`). The union sharing is
// observable (for example `gen_bitlen` reads `tree[tree[n].Dad].Len`), so each tree is kept as
// two `u16` arrays, `fc` (Freq/Code) and `dl` (Dad/Len), exactly as the C memory is shared.

use alloc::vec::Vec;

pub(super) const LENGTH_CODES: usize = 29;
pub(super) const LITERALS: usize = 256;
pub(super) const L_CODES: usize = LITERALS + 1 + LENGTH_CODES;
pub(super) const D_CODES: usize = 30;
pub(super) const BL_CODES: usize = 19;
pub(super) const HEAP_SIZE: usize = 2 * L_CODES + 1;
const MAX_BITS: usize = 15;
const MAX_BL_BITS: i32 = 7;
const END_BLOCK: usize = 256;
const REP_3_6: usize = 16;
const REPZ_3_10: usize = 17;
const REPZ_11_138: usize = 18;

const STORED_BLOCK: u32 = 0;
const STATIC_TREES: u32 = 1;
const DYN_TREES: u32 = 2;

pub(super) const MIN_MATCH: usize = 3;
pub(super) const MAX_MATCH: usize = 258;

const EXTRA_LBITS: [i32; LENGTH_CODES] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const EXTRA_DBITS: [i32; D_CODES] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];
const EXTRA_BLBITS: [i32; BL_CODES] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 3, 7];
const BL_ORDER: [u8; BL_CODES] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

// ---- static tables (trees.h), built by the tr_static_init algorithm at compile time ----

const fn bi_reverse(mut code: u32, mut len: i32) -> u32 {
    let mut res = 0u32;
    loop {
        res |= code & 1;
        code >>= 1;
        res <<= 1;
        len -= 1;
        if len <= 0 {
            break;
        }
    }
    res >> 1
}

pub(super) struct StaticTables {
    pub(super) length_code: [u8; MAX_MATCH - MIN_MATCH + 1],
    pub(super) dist_code: [u8; 512],
    base_length: [i32; LENGTH_CODES],
    base_dist: [i32; D_CODES],
    ltree_code: [u16; L_CODES + 2],
    ltree_len: [u16; L_CODES + 2],
    dtree_code: [u16; D_CODES],
    dtree_len: [u16; D_CODES],
}

const fn build_static_tables() -> StaticTables {
    let mut length_code = [0u8; MAX_MATCH - MIN_MATCH + 1];
    let mut dist_code = [0u8; 512];
    let mut base_length = [0i32; LENGTH_CODES];
    let mut base_dist = [0i32; D_CODES];

    let mut length = 0usize;
    let mut code = 0usize;
    while code < LENGTH_CODES - 1 {
        base_length[code] = length as i32;
        let mut n = 0;
        while n < (1 << EXTRA_LBITS[code]) {
            length_code[length] = code as u8;
            length += 1;
            n += 1;
        }
        code += 1;
    }
    // length 255 (match length 258) is code 285, not 284 + 5 extra bits
    length_code[length - 1] = code as u8;

    let mut dist = 0usize;
    code = 0;
    while code < 16 {
        base_dist[code] = dist as i32;
        let mut n = 0;
        while n < (1 << EXTRA_DBITS[code]) {
            dist_code[dist] = code as u8;
            dist += 1;
            n += 1;
        }
        code += 1;
    }
    dist >>= 7;
    while code < D_CODES {
        base_dist[code] = (dist << 7) as i32;
        let mut n = 0;
        while n < (1 << (EXTRA_DBITS[code] - 7)) {
            dist_code[256 + dist] = code as u8;
            dist += 1;
            n += 1;
        }
        code += 1;
    }

    let mut bl_count = [0u16; MAX_BITS + 1];
    let mut ltree_len = [0u16; L_CODES + 2];
    let mut n = 0;
    while n <= 143 {
        ltree_len[n] = 8;
        bl_count[8] += 1;
        n += 1;
    }
    while n <= 255 {
        ltree_len[n] = 9;
        bl_count[9] += 1;
        n += 1;
    }
    while n <= 279 {
        ltree_len[n] = 7;
        bl_count[7] += 1;
        n += 1;
    }
    while n <= 287 {
        ltree_len[n] = 8;
        bl_count[8] += 1;
        n += 1;
    }
    // gen_codes(static_ltree, L_CODES + 1, bl_count)
    let mut ltree_code = [0u16; L_CODES + 2];
    let mut next_code = [0u16; MAX_BITS + 1];
    let mut c = 0u32;
    let mut bits = 1;
    while bits <= MAX_BITS {
        c = (c + bl_count[bits - 1] as u32) << 1;
        next_code[bits] = c as u16;
        bits += 1;
    }
    n = 0;
    while n <= L_CODES + 1 {
        let len = ltree_len[n] as usize;
        if len != 0 {
            ltree_code[n] = bi_reverse(next_code[len] as u32, len as i32) as u16;
            next_code[len] += 1;
        }
        n += 1;
    }

    let mut dtree_code = [0u16; D_CODES];
    let dtree_len = [5u16; D_CODES];
    n = 0;
    while n < D_CODES {
        dtree_code[n] = bi_reverse(n as u32, 5) as u16;
        n += 1;
    }

    StaticTables {
        length_code,
        dist_code,
        base_length,
        base_dist,
        ltree_code,
        ltree_len,
        dtree_code,
        dtree_len,
    }
}

pub(super) static TABLES: StaticTables = build_static_tables();

#[inline(always)]
pub(super) fn d_code(dist: usize) -> usize {
    if dist < 256 {
        TABLES.dist_code[dist] as usize
    } else {
        TABLES.dist_code[256 + (dist >> 7)] as usize
    }
}

// ---- trees ----

/// One `ct_data` array: `fc` is the Freq/Code union, `dl` the Dad/Len union.
#[derive(Clone)]
pub(super) struct Tree<const N: usize> {
    pub(super) fc: [u16; N],
    pub(super) dl: [u16; N],
}

impl<const N: usize> Tree<N> {
    pub(super) const fn new() -> Self {
        Self {
            fc: [0; N],
            dl: [0; N],
        }
    }
}

struct StaticDesc {
    static_len: Option<&'static [u16]>,
    extra_bits: &'static [i32],
    extra_base: usize,
    elems: usize,
    max_length: i32,
}

static STATIC_L_DESC: StaticDesc = StaticDesc {
    static_len: Some(&TABLES.ltree_len),
    extra_bits: &EXTRA_LBITS,
    extra_base: LITERALS + 1,
    elems: L_CODES,
    max_length: MAX_BITS as i32,
};
static STATIC_D_DESC: StaticDesc = StaticDesc {
    static_len: Some(&TABLES.dtree_len),
    extra_bits: &EXTRA_DBITS,
    extra_base: 0,
    elems: D_CODES,
    max_length: MAX_BITS as i32,
};
static STATIC_BL_DESC: StaticDesc = StaticDesc {
    static_len: None,
    extra_bits: &EXTRA_BLBITS,
    extra_base: 0,
    elems: BL_CODES,
    max_length: MAX_BL_BITS,
};

/// The heap and counters shared by every tree build (`deflate_state` fields in C).
#[derive(Clone)]
struct Heap {
    heap: [i32; HEAP_SIZE],
    heap_len: usize,
    heap_max: usize,
    depth: [u8; HEAP_SIZE],
    bl_count: [u16; MAX_BITS + 1],
    /// `ulg` in C; kept modulo 2^64 with wrapping arithmetic. Intermediate values can wrap (the
    /// `opt_len--` for a forced node); the final per-block value is small, so it is the same as
    /// with a 32-bit `ulg`.
    opt_len: u64,
    static_len: u64,
}

/// The trees.c part of `deflate_state`.
#[derive(Clone)]
pub(super) struct Trees {
    dyn_ltree: Tree<HEAP_SIZE>,
    dyn_dtree: Tree<{ 2 * D_CODES + 1 }>,
    bl_tree: Tree<{ 2 * BL_CODES + 1 }>,
    l_max_code: i32,
    d_max_code: i32,
    h: Heap,
    pub(super) sym_next: usize,
    pub(super) matches: u32,
}

impl Trees {
    pub(super) fn new() -> Self {
        Self {
            dyn_ltree: Tree::new(),
            dyn_dtree: Tree::new(),
            bl_tree: Tree::new(),
            l_max_code: 0,
            d_max_code: 0,
            h: Heap {
                heap: [0; HEAP_SIZE],
                heap_len: 0,
                heap_max: 0,
                depth: [0; HEAP_SIZE],
                bl_count: [0; MAX_BITS + 1],
                opt_len: 0,
                static_len: 0,
            },
            sym_next: 0,
            matches: 0,
        }
    }

    /// `init_block`
    pub(super) fn init_block(&mut self) {
        self.dyn_ltree.fc[..L_CODES].fill(0);
        self.dyn_dtree.fc[..D_CODES].fill(0);
        self.bl_tree.fc[..BL_CODES].fill(0);
        self.dyn_ltree.fc[END_BLOCK] = 1;
        self.h.opt_len = 0;
        self.h.static_len = 0;
        self.sym_next = 0;
        self.matches = 0;
    }

    #[inline(always)]
    pub(super) fn count_lit(&mut self, c: u8) {
        self.dyn_ltree.fc[c as usize] = self.dyn_ltree.fc[c as usize].wrapping_add(1);
    }

    /// Frequency update half of `_tr_tally_dist` (`dist` is the distance, not distance - 1).
    #[inline(always)]
    pub(super) fn count_dist(&mut self, dist: usize, len: u8) {
        let lc = TABLES.length_code[len as usize] as usize + LITERALS + 1;
        self.dyn_ltree.fc[lc] = self.dyn_ltree.fc[lc].wrapping_add(1);
        let dc = d_code(dist - 1);
        self.dyn_dtree.fc[dc] = self.dyn_dtree.fc[dc].wrapping_add(1);
    }
}

#[inline(always)]
fn smaller(fc: &[u16], depth: &[u8; HEAP_SIZE], n: usize, m: usize) -> bool {
    fc[n] < fc[m] || (fc[n] == fc[m] && depth[n] <= depth[m])
}

/// `pqdownheap`
fn pqdownheap(h: &mut Heap, fc: &[u16], mut k: usize) {
    let v = h.heap[k];
    let mut j = k << 1;
    while j <= h.heap_len {
        if j < h.heap_len && smaller(fc, &h.depth, h.heap[j + 1] as usize, h.heap[j] as usize) {
            j += 1;
        }
        if smaller(fc, &h.depth, v as usize, h.heap[j] as usize) {
            break;
        }
        h.heap[k] = h.heap[j];
        k = j;
        j <<= 1;
    }
    h.heap[k] = v;
}

/// `gen_bitlen`
fn gen_bitlen(h: &mut Heap, fc: &[u16], dl: &mut [u16], max_code: i32, desc: &StaticDesc) {
    let stree = desc.static_len;
    let extra = desc.extra_bits;
    let base = desc.extra_base as i32;
    let max_length = desc.max_length;
    let mut overflow = 0i32;

    h.bl_count = [0; MAX_BITS + 1];

    dl[h.heap[h.heap_max] as usize] = 0; // root of the heap

    let mut hh = h.heap_max + 1;
    while hh < HEAP_SIZE {
        let n = h.heap[hh] as usize;
        let mut bits = dl[dl[n] as usize] as i32 + 1;
        if bits > max_length {
            bits = max_length;
            overflow += 1;
        }
        dl[n] = bits as u16;
        hh += 1;
        if n as i32 > max_code {
            continue; // not a leaf node
        }
        h.bl_count[bits as usize] += 1;
        let mut xbits = 0;
        if n as i32 >= base {
            xbits = extra[n - base as usize];
        }
        let f = fc[n] as u64;
        h.opt_len = h.opt_len.wrapping_add(f * (bits + xbits) as u64);
        if let Some(stree) = stree {
            h.static_len = h
                .static_len
                .wrapping_add(f * (stree[n] as i32 + xbits) as u64);
        }
    }
    if overflow == 0 {
        return;
    }

    // Find the first bit length which could increase:
    loop {
        let mut bits = (max_length - 1) as usize;
        while h.bl_count[bits] == 0 {
            bits -= 1;
        }
        h.bl_count[bits] -= 1;
        h.bl_count[bits + 1] += 2;
        h.bl_count[max_length as usize] -= 1;
        overflow -= 2;
        if overflow <= 0 {
            break;
        }
    }

    // Recompute all bit lengths, scanning in increasing frequency. hh == HEAP_SIZE here.
    let mut hh = HEAP_SIZE;
    let mut bits = max_length;
    while bits != 0 {
        let mut n = h.bl_count[bits as usize];
        while n != 0 {
            hh -= 1;
            let m = h.heap[hh] as usize;
            if m as i32 > max_code {
                continue;
            }
            if dl[m] as u32 != bits as u32 {
                // ((ulg)bits - tree[m].Len) * tree[m].Freq, modulo 2^N
                let delta = (bits as u64).wrapping_sub(dl[m] as u64);
                h.opt_len = h.opt_len.wrapping_add(delta.wrapping_mul(fc[m] as u64));
                dl[m] = bits as u16;
            }
            n -= 1;
        }
        bits -= 1;
    }
}

/// `gen_codes`
fn gen_codes(fc: &mut [u16], dl: &[u16], max_code: i32, bl_count: &[u16; MAX_BITS + 1]) {
    let mut next_code = [0u16; MAX_BITS + 1];
    let mut code = 0u32;
    for bits in 1..=MAX_BITS {
        code = (code + bl_count[bits - 1] as u32) << 1;
        next_code[bits] = code as u16;
    }
    let mut n = 0i32;
    while n <= max_code {
        let len = dl[n as usize] as usize;
        if len != 0 {
            fc[n as usize] = bi_reverse(next_code[len] as u32, len as i32) as u16;
            next_code[len] = next_code[len].wrapping_add(1);
        }
        n += 1;
    }
}

/// `build_tree`; returns `max_code`.
fn build_tree(h: &mut Heap, fc: &mut [u16], dl: &mut [u16], desc: &StaticDesc) -> i32 {
    let stree = desc.static_len;
    let elems = desc.elems;
    let mut max_code: i32 = -1;

    h.heap_len = 0;
    h.heap_max = HEAP_SIZE;

    for n in 0..elems {
        if fc[n] != 0 {
            h.heap_len += 1;
            h.heap[h.heap_len] = n as i32;
            max_code = n as i32;
            h.depth[n] = 0;
        } else {
            dl[n] = 0;
        }
    }

    // Force at least two codes of non-zero frequency.
    while h.heap_len < 2 {
        let node = if max_code < 2 {
            max_code += 1;
            max_code as usize
        } else {
            0
        };
        h.heap_len += 1;
        h.heap[h.heap_len] = node as i32;
        fc[node] = 1;
        h.depth[node] = 0;
        h.opt_len = h.opt_len.wrapping_sub(1);
        if let Some(stree) = stree {
            h.static_len = h.static_len.wrapping_sub(stree[node] as u64);
        }
    }

    let mut n = h.heap_len / 2;
    while n >= 1 {
        pqdownheap(h, fc, n);
        n -= 1;
    }

    let mut node = elems;
    loop {
        // pqremove(s, tree, n)
        let n = h.heap[1] as usize;
        h.heap[1] = h.heap[h.heap_len];
        h.heap_len -= 1;
        pqdownheap(h, fc, 1);

        let m = h.heap[1] as usize;

        h.heap_max -= 1;
        h.heap[h.heap_max] = n as i32;
        h.heap_max -= 1;
        h.heap[h.heap_max] = m as i32;

        fc[node] = fc[n].wrapping_add(fc[m]);
        let d = if h.depth[n] >= h.depth[m] {
            h.depth[n]
        } else {
            h.depth[m]
        };
        h.depth[node] = d.wrapping_add(1);
        dl[n] = node as u16;
        dl[m] = node as u16;

        h.heap[1] = node as i32;
        node += 1;
        pqdownheap(h, fc, 1);

        if h.heap_len < 2 {
            break;
        }
    }

    h.heap_max -= 1;
    h.heap[h.heap_max] = h.heap[1];

    gen_bitlen(h, fc, dl, max_code, desc);
    gen_codes(fc, dl, max_code, &h.bl_count);
    max_code
}

/// `scan_tree`
fn scan_tree(bl_fc: &mut [u16], dl: &mut [u16], max_code: i32) {
    let mut prevlen: i32 = -1;
    let mut nextlen = dl[0] as i32;
    let mut count = 0i32;
    let mut max_count = 7;
    let mut min_count = 4;

    if nextlen == 0 {
        max_count = 138;
        min_count = 3;
    }
    dl[(max_code + 1) as usize] = 0xffff; // guard

    for n in 0..=max_code as usize {
        let curlen = nextlen;
        nextlen = dl[n + 1] as i32;
        count += 1;
        if count < max_count && curlen == nextlen {
            continue;
        } else if count < min_count {
            bl_fc[curlen as usize] = bl_fc[curlen as usize].wrapping_add(count as u16);
        } else if curlen != 0 {
            if curlen != prevlen {
                bl_fc[curlen as usize] = bl_fc[curlen as usize].wrapping_add(1);
            }
            bl_fc[REP_3_6] = bl_fc[REP_3_6].wrapping_add(1);
        } else if count <= 10 {
            bl_fc[REPZ_3_10] = bl_fc[REPZ_3_10].wrapping_add(1);
        } else {
            bl_fc[REPZ_11_138] = bl_fc[REPZ_11_138].wrapping_add(1);
        }
        count = 0;
        prevlen = curlen;
        if nextlen == 0 {
            max_count = 138;
            min_count = 3;
        } else if curlen == nextlen {
            max_count = 6;
            min_count = 3;
        } else {
            max_count = 7;
            min_count = 4;
        }
    }
}

// ---- bit writer and pending buffer ----

/// `pending_buf` with its overlaid `sym_buf`, and the bit buffer.
pub(super) struct Pending {
    /// `lit_bufsize * 4` bytes, as in C. `sym_buf` lives at offset `lit_bufsize` (see deflateInit2_
    /// in deflate.c for why the overlay is safe; it is kept so that the memory behaves identically).
    pub(super) buf: Vec<u8>,
    pub(super) pending: usize,
    pub(super) pending_out: usize,
    pub(super) bi_buf: u16,
    pub(super) bi_valid: i32,
}

impl Pending {
    #[inline(always)]
    pub(super) fn put_byte(&mut self, c: u8) {
        self.buf[self.pending] = c;
        self.pending += 1;
    }

    /// `put_short`: LSB first.
    #[inline(always)]
    fn put_short(&mut self, w: u16) {
        self.buf[self.pending] = w as u8;
        self.buf[self.pending + 1] = (w >> 8) as u8;
        self.pending += 2;
    }

    /// `putShortMSB` (deflate.c)
    pub(super) fn put_short_msb(&mut self, b: u32) {
        self.put_byte((b >> 8) as u8);
        self.put_byte(b as u8);
    }

    /// `send_bits` (the non-debug macro). `length` is 1..=16.
    #[inline(always)]
    pub(super) fn send_bits(&mut self, value: u32, length: i32) {
        if self.bi_valid > 16 - length {
            let val = value as u16 as u32;
            self.bi_buf |= (val << self.bi_valid) as u16;
            let b = self.bi_buf;
            self.put_short(b);
            self.bi_buf = (val >> (16 - self.bi_valid)) as u16;
            self.bi_valid += length - 16;
        } else {
            self.bi_buf |= ((value as u16 as u32) << self.bi_valid) as u16;
            self.bi_valid += length;
        }
    }

    /// `bi_flush`
    pub(super) fn bi_flush(&mut self) {
        if self.bi_valid == 16 {
            let b = self.bi_buf;
            self.put_short(b);
            self.bi_buf = 0;
            self.bi_valid = 0;
        } else if self.bi_valid >= 8 {
            self.put_byte(self.bi_buf as u8);
            self.bi_buf >>= 8;
            self.bi_valid -= 8;
        }
    }

    /// `bi_windup` (`bi_used`, read only by deflateUsed(), is not kept)
    fn bi_windup(&mut self) {
        if self.bi_valid > 8 {
            let b = self.bi_buf;
            self.put_short(b);
        } else if self.bi_valid > 0 {
            self.put_byte(self.bi_buf as u8);
        }
        self.bi_buf = 0;
        self.bi_valid = 0;
    }

    /// `_tr_stored_block`
    pub(super) fn stored_block(&mut self, data: &[u8], last: bool) {
        let stored_len = data.len();
        self.send_bits((STORED_BLOCK << 1) + last as u32, 3);
        self.bi_windup();
        self.put_short(stored_len as u16);
        self.put_short(!(stored_len as u16));
        self.buf[self.pending..self.pending + stored_len].copy_from_slice(data);
        self.pending += stored_len;
    }

    /// `_tr_align`
    pub(super) fn align(&mut self) {
        self.send_bits(STATIC_TREES << 1, 3);
        self.send_bits(
            TABLES.ltree_code[END_BLOCK] as u32,
            TABLES.ltree_len[END_BLOCK] as i32,
        );
        self.bi_flush();
    }

    /// `send_tree`
    fn send_tree(&mut self, bl: &Tree<{ 2 * BL_CODES + 1 }>, dl: &[u16], max_code: i32) {
        let mut prevlen: i32 = -1;
        let mut nextlen = dl[0] as i32;
        let mut count = 0i32;
        let mut max_count = 7;
        let mut min_count = 4;

        if nextlen == 0 {
            max_count = 138;
            min_count = 3;
        }

        macro_rules! send_code {
            ($c:expr) => {{
                let c = $c as usize;
                self.send_bits(bl.fc[c] as u32, bl.dl[c] as i32);
            }};
        }

        for n in 0..=max_code as usize {
            let curlen = nextlen;
            nextlen = dl[n + 1] as i32;
            count += 1;
            if count < max_count && curlen == nextlen {
                continue;
            } else if count < min_count {
                loop {
                    send_code!(curlen);
                    count -= 1;
                    if count == 0 {
                        break;
                    }
                }
            } else if curlen != 0 {
                if curlen != prevlen {
                    send_code!(curlen);
                    count -= 1;
                }
                send_code!(REP_3_6);
                self.send_bits((count - 3) as u32, 2);
            } else if count <= 10 {
                send_code!(REPZ_3_10);
                self.send_bits((count - 3) as u32, 3);
            } else {
                send_code!(REPZ_11_138);
                self.send_bits((count - 11) as u32, 7);
            }
            count = 0;
            prevlen = curlen;
            if nextlen == 0 {
                max_count = 138;
                min_count = 3;
            } else if curlen == nextlen {
                max_count = 6;
                min_count = 3;
            } else {
                max_count = 7;
                min_count = 4;
            }
        }
    }

    /// `compress_block`: the symbols are read from `buf[sym_buf..sym_buf + sym_next]`, the same
    /// buffer the codes are written to (the C overlay).
    fn compress_block(
        &mut self,
        sym_buf: usize,
        sym_next: usize,
        lcode: &[u16],
        llen: &[u16],
        dcode: &[u16],
        dlen: &[u16],
    ) {
        let mut sx = 0usize;
        while sx < sym_next {
            let p = sym_buf + sx;
            let mut dist = self.buf[p] as usize | (self.buf[p + 1] as usize) << 8;
            let mut lc = self.buf[p + 2] as usize;
            sx += 3;
            if dist == 0 {
                self.send_bits(lcode[lc] as u32, llen[lc] as i32);
            } else {
                let code = TABLES.length_code[lc] as usize;
                self.send_bits(
                    lcode[code + LITERALS + 1] as u32,
                    llen[code + LITERALS + 1] as i32,
                );
                let extra = EXTRA_LBITS[code];
                if extra != 0 {
                    lc -= TABLES.base_length[code] as usize;
                    self.send_bits(lc as u32, extra);
                }
                dist -= 1;
                let code = d_code(dist);
                self.send_bits(dcode[code] as u32, dlen[code] as i32);
                let extra = EXTRA_DBITS[code];
                if extra != 0 {
                    dist -= TABLES.base_dist[code] as usize;
                    self.send_bits(dist as u32, extra);
                }
            }
        }
        self.send_bits(lcode[END_BLOCK] as u32, llen[END_BLOCK] as i32);
    }
}

/// `build_bl_tree`; returns `max_blindex`.
fn build_bl_tree(t: &mut Trees) -> usize {
    scan_tree(&mut t.bl_tree.fc, &mut t.dyn_ltree.dl, t.l_max_code);
    scan_tree(&mut t.bl_tree.fc, &mut t.dyn_dtree.dl, t.d_max_code);

    build_tree(
        &mut t.h,
        &mut t.bl_tree.fc,
        &mut t.bl_tree.dl,
        &STATIC_BL_DESC,
    );

    let mut max_blindex = BL_CODES - 1;
    while max_blindex >= 3 {
        if t.bl_tree.dl[BL_ORDER[max_blindex] as usize] != 0 {
            break;
        }
        max_blindex -= 1;
    }
    t.h.opt_len =
        t.h.opt_len
            .wrapping_add(3 * (max_blindex as u64 + 1) + 5 + 5 + 4);
    max_blindex
}

/// `send_all_trees`
fn send_all_trees(p: &mut Pending, t: &Trees, lcodes: i32, dcodes: i32, blcodes: usize) {
    p.send_bits((lcodes - 257) as u32, 5);
    p.send_bits((dcodes - 1) as u32, 5);
    p.send_bits((blcodes - 4) as u32, 4);
    for &o in BL_ORDER.iter().take(blcodes) {
        p.send_bits(t.bl_tree.dl[o as usize] as u32, 3);
    }
    p.send_tree(&t.bl_tree, &t.dyn_ltree.dl, lcodes - 1);
    p.send_tree(&t.bl_tree, &t.dyn_dtree.dl, dcodes - 1);
}

/// `_tr_flush_block`. `stored` is `buf`/`stored_len` (`None` when `buf` would be NULL, with the
/// length that C would pass); `level`/`strategy` are the stream's.
#[allow(clippy::too_many_arguments)]
pub(super) fn flush_block(
    p: &mut Pending,
    t: &mut Trees,
    sym_buf: usize,
    stored: Option<&[u8]>,
    stored_len: usize,
    last: bool,
    level: i32,
    fixed: bool,
) {
    let mut opt_lenb: u64;
    let static_lenb: u64;
    let mut max_blindex = 0usize;

    if level > 0 {
        // detect_data_type() only sets strm->data_type, which does not affect the output.
        t.l_max_code = build_tree(
            &mut t.h,
            &mut t.dyn_ltree.fc,
            &mut t.dyn_ltree.dl,
            &STATIC_L_DESC,
        );
        t.d_max_code = build_tree(
            &mut t.h,
            &mut t.dyn_dtree.fc,
            &mut t.dyn_dtree.dl,
            &STATIC_D_DESC,
        );
        max_blindex = build_bl_tree(t);

        opt_lenb = t.h.opt_len.wrapping_add(3 + 7) >> 3;
        static_lenb = t.h.static_len.wrapping_add(3 + 7) >> 3;

        if static_lenb <= opt_lenb || fixed {
            opt_lenb = static_lenb;
        }
    } else {
        opt_lenb = stored_len as u64 + 5;
        static_lenb = opt_lenb;
    }

    match stored {
        Some(buf) if stored_len as u64 + 4 <= opt_lenb => {
            p.stored_block(buf, last);
        }
        _ if static_lenb == opt_lenb => {
            p.send_bits((STATIC_TREES << 1) + last as u32, 3);
            p.compress_block(
                sym_buf,
                t.sym_next,
                &TABLES.ltree_code,
                &TABLES.ltree_len,
                &TABLES.dtree_code,
                &TABLES.dtree_len,
            );
        }
        _ => {
            p.send_bits((DYN_TREES << 1) + last as u32, 3);
            send_all_trees(p, t, t.l_max_code + 1, t.d_max_code + 1, max_blindex + 1);
            p.compress_block(
                sym_buf,
                t.sym_next,
                &t.dyn_ltree.fc,
                &t.dyn_ltree.dl,
                &t.dyn_dtree.fc,
                &t.dyn_dtree.dl,
            );
        }
    }
    t.init_block();

    if last {
        p.bi_windup();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Spot values from madler zlib 1.3.2 trees.h.
    #[test]
    fn static_tables_match_trees_h() {
        assert_eq!(TABLES.ltree_code[0], 12);
        assert_eq!(TABLES.ltree_len[0], 8);
        assert_eq!(TABLES.ltree_code[144], 19);
        assert_eq!(TABLES.ltree_len[144], 9);
        assert_eq!(TABLES.ltree_code[256], 0);
        assert_eq!(TABLES.ltree_len[256], 7);
        assert_eq!(TABLES.ltree_code[287], 227);
        assert_eq!(TABLES.dtree_code[1], 16);
        assert_eq!(TABLES.dist_code[511], 29);
        assert_eq!(TABLES.length_code[255], 28);
        assert_eq!(TABLES.length_code[254], 27);
        assert_eq!(TABLES.base_length[28], 0);
        assert_eq!(TABLES.base_dist[29], 24576);
    }
}
