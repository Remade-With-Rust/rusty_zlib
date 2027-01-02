# rusty_zlib — house delta

Kind: **Library**, forked from `trifectatechfoundation/zlib-rs` (portfolio.md §1). It is published
on crates.io as **`rusty_zlib`**, under our own version line, starting at `0.1.0` on upstream
`v0.6.9`. Code imports it as `use rusty_zlib::…`.

Inside this workspace the dependency key is still `zlib-rs`
(`zlib-rs = { package = "rusty_zlib", … }`). That keeps upstream's member crates, feature
references and `zlib_rs::` paths unchanged, so rebasing onto a new upstream release stays cheap.
The crate directory is still `zlib-rs/` for the same reason.

`libz-rs-sys`, the pure-Rust crate that exports the zlib C ABI, is `publish = false`. We do not
put a second C-ABI crate on crates.io under upstream's name. If we need one, it gets a house
name first.

## Branches and remotes

- `origin`: Remade-With-Rust/rusty_zlib. Its `main` is our line.
- `upstream`: trifectatechfoundation/zlib-rs. Rebase onto its release tags.

## Delta (every change vs upstream, newest last)

| # | Change | Why |
|---|---|---|
| 1 | Cherry-picked upstream `dac3c0a` | a correctness fix that landed after v0.6.9 |
| 2 | `NOTICE`, `HOUSE.md` | G10: forks keep upstream's licence and add a NOTICE |
| 3 | `bench/`: housebench plus the `abba.ps1` pinned A/B driver | one timing harness that every speed claim goes through |
| 4 | `compare256_quick_slice`: inline 8-byte prefix check on non-aarch64 | L1 −4.13% instructions, byte-identical; clock not yet confirmed |
| 5 | Renamed to `rusty_zlib` 0.1.0; `libz-rs-sys` unpublished; README header; upstream's `bench.yml` dropped (it uses their infra and secrets); `portfolio-check.yml` added | publish under our name (G1); shared CI (G8) |

### 0.1.1: campaign 1 (2026-11-28)

Every brick is its own commit, and each commit message carries its gate, its callgrind census and
its refutations. Output is byte-identical to 0.1.0 at L0-9, on decompress, and on the 4 KiB
small-input workloads. That was checked across x86 AVX2, x86 scalar (qemu Nehalem), aarch64 NEON
(qemu) and wasm simd128. Miri is clean on the inflate and deflate unit tests.

| Area | Bricks | Notes |
|---|---|---|
| per-call init | head zeroed once rather than twice; SymBuf never zeroed (`MaybeUninit`); `fill_window` early exit | small-input wins |
| deflate_quick (L1) | fixed-size window views, a steady-state inner loop, head/prev slices in locals, the prev mask proven | c1 −21.5% Ir |
| deflate_medium + hash | prev index proven in insert_string (Standard and Roll), range-proven tally, look-ahead bound | |
| longest_match / deflate_slow | byte-mask reject, early-exit const generic, a fused chain step, SLOW walk kept out of line, end-probe table | c9 −9.1% Ir |
| trees / bit writer | `Heap<N>` with packed keys, pqdownheap re-slice, no TreeDesc swaps, branchless `encode_dist`, bit-reverse table, `extend_u64_le` | |
| inflate | exact-length root slices, unchecked literal push, cheaper loop guard, `bits_used` as usize, inflate_table loop and histogram, CodeLens on locals | d6 −19.7% Ir |
| reverted | `get_unchecked` root lookups: −4.8% Ir but **0.879x by the clock** (bisected) | |

**Clock against 0.1.0** (pinned ABBA, N=16 pairs, same bench source in both arms, work parity
by out_len+FNV):

