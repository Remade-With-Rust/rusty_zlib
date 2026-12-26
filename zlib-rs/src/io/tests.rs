use std::io::{self, BufRead, BufReader, Cursor, Read, Write};

use crate::{bufread, read, write, Compression, Crc, Inflate};

/// Compressible, but not trivially so.
fn sample(n: usize) -> Vec<u8> {
    let mut x = 0x2545_F491_4F6C_DD1Du64;
    let mut out = Vec::with_capacity(n + 32);
    while out.len() < n {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.extend_from_slice(format!("{} {:x};", x % 97, x % 4099).as_bytes());
    }
    out.truncate(n);
    out
}

fn zlib(data: &[u8]) -> Vec<u8> {
    crate::compress_to_vec_zlib(data, 6)
}

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut e = write::GzEncoder::new(Vec::new(), Compression::default());
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

/// Hands out its chunks one at a time, so stream elements straddle every boundary.
struct Chunks(std::collections::VecDeque<Vec<u8>>);

impl Chunks {
    fn new(data: &[u8], size: usize) -> Self {
        Self(data.chunks(size).map(<[u8]>::to_vec).collect())
    }
}

impl Read for Chunks {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        let mut chunk = self.fill_buf()?;
        let n = chunk.read(dst)?;
        self.consume(n);
        Ok(n)
    }
}

impl BufRead for Chunks {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        while self.0.front().is_some_and(|c| c.is_empty()) {
            self.0.pop_front();
        }
        Ok(self.0.front().map_or(&[], |c| c.as_slice()))
    }

    fn consume(&mut self, n: usize) {
        if n != 0 {
            self.0.front_mut().unwrap().drain(..n);
        }
    }
}

/// Accepts a few bytes at a time and fails every other call.
#[derive(Default)]
struct Stubborn {
    got: Vec<u8>,
    calls: usize,
    fail: bool,
}

impl Write for Stubborn {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.calls += 1;
        if self.fail && self.calls % 2 == 0 {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, "try again"));
        }
        let n = data.len().min(7);
        self.got.extend_from_slice(&data[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn all<R: Read>(mut r: R) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    r.read_to_end(&mut out).map(|_| out)
}

#[test]
#[cfg_attr(
    miri,
    ignore = "too slow; small_streams_through_every_type covers these paths"
)]
fn png_idat_split_across_chunks() {
    // A PNG file whose one zlib stream is spread over IDAT chunks, as every encoder does.
    let pixels = sample(200_000);
    let stream = zlib(&pixels);
    for size in [1, 2, 13, 8192] {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        for part in stream.chunks(size) {
            png.extend_from_slice(&(part.len() as u32).to_be_bytes());
            let start = png.len();
            png.extend_from_slice(b"IDAT");
            png.extend_from_slice(part);
            let mut crc = Crc::new();
            crc.update(&png[start..]);
            png.extend_from_slice(&crc.sum().to_be_bytes());
        }

        let mut chunks = std::collections::VecDeque::new();
        let mut at = 8;
        while at < png.len() {
            let len = u32::from_be_bytes(png[at..at + 4].try_into().unwrap()) as usize;
            chunks.push_back(png[at + 8..at + 8 + len].to_vec());
            at += 12 + len;
        }
        assert!(all(bufread::ZlibDecoder::new(Chunks(chunks))).unwrap() == pixels);
    }
}

#[test]
#[cfg_attr(
    miri,
    ignore = "too slow; small_streams_through_every_type covers these paths"
)]
fn pdf_stream_arriving_piecewise() {
    // Pushed into a writer in pieces, with the end-of-line that PDF puts before `endstream`.
    let content = sample(50_000);
    let stream = zlib(&content);
    for size in [1, 3, 1000] {
        let mut d = write::ZlibDecoder::new(Vec::new());
        for part in stream.chunks(size) {
            d.write_all(part).unwrap();
        }
        assert_eq!(
            d.write(b"\nendstream").unwrap(),
            0,
            "nothing after the end is taken"
        );
        assert!(d.finish().unwrap() == content);
    }

    // `flush` makes everything received so far available.
    let mut d = write::ZlibDecoder::new(Vec::new());
    d.write_all(&stream[..stream.len() / 2]).unwrap();
    d.flush().unwrap();
    assert!(d.get_ref().len() > 1000 && content.starts_with(d.get_ref()));
}

