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

## Gates (portfolio.md §2), Library kind

| Gate | Status | Note |
|---|---|---|
| G1 name | `rusty_zlib`, repository = Remade-With-Rust/rusty_zlib | |
| G2 no C | pass for the shipped crate | `test-libz-rs-sys` depends on `libz-sys` (zlib-ng, C) **as the conformance oracle only**. It is a test crate and is never published. |
| G3 targets | pass | host; `wasm32-unknown-unknown`; `riscv32imc-unknown-none-elf` with `--no-default-features` |
| G10 licence | pass | the Zlib licence is kept as upstream ships it, plus NOTICE |
| Tests | pass | `rusty_zlib` 92/92; `test-libz-rs-sys` 280/280 against the C oracle |

## Optimisation rules

Compressed output stays **byte-identical to upstream** at every level, strategy and window size.
The oracle is `test-libz-rs-sys` plus a byte-compare (out_len + FNV) of housebench output against
the baseline arm. Each brick is its own commit, with its counter and its clock in the message. A
brick that does not reduce work is reverted.