| workload | ratio | wins | z | verdict |
|---|---|---|---|---|
| c1, L1 whole file | **1.189x** | 16/16 | 4.00 | faster |
| k1, L1 on 512 x 4 KiB | **1.390x** | 16/16 | 4.00 | faster |
| d6, decompress | **1.037x** | 16/16 | 4.00 | faster |
| kd, decompress 512 x 4 KiB | **1.024x** | 12/16 | 2.00 | faster |
| c6, L6 whole file | 0.975 | 5/16 | −1.50 | flat, despite −9.5% Ir |
| c9, L9 whole file | 0.997 | 6/16 | −1.00 | flat, despite −10.5% Ir |

L6 and L9 executed about 10% fewer instructions and did not get faster. The chain walk there is
bound by memory latency, not by instruction count. That is the next campaign's question; this
release makes no time claim for those levels.

### 0.1.2: adoption fixes (2026-11-28)

These come from rusty_pdf's gate on 0.1.1. 0.1.1 passed for correctness there: identical output
to zlib-rs 0.6.9 on 10,313 Flate streams and 2,414 raw images, and no panics on hostile input.
These four things blocked adoption. Codec code is unchanged from 0.1.1, and output is
byte-identical (L0-9, decompress and the small-stream anchors re-checked).

| # | Change | Why |
|---|---|---|
| 6 | `compat/zlib-rs`: an unpublished `zlib-rs` 0.6.9 that re-exports rusty_zlib | flate2 users switch with one `[patch.crates-io]` line. Cargo ignores a patch to `rusty_zlib 0.1.x` because the name and version requirement don't match. |
| 7 | x86-64 CPU detection without `std` (`cpuid` and `xgetbv` from `core::arch`), plus `simd_path()` | `default-features = false` without `std` used to run scalar on every CPU. It now reaches AVX2. The `simd-reach` CI job asserts it, and a unit test checks the result against std's detection. |
| 8 | Defaults are `std` only; `c-allocator` is opt-in | Behaviour is unchanged (the Rust allocator already took precedence), and the default build no longer compiles the malloc path |
| 9 | Fuzz target `inflate_streams`: differential raw, zlib, gzip and auto inflate against zlib-ng, with 1-byte to 4 KiB output pieces | The campaign's new `unsafe` in inflate had not been fuzzed. Campaign results are below. |
| 10 | housebench `p`/`pd`: 163 streams of 12.8 KB | PDF-sized streams, between the init-dominated 4 KiB workload and whole-file streaming |
| 11 | MSRV 1.75 verified (`cargo +1.75 check`, including the no-default builds and the shim). CI checks it too. | it had been declared and never checked |

**Fuzz campaign** (cargo-fuzz, libFuzzer, nightly, WSL x86-64 AVX2; 1 CPU-hour per target on
the 0.1.1 inflate code):

| target | covers | inputs run | result |
|---|---|---|---|
| `inflate_streams` | raw, zlib, gzip and auto inflate; output pieces from 1 B to 4 KiB; differential against zlib-ng | 2,381,112 | clean |
| `uncompress_random_input` | zlib, random bytes; differential against zlib-ng | 16,147,003 | clean |
| `inflate_chunked` | zlib, input fed in fuzzer-sized chunks; round trip | 3,563,214 | clean |
| `infback` | raw, through the callback API | 3,735,324 | clean |

**Clock, PDF-sized streams, against 0.1.0** (pinned ABBA, same bench source in both arms, work
parity by out_len+FNV; the null arm read 1.02 paired, z = 0.58):

| workload | paired ratio | wins | z |
|---|---|---|---|
| pd, decompress 163 x 12.8 KB | 1.027x | 14/16 | 3.00 |
| p6, L6 compress 163 x 12.8 KB | 1.028x | 13/16 | 2.50 |

Both wins are real by the paired count, but small, and they sit at the size of the null arm's
spread.

### 0.1.3: safe Vec APIs (2026-11-28)