#[test]
#[cfg_attr(
    miri,
    ignore = "too slow; small_streams_through_every_type covers these paths"
)]
fn zip_entry_followed_by_a_data_descriptor() {
    let content = sample(30_000);
    let mut file = crate::compress_to_vec(&content, 6);
    let compressed = file.len();
    file.extend_from_slice(b"PK\x07\x08 and the next entry");
    for size in [1, 5, 100_000] {
        let mut d = bufread::DeflateDecoder::new(Chunks::new(&file, size));
        assert!(all(&mut d).unwrap() == content);
        assert_eq!(d.total_in(), compressed as u64);
        assert_eq!(d.total_out(), content.len() as u64);
        // The descriptor is still in the reader.
        assert_eq!(
            all(d.into_inner()).unwrap(),
            b"PK\x07\x08 and the next entry"
        );
    }
}

#[test]
#[cfg_attr(
    miri,
    ignore = "too slow; small_streams_through_every_type covers these paths"
)]
fn gzip_with_one_and_with_many_members() {
    let (a, b) = (sample(40_000), sample(70));
    // The second member is empty, which must not look like the end of the file.
    let file = [gzip(&a), gzip(b""), gzip(&b)].concat();
    let both = [a.clone(), b].concat();

    assert!(all(read::GzDecoder::new(&file[..])).unwrap() == a);
    assert!(all(read::MultiGzDecoder::new(&file[..])).unwrap() == both);
    for size in [1, 7, 4096] {
        assert!(all(bufread::MultiGzDecoder::new(Chunks::new(&file, size))).unwrap() == both);
        let mut d = write::MultiGzDecoder::new(Vec::new());
        for part in file.chunks(size) {
            d.write_all(part).unwrap();
        }
        assert!(d.finish().unwrap() == both);
    }

    let mut d = bufread::GzDecoder::new(&file[..]);
    all(&mut d).unwrap();
    assert_eq!(d.into_inner().len(), file.len() - gzip(&a).len());
}

#[test]
fn gzip_trailing_garbage() {
    let mut file = gzip(b"hello");
    file.extend_from_slice(b"garbage");
    assert_eq!(all(read::GzDecoder::new(&file[..])).unwrap(), b"hello");
    let e = all(read::MultiGzDecoder::new(&file[..])).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
}

#[test]
#[cfg_attr(
    miri,
    ignore = "too slow; small_streams_through_every_type covers these paths"
)]
fn truncation_and_bad_checksums_are_errors() {
    let data = sample(2000);
    let mut z = zlib(&data);
    for cut in 0..z.len() {
        let e = all(read::ZlibDecoder::new(&z[..cut])).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::UnexpectedEof, "cut at {cut}");
        let mut d = write::ZlibDecoder::new(Vec::new());
        d.write_all(&z[..cut]).unwrap();
        assert_eq!(d.finish().unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    }
    *z.last_mut().unwrap() ^= 1;
    let e = all(read::ZlibDecoder::new(&z[..])).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(
        e.to_string(),
        "corrupt deflate stream: incorrect data check"
    );

    let g = gzip(&data);
    for flipped in [g.len() - 8, g.len() - 1] {
        let mut g = g.clone();
        g[flipped] ^= 1;
        let mut salvaged = Vec::new();
        let mut d = read::GzDecoder::new(&g[..]);
        let e = d.read_to_end(&mut salvaged).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
        assert!(salvaged == data, "the data comes before the error");
        assert!(d.read(&mut [0]).is_err(), "and the error stays");
    }
}

#[test]
#[cfg_attr(
    miri,
    ignore = "too slow; small_streams_through_every_type covers these paths"
)]
fn encoders_round_trip_with_flushes() {
    let data = sample(300_000);
    for level in 0..=9 {
        let level = Compression::new(level);
        let mut d = write::DeflateEncoder::new(Vec::new(), level);
        let mut z = write::ZlibEncoder::new(Vec::new(), level);
        let mut g = write::GzEncoder::new(Vec::new(), level);
        for part in data.chunks(77_777) {
            d.write_all(part).unwrap();
            z.write_all(part).unwrap();
            g.write_all(part).unwrap();
            z.flush().unwrap();
            g.flush().unwrap();
            // After a flush, all data so far can be decompressed.
            let mut so_far = Vec::new();
            let _ = read::ZlibDecoder::new(&z.get_ref()[..]).read_to_end(&mut so_far);
            assert_eq!(so_far.len() as u64, z.total_in());
        }
        assert!(all(read::DeflateDecoder::new(&d.finish().unwrap()[..])).unwrap() == data);
        assert!(all(read::ZlibDecoder::new(&z.finish().unwrap()[..])).unwrap() == data);
        assert!(all(read::GzDecoder::new(&g.finish().unwrap()[..])).unwrap() == data);
    }
}

