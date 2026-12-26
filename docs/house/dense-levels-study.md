# Smaller-output levels: study (2026-11-28)

> Superseded by [dense-levels.md](dense-levels.md), which describes what shipped in 0.1.4. One
> change from this study: L2-L8 use a 3-byte side table instead of the rolling hash, because the
> rolling hash made PNG data 1-2% larger.

Requested by Tim, via Freehold. Goal: an opt-in mode whose output matches or beats miniz_oxide's
size at every level, while staying faster. The zlib-ng-identical default stays as it is.

Instruments: candidate level tables chosen at runtime in a scratch build (never committed),
measured through flate2 (`bench/flatecmp`) on three inputs:
- **c**: the whole corpus, silesia-small, 15.7 MB of mixed content.
- **p12**: 163 streams of 12.8 KB.
- **k4**: 512 streams of 4 KiB.

p12 and k4 cover the corpus's first 2 MiB: an OpenOffice library and a chemistry database.
(Corrected 2026-12-26: this and other notes called it English text.) Speed comes from pinned ABBA
against miniz_oxide 0.9.1 at the same level (N=8-10).

## Where the size gaps come from

| gap | cause |
|---|---|
| L1 +7.9% | zlib-ng's `deflate_quick` always emits **fixed** Huffman codes |
| L2-L8 on small streams, +2.6-3.4% | **content, not stream size**: 1 MiB streams over the same text show the same gap. zlib-ng hashes 4 bytes for every chain of 1024 or less (everything below L9), so its chains never offer 3-byte matches, and English text is full of them. L9 uses a 3-byte rolling hash and already ties miniz (875,452 B vs 875,701 B on p12). |
| L6 whole file +0.7% | the same cause, diluted by binary content |

Changing chain, lazy and nice lengths with the 4-byte hash barely moves small-stream size:
906.8 KB at best goes to 902 KB, against miniz's 877.6 KB.

## Candidates measured

| level | candidate | size vs miniz (c / p12 / k4) | speed vs miniz (c / p12) |
|---|---|---|---|
| 1 | **quick_dyn**: quick's single-probe parse, flushed with dynamic trees | **-8.4% / -3.0% / -1.3%** | **1.11x / 2.01x** faster |
| 2 | slow, rolling hash, 4/4/8/4 | -0.8% / -0.7% / -0.6% | 1.10x / 1.72x faster |
| 3 | slow, rolling hash, 4/8/32/16 | -0.1% / -0.5% / -0.5% | 1.29x / 1.68x faster |
| 4 | slow, rolling hash, 8/16/64/64 | all smaller | **0.81x (slower)** / 1.54x |
| 5 | slow, rolling hash, 8/32/128/256 | all smaller | **0.67x (slower)** / 1.40x |
| 6 | slow, rolling hash, 8/16/128/128 | -0.13% / +0.35% / +0.33% | 1.29x / 1.44x faster |
| 9 | unchanged (already rolling hash) | -0.4% / -0.03% / +0.002% | 2.10x faster (whole file) |

The rolling hash hurts mixed and binary content at short chains: its chains fill with 3-byte
false candidates. miniz's own L4 is a cheap level, which is why L4 and L5 lose on the whole file.

**A better match finder:** 4-byte hash chains (as today) plus a small direct-mapped 3-byte
table, consulted only when the chain finds nothing of 4 or more (libdeflate and zstd use this
shape). Sizes, experimental build:

| chain config | c | p12 | k4 |
|---|---|---|---|
| 4/4/8/4 | 6,701,800 | 900,253 | 970,630 |
| 4/8/32/16 | 6,493,022 | 887,276 | 961,305 |
| 8/16/32/32 | 6,442,664 | 883,876 | 958,832 |
| 8/16/64/64 | 6,414,473 | 881,465 | 956,900 |

On text this matches the rolling hash at equal chain length. On the whole file it is better at
short chains (6.70 MB vs 6.84 MB at 4/4/8/4), because binary content keeps its short 4-byte
chains. The experimental build kept the table in a thread-local, so its timings are not
admissible. A real version keeps it in the state arena.

## Next

1. Ship quick_dyn as dense L1. It is smaller and faster everywhere measured.
2. Build the 3-byte table properly, in the state arena, and re-clock L2-L8 with it. That is
   the path to beating miniz's size at L4-L8 without losing the speed lead.
3. API: a process-wide switch plus a cargo feature that sets its default, so flate2 users can
   reach it through the shim. It is opt-in, and the default stays zlib-ng-identical.
4. aarch64 and wasm: wasm via wasmtime is possible here. aarch64 timing needs real hardware
   (qemu checks correctness only).
