#![forbid(unsafe_code)]

use crate::{Code, ENOUGH_DISTS, ENOUGH_LENS};

pub(crate) enum CodeType {
    Codes,
    Lens,
    Dists,
}

const MAX_BITS: usize = 15;

/// Length codes 257..285 base
const LBASE: [u16; 31] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258, 0, 0,
];
/// Length codes 257..285 extra
const LEXT: [u8; 31] = [
    16, 16, 16, 16, 16, 16, 16, 16, 17, 17, 17, 17, 18, 18, 18, 18, 19, 19, 19, 19, 20, 20, 20, 20,
    21, 21, 21, 21, 16, 77, 202,
];
/// Distance codes 0..29 base
const DBASE: [u16; 32] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577, 0, 0,
];
/// Distance codes 0..29 extra
const DEXT: [u8; 32] = [
    16, 16, 16, 16, 17, 17, 18, 18, 19, 19, 20, 20, 21, 21, 22, 22, 23, 23, 24, 24, 25, 25, 26, 26,
    27, 27, 28, 28, 29, 29, 64, 64,
];

#[repr(i32)]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum InflateTable {
    EnoughIsNotEnough = 1,
    Success { root: usize, used: usize } = 0,
    InvalidCode = -1,
}

pub(crate) fn inflate_table(
    codetype: CodeType,
    lens: &[u16],
    table: &mut [Code],
    bits: usize,
    work: &mut [u16],
) -> InflateTable {
    // number of codes of each length
    let mut count = [0u16; MAX_BITS + 1];

    // Count every length, zeros included, so the loop over
    // up to 320 lengths has no data-dependent branch; then find the shortest and longest used
    // length from the 15-entry histogram. Same min/max as tracking them per symbol.
    for &len in lens {
        count[usize::from(len)] += 1;
    }

    let mut max = MAX_BITS;
    while max > 0 && count[max] == 0 {
        max -= 1;
    }

    let mut min = 1;
    while min < max && count[min] == 0 {
        min += 1;
    }

    if max == 0 {
        // no symbols to code at all
        let code = Code {
            op: 64,
            bits: 1,
            val: 0,
        };

        table[0] = code;
        table[1] = code;

        return InflateTable::Success { root: 1, used: 2 };
    }

    // NOTE: if max != 0, then min has been set to a value <= max.
    let root = bits.clamp(min, max);

    /* check for an over-subscribed or incomplete set of lengths */
    let mut left = 1u32;
    for &sym in &count[1..] {
        left = match (left << 1).checked_sub(u32::from(sym)) {
            None => return InflateTable::InvalidCode, // over-subscribed
            Some(v) => v,
        };
    }

    if left > 0 && (matches!(codetype, CodeType::Codes) || max != 1) {
        // incomplete set
        return InflateTable::InvalidCode;
    }

    /* generate offsets into symbol table for each length for sorting */

    // offsets in table for each length; unused symbols (length 0) sort to the front
    let mut offs = [0u16; MAX_BITS + 1];
    for len in 0..MAX_BITS {
        offs[len + 1] = offs[len] + count[len];
    }

    /* sort symbols by length, by symbol order within each length */
    for (sym, len) in lens.iter().copied().enumerate() {
        let offset = &mut offs[usize::from(len)];
        work[usize::from(*offset)] = sym as u16;
        *offset += 1;
    }

    let (base, extra, match_) = match codetype {
        CodeType::Codes => (&[] as &[_], &[] as &[_], 20),
        CodeType::Lens => (&LBASE[..], &LEXT[..], 257),
        CodeType::Dists => (&DBASE[..], &DEXT[..], 0),
    };

    let mut used = 1 << root;

    /* check available table space */
    if matches!(codetype, CodeType::Lens) && used > ENOUGH_LENS {
        return InflateTable::EnoughIsNotEnough;
    }

    if matches!(codetype, CodeType::Dists) && used > ENOUGH_DISTS {
        return InflateTable::EnoughIsNotEnough;
    }

    let mut huff = 0; // starting code
    let mut sym = usize::from(count[0]); // the first used symbol in `work`
    let mut len = min;
    let mut next = 0usize; // index into `table`
    let mut curr = root;
    let mut drop_ = 0;
    let mut low = usize::MAX; // trigger new subtable when len > root
    let mask = used - 1; /* mask for comparing low */

    let mut todo = count[len]; // codes of length `len` that are left

    // The number of entries at `next` that are done. A code of n bits owns every index whose low
    // n bits equal it, and codes come shortest first. So each code is stored once, in a table of
    // 2^n entries, and the table is doubled by copying when the codes get longer.
    let mut size = 1usize << min;

    // process all codes and make table entries
    'outer: loop {
        // create table entry
        let symbol = work[sym];
        let here = if symbol >= match_ {
            Code {
                bits: (len - drop_) as u8,
                op: extra[usize::from(symbol - match_)],
                val: base[usize::from(symbol - match_)],
            }
        } else if symbol + 1 < match_ {
            Code {
                bits: (len - drop_) as u8,
                op: 0,
                val: symbol,
            }
        } else {
            Code {
                bits: (len - drop_) as u8,
                op: 0b01100000,
                val: 0,
            }
        };

        table[next + (huff >> drop_)] = here;

        // backwards increment the len-bit code huff (zlib's loop: clear the run of set bits
        // from the top of the len-bit field down, then set the first clear one)
        let mut inc = 1usize << (len - 1);
        while huff & inc != 0 {
            inc >>= 1;
        }
        huff = if inc != 0 {
            (huff & (inc - 1)) + inc
        } else {
            0
        };

        // go to next symbol, update count, len
        sym += 1;
        todo -= 1;
        if todo == 0 {
            if len == max {
                break 'outer;
            }
            len = lens[work[sym] as usize] as usize;
            todo = count[len];

            // the last code of the table at `next` leaves it at its full size
            size = double(table, next, size, 1 << Ord::min(len - drop_, curr));
        }

        // create new sub-table if needed
        if len > root && (huff & mask) != low {
            /* if first time, transition to sub-tables */
            if drop_ == 0 {
                drop_ = root;
            }

            /* increment past last table */
            next += 1 << curr;

            /* determine length of next table */
            curr = len - drop_;
            count[len] = todo;
            let mut left = 1 << curr;
            while curr + drop_ < max {
                left -= count[curr + drop_] as i32;
                if left <= 0 {
                    break;
                }
                curr += 1;
                left <<= 1;
            }

            size = 1 << (len - drop_);

            /* check for enough space */
            used += 1usize << curr;

            if matches!(codetype, CodeType::Lens) && used > ENOUGH_LENS {
                return InflateTable::EnoughIsNotEnough;
            }

            if matches!(codetype, CodeType::Dists) && used > ENOUGH_DISTS {
                return InflateTable::EnoughIsNotEnough;
            }

            /* point entry in root table to sub-table */
            low = huff & mask;
            table[low] = Code {
                op: curr as u8,
                bits: root as u8,
                val: next as u16,
            };
        }
    }

    double(table, next, size, 1 << curr);

    /* fill in remaining table entry if code is incomplete (guaranteed to have
    at most one remaining entry, since if the code is incomplete, the
    maximum code length that was allowed to get this far is one bit) */
    if huff != 0 {
        let here = Code {
            op: 64,
            bits: (len - drop_) as u8,
            val: 0,
        };

        table[next..][huff] = here;
    }

    /* set return parameters */
    InflateTable::Success { root, used }
}

