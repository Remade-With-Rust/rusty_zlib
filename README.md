[![CI](https://github.com/Remade-With-Rust/rusty_zlib/actions/workflows/checks.yaml/badge.svg?branch=main)](https://github.com/Remade-With-Rust/rusty_zlib/actions/workflows/checks.yaml)
[![Crates.io](https://img.shields.io/crates/v/rusty_zlib.svg)](https://crates.io/crates/rusty_zlib)

### In The Wild with 2,291 Active Installs

FREE RAG Converter Online -- <a href="https://RAGconverter.com">RAGconverter.com</a>

# rusty_zlib

**rusty_zlib** is the [Remade-With-Rust](https://github.com/Remade-With-Rust) fork of
[zlib-rs](https://github.com/trifectatechfoundation/zlib-rs) by the Trifecta Tech Foundation.
It is pure Rust with no C in the shipped build, and it runs on `wasm32` and `no_std`.
Compressed output is **byte-identical to upstream at every level**. Each speed change is gated
on that and measured before it lands.

```toml
[dependencies]
rusty_zlib = "0.1"
```

```rust
use rusty_zlib::{compress_bound, compress_slice, DeflateConfig, ReturnCode};
```

### Performance

How many times faster than [zlib-rs](https://crates.io/crates/zlib-rs) 0.6.9 and
[miniz_oxide](https://crates.io/crates/miniz_oxide) 0.9 (flate2's default backend), at the same level.
The output is the same as zlib-rs's, byte for byte.

| | rusty_zlib | vs zlib-rs | vs miniz_oxide |
|---|---|---|---|
| **Mixed files**: compress, level 1 | 261 MB/s | 1.23x | 1.60x |
| level 3 | 113 MB/s | 1.16x | 1.94x |
| level 6 | 91 MB/s | 1.20x | 2.78x |
| level 9 | 39 MB/s | 1.07x | 1.94x |
| decompress | 591 MB/s | 1.05x | 1.57x |
| **PNG pixel data**: compress, level 1 | 569 MB/s | 1.30x | 2.11x |
| level 6 | 108 MB/s | 1.17x | 2.93x |
| level 9 | 24 MB/s | 1.10x | 1.43x |
| decompress | 1247 MB/s | 1.06x | 1.89x |
| **Already compressed data**: compress, level 1 | 135 MB/s | 1.30x | **0.80x** |
| level 6 | 67 MB/s | 1.42x | 1.88x |
| level 9 | 51 MB/s | 1.02x (within noise) | 1.37x |
| **4 KiB at a time** (mixed files): compress, level 1 | 271 MB/s | 1.74x | 2.96x |
| level 6 | 72 MB/s | 1.21x | 1.59x |
| decompress | 286 MB/s | 1.09x | 1.56x |

One core of a Windows x86-64 machine with AVX2 that was also doing other work. All libraries take turns
in one process; the numbers are medians of 25 rounds, and the same code against itself stayed within
5%. Speed on ARM and WebAssembly has not been measured. To repeat it: `bench/versus`.

**Size.** At level 1, zlib-rs and rusty_zlib use fixed Huffman codes: fast, but the output is 5-6%
larger than miniz_oxide's on mixed and incompressible data and 25% larger on PNG data. If size matters
at level 1, use level 2 or 3 or the [dense levels](#smaller-output-the-dense-level-table-opt-in), whose
level 1 is smaller than miniz_oxide's.

### Replacing flate2

rusty_zlib has reader and writer types with flate2's names and shapes, so for most callers the
move is a change of `use` lines:

```rust
use rusty_zlib::{read::ZlibDecoder, write::ZlibEncoder, Compression};
use std::io::{Read, Write};

let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
encoder.write_all(b"hello")?;
let compressed = encoder.finish()?;

let mut text = String::new();
ZlibDecoder::new(&compressed[..]).read_to_string(&mut text)?;
assert_eq!(text, "hello");
```

- `read` and `bufread`: `DeflateDecoder`, `ZlibDecoder`, `GzDecoder`, `MultiGzDecoder`. The
  `bufread` ones leave everything after the stream in the reader.
- `write`: `DeflateEncoder`, `ZlibEncoder`, `GzEncoder`, and the four decoders.
- `Compression` and `Crc`.
- flate2's `Decompress` and `Compress` are [`Inflate`] and [`Deflate`] here, with `InflateFlush` and
  `DeflateFlush`.

The compressed bytes are the same as flate2's on its `zlib-rs` backend; coming from its default
`miniz_oxide` backend they differ. Not included: `GzBuilder`, `GzHeader` and `header()`, the encoders
that are readers, `Crc::combine`, `CrcReader`, `CrcWriter`, `new_with_buf`, and `reset` on these types. `bench/flate2-diff` compares the two crates on real files.

For data in memory there are one-shot helpers. Use a limit for input you do not trust, because a
small file can decompress to a thousand times its size:

```rust
use rusty_zlib::{compress_to_vec_zlib, decompress_to_vec_zlib_with_limit, DecompressErrorKind};

let compressed = compress_to_vec_zlib(&[0; 1_000_000], 6);
let error = decompress_to_vec_zlib_with_limit(&compressed, 10_000).unwrap_err();
assert_eq!(error.kind, DecompressErrorKind::LimitExceeded);
assert_eq!(error.output.len(), 10_000);
```

### Using it under flate2 (no code changes)

flate2's `zlib-rs` backend depends on `zlib-rs ^0.6`. The repo carries an unpublished shim,
[compat/zlib-rs](compat/zlib-rs/README.md): a package named `zlib-rs` at 0.6.9 that re-exports
rusty_zlib. One line in your workspace root switches flate2 over:

```toml
[patch.crates-io]
zlib-rs = { git = "https://github.com/Remade-With-Rust/rusty_zlib", tag = "v0.1.7" }
# Only if you also depend on rusty_zlib directly: patch it to the same tag, or Cargo
# links two copies (the shim uses rusty_zlib by path inside the git repository).
rusty_zlib = { git = "https://github.com/Remade-With-Rust/rusty_zlib", tag = "v0.1.7" }
```

Check it took with `cargo tree -e normal,features -i rusty_zlib`. Cargo ignores a patch that
does not match and does not warn. `rusty_zlib::simd_path()` reports which SIMD path a build
reaches (`"avx2"`, `"neon"`, `"scalar"`, ...).

### Replacing miniz_oxide with byte-identical output

The opt-in `miniz-compat` feature adds `rusty_zlib::compat::miniz`, a vendored copy of
miniz_oxide 0.8.9's compressor (no `unsafe`). Its output is byte-identical to miniz_oxide 0.8.9 at
every level 0-10, one-shot and streaming. Port a caller by swapping the path prefix
`miniz_oxide::` for `rusty_zlib::compat::miniz::`:

```rust,ignore
// rusty_zlib = { version = "0.1", features = ["miniz-compat"] }
let z = rusty_zlib::compat::miniz::deflate::compress_to_vec_zlib(data, 9);
```

`bench/miniz-diff` checks the identity against the real crate. Pin to 0.8: miniz_oxide 0.9's
output differs from 0.8's (the zlib header at level 0, and the meaning of `MZFlush::Partial`).

### Replacing fdeflate with byte-identical output

The opt-in `fdeflate-compat` feature (needs `std`) adds `rusty_zlib::compat::fdeflate`, a
vendored copy of fdeflate 0.3.7's compressor: `compress_to_vec`, `Compressor`,
`StoredOnlyCompressor`. Its output is byte-identical to fdeflate 0.3.7. As in fdeflate itself,
streaming output depends on how the input is split across `write_data` calls, so keep the same
chunking (for example, one call per PNG row) to keep the same bytes. `bench/fdeflate-diff`
checks it.

### Matching madler zlib and CPython byte for byte

The opt-in `madler-compat` feature (no `std` needed) adds `rusty_zlib::compat::madler`, a safe-Rust
port of madler zlib 1.3.2's compressor (`deflate.c`/`trees.c`). Its output is byte-identical to
madler zlib at every level 0-9, strategy, window size 8-15 and memLevel 1-9, for raw, zlib and gzip
streams, one-shot and streaming. madler zlib is what CPython's `zlib`, `gzip` and `zipfile` modules
use, so a Rust port of a Python program can reproduce their bytes. (The default compressor's output
is zlib-ng's, which differs from madler's on inputs above a few KB.)

```rust,ignore
// rusty_zlib = { version = "0.1", features = ["madler-compat"] }
use rusty_zlib::compat::madler::{compress_to_vec, Deflate, Flush, Format, Strategy};
let z = compress_to_vec(body, 6, Format::Zlib);   // zlib.compress(body, 6)
let raw = compress_to_vec(body, 9, Format::Raw);  // the deflate stream inside gzip.compress(body)
let mut c = Deflate::new(6, -15, 8, Strategy::Default)?; // zlib.compressobj(6, DEFLATED, -15)
let mut out = c.compress_like_cpython(part, Flush::NoFlush)?; // c.compress(part)
out.extend(c.compress_like_cpython(&[], Flush::Finish)?);     // c.flush()
```

As in zlib itself, the bytes can depend on how much output space each `deflate()` call gets (level
0 always does). `compress_to_vec` and `compress_like_cpython` repeat CPython's exact call sequence
(one `deflate()` per output block of 32 KiB, 64 KiB, 256 KiB, 1 MiB, ...); with `Deflate::compress`
you pick the output space per call. The gzip header's OS byte is `Config::os_code` (default 3, as
on Linux; Windows builds of zlib write 10). `bench/madler-diff` checks the identity against madler
zlib 1.3.2 (libz-sys) and against CPython's own `zlib` (1.3.2 on Windows, 1.4 on Linux).

### Smaller output: the dense level table (opt-in)

The default level table is zlib-ng's, and its output is byte-identical to zlib-ng. The opt-in
**dense** table compresses smaller and is still faster than miniz_oxide (measurements in
[docs/house/dense-levels.md](docs/house/dense-levels.md)). Its output is not zlib-ng-identical
and may change between releases.

```rust,ignore
// one stream, before any input:
deflate.set_level_table(rusty_zlib::LevelTable::Dense)?;
// or the whole process, at startup (also reaches flate2 through the shim):
rusty_zlib::set_default_level_table(rusty_zlib::LevelTable::Dense);
// or as a feature: rusty_zlib = { version = "0.1", features = ["dense-levels"] }
//                  (through the shim: zlib-rs = { version = "0.6", features = ["dense-levels"] })
```

- What we changed on top of upstream, and why: [HOUSE.md](HOUSE.md)
- Credit and licence: [NOTICE](NOTICE). The upstream zlib licence is kept unchanged.

Everything below this line is upstream's README, kept for reference. Its performance figures
are upstream's measurements of upstream's code, not claims made by this fork.

---

# zlib-rs: a safer zlib

This repository contains a Rust implementation of the zlib file format that is compatible with the zlib API.

This repository contains two public crates:

* [zlib-rs](https://crates.io/crates/zlib-rs/), a Rust implementation based on [zlib](https://www.zlib.net/manual.html)
  with a safe rust API. This API is under development and still unstable.
* [libz-rs-sys](https://crates.io/crates/libz-rs-sys/), a zlib-compatible C API for usage in non-Rust
  applications.

## How to use zlib-rs in your project

zlib-rs can be used in both Rust and C projects.

### Rust projects

By far the easiest way to use zlib-rs is through the [flate2](https://crates.io/crates/flate2) crate, by simply enabling the `zlib-rs` feature gate. This will enable the `zlib-rs`
backend.

### C projects

zlib-rs can be built as a shared object file for usage by C programs that dynamically link to zlib. Please see the example in [libz-rs-sys-cdylib](https://github.com/trifectatechfoundation/zlib-rs/tree/main/libz-rs-sys-cdylib).

## Performance

Performance is generally on-par with [zlib-ng].

### Compiler Flags

Compiler flags that can be used to improve performance.

#### `-Ctarget-cpu=...`

Providing more information about the SIMD capabilities of the target machine can improve performance. E.g.

```
RUSTFLAGS="-Ctarget-cpu=native" cargo build --release ...
```

The resulting binary statically assumes the SIMD capabilities of the current machine.

Note: binaries built with `-Ctarget-cpu` almost certainly crash on systems that don't have the specified CPU! Only use this flag if you control how the binary is deployed, and can guarantee that the CPU assumptions are never violated.

#### `-Cllvm-args=-enable-dfa-jump-thread`

For best performance with very small input sizes, compile with:

```
RUSTFLAGS="-Cllvm-args=-enable-dfa-jump-thread" cargo build --release ...
```

This flag gives around a 10% boost when the input arrives in chunks of 16 bytes, and a couple percent when input arrives in chunks of under 1024 bytes. Beyond that, the effect is not significant. Using this flag can lead to longer compile times, but otherwise has no adverse effects.

## Acknowledgments

This project is heavily based on the [zlib](https://github.com/madler/zlib) and [zlib-ng] projects.

## About

zlib-rs is part of Trifecta Tech Foundation's [Data compression initiative](https://trifectatech.org/initiatives/data-compression/).

## History

The initial development of zlib-rs was started and funded by the [Internet Security Research Group](https://www.abetterinternet.org/) as part of the [Prossimo project](https://www.memorysafety.org/).

[zlib-ng]: https://github.com/zlib-ng/zlib-ng