#[test]
#[cfg_attr(
    miri,
    ignore = "too slow; small_streams_through_every_type covers these paths"
)]
fn a_failing_writer_can_be_retried_without_losing_bytes() {
    let data = sample(100_000);
    let expect = gzip(&data);

    let mut e = write::GzEncoder::new(Stubborn::default(), Compression::default());
    e.write_all(&data).unwrap();
    assert!(e.finish().unwrap().got == expect);

    let flaky = Stubborn {
        fail: true,
        ..Stubborn::default()
    };
    let mut e = write::GzEncoder::new(flaky, Compression::default());
    let mut rest = &data[..];
    while !rest.is_empty() {
        match e.write(rest) {
            Ok(n) => rest = &rest[n..],
            Err(e) => assert_eq!(e.kind(), io::ErrorKind::WouldBlock),
        }
    }
    while e.try_finish().is_err() {}
    assert!(e.finish().unwrap().got == expect);
}

#[test]
fn finishing_twice_and_dropping() {
    let mut e = write::GzEncoder::new(Vec::new(), Compression::fast());
    e.write_all(b"abc").unwrap();
    e.try_finish().unwrap();
    e.try_finish().unwrap();
    e.flush().unwrap();
    assert_eq!(
        e.write(b"d").unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
    let once = e.finish().unwrap();
    assert_eq!(all(read::GzDecoder::new(&once[..])).unwrap(), b"abc");

    // Dropping completes the stream too.
    let mut dropped = Vec::new();
    let mut e = write::GzEncoder::new(&mut dropped, Compression::fast());
    e.write_all(b"abc").unwrap();
    drop(e);
    assert_eq!(dropped, once);
}

#[test]
#[cfg_attr(
    miri,
    ignore = "too slow; small_streams_through_every_type covers these paths"
)]
fn readers_do_not_return_zero_early_and_stop_at_the_end() {
    let data = sample(1000);
    let mut d = read::ZlibDecoder::new(BufReader::new(Cursor::new(zlib(&data))));
    assert_eq!(d.read(&mut []).unwrap(), 0);
    let mut out = [0u8; 1];
    for &expect in &data {
        assert_eq!((d.read(&mut out).unwrap(), out[0]), (1, expect));
    }
    assert_eq!(d.read(&mut out).unwrap(), 0);
    assert_eq!(d.read(&mut out).unwrap(), 0);
}

/// Hides the overridden methods of a decoder, so that `std`'s defaults run on its `read`.
struct OnlyRead<R>(R);

impl<R: Read> Read for OnlyRead<R> {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        self.0.read(dst)
    }
}

/// Fails with `kind` before every read of up to `step` bytes.
struct Hiccup<'a> {
    data: &'a [u8],
    step: usize,
    kind: io::ErrorKind,
    ready: bool,
}

impl Read for Hiccup<'_> {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        self.ready = !self.ready;
        if self.ready {
            return Err(self.kind.into());
        }
        let n = self.step.min(dst.len());
        self.data.read(&mut dst[..n])
    }
}

#[test]
#[cfg_attr(
    miri,
    ignore = "too slow; small_streams_through_every_type covers these paths"
)]
fn read_to_end_matches_the_default_method() {
    for n in [0, 1, 31, 32, 33, 5000, 120_000] {
        let data = sample(n);
        let z = zlib(&data);
        for (prefix, spare) in [
            (0, 0),
            (5, 0),
            (5, n),
            (0, n + 31),
            (0, n + 32),
            (3, 300_000),
        ] {
            let start = || {
                let mut out = Vec::with_capacity(prefix + spare);
                out.resize(prefix, b'x');
                out
            };
            let (mut ours, mut expect) = (start(), start());
            let capacity = ours.capacity();
            let mut d = read::ZlibDecoder::new(&z[..]);
            assert_eq!(d.read_to_end(&mut ours).unwrap(), n);
            assert_eq!(d.read_to_end(&mut ours).unwrap(), 0);
            assert_eq!(d.total_out(), n as u64);
            let mut d = OnlyRead(read::ZlibDecoder::new(&z[..]));
            assert_eq!(d.read_to_end(&mut expect).unwrap(), n);
            assert!(ours == expect);
            if spare >= n {
                assert_eq!(ours.capacity(), capacity, "no growth when the data fits");
            }
        }

        // An interruption is retried; any other error ends the call, and the next one resumes.
        for step in [100, 7777] {
            let mut hiccup = Hiccup {
                data: &z,
                step,
                kind: io::ErrorKind::Interrupted,
                ready: false,
            };
            assert!(all(read::ZlibDecoder::new(&mut hiccup)).unwrap() == data);

            hiccup = Hiccup {
                data: &z,
                kind: io::ErrorKind::WouldBlock,
                ..hiccup
            };
            let mut d = read::ZlibDecoder::new(hiccup);
            let mut out = b"kept".to_vec();
            while let Err(e) = d.read_to_end(&mut out) {
                assert_eq!(e.kind(), io::ErrorKind::WouldBlock);
                // Mix in plain reads, which must carry on from the same place.
                let mut few = [0; 40];
                if let Ok(n) = d.read(&mut few) {
                    out.extend_from_slice(&few[..n]);
                }
            }
            assert!(out == [b"kept", &data[..]].concat());
        }
    }
}

