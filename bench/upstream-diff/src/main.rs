//! Differential: rusty_zlib vs upstream zlib-rs 0.6.9, byte for byte, across levels 0-9, every
//! strategy, raw/zlib/gzip framing, and Sync/Full/Partial/Block flushes at pseudo-random points.
macro_rules! run {
    ($c:ident, $ob:expr, $level:expr, $wbits:expr, $strat:expr, $data:expr, $cuts:expr) => {{
        let cfg = $c::DeflateConfig { level: $level, window_bits: $wbits, strategy: $strat, ..$c::DeflateConfig::default() };
        let mut d = $c::Deflate::new_with_config(cfg);
        let mut out = Vec::new();
        let mut pos = 0;
        for &(cut, fl) in $cuts {
            let end = cut.min($data.len());
            let flush = match fl { 0 => $c::DeflateFlush::NoFlush, 1 => $c::DeflateFlush::SyncFlush,
                2 => $c::DeflateFlush::FullFlush, 3 => $c::DeflateFlush::PartialFlush, _ => $c::DeflateFlush::Block };
            loop {
                let mut buf = vec![0u8; $ob];
                let before_in = d.total_in(); let before_out = d.total_out();
                d.compress(&$data[pos..end], &mut buf, flush).unwrap();
                pos += (d.total_in() - before_in) as usize;
                let w = (d.total_out() - before_out) as usize;
                out.extend_from_slice(&buf[..w]);
                if pos == end && w < buf.len() { break; }
            }
        }
        loop {
            let mut buf = vec![0u8; $ob];
            let before_out = d.total_out();
            let st = d.compress(&$data[pos..], &mut buf, $c::DeflateFlush::Finish).unwrap();
            pos = $data.len();
            out.extend_from_slice(&buf[..(d.total_out() - before_out) as usize]);
            if st == $c::Status::StreamEnd { break; }
        }
        out
    }};
}

fn main() {
    let corpus = std::fs::read(std::env::args().nth(1).unwrap_or("../../silesia-small.tar".into())).unwrap();
    let mut seed = 0x2545F4914F6CDD1Du64;
    let mut rnd = move || { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; seed };
    let (mut cases, mut bytes) = (0u64, 0u64);
    let strats_up = [up::Strategy::Default, up::Strategy::Filtered, up::Strategy::HuffmanOnly, up::Strategy::Rle, up::Strategy::Fixed];
    let strats_rz = [rz::Strategy::Default, rz::Strategy::Filtered, rz::Strategy::HuffmanOnly, rz::Strategy::Rle, rz::Strategy::Fixed];
    for round in 0..40 {
        let len = [100, 4096, 12_800, 65_536, 300_000][round % 5];
        let off = (rnd() as usize) % (corpus.len() - len);
        let data = &corpus[off..off + len];
        let mut cuts = Vec::new();
        let mut c = 0;
        while c < len { c += 1 + (rnd() as usize) % (len / 3 + 1); cuts.push((c, (rnd() % 5) as u8)); }
        for level in 0..=9 {
            for (si, (su, sr)) in strats_up.iter().zip(strats_rz.iter()).enumerate() {
                if si > 0 && level != 6 && level != 1 && level != 9 { continue; }
                for wbits in [-15, 15, 31, -9] {
                  for ob in [1usize << 16, 7] {
                    if ob == 7 && len > 65_536 { continue; }
                    let a = run!(up, ob, level, wbits, *su, data, &cuts);
                    let b = run!(rz, ob, level, wbits, *sr, data, &cuts);
                    assert!(a == b, "DIFF level {level} strategy {si} wbits {wbits} len {len} round {round} outbuf {ob}");
                    cases += 1; bytes += a.len() as u64;
                  }
                }
            }
        }
    }
    println!("identical: {cases} cases, {bytes} compressed bytes compared");
}
