# rusty_zlib — house delta

Kind: **Fork** (portfolio.md §1). It tracks `trifectatechfoundation/zlib-rs` and keeps the house
delta small and named. Consumers install it whole-graph with a `[patch]`, so the upstream crate
names (`zlib-rs`, `libz-rs-sys`) are kept on purpose. Renaming them would stop the patch from
reaching `flate2`'s `zlib-rs` backend.

```toml
[patch.crates-io]
zlib-rs     = { git = "https://github.com/Remade-With-Rust/rusty_zlib", tag = "vX.Y.Z-house.N" }
libz-rs-sys = { git = "https://github.com/Remade-With-Rust/rusty_zlib", tag = "vX.Y.Z-house.N" }
```

## Branches and remotes

- `upstream`: trifectatechfoundation/zlib-rs. `main` mirrors it.
- `house`: our branch. It rebases onto each upstream release tag.

## Delta (every change vs upstream, newest last)

| # | Change | Why |
|---|---|---|
| 1 | Cherry-picked upstream `dac3c0a` | a correctness fix that landed after v0.6.9 |
| 2 | `NOTICE`, `HOUSE.md` | G10: forks keep upstream's licence and add a NOTICE |
| 3 | `bench/`: housebench plus the `abba.ps1` pinned A/B driver | one timing harness that every speed claim goes through |
| 4 | `compare256_quick_slice`: inline 8-byte prefix check on non-aarch64 | L1 −4.13% instructions, byte-identical; clock not yet confirmed |

## Gates (portfolio.md §2), Fork kind

| Gate | Status | Note |
|---|---|---|
| G2 no C | pass for shipped crates | `libz-rs-sys` is pure Rust that *exports* the C ABI, not a C binding. `test-libz-rs-sys` depends on `libz-sys` (zlib-ng, C) **as the conformance oracle only**. It is a test crate and is never shipped. |
| G3 targets | pass | host; `wasm32-unknown-unknown`; `riscv32imc-unknown-none-elf` with `--no-default-features` |
| G10 licence | pass | the Zlib licence is kept as upstream ships it, plus NOTICE |
| Tests | pass | `zlib-rs` 92/92; `test-libz-rs-sys` 280/280 against the C oracle |

## Optimisation rules

The output must stay byte-identical to upstream at every level, strategy and window size. The
oracle is the `test-libz-rs-sys` suite plus a byte-compare of compressed output against
upstream `v0.6.9`. A change that is not measurably faster under the codec-measurement bar is
reverted.
