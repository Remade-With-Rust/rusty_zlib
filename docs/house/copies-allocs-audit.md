# Copies and allocations audit (codec-memory-copies + codec-allocations-knockout, 2026-11-27)

The instrument is callgrind `--tree=caller` on memcpy/memmove/memset over the census workloads
(`bench/cg.sh`), plus a counting global allocator in the bench deliverable
(`bench/housebench/src/bin/allocs.rs`; never in the library).

## Allocations: already at the floor

| Phase | Allocs per op | Bytes per op | Reallocs |
|---|---|---|---|
| compress, any level, whole 15.7 MB | 1 | 380,032 | 0 |
| compress L6, 1 KiB / 64 KiB inputs | 1 | 380,032 | 0 |
| decompress, any size | 1 | 47,552 | 0 |

Both directions make exactly one arena allocation per stream. There is nothing to knock out in
count, so the per-call cost lives in what is done to that arena (below).

## Copies and fills, by site

| Site | What | Verdict |
|---|---|---|
| `read_buf_window` | input → window, one pass | inherent to the sliding-window design. Fusing it with Adler-32 was tried upstream and measured slower. |
| `fill_window` slide | 32 KiB `copy_from_slice` per slide (479 slides per 15.7 MB) | inherent (zlib and zlib-ng do the same) |
| `flush_pending` | pending → caller output | inherent to the streaming API |
| `SymBuf::clear` | **48 KiB memset per block** | **removed** (commit 474f8bc; then no zeroing at all with `MaybeUninit`, cf38e4b) |
| `deflate::init` + `lm_init` | **head (128 KiB) zeroed twice per init** | **removed the second clear** (4f77593): small-input L1 1.052x by the clock, z = 3.13 |
| `deflate::init` | window 64 KiB + prev 64 KiB + head 128 KiB zeroed once | required for soundness: `Window::filled()` exposes the whole buffer, `slide_hash` reads every `prev` entry, and `head` is the empty hash table. Lazy window init (zlib's `high_water`) is a lead; it needs the window's init contract reworked. |
| `Heap::new` per block | ~2.9 KiB zero-fill | handed to vein D1 (tree construction) |
| decompress | no memcpy at all: the writer decodes into the caller's buffer | — |

## Small-input workload (512 one-shot calls of 4 KiB)

Before this audit, 72% of k1's instructions were memset. After the two init bricks:

| | head1 (aadc2a6) | after cf38e4b |
|---|---|---|
| k1 Ir | 314,694,246 | 222,398,235 (-29.3%) |
| k6 Ir | 494,242,063 | 401,943,823 (-18.7%) |

callgrind counts `rep stosb` per byte, so these Ir figures overstate the time saved. The clock
figure above is the admissible one.
