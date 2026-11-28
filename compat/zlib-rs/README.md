# zlib-rs compat shim (unpublished)

Swap rusty_zlib in under any crate that depends on `zlib-rs ^0.6`. flate2's `zlib-rs`
backend is the main one. You change no code, only one patch entry in your workspace root
`Cargo.toml`:

```toml
[dependencies]
flate2 = { version = "1", default-features = false, features = ["zlib-rs"] }

[patch.crates-io]
zlib-rs = { git = "https://github.com/Remade-With-Rust/rusty_zlib", tag = "v0.1.3" }
# Only if you also depend on rusty_zlib directly: patch it to the same tag, or Cargo
# links two copies (the shim uses rusty_zlib by path inside the git repository).
rusty_zlib = { git = "https://github.com/Remade-With-Rust/rusty_zlib", tag = "v0.1.3" }
```

Check that the patch took. Cargo ignores a patch that does not match, without a warning:

```sh
cargo tree -e normal,features -i rusty_zlib
```

It must list `rusty_zlib` under `zlib-rs v0.6.9 (https://github.com/Remade-With-Rust/rusty_zlib...)`,
with the `std` feature on. If `cargo tree` says nothing matches `rusty_zlib`, the patch
was ignored and you are still on upstream zlib-rs.

Why a shim: Cargo's `[patch]` matches on the package **name** and on the dependent's
**version requirement**. rusty_zlib publishes as `rusty_zlib 0.1.x`, so
`zlib-rs = { package = "rusty_zlib", ... }` satisfies neither, and Cargo drops it silently.
This crate is named `zlib-rs` at `0.6.9`, so it satisfies both, and it re-exports
`rusty_zlib` whole (`pub use rusty_zlib::*`).

Keep `std` on (flate2 does). Since 0.1.2, x86-64 CPU detection also works without `std`. On
other architectures, runtime SIMD detection still needs it.

It is `publish = false` and stays that way: `zlib-rs` on crates.io belongs to upstream.
