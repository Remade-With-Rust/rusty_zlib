A pure-rust implementation of [zlib](https://www.zlib.net/manual.html).

The [Remade-With-Rust](https://github.com/Remade-With-Rust/rusty_zlib) fork of
[zlib-rs](https://crates.io/crates/zlib-rs). It reads and writes raw deflate, zlib and gzip:

- `read`, `bufread` and `write`: streaming types with the names and shapes of
  [`flate2`](https://crates.io/crates/flate2)'s.
- `decompress_to_vec`, `compress_to_vec` and their zlib and size-limited forms: one call for data in
  memory.
- `Inflate` and `Deflate`: the low-level streaming state, which also works without `std`.

The [repository](https://github.com/Remade-With-Rust/rusty_zlib) has the optional features, and how to
use this crate under flate2.

## Example

```rust
use rusty_zlib::{read::ZlibDecoder, write::ZlibEncoder, Compression};
use std::io::{Read, Write};

fn main() -> std::io::Result<()> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(b"Hello World")?;
    let compressed = encoder.finish()?;

    let mut text = String::new();
    ZlibDecoder::new(&compressed[..]).read_to_string(&mut text)?;
    assert_eq!(text, "Hello World");
    Ok(())
}
```

Into buffers of your own, without `std`:

```rust
use rusty_zlib::ReturnCode;
use rusty_zlib::{DeflateConfig, compress_bound, compress_slice};
use rusty_zlib::{InflateConfig, decompress_slice};

let input = b"Hello World";

// --- compress ---
let mut compressed_buf = vec![0u8; compress_bound(input.len())];
let (compressed, rc) =
    compress_slice(&mut compressed_buf, input, DeflateConfig::default());
assert_eq!(rc, ReturnCode::Ok);

// --- decompress ---
let mut decompressed_buf = vec![0u8; input.len()];
let (decompressed, rc) =
    decompress_slice(&mut decompressed_buf, compressed, InflateConfig::default());
assert_eq!(rc, ReturnCode::Ok);

assert_eq!(decompressed, input);
```
