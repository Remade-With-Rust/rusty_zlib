# The dense level table (opt-in, since 0.1.4)

`LevelTable::Dense` is an alternative to zlib-ng's level table. At each level it aims to
compress to miniz_oxide's size or smaller, while staying faster than miniz_oxide at that level.
That was Tim's brief: smaller output must not cost the speed win. The default table is still
zlib-ng's, and its output is byte-identical to zlib-ng and zlib-rs (`bench/upstream-diff`).
Dense output is **not** zlib-ng-identical, and may change between minor releases.

How to turn it on:

```rust
deflate.set_level_table(rusty_zlib::LevelTable::Dense)?;             // one stream, before input
rusty_zlib::set_default_level_table(rusty_zlib::LevelTable::Dense);  // process-wide, at startup
// or cargo feature `dense-levels` (forwarded by the zlib-rs shim, so it reaches flate2)
```

## What it does

| level | algorithm | why |
|---|---|---|
| 1 | `quick_dyn`: zlib-ng's quick parse (one hash probe, greedy), flushed with the best of stored, fixed and **dynamic** Huffman codes | zlib-ng's L1 always emits fixed codes. That cost 7.9% on text and 30% on PNG data against miniz L1. |
| 2 | `deflate_fast` (greedy), chain 4, plus the 3-byte table | miniz's L2 is greedy too. Lazy evaluation measured 0.915x miniz on the whole corpus. |
| 3-8 | `deflate_slow` (lazy), plus the 3-byte table, chains 16 to 1024 | |
| 9 | unchanged (zlib-ng L9) | already ties miniz L9 |

**The 3-byte table.** zlib-ng keys its hash chains on 4 bytes, so below L9 a 3-byte match is never
found, and text is full of them. The obvious fix, the 3-byte rolling hash that L9 uses, helped text
but made PNG data 1-2% *larger* at L3-L8: its chains fill with false candidates on binary-like
content. The dense levels instead keep the 4-byte chains and add a small direct-mapped table: the
last position seen for each 3-byte hash, 16,384 entries (32 KiB). It is consulted only when the
chain finds nothing of length 4 or more. Each candidate is verified byte by byte and accepted only
within 4,096 bytes (zlib's TOO_FAR), past which a 3-byte match costs more than three literals. The
table sits in the stream's single arena allocation. It is zeroed lazily on a dense stream's first
use, slides with `head`/`prev`, and is copied by `deflateCopy`. In the default table's code path it
does not exist: `deflate_slow` and `deflate_fast` dispatch once to a `const H3: bool`
instantiation.

**Cost to default users:** each compressor's allocation grows by 32 KiB (380,032 to 412,864 bytes,
still one allocation). Those pages are never written, zeroed or read unless the stream uses the
dense table. They are reserved so that the table can be chosen at runtime.

## Size against miniz_oxide 0.9 at the same level

Negative means dense is smaller. Inputs: silesia-small (15.7 MB mixed); its first 2 MiB (an
OpenOffice library and a chemistry database; called "text" below) cut into 163 x 12.8 KB and 512 x 4 KiB zlib streams; 21 real PNGs as 50.2 MB of filtered
scanlines; silesia x-ray + mr (16-bit medical images) as 40 strips of 64 KiB.

| level | whole corpus | 12.8 KB streams | 4 KiB streams | PNG | medical | PNG vs zlib-ng table |
|---|---|---|---|---|---|---|
| L1 | -8.36% | -3.04% | -1.30% | -2.32% | -3.64% | -24.65% |
| L2 | -1.34% | -0.05% | +0.29% | -1.22% | -0.39% | -2.03% |
| L3 | -1.18% | -0.86% | -0.72% | -1.57% | +0.66% | -1.31% |
| L4 | -1.71% | -0.03% | +0.09% | -3.07% | -0.66% | -0.77% |
| L5 | -1.06% | +0.07% | +0.14% | -3.03% | -0.16% | -0.73% |
| L6 | -0.21% | +0.39% | +0.34% | -1.54% | +0.11% | +0.20% |
| L7 | -0.08% | +0.25% | +0.15% | -1.28% | +0.16% | +0.78% |
| L8 | -0.16% | +0.03% | +0.04% | -1.66% | +0.20% | +0.80% |
| L9 | -0.35% | -0.03% | +0.00% | -2.08% | -0.30% | +0.00% |

Smaller than or equal to miniz on the whole corpus and on PNG at every level. On small text streams
and medical images, L5-L8 stay up to 0.4% above miniz; that remainder is the next lead (see the
end of this doc). On PNG, dense L6-L8 are 0.2-0.8% larger than the default table, while still
1.3-1.7% smaller than miniz.

## Speed against miniz_oxide 0.9 at the same level

Pinned ABBA through flate2 (`bench/flatecmp`, `imgcmp`), work parity on the round-tripped data,
Windows x86-64 AVX2. Ratio = miniz time / dense time, so above 1 means dense is faster. The null
arm read 1.022 (6/8).

| level | whole corpus | 12.8 KB streams | PNG | medical |
|---|---|---|---|---|
| L1 | 1.11 (7/8) | 2.42 (8/8) | 1.52 (6/6) | 1.07 (6/6) |
| L2 | 1.13 (7/8); rerun 1.07 (6/8, z 1.41) | 1.79 (8/8) | 1.22 (6/6) | |
| L3 | 1.17 (8/8) | 1.54 (8/8) | | |
| L4 | 1.07 (8/8) | 1.61 (8/8) | 1.07 (6/6) | |
| L5 | 1.20 (8/8) | 1.64 (8/8) | | |
| L6 | 1.68 (8/8) | 1.69 (8/8) | 1.84 (6/6) | 1.60 (6/6) |
| L7 | 1.89 (8/8) | 1.78 (8/8) | | |
| L8 | 1.84 (8/8) | 1.69 (8/8) | | |
| L9 | 2.09 (8/8) | 1.66 (8/8) | 1.18 (6/6) | |

Faster in every cell. The weakest is L2 on the whole corpus: two runs, 1.13 (7/8) and 1.07 (6/8),
so faster-leaning but not at the N=8 verdict line. The L2 sweep is in commit 53e3809.

## Verification

- `fuzz/dense_roundtrip`: any level, strategy, window, memLevel, flush sequence and output-buffer
  stepping, decoded by **zlib-ng's** inflate. 1,441,739 runs in 30 min, clean.
- Unit tests: every level x strategy x window with random sync/full/partial flushes and 97-byte
  output steps round-trips. Dense L1 is in effect and smaller. The table cannot change after input.
- `bench/upstream-diff`: the default table is still byte-identical to zlib-rs 0.6.9 (6,336 cases).

Not measured yet: aarch64 and wasm, and memLevel/window variants for speed.

## Next leads

- L5-L8 on small text and medical images (+0.1-0.4% vs miniz): try a 2-entry 3-byte bucket, or
  a reach that depends on the level.
- L6-L8 on PNG vs the default table (+0.2-0.8%): a shorter reach helped PNG and hurt text (swept
  1024 and 256). A per-content choice (fraction of 3-byte matches accepted per block) might take
  the better of both.