/// Repeats the `size` entries at `next` until there are `full` of them. Both are powers of two.
#[inline(always)]
fn double(table: &mut [Code], next: usize, mut size: usize, full: usize) -> usize {
    while size < full {
        table.copy_within(next..next + size, next + size);
        size *= 2;
    }
    size
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn not_enough_errors() {
        // we need to call inflate_table() directly in order to manifest
        // not-enough errors, since zlib insures that enough is always enough

        let table = [Code::default(); crate::ENOUGH_DISTS];

        let mut work = [0; 16];
        let mut lens: [_; 16] = core::array::from_fn(|i| (i + 1) as u16);
        lens[15] = 15;

        let mut next = table;
        let bits = 15;
        let ret = inflate_table(CodeType::Dists, &lens[..16], &mut next, bits, &mut work);
        assert_eq!(ret, InflateTable::EnoughIsNotEnough);

        let mut next = table;
        let bits = 1;
        let ret = inflate_table(CodeType::Dists, &lens[..16], &mut next, bits, &mut work);
        assert_eq!(ret, InflateTable::EnoughIsNotEnough);
    }

    /// Every index of the table must resolve to the symbol whose canonical code (RFC 1951, 3.2.2)
    /// is in its low bits.
    #[test]
    fn tables_match_canonical_codes() {
        let mut seed = 1u32;
        let mut random = |n: usize| {
            seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
            (seed >> 16) as usize % n
        };

        for round in 0..if cfg!(miri) { 5 } else { 2000 } {
            // Split random leaves of a code tree, then hand the lengths to random symbols.
            let (kind, symbols, bits) = [(0, 19, 7), (1, 286, 10), (2, 30, 9)][round % 3];
            let deepest = if kind == 0 { 7 } else { 15 };
            let mut lens = std::vec![0u16; symbols];
            (lens[0], lens[1]) = (1, 1);
            for used in 2..2 + random(symbols - 1) {
                // favour the newest leaf now and then, for long codes
                let leaf = if random(3) == 0 {
                    used - 1
                } else {
                    random(used)
                };
                if lens[leaf] == deepest {
                    break;
                }
                lens[leaf] += 1;
                lens[used] = lens[leaf];
            }
            for i in (1..symbols).rev() {
                lens.swap(i, random(i + 1));
            }

            let codetype = [CodeType::Codes, CodeType::Lens, CodeType::Dists];
            let codetype = codetype.into_iter().nth(kind).unwrap();
            let stale = Code {
                op: 0xEE,
                bits: 0xEE,
                val: 0xEEEE,
            };
            let mut table = [stale; crate::ENOUGH_LENS];
            let mut work = [0xEEEE; 288];
            let InflateTable::Success { root, used } =
                inflate_table(codetype, &lens, &mut table, bits, &mut work)
            else {
                panic!("{lens:?} is a complete code");
            };

            let longest = usize::from(*lens.iter().max().unwrap());
            let mut resolved = 0;
            let mut code = 0u16;
            for len in 1..=longest {
                for (sym, _) in lens.iter().enumerate().filter(|(_, l)| **l == len as u16) {
                    let reversed = usize::from(code.reverse_bits() >> (16 - len));
                    let (op, val) = match (kind, sym) {
                        (0, _) | (1, 0..=255) => (0, sym as u16),
                        (1, 256) => (96, 0),
                        (1, _) => (LEXT[sym - 257], LBASE[sym - 257]),
                        _ => (DEXT[sym], DBASE[sym]),
                    };
                    for high in 0..1 << (longest - len) {
                        let index = reversed | high << len;
                        let mut here = table[index & ((1 << root) - 1)];
                        let mut bits = here.bits;
                        if len > root {
                            assert_eq!(usize::from(here.bits), root);
                            let sub = (index >> root) & ((1 << here.op) - 1);
                            here = table[usize::from(here.val) + sub];
                            bits += here.bits;
                        }
                        assert_eq!((here.op, here.val, usize::from(bits)), (op, val, len));
                        resolved += 1;
                    }
                    code += 1;
                }
                code <<= 1;
            }
            assert_eq!(resolved, 1 << longest);
            assert!(table[..used].iter().all(|c| *c != stale));
            assert!(table[used..].iter().all(|c| *c == stale));
        }
    }

    fn build_fixed_length_table(work: &mut [u16]) -> [Code; 512] {
        let mut lens = [0; 288];

        // literal/length table
        let mut sym = 0usize;
        while sym < 144 {
            lens[sym] = 8;
            sym += 1;
        }
        while sym < 256 {
            lens[sym] = 9;
            sym += 1;
        }
        while sym < 280 {
            lens[sym] = 7;
            sym += 1;
        }
        while sym < 288 {
            lens[sym] = 8;
            sym += 1;
        }

        let mut next = [Code::default(); 512];
        let bits = 9;
        inflate_table(CodeType::Lens, &lens[..288], &mut next, bits, work);

        core::array::from_fn(|i| {
            let mut code = next[i];

            code.op = if i & 0b0111_1111 == 99 { 64 } else { code.op };

            code
        })
    }

    #[test]
    fn generate_fixed_length_table() {
        let mut work = [0; 512];
        let generated = build_fixed_length_table(&mut work);

        assert_eq!(generated, crate::inflate::inffixed_tbl::LENFIX);
    }

    fn build_fixed_distance_table(work: &mut [u16]) -> [Code; 32] {
        let mut lens = [0; 288];

        let mut sym = 0;
        while sym < 32 {
            lens[sym] = 5;
            sym += 1;
        }

        let mut next = [Code::default(); 32];
        let bits = 5;
        inflate_table(CodeType::Dists, &lens[..32], &mut next, bits, work);

        next
    }

    #[test]
    fn generate_fixed_distance_table() {
        let mut work = [0; 512];
        let generated = build_fixed_distance_table(&mut work);

        assert_eq!(generated, crate::inflate::inffixed_tbl::DISTFIX);
    }
}
