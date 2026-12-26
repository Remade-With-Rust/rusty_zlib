#![no_main]
//! House target (rusty_zlib): the flate2-shaped types and the one-shot helpers.
//!
//! Decoding arbitrary bytes never panics, and the result does not depend on how the input is cut
//! up or which way in is used. What the encoders write decodes to what was put in.
use libfuzzer_sys::fuzz_target;
use std::io::{BufReader, Read, Write};
use zlib_rs::{bufread, write, Compression, DecompressErrorKind};

const CAP: usize = 1 << 20;

fn pull(r: impl Read) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    r.take(CAP as u64 + 1)
        .read_to_end(&mut out)
        .ok()
        .map(|_| out)
}

/// `None` for an error, and also for data after the stream when `write_all` refuses it.
fn push<W: Write>(d: &mut W, data: &[u8], step: usize) -> Result<(), std::io::ErrorKind> {
    for part in data.chunks(step) {
        d.write_all(part).map_err(|e| e.kind())?;
    }
    Ok(())
}

fuzz_target!(|input: (u8, u16, u16, u8, &[u8])| {
    let (format, step, buffer, level, data) = input;
    let (step, buffer) = (1 + step as usize % 5000, 1 + buffer as usize % 5000);

    macro_rules! decode {
        ($d:ident) => {{
            let whole = pull(bufread::$d::new(data));
            let parts = pull(bufread::$d::new(BufReader::with_capacity(buffer, data)));
            assert_eq!(whole, parts, "the result depends on the buffer size");
            if whole.as_ref().map_or(true, |w| w.len() <= CAP) {
                let mut d = write::$d::new(Vec::new());
                let pushed = push(&mut d, data, step);
                let finished = d.try_finish().is_ok();
                let ok = finished && matches!(pushed, Ok(()) | Err(std::io::ErrorKind::WriteZero));
                if data.len() < CAP / 1100 {
                    assert_eq!(whole.is_some(), ok);
                }
                if let (true, Some(w)) = (ok, &whole) {
                    assert_eq!(w, d.get_ref());
                }
            }
            whole
        }};
    }
    macro_rules! encode {
        ($e:ident, $d:ident) => {{
            let mut e = write::$e::new(Vec::new(), Compression::new(level as u32 % 10));
            for (i, part) in data.chunks(step).enumerate() {
                e.write_all(part).unwrap();
                if i % 3 == level as usize / 10 {
                    e.flush().unwrap();
                }
            }
            let z = e.finish().unwrap();
            let mut back = Vec::new();
            bufread::$d::new(&z[..]).read_to_end(&mut back).unwrap();
            assert_eq!(back, data);
        }};
    }

    match format % 4 {
        0 => {
            let read = decode!(DeflateDecoder);
            one_shot(read, zlib_rs::decompress_to_vec_with_limit(data, CAP));
            encode!(DeflateEncoder, DeflateDecoder);
        }
        1 => {
            let read = decode!(ZlibDecoder);
            one_shot(read, zlib_rs::decompress_to_vec_zlib_with_limit(data, CAP));
            encode!(ZlibEncoder, ZlibDecoder);
        }
        2 => {
            decode!(GzDecoder);
            encode!(GzEncoder, GzDecoder);
        }
        _ => {
            decode!(MultiGzDecoder);
            encode!(GzEncoder, MultiGzDecoder);
        }
    }
});

fn one_shot(read: Option<Vec<u8>>, one: Result<Vec<u8>, zlib_rs::DecompressError>) {
    match one {
        Ok(out) => assert_eq!(read, Some(out)),
        Err(e) => {
            assert!(e.output.len() <= CAP);
            if e.kind != DecompressErrorKind::LimitExceeded {
                assert_eq!(read, None);
            }
        }
    }
}
