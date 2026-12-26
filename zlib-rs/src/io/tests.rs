use std::io::{self, BufRead, BufReader, Cursor, Read, Write};

use crate::{bufread, read, write, Compression, Crc};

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
        while self.0.front().map_or(false, |c| c.is_empty()) {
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