| # | Change | Why |
|---|---|---|
| 12 | `Inflate::decompress_vec`, `Deflate::compress_vec` (flate2's `*_vec` semantics: write into spare capacity, extend the length) | rusty_pdf, rusty_tiff and rusty_exr forbid `unsafe`. Without these they had to zero-fill every output buffer (rusty_tiff: 101 ms vs 26 ms on 1,024 one-row strips), or keep flate2. |
| 13 | `Inflate::set_validate_checksum(bool)` | rusty_png ignores Adler-32, as libpng and fdeflate do |
| 14 | `bench/upstream-diff`: byte-for-byte against zlib-rs 0.6.9 | 6,336 cases identical: L0-9, all strategies, raw/zlib/gzip, sync/full/partial/block flushes, 64 KiB and 7-byte output buffers |

Codec code is unchanged; output is identical to 0.1.2.

### 0.1.4: dense levels, miniz and fdeflate compat, incompressible-input fix (2026-11-28)

| # | Change | Why |
|---|---|---|
| 15 | Opt-in dense level table: `LevelTable::Dense`, `Deflate::set_level_table`, `set_default_level_table`, feature `dense-levels` (forwarded by the shim). L1 `quick_dyn` (dynamic Huffman blocks); L2 greedy and L3-L8 lazy, both with a 32 KiB 3-byte match table; L9 unchanged | Smaller than or equal to miniz_oxide on whole-file and PNG data at every level, and faster than miniz at every level measured. Full tables: [docs/house/dense-levels.md](docs/house/dense-levels.md). Default output is unchanged. |
| 16 | fuzz `dense_roundtrip`: dense output decoded by zlib-ng across levels, strategies, windows, memLevels, flushes and output steps | 1,441,739 runs, clean |
| 17 | **Reverted** `85ab094` (StandardHashCalc::insert_string prev index via `get_mut`) | Found by remade_ffmpeg_rs: deflate on already-compressed input ran 0.949x (L4) and 0.960x (L6) against 0.1.0. Bisected to this brick. It was -2.3% Ir on text and was never clocked on input with few matches. After the revert, against 0.1.0: incompressible L4 1.019, L6 1.018, PNG L6 1.051 (11/14). |
| 18 | `compat::miniz` behind the `miniz-compat` feature (off by default; implies `rust-allocator`): miniz_oxide 0.8.9's compressor vendored verbatim, `#![forbid(unsafe_code)]`, Adler-32 from `crate::adler32` | rusty_exr, rusty_png and the MKV muxer have output pinned to `miniz_oxide::deflate::compress_to_vec_zlib` and its streaming API. Porting is a path-prefix swap: `miniz_oxide::` becomes `rusty_zlib::compat::miniz::` |
| 19 | `bench/miniz-diff`: byte-for-byte against miniz_oxide 0.8.9 | 22,344 cases identical: one-shot raw and zlib at L0-10 on silesia slices and the whole tar, png.raw, random and repetitive data; streaming with random input/output chunking and None/Partial/Sync/Full/Finish flushes, all strategies; `core::compress_to_output` and `core::compress` |
| 20 | fuzz target `miniz_compat` (differential vs miniz_oxide 0.8.9) | 76,684 runs in 10 min, no finding |
| 21 | `compat::fdeflate` behind feature `fdeflate-compat` (off by default, implies `std`): fdeflate 0.3.7's compressor vendored verbatim (MIT, see NOTICE), with `compress_to_vec`, `Compressor<W: Write>` and `StoredOnlyCompressor<W: Write + Seek>` | rusty_png's `Compression::Fast` encodes with fdeflate, whose output is its own (one block, a fixed PNG-trained Huffman table, zero runs only). Dropping fdeflate must not change PNG bytes. |
| 22 | `bench/fdeflate-diff` and fuzz target `fdeflate_compat`: byte-for-byte against the real fdeflate 0.3.7 | one-shot, streamed in random chunk sizes (empty and 1-byte writes included), and stored-only |
| 23 | `compress_vec` docs: bytes can depend on output space per call; README recipe adds the `rusty_zlib` patch line for direct dependents | both found by rusty_pdf |

With default features and the default table, compressed output is byte-identical to 0.1.3 and to
zlib-rs 0.6.9 (`bench/upstream-diff`, 6,336 cases). Each compressor's single allocation grows by
32 KiB (380,032 to 412,864 B) to hold the dense levels' 3-byte table. The pages are never touched
unless the dense table is in use. miniz_oxide 0.9.1 differs from 0.8.9 (zlib header at L0,
`MZFlush::Partial`), so the miniz compat mode is pinned to 0.8.9. fdeflate's streaming output
depends on how input is split across `write_data` calls, in fdeflate itself and here.

### 0.1.5: madler-compat (2026-12-09)

| # | Change | Why |
|---|---|---|
| 24 | `compat::madler` behind feature `madler-compat` (off by default; implies `rust-allocator`; no `std` needed): a line-for-line safe-Rust port of madler zlib 1.3.2 `deflate.c`/`trees.c` (default build), `#![forbid(unsafe_code)]`, Adler-32/CRC-32 from `crate::adler32`/`crate::crc32`. API: `compress_to_vec(input, level, Format)`, `compress_to_vec_with(input, Config)`, `Deflate` (`new`/`with_config`, `compress`, `compress_vec`, `compress_like_cpython`, `set_dictionary`, `reset`, `total_in`/`total_out`), `Flush`, `Status`, `Strategy`. Gzip OS byte configurable (`Config::os_code`, default 3). Forwarded by the shim. | A Rust port of a Python system must match CPython's `zlib`/`gzip`/`zipfile` bytes, which come from madler zlib. zlib-ng's match finder (the default path) diverges from madler's on inputs above a few KB. |
| 25 | `bench/madler-diff`: byte-for-byte against madler zlib 1.3.2 (libz-sys 1.1.32, bundled source, `zlibVersion()` checked) | 45,817 cases identical. One-shot 25,817: L0-9 x 5 strategies x wbits -15/15/31/-9/9..14 x memLevel 1/8/9 on silesia slices 0 B-300 KB, random, zeros, repetitive, JSON 4.5-300 KB; wbits 8; the whole 15.7 MB tar at L1/6/9; image data at every level and strategy. Each case is compared under CPython's call sequence and under one big `Z_FINISH` call. Streaming: 20,000 random sessions, 422,510 `deflate()` calls, each call's return code, consumed and written counts and bytes compared: random input chunks, output space 0/1/7/13/random/64 KiB, random Partial/Sync/Full/Block/Finish flushes, `deflateSetDictionary`, `deflateReset` with a second stream. |
| 26 | CPython oracle (`bench/madler-diff/py_oracle.py` + `check-oracle`): `zlib.compress`, `compressobj().compress()+flush()` (one call and chunked), `gzip.compress(mtime=0)` payload | Windows CPython 3.11.15 (zlib 1.3.2): 988 cases identical. Linux CPython 3.12.16 (zlib 1.4, the consumer's interpreter, WSL): 988 cases identical. Of each, 520 at L6/L9 (400 on inputs of 4.5 KB to 3 MB, JSON bodies included); L0 and L1 too, and L0 matching confirms CPython's output-block schedule. |
| 27 | fuzz target `madler_compat` (separate crate `fuzz/madler`, since `fuzz/` links zlib-ng under the same C symbol names): one-shot and arbitrary streaming call sequences vs madler zlib, every output inflated by rusty_zlib | Run in WSL, 10 min each, no finding: 5,495 runs with ASan (8 exec/s; inputs tiled up to 255 KB), then 37,034 runs without a sanitizer (61 exec/s; tiling capped at 64 KB). The first run's single crash was in the harness (it inflated a stream that a mid-input Finish had ended early and compared it with the whole input); the Rust and C bytes were equal. |

Speed (single process, best of 5, same CPython call sequence on both sides, output asserted equal): silesia-small.tar (15.7 MB) L6 C 639 ms / Rust 601 ms (0.94x), L9 1,504 / 1,363 ms (0.91x); image data (1.6 MB inflated PNG IDAT) L6 221 / 222 ms (1.00x), L9 479 / 446 ms (0.93x). C is libz-sys's bundled madler zlib built by cc (MSVC, release). The Rust port's `longest_match` compares 8 bytes at a time where C compares one; the output is the same.

madler zlib 1.3.2 and 1.4 produce the same raw and zlib bytes on every case compared (1,580 by the
coordinator, plus the oracle above); only the gzip OS byte differs between Windows (10) and Unix
(3) builds. Output can depend on the output space per `deflate()` call, as in zlib: match the
caller's call pattern. Independent release check: 176/176 identical against the consumer's CPython 3.12.16 (zlib 1.4) on
`gzip.compress` raw payloads and `zlib.compress` at L6/L9, on JSON bodies 4.5 KB-2 MB and corpus slices
up to 3 MB, both via `compress_like_cpython` and the one-shot `compress_to_vec`. Asked for by
disco-ontology, which must match Python byte for byte.
The default (zlib-ng) path is untouched: `bench/upstream-diff` still reports
6,336 identical cases.

### 0.1.7: the licence text is in the package (2027-01-02)

The published 0.1.6 package held a `LICENSE` file with only the text `../LICENSE`. The file was a symbolic link in
git, and packaging on Windows stored the link and not the text. `LICENSE` is now a real file in every crate. No code
changed.

### 0.1.6: readers, writers and one-shot helpers (2026-12-26)

Issue #2: what the Freehold apps needed to drop flate2. The scope comes from a count of every flate2
use in their repositories, which also turned up `bufread`, the decoders that are writers, and `Crc`.

| # | Change | Why |
|---|---|---|
| 28 | `read`, `bufread` and `write` modules, `Compression`, `Crc` (`std`; no `unsafe`) | drop-in for flate2's types |
| 29 | `decompress_to_vec`, `decompress_to_vec_zlib`, both `_with_limit`, `compress_to_vec`, `compress_to_vec_zlib` (`alloc`; no `unsafe`) | output size need not be known. The limit is exact, no more than it is ever requested from the allocator, and an error carries the bytes decompressed so far. |
| 30 | `bench/flate2-diff`: against flate2 1.1.11 on its zlib-rs backend, on real files | decode: 189,460 cases on 11,883 streams (PNG, PDF, ZIP, gzip; whole, cut short, with flipped bits), same data and same `ErrorKind`. Encode: 38,900 cases, levels 0-9, three formats, various write sizes and flushes, same bytes. |
| 31 | fuzz target `reader_writer` | with three others, 150 s each on the final code: 1.9 million runs, clean |

One known difference from flate2: gzip input shorter than a header (10 bytes) that is not gzip is
reported as invalid, where flate2 reports an unexpected end.

A zopfli-grade level, marked optional in the issue, is not included: no app calls zopfli. It only
comes in through the `zip` crate.

**Speed campaign.** Five veins, 16 changes, each its own commit with its counts and what was refuted on
the way. Output is byte-identical everywhere, dense levels included.

| # | Vein | Changes |
|---|---|---|
| 32 | `deflate_medium` (levels 3-6) | one body per level class with its state in hand between refills; a short round for literals; `fizzle_matches` compares only the bytes a move needs |
| 33 | match search | end-of-match pointers made only where they are used; `usize` positions along the chain; one bounds check for the current string |
| 34 | block writing, level 1, setup | bit buffer and output position in locals (`deflate_quick`, `compress_block`); merged code tables per block; window and `prev` initialised only as far as the input reaches |
| 35 | decoding | Huffman tables built by doubling; code-length table of 128 entries, not 1332; `read_to_end` and `decompress_to_vec` write into spare capacity and resolve matches in the output, with no window copy |
| 36 | dense levels | one walk per match body for both hash tables; each position's bytes loaded once |

Instructions (callgrind, `bench/cg.sh`), before to after: level 6 -23.8% on mixed files, -18.9% on PNG
data, -40.5% on incompressible data; level 3 -20.3%; level 9 -12.1%; level 1 -7.2%; 4 KiB streams at
level 6 -29.7%; dense level 6 -22.7%; `ZlibDecoder::read_to_end` -11.5%. No workload of 22 got worse.
Clearing memory counts per byte there, so the small-stream figures overstate the time.

By the clock (`bench/versus`, in-process, 25 rounds, same code against itself within 5%), against
0.1.5: level 6 1.19x mixed, 1.15x PNG, 1.30x incompressible, 1.20x on 4 KiB streams; level 1 1.05-1.31x;
level 9 1.02-1.09x; decoding 1.00-1.14x. Against zlib-rs 0.6.9 every row is at least level. This closes
the loss that remade_ffmpeg_rs reported in 0.1.4 (levels 4-9 on compressed data, about 2% behind
zlib-rs): level 4 now 1.31x, level 6 1.27x, level 9 1.02x. Behind miniz_oxide in one row: level 1 on
incompressible data, 0.80x.

**Review.** Three independent reviews with about 2.8 million random cases: encoder output against
zlib-rs 0.6.9 (818,600 cases) and the dense levels against the code before (538,300), odd window and
memory sizes, level changes, dictionaries, resets and tiny buffers; the readers against flate2; about 650
runs of the lazy initialisation under Miri on x86-64, i686 and s390x. They found two flaws in the new
`read_to_end` before release (a distance past a window smaller than 32 KiB was accepted, and up to 32
bytes were lost before an error) and the bugs 39 to 41 below.

**Bugs fixed.**

| # | Bug | Affects |
|---|---|---|
| 37 | After `reset`, a full flush, a large dictionary or a switch from level 0, the dense levels could still use positions from the earlier data: valid output, but not the output of a new compressor. (Input in pieces can still make a difference after a reset, in both tables and in zlib-ng: the old bytes stay in the window and take part in hashing at its edge.) | 0.1.4, 0.1.5, dense levels only |
| 38 | `deflateTune` with a chain limit of 0 overflowed in builds with overflow checks | all versions; release builds wrapped, as in C |
| 39 | `reset` in the middle of a level 1 stream left out the next stream's block header: the result could not be decompressed | all versions and zlib-rs 0.6.9 |
| 40 | `deflatePrime` panicked when the output buffer inside was full; it now returns `BufError`, as zlib does | all versions and zlib-rs 0.6.9 |
| 41 | A gzip name or comment longer than that buffer, written with little output space, gave a wrong header or never finished | all versions and zlib-rs 0.6.9 |
| 42 | CI: Miri and clippy failed since 0.1.2 without anyone looking | no users |


## Gates (portfolio.md §2), Library kind

| Gate | Status | Note |
|---|---|---|
| G1 name | `rusty_zlib`, repository = Remade-With-Rust/rusty_zlib | |
| G2 no C | pass for the shipped crate | `test-libz-rs-sys` depends on `libz-sys` (zlib-ng, C) **as the conformance oracle only**. It is a test crate and is never published. |
| G3 targets | pass | host; `wasm32-unknown-unknown`; `riscv32imc-unknown-none-elf` with `--no-default-features` |
| G10 licence | pass | the Zlib licence is kept as upstream ships it, plus NOTICE |
| Tests | pass | `rusty_zlib` 121/121 (all features); `test-libz-rs-sys` 280/280 against the C oracle |

## Optimisation rules

Compressed output stays **byte-identical to upstream** at every level, strategy and window size.
The oracle is `test-libz-rs-sys` plus a byte-compare (out_len + FNV) of housebench output against
the baseline arm. Each brick is its own commit, with its counter and its clock in the message. A
brick that does not reduce work is reverted.