#[test]
#[cfg_attr(
    miri,
    ignore = "too slow; small_streams_through_every_type covers these paths"
)]
fn read_to_end_keeps_what_came_before_an_error() {
    let data = sample(100_000);
    let good = gzip(&data);
    for at in (0..good.len()).step_by(if cfg!(miri) { 9999 } else { 97 }) {
        let mut damaged = good.clone();
        damaged[at] ^= 0x10;
        for file in [&damaged[..], &good[..at]] {
            let (mut ours, mut default) = (Vec::new(), Vec::new());
            let ours_result = read::MultiGzDecoder::new(file).read_to_end(&mut ours);
            let result = OnlyRead(read::MultiGzDecoder::new(file)).read_to_end(&mut default);
            let kind = |r: &io::Result<usize>| r.as_ref().map(|n| *n).map_err(|e| e.kind());
            assert_eq!(kind(&ours_result), kind(&result), "at {at}");
            // `read` cannot return data together with an error, so the default loses some.
            assert!(ours.starts_with(&default), "at {at}");
        }
    }
}

#[test]
fn read_to_end_does_not_let_a_gzip_member_refer_to_the_one_before() {
    let first = gzip(&sample(1000));
    // One block with fixed codes that starts with a match of length 3 at distance 1.
    let second = [&first[..10], &[0x03, 0x02, 0x00], &[0; 300]].concat();
    let mut out = Vec::new();
    let file = [&first[..], &second[..]].concat();
    let e = bufread::MultiGzDecoder::new(&file[..]).read_to_end(&mut out);
    assert_eq!(
        e.unwrap_err().to_string(),
        "corrupt deflate stream: invalid distance too far back"
    );
    assert!(out == sample(1000));
}

#[cfg(panic = "unwind")] // WebAssembly aborts
#[test]
#[cfg_attr(
    miri,
    ignore = "too slow; small_streams_through_every_type covers these paths"
)]
fn a_reader_that_panics_does_not_lead_to_wrong_data() {
    struct Panics<'a>(&'a [u8], u32);
    impl Read for Panics<'_> {
        fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
            self.1 += 1;
            assert_ne!(self.1, 3, "this panic is part of the test");
            let n = dst.len().min(5000);
            self.0.read(&mut dst[..n])
        }
    }

    let z = zlib(&sample(100_000));
    let mut d = read::ZlibDecoder::new(Panics(&z, 0));
    let mut out = Vec::new();
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = d.read_to_end(&mut out);
    }));
    assert!(caught.is_err());
    // The window misses the output so far, so the stream cannot go on.
    assert!(d.read_to_end(&mut Vec::new()).is_err());
    assert!(d.read_to_end(&mut Vec::with_capacity(100)).is_err());
    assert!(d.read(&mut [0; 100]).is_err());
}

#[test]
#[cfg_attr(
    miri,
    ignore = "too slow; small_streams_through_every_type covers these paths"
)]
fn read_to_string_matches_the_default_method() {
    let text = "h\u{e9}llo w\u{f6}rld ".repeat(3000);
    let latin1 = [text.as_bytes(), b"\xe9"].concat();
    for (data, cut) in [(text.as_bytes(), 0), (&latin1, 0), (text.as_bytes(), 9)] {
        let z = zlib(data);
        for before in ["", "before "] {
            let (mut ours, mut expect) = (before.to_string(), before.to_string());
            let file = &z[..z.len() - cut];
            let a = read::ZlibDecoder::new(file).read_to_string(&mut ours);
            let b = OnlyRead(read::ZlibDecoder::new(file)).read_to_string(&mut expect);
            assert_eq!(a.is_ok(), cut == 0 && data != latin1);
            assert_eq!(a.map_err(|e| e.kind()), b.map_err(|e| e.kind()));
            assert!(ours == expect || cut != 0 && ours.starts_with(&expect));
        }
    }
}

