# flate2 backends: miniz_oxide vs rusty_zlib (2026-11-28)

Question: should a crate whose flate2 currently resolves to miniz_oxide (flate2's default
`rust_backend`) force the `zlib-rs` backend, patched to rusty_zlib through `compat/zlib-rs`?

Instrument: `bench/flatecmp`, one source built twice (`--no-default-features --features miniz` or
`--features zrs`). It goes through flate2's own `Compress`/`Decompress`, one per stream as flate2
users write it. `cargo tree -i` confirmed each arm (miniz_oxide 0.9.1; rusty_zlib 0.1.2 from tag
v0.1.2). The clock is `bench/abba.ps1`: pinned, ABBA, N=12 pairs, work parity on raw bytes plus
the FNV of the round-tripped data. The decode arms read the same pre-built streams. Corpus:
silesia-small.tar (15.7 MB). Machine: Windows x86-64, AVX2. The null arm (rusty_zlib against
itself, pd) read 0.998 paired, 5/12, z = -0.58.

## Speed (paired median of miniz_oxide time / rusty_zlib time; >1 means rusty_zlib is faster)

| workload | ratio | rusty_zlib wins | z |
|---|---|---|---|
| compress L1, whole file | 1.68x | 12/12 | 3.46 |
| compress L6, whole file | 2.35x | 12/12 | 3.46 |
| compress L9, whole file | 2.10x | 12/12 | 3.46 |
| decompress, whole file | 1.78x | 12/12 | 3.46 |
| compress L6, 163 x 12.8 KB streams | 2.37x | 12/12 | 3.46 |
| decompress, 163 x 12.8 KB streams | 1.41x | 12/12 | 3.46 |
| compress L6, 512 x 4 KiB streams | 1.44x | 12/12 | 3.46 |
| decompress, 512 x 4 KiB streams | 1.48x | 12/12 | 3.46 |

z = 3.46 is the maximum possible at N=12.

## Size (compressed bytes; lower is better)

| workload | miniz_oxide | rusty_zlib | rusty_zlib vs miniz |
|---|---|---|---|
| L1, whole file | 7,905,213 | 8,526,731 | +7.9% |
| L6, whole file | 6,411,455 | 6,457,822 | +0.7% |
| L9, whole file | 6,381,511 | 6,358,939 | -0.4% |
| L6, 12.8 KB streams | 877,574 | 906,810 | +3.3% |
| L6, 4 KiB streams | 953,375 | 985,765 | +3.4% |

rusty_zlib's output is byte-identical to zlib-ng (upstream zlib-rs's reference). miniz_oxide
searches harder per level, so its output is smaller at L1 and on small streams, and it takes
1.4-2.4x the time to produce it.

## Reading

- **Decoding:** rusty_zlib is 1.4-1.8x faster on every size, and decoded output is
  identical, so there is no trade-off.
- **Encoding:** rusty_zlib is 1.4-2.4x faster, but its output is 0.7-3.4% larger at L6 (7.9% at L1).
  A writer that cares about bytes on disk more than encode time can ask for one level higher.
  rusty_zlib L9 is smaller than miniz L6 and still about 1.2x faster (664 ms vs 822 ms min).
- Caveats: one machine (x86-64 AVX2), one corpus. aarch64 and wasm are not measured here.
