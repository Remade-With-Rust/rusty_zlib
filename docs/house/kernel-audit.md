# SIMD twin audit (codec-vectorize-kernel, 2026-11-27, rusty_zlib 0.1.0)

## Reachability: which arm the shipping path executes (callgrind, silesia-small, x86_64 AVX2 host)

| Kernel family | Dispatch | Shipping path reaches | Evidence |
|---|---|---|---|
| `inflate_fast` | `inflate.rs` `inflate_fast_help` → `_avx2` / `_vanilla` | AVX2 | d6: `inflate_fast_help_avx2` 240.3M Ir, 299 calls |
| adler32 | `adler32.rs` → avx2 / neon / simd128 / lsx / generic | AVX2, both directions | compress `read_buf_window` → `adler32_avx2_help` 4.35M Ir per 15.7 MB; decompress 4.31M |
| compare256 | `compare256.rs` → avx512 (cfg) / avx2 / neon / lsx / simd128 / rust | AVX2, inlined into `deflate_quick` and `longest_match` | c1 20.5M Ir, c6 18.1M Ir |
| slide_hash | `slide_hash.rs` → avx2 / neon / lsx / simd128 / rust | AVX2 | c1 `slide_hash::avx2::slide_hash_chain` 11.0M Ir |
| inflate writer chunk copy | `writer.rs` → avx512 / avx2 / sse / neon / lsx / simd128 | AVX2 (inside `inflate_fast_help_avx2`) | d6 `writer.rs` lines 43.6M Ir |
| crc32 (gzip only) | `crc32.rs` → pclmulqdq / vpclmulqdq (feature) / acle / braid | not exercised by the zlib-wrapper bench; covered by unit tests against `crc32fast` | — |

## Alignment: every arm against every other, end to end

The housebench `out_len` and FNV of the output, on the full silesia-small corpus:

| Arm (how it was forced) | L1 | L6 | L9 | decompress |
|---|---|---|---|---|
| x86_64 AVX2 (native) | e7589f51… | 53ad9cc1… | 676dfe8a… | 5c5b70fd… |
| x86_64 scalar/SSE (`qemu-x86_64 -cpu Nehalem`: no AVX2, no PCLMUL) | = | = | = | = |
| aarch64 NEON (`qemu-aarch64`) | = | = | = | = |
| wasm32 simd128 (`+simd128`, wasmtime) | = | = | = | = |
| wasm32 scalar (wasmtime) | = | = | = | = |

Unit tests per arm: native 92/92; Nehalem 88/88 (after the fix below); aarch64 96/96 (one test is
correctly ignored there).

## Defect found

`crc32::test::crc32_fold_oob` was `#[should_panic]`, but it returned early on a CPU without
PCLMULQDQ. On such a CPU the test therefore FAILED, so the suite could not pass on a no-PCLMUL
machine. It now asserts the panic with `catch_unwind`, and only where the pclmulqdq arm is
actually reached. The codec itself was fine: the scalar braid CRC passed every other CRC test on
that CPU.

## Not covered here

- Big-endian targets: no BE target is installed. The house `compare256_quick_slice` uses
  `from_le_bytes` so that it is endian-correct by construction.
- LoongArch LSX and AVX-512 twins: no hardware or emulator in this run.