/// Small enough for Miri, and large enough that `read_to_end` has to grow its vector and matches
/// reach back over earlier calls.
#[test]
fn small_streams_through_every_type() {
    let data = sample(1500);
    for level in [
        Compression::none(),
        Compression::fast(),
        Compression::best(),
    ] {
        let mut d = write::DeflateEncoder::new(Vec::new(), level);
        let mut z = write::ZlibEncoder::new(Vec::new(), level);
        let mut g = write::GzEncoder::new(Vec::new(), level);
        for part in data.chunks(700) {
            d.write_all(part).unwrap();
            z.write_all(part).unwrap();
            z.flush().unwrap();
            g.write_all(part).unwrap();
        }
        let (d, z, g) = (
            d.finish().unwrap(),
            z.finish().unwrap(),
            g.finish().unwrap(),
        );
        let gg = [&g[..], &g[..]].concat();
        let twice = [&data[..], &data[..]].concat();

        for size in [97, 5000] {
            assert_eq!(
                all(bufread::DeflateDecoder::new(Chunks::new(&d, size))).unwrap(),
                data
            );
            assert_eq!(
                all(read::ZlibDecoder::new(Chunks::new(&z, size))).unwrap(),
                data
            );
            let mut members = bufread::MultiGzDecoder::new(Chunks::new(&gg, size));
            let mut out = vec![0; 100];
            members.read_exact(&mut out).unwrap();
            members.read_to_end(&mut out).unwrap();
            assert_eq!(out, twice);

            let mut w = write::MultiGzDecoder::new(Vec::new());
            for part in gg.chunks(size) {
                w.write_all(part).unwrap();
            }
            assert_eq!(w.finish().unwrap(), twice);
        }
        let short = all(read::ZlibDecoder::new(&z[..z.len() - 5]));
        assert_eq!(short.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    }
}
/// With a smaller window, distances past it are an error in `read_to_end` too, also when `out`
/// still holds the bytes they refer to.
#[test]
fn read_to_end_does_not_reach_past_a_small_window() {
    // A stored block, then a block with fixed codes: a match of length 3 at a distance of 513, the
    // end of the block.
    let stream = |stored: usize| {
        let (n, data) = (stored as u16, vec![b'a'; stored]);
        // 1 01 | 0000001 (length 3) | 10010 00000000 (distance 513) | 0000000 (end), low bits first
        let tail = [0x03, 0x26, 0x00, 0x00];
        [
            &[0][..],
            &n.to_le_bytes(),
            &(!n).to_le_bytes(),
            &data,
            &tail,
        ]
        .concat()
    };
    for (stored, bits, ok) in [(600, 9, false), (600, 10, true), (5000, 10, true)] {
        let mut z = stream(stored);
        // 0 takes the window size from the zlib header.
        for zlib in [false, true] {
            let inflate = Inflate::new(zlib, if zlib { 0 } else { bits });
            if zlib {
                let first = (bits - 8) << 4 | 8;
                let check = 31 - (u16::from(first) << 8) % 31;
                z = [&[first, check as u8][..], &z].concat();
                let data = vec![b'a'; stored + 3];
                z.extend_from_slice(&crate::adler32::adler32(1, &data).to_be_bytes());
            }
            // One byte at a time, so the match is not in the same call as what it refers to.
            let input = BufReader::with_capacity(1, &z[..]);
            let mut out = b"kept".to_vec();
            let result = if zlib {
                bufread::ZlibDecoder::new_with_decompress(input, inflate).read_to_end(&mut out)
            } else {
                bufread::DeflateDecoder::new_with_decompress(input, inflate).read_to_end(&mut out)
            };
            let what = format!("{stored} bytes, {bits} bits, zlib {zlib}");
            if ok {
                assert_eq!(result.unwrap(), stored + 3, "{what}");
            } else {
                let e = result.unwrap_err().to_string();
                assert!(e.ends_with("invalid distance too far back"), "{what}: {e}");
                assert_eq!(out.len(), 4 + stored, "{what}");
            }
        }
    }
}

/// `read_to_end` first looks for a few bytes when the vector is full. Those must not get lost when
/// the error is right after them.
#[test]
fn read_to_end_keeps_the_first_bytes_before_an_error() {
    // A block with fixed codes: the literal `a`, then a match at distance 2.
    let damaged = [0x4b, 0x04, 0x42, 0x00, 0x00];
    for spare in [0, 5, 100] {
        let mut out = Vec::with_capacity(4 + spare);
        out.extend_from_slice(b"kept");
        let result = bufread::DeflateDecoder::new(&damaged[..]).read_to_end(&mut out);
        assert!(result.is_err());
        assert_eq!(out, b"kepta", "{spare} bytes to spare");
    }
}
