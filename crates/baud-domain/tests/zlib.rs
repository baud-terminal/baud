//! The resumable inflate against `[[source: rfc1950-zlib]]` and
//! `[[source: rfc1951-deflate]]`, with `miniz_oxide` as the oracle: it
//! writes the streams, at every level and strategy and with flushes that cut
//! blocks mid-stream, and it inflates them too.
//!
//! **Chunk invariance is the contract.** A stream fed in any number of reads,
//! cut anywhere, ends in exactly the state one read would leave: the same
//! output, the same verdict, the same count of bytes after the trailer. Each
//! check here compares a split feed against the one-read feed, and the
//! one-read feed against the oracle, so a bug both feeds share is caught by
//! the second comparison and a carry lost at a boundary by the first.

use baud_domain::Base64;
use baud_domain::png::{Png, PngError};
use baud_domain::zlib::{Inflate, Inflated, ZlibError};
use baud_domain::{DecodeBudget, ImageAlpha, Pixel};
use miniz_oxide::deflate::core::{
    CompressionStrategy, CompressorOxide, TDEFLFlush, TDEFLStatus, compress_to_output,
    create_comp_flags_from_zip_params,
};
use proptest::prelude::*;
use proptest::sample::Index;
use std::path::{Path, PathBuf};

/// How a stream is written: miniz's level, its strategy, and where its
/// input is cut by a sync flush (each cut ends a block and adds an empty
/// stored one).
#[derive(Clone, Debug)]
struct Shape {
    level: Level,
    strategy: CompressionStrategy,
    flushes: Vec<usize>,
}

/// miniz's level, 0 (stored) to 10.
#[derive(Clone, Copy, Debug)]
struct Level(u8);

/// Bytes fed after the trailer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Excess(usize);

fn compress(data: &[u8], shape: &Shape) -> Vec<u8> {
    let flags =
        create_comp_flags_from_zip_params(i32::from(shape.level.0), 15, shape.strategy as i32);
    let mut c = CompressorOxide::new(flags);
    let mut out = Vec::new();
    let mut from = 0;
    let mut cuts: Vec<usize> = shape.flushes.iter().map(|&f| f.min(data.len())).collect();
    cuts.sort_unstable();
    for to in cuts.into_iter().chain([data.len()]) {
        let to = to.max(from);
        let flush = if to == data.len() {
            TDEFLFlush::Finish
        } else {
            TDEFLFlush::Sync
        };
        let (status, read) = compress_to_output(&mut c, &data[from..to], flush, |b| {
            out.extend_from_slice(b);
            true
        });
        assert_eq!(read, to - from, "miniz took the whole piece");
        assert!(matches!(status, TDEFLStatus::Okay | TDEFLStatus::Done));
        from = to;
        if flush == TDEFLFlush::Finish {
            break;
        }
    }
    out
}

/// Where a feed ended: `finish`'s verdict, the buffer, and the excess.
#[derive(PartialEq, Eq, Debug)]
struct End {
    verdict: Result<(), ZlibError>,
    out: Vec<u8>,
    excess: Excess,
}

/// Feeds `z` in the reads `cuts` makes of it (sorted offsets), into a buffer
/// of `n` bytes, and finishes.
fn feed_cut(z: &[u8], n: usize, cuts: &[usize]) -> End {
    let mut inflate = Inflate::NEW;
    let mut out = vec![0u8; n];
    let mut from = 0;
    for to in cuts.iter().copied().chain([z.len()]) {
        let to = to.clamp(from, z.len());
        if inflate.feed(&z[from..to], &mut out).is_err() {
            break;
        }
        from = to;
    }
    End {
        verdict: inflate.finish(),
        out,
        excess: Excess(inflate.excess()),
    }
}

fn one_read(z: &[u8], n: usize) -> End {
    feed_cut(z, n, &[])
}

fn reads_of(z: &[u8], n: usize, size: usize) -> End {
    let cuts: Vec<usize> = (size..z.len()).step_by(size).collect();
    feed_cut(z, n, &cuts)
}

/// Every split into two reads and every read size, against one read.
fn every_split_and_size(z: &[u8], n: usize, what: &str) -> End {
    let whole = one_read(z, n);
    for k in 0..=z.len() {
        assert_eq!(feed_cut(z, n, &[k]), whole, "{what}: split at {k}");
    }
    for size in 1..=z.len().max(1) {
        assert_eq!(reads_of(z, n, size), whole, "{what}: reads of {size}");
    }
    whole
}

/// Data with both kinds of redundancy deflate finds: short runs, and one
/// stretch repeated from up to `far` bytes back.
fn sample(len: usize, far: usize, seed: u64) -> Vec<u8> {
    let mut s = seed | 1;
    let mut next = move || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    let mut v: Vec<u8> = Vec::with_capacity(len);
    while v.len() < len {
        let r = next();
        match r % 4 {
            0 => v.push(r.to_le_bytes()[1]),
            1 => {
                let run = usize::from(r.to_le_bytes()[2] % 40);
                v.extend(std::iter::repeat_n(r.to_le_bytes()[3], run));
            }
            2 if v.len() > 3 => {
                let back =
                    1 + usize::from(u16::from_le_bytes([r.to_le_bytes()[4], r.to_le_bytes()[5]]))
                        % far.min(v.len());
                let start = v.len() - back;
                for i in 0..usize::from(r.to_le_bytes()[6] % 64) {
                    v.push(v[start + i]);
                }
            }
            _ => v.extend_from_slice(b"the quick brown fox "),
        }
    }
    v.truncate(len);
    v
}

/// A corpus small enough to split everywhere: stored, fixed and dynamic
/// streams, one cut into blocks by sync flushes, empty data, and one byte.
fn corpus() -> Vec<(String, Vec<u8>, Vec<u8>)> {
    let shapes = [
        (0, CompressionStrategy::Default, vec![]),
        (1, CompressionStrategy::Fixed, vec![]),
        (6, CompressionStrategy::Default, vec![]),
        (9, CompressionStrategy::Default, vec![100, 300, 301]),
        (6, CompressionStrategy::HuffmanOnly, vec![]),
        (3, CompressionStrategy::RLE, vec![50]),
    ];
    let mut out = Vec::new();
    for (i, (level, strategy, flushes)) in shapes.into_iter().enumerate() {
        let shape = Shape {
            level: Level(level),
            strategy,
            flushes,
        };
        for (len, seed) in [(0, 1), (1, 2), (700, 3 + u64::try_from(i).expect("small"))] {
            let data = sample(len, 600, seed);
            let z = compress(&data, &shape);
            out.push((format!("{shape:?} len {len}"), data, z));
        }
    }
    out
}

/// The first block's BTYPE: bits 1-2 of the first byte after CMF and FLG.
fn first_block_kind(z: &[u8]) -> u8 {
    (z[2] >> 1) & 3
}

#[test]
fn the_corpus_carries_every_block_kind_a_mid_stream_flush_and_a_far_reference() {
    // A positive control: the splitting tests below are only as wide as
    // what miniz was made to write.
    let kinds: Vec<u8> = corpus()
        .iter()
        .map(|(_, _, z)| first_block_kind(z))
        .collect();
    for k in 0..3 {
        assert!(
            kinds.contains(&k),
            "no stream starts with BTYPE {k}: {kinds:?}"
        );
    }
    let flushed = corpus()
        .into_iter()
        .filter(|(_, _, z)| z.windows(4).any(|w| w == [0, 0, 0xff, 0xff]))
        .count();
    assert!(flushed > 0, "no sync flush's empty stored block");
    // 20,000 random bytes then the same again: only a 20,000-byte
    // back-reference makes it smaller than its first half plus a little.
    let half = sample(20_000, 1, 7)
        .iter()
        .map(|b| b.wrapping_mul(31))
        .collect::<Vec<u8>>();
    let data = [half.clone(), half].concat();
    let shape = Shape {
        level: Level(9),
        strategy: CompressionStrategy::Default,
        flushes: vec![],
    };
    let z = compress(&data, &shape);
    let alone = compress(&data[..20_000], &shape);
    assert!(
        z.len() < alone.len() + 1000,
        "{} against {}",
        z.len(),
        alone.len()
    );
    assert_eq!(one_read(&z, data.len()).out, data);
}

#[test]
fn a_stream_cut_anywhere_inflates_as_one_read_and_as_the_oracle() {
    for (what, data, z) in corpus() {
        let end = every_split_and_size(&z, data.len(), &what);
        assert_eq!(end.verdict, Ok(()), "{what}");
        assert_eq!(end.out, data, "{what}");
        assert_eq!(end.excess, Excess(0), "{what}");
        let oracle = miniz_oxide::inflate::decompress_to_vec_zlib(&z).expect("the oracle reads it");
        assert_eq!(end.out, oracle, "{what}");
    }
}

#[test]
fn a_buffer_one_short_or_one_long_is_refused_wherever_the_reads_fall() {
    // The bomb bound: the stream fills exactly the length the caller
    // declared or is refused, long at the step that would overrun and short
    // at the final block.
    for (what, data, z) in corpus() {
        let long = every_split_and_size(&z, data.len() + 1, &what);
        assert_eq!(long.verdict, Err(ZlibError::Short), "{what}");
        if let Some(n) = data.len().checked_sub(1) {
            let short = every_split_and_size(&z, n, &what);
            assert_eq!(short.verdict, Err(ZlibError::Overrun), "{what}");
        }
    }
}

#[test]
fn bytes_after_the_trailer_are_counted_not_inflated() {
    for (what, data, z) in corpus().into_iter().take(6) {
        let mut tail = z.clone();
        tail.extend_from_slice(b"after");
        let end = every_split_and_size(&tail, data.len(), &what);
        assert_eq!(end.verdict, Ok(()), "{what}");
        assert_eq!(end.out, data, "{what}");
        assert_eq!(end.excess, Excess(5), "{what}");
        // And a feed after the end counts all it is given.
        let mut inflate = Inflate::NEW;
        let mut out = vec![0u8; data.len()];
        assert_eq!(inflate.feed(&z, &mut out), Ok(Inflated::Done));
        assert_eq!(inflate.feed(b"xyz", &mut out), Ok(Inflated::Done));
        assert_eq!(inflate.excess(), 3);
    }
}

#[test]
fn every_prefix_is_truncated_never_accepted() {
    for (what, data, z) in corpus() {
        for k in 0..z.len() {
            let end = one_read(&z[..k], data.len());
            assert_eq!(end.verdict, Err(ZlibError::Truncated), "{what}: {k} bytes");
        }
    }
}

/// `z` with CMF and FLG replaced, FCHECK recomputed so only the named field
/// is wrong.
fn with_header(z: &[u8], cmf: u8, flg_high: u8) -> Vec<u8> {
    let mut v = z.to_vec();
    let check = 31 - (u16::from(cmf) * 256 + u16::from(flg_high)) % 31;
    v[0] = cmf;
    v[1] = flg_high | u8::try_from(check % 31).expect("below 31");
    v
}

#[test]
fn the_header_rfc_1950_requires_a_check_of_is_checked() {
    // 2.3: "A compliant decompressor must check CMF, FLG, and ADLER32".
    let data = sample(300, 100, 9);
    let z = compress(
        &data,
        &Shape {
            level: Level(6),
            strategy: CompressionStrategy::Default,
            flushes: vec![],
        },
    );
    let n = data.len();
    // The control: miniz's own header, rebuilt, still reads.
    assert_eq!(
        one_read(&with_header(&z, z[0], z[1] & 0xe0), n).verdict,
        Ok(())
    );
    // Every window size 2.2 allows, CINFO 0 to 7, reads.
    for cinfo in 0..=7u8 {
        assert_eq!(
            one_read(&with_header(&z, (cinfo << 4) | 8, 0x80), n).verdict,
            Ok(()),
            "CINFO {cinfo}"
        );
    }
    // "Values of CINFO above 7 are not allowed in this version" (2.2).
    for cinfo in 8..=15u8 {
        let bad = with_header(&z, (cinfo << 4) | 8, 0x80);
        assert_eq!(
            every_split_and_size(&bad[..8], n, "CINFO").verdict,
            Err(ZlibError::Header),
            "CINFO {cinfo}"
        );
    }
    // CM other than 8, FDICT set, and FCHECK off by one.
    assert_eq!(
        one_read(&with_header(&z, 0x77, 0x80), n).verdict,
        Err(ZlibError::Header)
    );
    assert_eq!(
        one_read(&with_header(&z, 0x78, 0xa0), n).verdict,
        Err(ZlibError::Header)
    );
    let mut fcheck = with_header(&z, 0x78, 0x80);
    fcheck[1] ^= 1;
    assert_eq!(one_read(&fcheck, n).verdict, Err(ZlibError::Header));
    // The trailer: one flipped bit of the Adler-32, at every split.
    let mut adler = z.clone();
    *adler.last_mut().expect("a trailer") ^= 1;
    assert_eq!(
        every_split_and_size(&adler, n, "adler").verdict,
        Err(ZlibError::Adler)
    );
}

#[test]
fn a_reference_before_the_start_and_a_bad_stored_length_are_refused() {
    // Hand-written fixed blocks (3.2.6): BFINAL 1, BTYPE 01, then length
    // code 257 (3 bytes, seven bits 0000001) and distance code 0 (one byte
    // back, five bits 00000) with nothing written yet.
    let fixed = [0x78, 0x01, 0x03, 0x02, 0x00];
    assert_eq!(
        every_split_and_size(&fixed, 3, "distance").verdict,
        Err(ZlibError::Distance)
    );
    // A stored block whose NLEN is not LEN's complement.
    let stored = [0x78, 0x01, 0x01, 0x01, 0x00, 0xfe, 0xfe, 0x41];
    assert_eq!(
        every_split_and_size(&stored, 1, "nlen").verdict,
        Err(ZlibError::Block)
    );
    // BTYPE 11 is reserved.
    let reserved = [0x78, 0x01, 0x07];
    assert_eq!(
        every_split_and_size(&reserved, 1, "btype").verdict,
        Err(ZlibError::Block)
    );
}

/// The order 3.2.7 sends the code length code's lengths in.
const CLEN_ORDER: [usize; 19] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

/// A complete code length code: four bits for each length 0-15, none for
/// the repeats 16-18.
const EVERY_LENGTH: [u8; 19] = [4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 0, 0, 0];

/// A symbol of a block's body: literal/length or distance.
#[derive(Clone, Copy)]
enum Sym {
    Lit(usize),
    Dist(usize),
}

/// `n` bits of `v`, least significant first, as 3.1.1 packs a data element.
fn element(v: usize, n: usize) -> impl Iterator<Item = bool> {
    (0..n).map(move |i| (v >> i) & 1 == 1)
}

/// The code 3.2.2's algorithm assigns each symbol from its length, as bits
/// most significant first, as 3.1.1 packs a Huffman code; empty for a
/// length of zero.
fn canonical(lengths: &[u8]) -> Vec<Vec<bool>> {
    let mut count = [0usize; 16];
    for &l in lengths {
        count[usize::from(l)] += 1;
    }
    count[0] = 0;
    let mut next = [0usize; 16];
    let mut code = 0;
    for (n, below) in next.iter_mut().skip(1).zip(count) {
        code = (code + below) << 1;
        *n = code;
    }
    lengths
        .iter()
        .map(|&l| {
            let len = usize::from(l);
            let c = next[len];
            next[len] += 1;
            (0..len).rev().map(|i| (c >> i) & 1 == 1).collect()
        })
        .collect()
}

/// Lengths for `n` symbols, zero but for those `set` names.
fn code_lengths(n: usize, set: &[(usize, u8)]) -> Vec<u8> {
    let mut lengths = vec![0; n];
    for &(symbol, len) in set {
        lengths[symbol] = len;
    }
    lengths
}

/// Adler-32 (RFC 1950 section 8), a byte at a time.
fn adler32(data: &[u8]) -> u32 {
    let (a, b) = data.iter().fold((1u32, 0u32), |(a, b), &x| {
        let a = (a + u32::from(x)) % 65_521;
        (a, (b + a) % 65_521)
    });
    (b << 16) | a
}

/// A zlib stream of one final dynamic block (3.2.7): `clen` the code length
/// code's lengths by symbol, `lit` and `dist` the literal/length and
/// distance codes' lengths, each sent as its own code length symbol, then
/// `body` and the Adler-32 of `data`, what the block inflates to.
fn dynamic(clen: &[u8; 19], lit: &[u8], dist: &[u8], body: &[Sym], data: &[u8]) -> Vec<u8> {
    let mut bits: Vec<bool> = Vec::new();
    // BFINAL 1, BTYPE 10.
    bits.extend(element(0b101, 3));
    bits.extend(element(lit.len() - 257, 5));
    bits.extend(element(dist.len() - 1, 5));
    bits.extend(element(CLEN_ORDER.len() - 4, 4));
    for s in CLEN_ORDER {
        bits.extend(element(usize::from(clen[s]), 3));
    }
    let clen_codes = canonical(clen);
    for &l in lit.iter().chain(dist) {
        bits.extend(&clen_codes[usize::from(l)]);
    }
    let lit_codes = canonical(lit);
    let dist_codes = canonical(dist);
    for sym in body {
        bits.extend(match *sym {
            Sym::Lit(s) => &lit_codes[s],
            Sym::Dist(s) => &dist_codes[s],
        });
    }
    let mut z = vec![0x78, 0x01];
    z.extend(bits.chunks(8).map(|byte| {
        byte.iter()
            .rev()
            .fold(0u8, |b, &bit| (b << 1) | u8::from(bit))
    }));
    z.extend(adler32(data).to_be_bytes());
    z
}

/// 3.2.1 defines a prefix code as a binary tree "in which the two edges
/// descending from each non-leaf node are labeled 0 and 1 and in which the
/// leaf nodes correspond one-for-one with (are labeled with) the symbols of
/// the alphabet", and 3.2.7 names the one set with a code to spare: "If only
/// one distance code is used, it is encoded using one bit, not zero bits; in
/// this case there is a single code length of one, with one unused code."
/// A literal/length, distance or code length code of more than one code
/// that leaves a code unused is refused as a damaged block is, wherever the
/// reads fall. Each stream is otherwise whole: its body spells `data` in
/// the codes its lengths make, and its trailer is `data`'s Adler-32.
#[test]
fn an_incomplete_code_of_more_than_one_code_is_refused() {
    // 'A' and end-of-block, two codes of two bits.
    let lit = dynamic(
        &EVERY_LENGTH,
        &code_lengths(257, &[(65, 2), (256, 2)]),
        &[1],
        &[Sym::Lit(65), Sym::Lit(256)],
        b"A",
    );
    // "AAAA": 'A', then length 3 at distance 1 in the first of two
    // distance codes of two bits.
    let dist = dynamic(
        &EVERY_LENGTH,
        &code_lengths(258, &[(65, 1), (256, 2), (257, 2)]),
        &[2, 2],
        &[Sym::Lit(65), Sym::Lit(257), Sym::Dist(0), Sym::Lit(256)],
        b"AAAA",
    );
    // Lengths 0, 1 and 2, three codes of two bits.
    let three = code_lengths(19, &[(0, 2), (1, 2), (2, 2)]);
    let clen: [u8; 19] = three.try_into().expect("19 lengths");
    let code_length = dynamic(
        &clen,
        &code_lengths(257, &[(65, 1), (256, 1)]),
        &[0],
        &[Sym::Lit(65), Sym::Lit(256)],
        b"A",
    );
    for (what, z, n) in [
        ("literal/length", lit, 1),
        ("distance", dist, 4),
        ("code length", code_length, 1),
    ] {
        assert_eq!(
            every_split_and_size(&z, n, what).verdict,
            Err(ZlibError::Block),
            "{what}"
        );
    }
}

/// Three codes of one bit are more leaves than 3.2.1's tree has edges
/// below its root: the set is refused as a damaged block is.
#[test]
fn an_over_subscribed_code_is_refused() {
    let z = dynamic(
        &EVERY_LENGTH,
        &code_lengths(257, &[(65, 1), (66, 1), (256, 1)]),
        &[0],
        &[Sym::Lit(256)],
        b"",
    );
    assert_eq!(
        every_split_and_size(&z, 0, "over-subscribed").verdict,
        Err(ZlibError::Block)
    );
}

/// 3.2.7: "If only one distance code is used, it is encoded using one bit,
/// not zero bits; in this case there is a single code length of one, with
/// one unused code. One distance code of zero bits means that there are no
/// distance codes used at all (the data is all literals)." Both inflate,
/// wherever the reads fall.
#[test]
fn a_single_one_bit_distance_code_and_none_at_all_are_accepted() {
    let four = b"AAAA";
    let one_bit = dynamic(
        &EVERY_LENGTH,
        &code_lengths(258, &[(65, 1), (256, 2), (257, 2)]),
        &[1],
        &[Sym::Lit(65), Sym::Lit(257), Sym::Dist(0), Sym::Lit(256)],
        four,
    );
    let end = every_split_and_size(&one_bit, 4, "one bit");
    assert_eq!(end.verdict, Ok(()));
    assert_eq!(end.out, four);
    let none = dynamic(
        &EVERY_LENGTH,
        &code_lengths(257, &[(65, 1), (256, 1)]),
        &[0],
        &[Sym::Lit(65), Sym::Lit(256)],
        b"A",
    );
    let end = every_split_and_size(&none, 1, "no distance codes");
    assert_eq!(end.verdict, Ok(()));
    assert_eq!(end.out, b"A");
}

/// Every PNG under the repository's own directories, sorted: the font
/// fixtures, the cursor captures and the sources' images (144 tracked).
fn repo_pngs() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut v = Vec::new();
    walk(&root, &mut v, &|p| {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        !matches!(name, "target" | ".git" | ".claude" | ".devenv" | ".direnv")
    });
    v.sort();
    v
}

/// Every `.png` file under `dir` whose directories `enter` allows.
fn walk(dir: &Path, out: &mut Vec<PathBuf>, enter: &dyn Fn(&Path) -> bool) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let Ok(t) = e.file_type() else { continue };
        let p = e.path();
        if t.is_dir() && enter(&p) {
            walk(&p, out, enter);
        } else if t.is_file() && p.extension().is_some_and(|x| x == "png") {
            out.push(p);
        }
    }
}

/// A stream short enough, inflating to little enough, is split everywhere
/// and read at every size; any other at five points and two read sizes,
/// which keeps the debug-built suite to seconds. The ignored system test
/// carries the rest, and the generated properties the long steps: a
/// quarter of their streams inflate past 32 KiB with references from up to
/// 32,768 bytes back, cut and damaged anywhere along them.
fn cut_every_way_it_can(z: &[u8], n: usize, what: &str) -> End {
    if z.len() <= 2048 && n <= 65_536 {
        return every_split_and_size(z, n, what);
    }
    let whole = one_read(z, n);
    let len = z.len();
    for k in [1, 7, len / 3, len / 2, len - 1] {
        assert_eq!(feed_cut(z, n, &[k]), whole, "{what}: split {k}");
    }
    let smallest = if len <= 65_536 { 1 } else { 7 };
    for size in [smallest, 4093] {
        assert_eq!(reads_of(z, n, size), whole, "{what}: reads {size}");
    }
    whole
}

/// A PNG's `IDAT` data, concatenated: its zlib stream.
fn idat_stream(png: &[u8]) -> Vec<u8> {
    let mut at = 8;
    let mut z = Vec::new();
    while let Some(head) = png.get(at..at + 8) {
        let len = usize::try_from(u32::from_be_bytes(head[..4].try_into().expect("four")))
            .expect("a length");
        if &head[4..] == b"IDAT" {
            z.extend_from_slice(&png[at + 8..at + 8 + len]);
        }
        at += 12 + len;
    }
    z
}

#[test]
fn the_repo_pngs_cut_anywhere_decode_as_one_read_and_the_oracle() {
    let files = repo_pngs();
    assert!(files.len() >= 144, "found {}", files.len());
    for p in files {
        let bytes = std::fs::read(&p).expect("readable");
        agrees(&bytes, &p.display().to_string()).expect("the oracle reads every one");
    }
}

/// `Png` against the `png` crate on one file, and its zlib stream cut every
/// way it can be against one read: `None` where both refuse it, a panic
/// where only one does or they differ.
fn agrees(bytes: &[u8], what: &str) -> Option<()> {
    let theirs = oracle(bytes);
    let mine = Png::parse(bytes).and_then(|png| {
        let (r, a) = (png.raw_len().unwrap_or(0), png.rgba_len().unwrap_or(0));
        let (mut raw, mut rgba) = (vec![0u8; r], vec![0u8; a]);
        png.decode(&mut raw, &mut rgba)?;
        Ok((r, rgba))
    });
    match (mine, theirs) {
        (Ok((r, rgba)), Some(t)) => {
            assert_eq!(rgba, t, "{what}");
            let end = cut_every_way_it_can(&idat_stream(bytes), r, what);
            assert_eq!(end.verdict, Ok(()), "{what}");
            Some(())
        }
        (Err(_), None) => None,
        (Err(e), Some(_)) => panic!("refused, the oracle reads it: {what} {e:?}"),
        (Ok(_), None) => panic!("read, the oracle refuses it: {what}"),
    }
}

/// Every PNG under the system's own directories, sorted, every `step`-th.
fn system_pngs(step: usize) -> Vec<PathBuf> {
    let mut v = Vec::new();
    for root in ["/System/Library", "/Applications"] {
        walk(Path::new(root), &mut v, &|_| true);
    }
    v.sort();
    v.into_iter().step_by(step.max(1)).collect()
}

/// The PNGs embedded in the fonts under the system's font directories, cut
/// out by signature and walked to `IEND`: `sbix` and `CBDT` strikes are
/// PNG files stored whole. Sorted by font, every `step`-th.
fn font_pngs(step: usize) -> Vec<(String, Vec<u8>)> {
    let mut fonts = Vec::new();
    for root in ["/System/Library/Fonts", "/Library/Fonts"] {
        walk_fonts(Path::new(root), &mut fonts);
    }
    fonts.sort();
    let mut out = Vec::new();
    for f in fonts {
        let Ok(data) = std::fs::read(&f) else {
            continue;
        };
        let mut from = 0;
        while let Some(i) = data[from..].windows(8).position(|w| w == SIGNATURE) {
            let start = from + i;
            from = start + 8;
            if let Some(end) = png_end(&data, start) {
                out.push((
                    format!("{}@{start}", f.display()),
                    data[start..end].to_vec(),
                ));
                from = end;
            }
        }
    }
    out.into_iter().step_by(step.max(1)).collect()
}

const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n'];

fn walk_fonts(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk_fonts(&p, out);
        } else if p
            .extension()
            .and_then(|x| x.to_str())
            .is_some_and(|x| matches!(x.to_ascii_lowercase().as_str(), "ttf" | "ttc" | "otf"))
        {
            out.push(p);
        }
    }
}

/// Where the PNG starting at `start` ends: past its `IEND` chunk.
fn png_end(data: &[u8], start: usize) -> Option<usize> {
    let mut at = start + 8;
    loop {
        let head = data.get(at..at + 8)?;
        let len = usize::try_from(u32::from_be_bytes(head[..4].try_into().ok()?)).ok()?;
        let next = at.checked_add(12)?.checked_add(len)?;
        if next > data.len() {
            return None;
        }
        if &head[4..] == b"IEND" {
            return Some(next);
        }
        at = next;
    }
}

/// The system's PNG files and the PNGs inside its fonts, every `PNG_STEP`-th
/// of each (default 10), through [`agrees`]. Machine-specific, so ignored.
#[test]
#[ignore = "reads /System/Library, /Library/Fonts and /Applications"]
fn the_system_pngs_cut_anywhere_decode_as_one_read_and_the_oracle() {
    let step = std::env::var("PNG_STEP")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(10);
    let (mut files, mut agreed) = (0, 0);
    for p in system_pngs(step) {
        let Ok(bytes) = std::fs::read(&p) else {
            continue;
        };
        files += 1;
        agreed += usize::from(agrees(&bytes, &p.display().to_string()).is_some());
    }
    eprintln!(
        "{files} files: {agreed} agree, {} refused by both",
        files - agreed
    );
    let (mut strikes, mut read) = (0, 0);
    for (what, bytes) in font_pngs(step) {
        strikes += 1;
        read += usize::from(agrees(&bytes, &what).is_some());
    }
    eprintln!(
        "{strikes} font PNGs: {read} agree, {} refused by both",
        strikes - read
    );
    assert!(agreed > 0 && read > 0);
}

/// RGBA from the `png` crate, expanded and stripped to 8 bits as `Png`
/// decodes, or `None` where it refuses the file.
fn oracle(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = dec.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let px = &buf[..info.buffer_size()];
    Some(match info.color_type {
        png::ColorType::Grayscale => px.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::GrayscaleAlpha => px
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|c| [c[0], c[0], c[0], c[1]])
            .collect(),
        png::ColorType::Rgb => px
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|c| [c[0], c[1], c[2], 255])
            .collect(),
        png::ColorType::Rgba => px.to_vec(),
        png::ColorType::Indexed => return None,
    })
}

/// Where generated reads cut a stream of `len` bytes, sorted.
fn cut_at(cuts: &[Index], len: usize) -> Vec<usize> {
    let mut v: Vec<usize> = cuts.iter().map(|c| c.index(len + 1)).collect();
    v.sort_unstable();
    v
}

/// A generated stream's data, shape and cuts. A quarter of the data runs
/// past 32 KiB, referring back as far as deflate's window reaches, so
/// distance codes 26-29 and their 12-13 extra bits are written, and a
/// length with its distance makes a step past 33 bits; flushes and cuts
/// fall anywhere in the data and the stream, not only near their start.
fn streams() -> impl Strategy<Value = (Vec<u8>, Shape, Vec<Index>)> {
    let strategy = prop_oneof![
        Just(CompressionStrategy::Default),
        Just(CompressionStrategy::Fixed),
        Just(CompressionStrategy::HuffmanOnly),
        Just(CompressionStrategy::RLE),
        Just(CompressionStrategy::Filtered),
    ];
    let size = prop_oneof![
        3 => (0usize..3000, 1usize..4000),
        1 => (32_768usize..72_000, 24_577usize..=32_768),
    ];
    (
        size,
        any::<u64>(),
        0u8..=10,
        strategy,
        prop::collection::vec(any::<Index>(), 0..4),
        prop::collection::vec(any::<Index>(), 0..12),
    )
        .prop_map(|((len, far), seed, level, strategy, flushes, cuts)| {
            let data = sample(len, far, seed);
            let flushes = cut_at(&flushes, len);
            (
                data,
                Shape {
                    level: Level(level),
                    strategy,
                    flushes,
                },
                cuts,
            )
        })
}

proptest! {
    /// Generated streams, cut at generated points, against one read and
    /// against the data they were made from.
    #[test]
    fn a_generated_stream_cut_anywhere_inflates_as_one_read((data, shape, cuts) in streams()) {
        let z = compress(&data, &shape);
        let whole = one_read(&z, data.len());
        prop_assert_eq!(&whole.verdict, &Ok(()));
        prop_assert_eq!(&whole.out, &data);
        prop_assert_eq!(feed_cut(&z, data.len(), &cut_at(&cuts, z.len())), whole);
    }

    /// The hostile half: a valid stream with bytes overwritten, cut short or
    /// run on, which mostly reaches inflate's refusals rather than its happy
    /// path. Whatever the verdict, it is the same wherever the reads fall,
    /// and nothing panics; a stream it accepts, the oracle reads the same.
    #[test]
    fn a_damaged_stream_gets_one_verdict_wherever_the_reads_fall(
        (data, shape, cuts) in streams(),
        hits in prop::collection::vec((any::<Index>(), any::<u8>()), 0..4),
        cut in prop::option::of(any::<Index>()),
        slack in 0usize..3,
    ) {
        let mut z = compress(&data, &shape);
        for (at, b) in hits {
            let len = z.len();
            if let Some(slot) = z.get_mut(at.index(len.max(1))) {
                *slot ^= b;
            }
        }
        if let Some(c) = cut {
            z.truncate(c.index(z.len() + 1));
        }
        let n = (data.len() + slack).saturating_sub(1);
        let whole = one_read(&z, n);
        prop_assert_eq!(feed_cut(&z, n, &cut_at(&cuts, z.len())), one_read(&z, n));
        if whole.verdict.is_ok() {
            let theirs = miniz_oxide::inflate::decompress_to_vec_zlib(&z);
            prop_assert_eq!(theirs.ok(), Some(whole.out));
        }
    }
}

/// CRC-32 (ISO 3309, PNG's), bit by bit: what a hand-built chunk carries.
fn crc32(bytes: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in bytes {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = if c & 1 == 1 {
                (c >> 1) ^ 0xEDB8_8320
            } else {
                c >> 1
            };
        }
    }
    !c
}

/// A PNG built by hand: a 3x5 image of colour type `color` at `depth`
/// bits and interlace method `interlace`, a `PLTE` of `plte` if any, and
/// `stream` cut into `IDAT` chunks of 50 bytes, every CRC right.
fn png_around((color, depth, interlace): (u8, u8, u8), plte: &[u8], stream: &[u8]) -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8; 4], data: &[u8]| {
        out.extend_from_slice(&u32::try_from(data.len()).unwrap().to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&body).to_be_bytes());
    };
    let mut ihdr = 3u32.to_be_bytes().to_vec();
    ihdr.extend_from_slice(&5u32.to_be_bytes());
    ihdr.extend_from_slice(&[depth, color, 0, 0, interlace]);
    chunk(b"IHDR", &ihdr);
    if !plte.is_empty() {
        chunk(b"PLTE", plte);
    }
    for part in stream.chunks(50) {
        chunk(b"IDAT", part);
    }
    chunk(b"IEND", &[]);
    out
}

/// PNGs whose header parses and whose data the decode refuses, one for
/// each way it can, with the refusal: a reserved block type, the Adler-32,
/// the stream ending inside the `IDAT` run, a filter type past 4, and a
/// palette index past `PLTE` at 8 bits, at 2 and in an Adam7 pass.
fn broken_pngs() -> Vec<(&'static str, Vec<u8>, PngError)> {
    let z = |raw: &[u8]| miniz_oxide::deflate::compress_to_vec_zlib(raw, 6);
    let rgba = (6, 8, 0);
    let rows: Vec<u8> = (0..5u8)
        .flat_map(|r| [vec![0u8], vec![r.wrapping_mul(37); 3 * 4]].concat())
        .collect();
    let mut adler = z(&rows);
    *adler.last_mut().unwrap() ^= 1;
    let whole = z(&rows);
    let short = whole[..whole.len() / 2].to_vec();
    let mut filter = rows.clone();
    filter[3 * 13] = 5;
    let plte = [255, 0, 0, 0, 0, 255];
    let mut i8: Vec<u8> = (0..5).flat_map(|_| [0u8, 1, 0, 1]).collect();
    i8[4 * 4 + 2] = 2;
    // Two bits a pixel, a row's three in one byte's top six bits.
    let mut i2: Vec<u8> = (0..5).flat_map(|_| [0u8, 0x54]).collect();
    i2[2 * 2 + 1] = 0x5C;
    // Adam7 at 3x5 and 8 bits, every reduced image's scanlines in turn,
    // index 0 throughout but the last pixel of the last pass, index 2.
    let reduced = [
        (0, 8, 0, 8),
        (4, 8, 0, 8),
        (0, 4, 4, 8),
        (2, 4, 0, 4),
        (0, 2, 2, 4),
        (1, 2, 0, 2),
        (0, 1, 1, 2),
    ];
    let mut adam: Vec<u8> = Vec::new();
    for (x0, dx, y0, dy) in reduced {
        let (w, h) = ((3usize + dx - 1 - x0) / dx, (5usize + dy - 1 - y0) / dy);
        if w == 0 || h == 0 {
            continue;
        }
        for _ in 0..h {
            adam.push(0);
            adam.extend(std::iter::repeat_n(0u8, w));
        }
    }
    *adam.last_mut().unwrap() = 2;
    vec![
        (
            "a reserved block type",
            png_around(rgba, &[], &[0x78, 0x01, 0x07, 0, 0, 0, 0]),
            PngError::Deflate,
        ),
        (
            "the Adler-32",
            png_around(rgba, &[], &adler),
            PngError::Adler,
        ),
        (
            "the stream ending inside the IDAT run",
            png_around(rgba, &[], &short),
            PngError::Deflate,
        ),
        (
            "a filter type past 4",
            png_around(rgba, &[], &z(&filter)),
            PngError::Deflate,
        ),
        (
            "an index past PLTE at 8 bits",
            png_around((3, 8, 0), &plte, &z(&i8)),
            PngError::Palette,
        ),
        (
            "an index past PLTE at 2 bits",
            png_around((3, 2, 0), &plte, &z(&i2)),
            PngError::Palette,
        ),
        (
            "an index past PLTE in an Adam7 pass",
            png_around((3, 8, 1), &plte, &z(&adam)),
            PngError::Palette,
        ),
    ]
}

/// The one-shot decode of `bytes` against reconstructing then writing:
/// the same refusal, or the same pixels. Whether it was refused.
fn reconstructs_as_it_decodes(what: &str, png: &Png<'_>) -> bool {
    let (r, a) = (png.raw_len().unwrap_or(0), png.rgba_len().unwrap_or(0));
    let (mut raw, mut once) = (vec![0u8; r], vec![0u8; a]);
    let whole = png.decode(&mut raw, &mut once);
    let (mut raw, mut px) = (vec![0u8; r], vec![Pixel::CLEAR; a / 4]);
    let first = png.reconstruct(&mut raw);
    assert_eq!(first, whole.map(|_| ()), "{what}");
    if first.is_err() {
        return true;
    }
    let mut alpha = ImageAlpha::OpaqueOrClear;
    assert_eq!(png.write_pixels(&raw, &mut px, &mut alpha), whole, "{what}");
    assert!((px, alpha) == words(&once), "{what}: the pixels differ");
    false
}

/// The pixels `rgba`'s bytes make, as [`Pixel::from_memory_rgba`] reads
/// them, and their alpha mark: what the pixel writers are held to.
fn words(rgba: &[u8]) -> (Vec<Pixel>, ImageAlpha) {
    let mut px = vec![Pixel::CLEAR; rgba.len() / 4];
    Pixel::bytes_mut(&mut px).copy_from_slice(rgba);
    let px: Vec<Pixel> = px.into_iter().map(Pixel::from_memory_rgba).collect();
    let alpha = px.iter().fold(ImageAlpha::OpaqueOrClear, |a, &p| a.with(p));
    (px, alpha)
}

/// **Reconstructing first and writing the pixels after is the one-shot
/// decode**, on every PNG in the repository and every Adam7 fixture, and on
/// a PNG broken each way the decode can refuse one whose header parsed: the
/// reconstruct refuses what the decode refuses, the write after a
/// reconstruct that passed refuses nothing, and the pixels are the same.
/// A kitty file medium decodes this way, so that nothing is deleted for an
/// image that will not decode.
#[test]
fn reconstructing_then_writing_is_the_one_shot_decode() {
    let files = repo_pngs();
    assert!(files.len() >= 144, "found {}", files.len());
    for p in files {
        let bytes = std::fs::read(&p).expect("readable");
        let what = p.display().to_string();
        if let Ok(png) = Png::parse(&bytes) {
            assert!(!reconstructs_as_it_decodes(&what, &png), "{what}: refused");
        }
    }
    for (what, bytes, why) in broken_pngs() {
        let png = Png::parse(&bytes).unwrap_or_else(|e| panic!("{what}: {e:?}"));
        let mut raw = vec![0u8; png.raw_len().unwrap()];
        assert_eq!(png.reconstruct(&mut raw), Err(why), "{what}");
        assert!(reconstructs_as_it_decodes(what, &png), "{what}");
    }
}

/// **A stepped decode makes what the one-shot decode makes**, on every PNG
/// in the repository and every Adam7 fixture, at steps of one byte (for
/// the small ones), of 61 and of 4096 bytes and of everything; and refuses
/// what it refuses. The core's deferred `f=100` decode is this.
#[test]
fn a_stepped_decode_is_the_one_shot_decode_at_every_step_size() {
    let files = repo_pngs();
    assert!(files.len() >= 144, "found {}", files.len());
    for p in files {
        let bytes = std::fs::read(&p).expect("readable");
        let what = p.display().to_string();
        let Ok(png) = Png::parse(&bytes) else {
            continue;
        };
        let (r, a) = (png.raw_len().unwrap_or(0), png.rgba_len().unwrap_or(0));
        let (mut raw, mut once) = (vec![0u8; r], vec![0u8; a]);
        let whole = png.decode(&mut raw, &mut once).map(|_| ());
        let budgets: &[usize] = if r <= 4096 {
            &[1, 61, 4096, usize::MAX]
        } else {
            &[61, 4096, 1 << 20, usize::MAX]
        };
        for &budget in budgets {
            let (mut raw, mut px) = (vec![0u8; r], vec![Pixel::CLEAR; a / 4]);
            let mut alpha = ImageAlpha::OpaqueOrClear;
            let again = Png::reparse(&bytes).expect("reparsed");
            let stepped = png.steps().and_then(|mut st| {
                loop {
                    match again.step(
                        &mut st,
                        &mut raw,
                        &mut px,
                        DecodeBudget::of(budget),
                        &mut alpha,
                    )? {
                        baud_domain::png::PngProgress::Done => break Ok(()),
                        baud_domain::png::PngProgress::More => continue,
                    }
                }
            });
            assert_eq!(stepped, whole, "{what} at {budget}");
            if whole.is_ok() {
                assert!(
                    (px, alpha) == words(&once),
                    "{what} at {budget}: the pixels differ"
                );
            }
        }
    }
}

/// The bytes of a recording under `tests/recordings`.
fn recording(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tools/tests/recordings")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// Where `needle` first starts in `hay`.
fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Each kitty graphics command of a recording that carries a payload: its
/// keys, and the payload decoded by baud's own [`Base64`] -- the terminal's
/// reading of the recording's untouched bytes.
fn kitty_payloads(name: &str) -> Vec<(String, Vec<u8>)> {
    let raw = recording(name);
    let mut v = Vec::new();
    let mut at = 0;
    while let Some(start) = find(&raw[at..], b"\x1b_G") {
        let body = at + start + 3;
        let end = body + find(&raw[body..], b"\x1b\\").expect("a string terminator");
        at = end + 2;
        let cmd = &raw[body..end];
        let Some(semi) = cmd.iter().position(|&b| b == b';') else {
            continue;
        };
        let keys = String::from_utf8(cmd[..semi].to_vec()).expect("ASCII keys");
        let text = &cmd[semi + 1..];
        let mut out = vec![0u8; text.len()];
        let mut b64 = Base64::NEW;
        let fed = b64.feed(text, &mut out).expect("base64");
        assert_eq!(fed.read, text.len(), "{keys}");
        out.truncate(fed.wrote);
        out.extend_from_slice(b64.finish().expect("a whole payload").as_slice());
        v.push((keys, out));
    }
    v
}

/// A key's value in a command's keys.
fn key(keys: &str, k: &str) -> Option<usize> {
    keys.split(',')
        .find_map(|kv| kv.strip_prefix(k)?.strip_prefix('='))
        .map(|v| v.parse().expect("a number"))
}

/// The `o=z` transmissions of icat's logo, each its own zlib stream, and
/// the bytes each inflates to: `s` by `v` pixels of `f` (3 bytes at 24, 4
/// at 32, the default).
fn icat_streams() -> Vec<(String, Vec<u8>, usize)> {
    kitty_payloads("kitty/icat-logo-dark-140.raw")
        .into_iter()
        .enumerate()
        .filter(|(_, (keys, _))| keys.split(',').any(|kv| kv == "o=z"))
        .map(|(i, (keys, z))| {
            let px = if key(&keys, "f") == Some(24) { 3 } else { 4 };
            let n = key(&keys, "s").expect("s") * key(&keys, "v").expect("v") * px;
            (format!("icat#{i}"), z, n)
        })
        .collect()
}

/// grad's PNG (`f=100`): its `IDAT` stream and the scanline bytes it
/// inflates to.
fn grad_stream() -> (Vec<u8>, usize) {
    let payloads = kitty_payloads("kitty/grad-80x24-placeholder.raw");
    let (_, png) = payloads
        .iter()
        .find(|(keys, _)| key(keys, "f") == Some(100))
        .expect("a PNG");
    let n = Png::parse(png).expect("a PNG").raw_len().expect("a length");
    (idat_stream(png), n)
}

/// The read sizes the recordings are fed in: around a byte, around eight,
/// around sixteen, and 1536, the graphics path's own read.
const RECORDED_READS: [usize; 11] = [1, 2, 3, 7, 8, 9, 15, 16, 17, 64, 1536];

/// Every icat stream at every read size in [`RECORDED_READS`] against one
/// read and the oracle, and every single cut on every eighth stream, the
/// root first. The positive control counts the transmissions and the bytes
/// they inflate to.
#[test]
fn the_icat_streams_cut_anywhere_inflate_as_one_read_and_the_oracle() {
    let streams = icat_streams();
    assert_eq!(streams.len(), 320);
    assert_eq!(streams.iter().map(|s| s.2).sum::<usize>(), 2_500_776);
    for (i, (what, z, n)) in streams.iter().enumerate() {
        let whole = one_read(z, *n);
        assert_eq!(whole.verdict, Ok(()), "{what}");
        let theirs = miniz_oxide::inflate::decompress_to_vec_zlib(z).expect("the oracle");
        assert_eq!(whole.out, theirs, "{what}");
        for size in RECORDED_READS {
            assert_eq!(reads_of(z, *n, size), whole, "{what}: reads of {size}");
        }
        if i % 8 == 0 {
            for k in 0..=z.len() {
                assert_eq!(feed_cut(z, *n, &[k]), whole, "{what}: split at {k}");
            }
        }
    }
}

/// grad's `IDAT` stream at every single cut and every recorded read size.
#[test]
fn the_grad_stream_cut_anywhere_inflates_as_one_read_and_the_oracle() {
    let (z, n) = grad_stream();
    let whole = one_read(&z, n);
    assert_eq!(whole.verdict, Ok(()));
    let theirs = miniz_oxide::inflate::decompress_to_vec_zlib(&z).expect("the oracle");
    assert_eq!(whole.out, theirs);
    for size in RECORDED_READS {
        assert_eq!(reads_of(&z, n, size), whole, "reads of {size}");
    }
    for k in 0..=z.len() {
        assert_eq!(feed_cut(&z, n, &[k]), whole, "split at {k}");
    }
}

/// FNV-1a, 64 bits.
fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// One case's verdict and its output's FNV, after one read and after reads
/// of a byte.
fn verdict_of(z: &[u8], n: usize) -> (String, u64, u64) {
    let (one, bytes) = (one_read(z, n), reads_of(z, n, 1));
    let v = match one.verdict {
        Ok(()) => "Ok".to_string(),
        Err(e) => format!("{e:?}"),
    };
    (v, fnv(&one.out), fnv(&bytes.out))
}

/// The streams the verdicts are recorded for, and whether each is damaged
/// too: every icat stream, damaged on every eighth; grad; every repo PNG's
/// stream, damaged up to 2 KiB; the generated corpus, damaged.
fn verdict_sources() -> Vec<(String, Vec<u8>, usize, bool)> {
    let mut v: Vec<(String, Vec<u8>, usize, bool)> = icat_streams()
        .into_iter()
        .enumerate()
        .map(|(i, (what, z, n))| (what, z, n, i % 8 == 0))
        .collect();
    let (z, n) = grad_stream();
    v.push(("grad".into(), z, n, true));
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for p in repo_pngs() {
        let bytes = std::fs::read(&p).expect("readable");
        let Some(n) = Png::parse(&bytes).ok().and_then(|png| png.raw_len()) else {
            continue;
        };
        let z = idat_stream(&bytes);
        let what = p.strip_prefix(&root).unwrap_or(&p).display().to_string();
        let damaged = z.len() <= 2048;
        v.push((what, z, n, damaged));
    }
    for (what, data, z) in corpus() {
        v.push((what, z, data.len(), true));
    }
    v
}

/// One line per stream: its verdict and FNVs whole, how many damaged
/// variants it has -- every 97th bit flipped, one at a time, and the stream
/// cut at ten points -- and one FNV over every variant's verdict and FNVs.
fn verdict_lines() -> Vec<String> {
    verdict_sources()
        .into_iter()
        .map(|(what, z, n, damaged)| {
            let (v, one, bytes) = verdict_of(&z, n);
            let mut variants: Vec<Vec<u8>> = Vec::new();
            if damaged {
                for bit in (0..z.len() * 8).step_by(97) {
                    let mut d = z.clone();
                    d[bit / 8] ^= 1 << (bit % 8);
                    variants.push(d);
                }
                for k in 0..10 {
                    variants.push(z[..z.len() * k / 10].to_vec());
                }
            }
            let mut digest = Vec::new();
            for d in &variants {
                let (dv, d1, db) = verdict_of(d, n);
                digest.extend_from_slice(dv.as_bytes());
                digest.extend_from_slice(&d1.to_le_bytes());
                digest.extend_from_slice(&db.to_le_bytes());
            }
            format!(
                "{what}\t{v}\t{one:016x}\t{bytes:016x}\t{}\t{:016x}",
                variants.len(),
                fnv(&digest)
            )
        })
        .collect()
}

fn verdicts_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/zlib/verdicts.tsv")
}

/// Writes `tests/zlib/verdicts.tsv` from the decoder this tree holds, its
/// first line naming the commit it was written from: `VERDICTS_BASE=<sha>
/// cargo test -p baud-domain --test zlib write_the_verdicts -- --ignored`.
#[test]
#[ignore = "writes the golden verdicts; run only to regenerate them, with a reason"]
fn write_the_verdicts_of_the_current_decoder() {
    let base = std::env::var("VERDICTS_BASE").expect("VERDICTS_BASE, the commit written from");
    let mut text = format!("# base {base}\n");
    for line in verdict_lines() {
        text.push_str(&line);
        text.push('\n');
    }
    std::fs::write(verdicts_path(), text).expect("written");
}

/// Every stream and every damaged variant of it gets the verdict and the
/// output the decoder of the recorded base gave it, after one read and
/// after reads of a byte.
#[test]
fn every_stream_and_every_damage_keeps_its_verdict_and_bytes() {
    let text = std::fs::read_to_string(verdicts_path()).expect("the golden verdicts");
    let mut lines = text.lines();
    let head = lines.next().expect("a header");
    assert!(head.starts_with("# base "), "{head}");
    let want: Vec<&str> = lines.collect();
    let have = verdict_lines();
    // The positive control: the sources are all there, and thousands of
    // damaged variants with them.
    assert!(have.len() >= 320 + 1 + 144 + 18, "{} streams", have.len());
    let variants: usize = have
        .iter()
        .map(|l| {
            l.split('\t')
                .nth(4)
                .and_then(|c| c.parse::<usize>().ok())
                .expect("a count")
        })
        .sum();
    assert!(variants >= 4000, "{variants} damaged variants");
    assert_eq!(have.len(), want.len(), "stream count");
    for (h, w) in have.iter().zip(&want) {
        assert_eq!(h, w);
    }
}

/// A deflate stream written a field at a time, packed as 3.1.1 packs it.
struct Writer(Vec<bool>);

impl Writer {
    /// A data element, as [`element`] spells it.
    fn put(&mut self, field: impl Iterator<Item = bool>) -> &mut Self {
        self.0.extend(field);
        self
    }

    /// A Huffman code, most significant bit first.
    fn code(&mut self, c: &[bool]) -> &mut Self {
        self.0.extend(c);
        self
    }

    /// The bits to the next byte boundary, zero.
    fn align(&mut self) -> &mut Self {
        while !self.0.len().is_multiple_of(8) {
            self.0.push(false);
        }
        self
    }

    /// The zlib stream: header, the bits, and `data`'s Adler-32.
    fn zlib(&self, data: &[u8]) -> Vec<u8> {
        let mut z = vec![0x78, 0x01];
        z.extend(self.0.chunks(8).map(|byte| {
            byte.iter()
                .rev()
                .fold(0u8, |b, &bit| (b << 1) | u8::from(bit))
        }));
        z.extend(adler32(data).to_be_bytes());
        z
    }
}

/// The fixed literal/length codes (3.2.6), by symbol.
fn fixed_lit() -> Vec<Vec<bool>> {
    let mut lengths = [8u8; 288];
    lengths[144..256].fill(9);
    lengths[256..280].fill(7);
    canonical(&lengths)
}

/// The fixed distance codes, 30 and 31 among them, which "will never
/// actually occur".
fn fixed_dist() -> Vec<Vec<bool>> {
    canonical(&[5u8; 32])
}

/// BFINAL: whether a block is the stream's last.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Bfinal {
    No,
    Yes,
}

/// A fixed block of `data` as literals, then end-of-block.
fn literal_block(w: &mut Writer, data: &[u8], last: Bfinal) {
    let lit = fixed_lit();
    w.put(element(usize::from(last == Bfinal::Yes), 1))
        .put(element(1, 2));
    for &b in data {
        w.code(&lit[usize::from(b)]);
    }
    w.code(&lit[256]);
}

/// Text on both sides of a fault: 400 bytes of fixed literals each, which
/// puts the fault more than 64 input bytes and 300 output bytes from either
/// end, so one read meets it with room to spare and reads of a byte meet it
/// at the end of a read.
fn margin(seed: u64) -> Vec<u8> {
    sample(400, 300, seed)
}

/// A stream with `block` written between two margins of literals, and the
/// bytes it inflates to if `block` inflates to `inner`: what a decoder that
/// accepted the fault would end with.
fn mid_stream(block: impl Fn(&mut Writer), inner: &[u8]) -> (Vec<u8>, usize) {
    let (before, after) = (margin(11), margin(12));
    let mut w = Writer(Vec::new());
    literal_block(&mut w, &before, Bfinal::No);
    block(&mut w);
    literal_block(&mut w, &after, Bfinal::Yes);
    let data: Vec<u8> = [&before[..], inner, &after[..]].concat();
    (w.zlib(&data), data.len())
}

/// The verdict on a stream with a fault mid-stream, the same at every split
/// and read size, output included.
fn verdict_mid_stream(z: &[u8], n: usize, what: &str) -> Result<(), ZlibError> {
    every_split_and_size(z, n, what).verdict
}

/// A dynamic block's header (BFINAL 0): HLIT, HDIST, and a code length code
/// of all 19 symbols -- lengths 0-15 of five bits, 16 of two, 17 and 18 of
/// three -- then `lengths`, the code length symbols with their extra bits.
fn dynamic_header(w: &mut Writer, nlit: usize, ndist: usize, lengths: &[(usize, usize)]) {
    let mut clen = [5u8; 19];
    clen[16] = 2;
    clen[17] = 3;
    clen[18] = 3;
    w.put(element(0b100, 3))
        .put(element(nlit - 257, 5))
        .put(element(ndist - 1, 5))
        .put(element(19 - 4, 4));
    for s in CLEN_ORDER {
        w.put(element(usize::from(clen[s]), 3));
    }
    let codes = canonical(&clen);
    for &(sym, extra) in lengths {
        w.code(&codes[sym]);
        match sym {
            16 => w.put(element(extra, 2)),
            17 => w.put(element(extra, 3)),
            18 => w.put(element(extra, 7)),
            _ => w,
        };
    }
}

/// 3.2.7: code length 16 copies "the previous code length", so it cannot
/// come first, and a repeat cannot run past HLIT + HDIST lengths. Both are
/// refused mid-stream as a damaged block is.
#[test]
fn a_bad_code_length_repeat_is_refused_mid_stream() {
    // Literals 0-255 of nine bits and end-of-block of one, a complete
    // code; then the single distance length as a 17 that repeats a zero
    // three times, two past the end.
    let mut lit = vec![9u8; 256];
    lit.push(1);
    let body = |w: &mut Writer| {
        let codes = canonical(&lit);
        for &b in b"mid" {
            w.code(&codes[usize::from(b)]);
        }
        w.code(&codes[256]);
    };
    let past: Vec<(usize, usize)> = lit
        .iter()
        .map(|&l| (usize::from(l), 0))
        .chain([(17, 0)])
        .collect();
    let (z, n) = mid_stream(
        |w| {
            dynamic_header(w, 257, 1, &past);
            body(w);
        },
        b"mid",
    );
    assert_eq!(verdict_mid_stream(&z, n, "run past"), Err(ZlibError::Block));
    let first: Vec<(usize, usize)> = [(16, 0)].into_iter().chain(past).collect();
    let (z, n) = mid_stream(
        |w| {
            dynamic_header(w, 257, 1, &first);
            body(w);
        },
        b"mid",
    );
    assert_eq!(verdict_mid_stream(&z, n, "16 first"), Err(ZlibError::Block));
}

/// A dynamic block of `lit` and `dist` lengths, each sent as its own code
/// length symbol, then `body`.
fn dynamic_block(w: &mut Writer, lit: &[u8], dist: &[u8], body: &[Sym]) {
    let lengths: Vec<(usize, usize)> = lit
        .iter()
        .chain(dist)
        .map(|&l| (usize::from(l), 0))
        .collect();
    dynamic_header(w, lit.len(), dist.len(), &lengths);
    let (lc, dc) = (canonical(lit), canonical(dist));
    for s in body {
        w.code(match *s {
            Sym::Lit(s) => &lc[s],
            Sym::Dist(s) => &dc[s],
        });
    }
}

/// Three codes of one bit, mid-stream: refused as a damaged block is.
#[test]
fn an_over_subscribed_tree_is_refused_mid_stream() {
    let lit = code_lengths(257, &[(65, 1), (66, 1), (256, 1)]);
    let (z, n) = mid_stream(
        |w| dynamic_block(w, &lit, &[0], &[Sym::Lit(66), Sym::Lit(256)]),
        b"B",
    );
    assert_eq!(
        verdict_mid_stream(&z, n, "over-subscribed"),
        Err(ZlibError::Block)
    );
}

/// A literal/length, distance or code length code of more than one code
/// that leaves a code unused, mid-stream: refused as a damaged block is.
#[test]
fn an_incomplete_tree_is_refused_mid_stream() {
    let lit = code_lengths(257, &[(65, 2), (66, 2), (256, 2)]);
    let (z, n) = mid_stream(
        |w| dynamic_block(w, &lit, &[0], &[Sym::Lit(65), Sym::Lit(66), Sym::Lit(256)]),
        b"AB",
    );
    assert_eq!(
        verdict_mid_stream(&z, n, "literal/length"),
        Err(ZlibError::Block)
    );
    let lit = code_lengths(258, &[(65, 1), (256, 2), (257, 2)]);
    let (z, n) = mid_stream(
        |w| {
            dynamic_block(
                w,
                &lit,
                &[2, 2],
                &[Sym::Lit(65), Sym::Lit(257), Sym::Dist(0), Sym::Lit(256)],
            )
        },
        b"AAAA",
    );
    assert_eq!(verdict_mid_stream(&z, n, "distance"), Err(ZlibError::Block));
    // The code length code: three codes of two bits.
    let (z, n) = mid_stream(
        |w| {
            w.put(element(0b100, 3))
                .put(element(0, 5))
                .put(element(0, 5))
                .put(element(19 - 4, 4));
            let three = code_lengths(19, &[(0, 2), (1, 2), (2, 2)]);
            for s in CLEN_ORDER {
                w.put(element(usize::from(three[s]), 3));
            }
            let codes = canonical(&three);
            for l in code_lengths(258, &[(65, 1), (256, 1)]) {
                w.code(&codes[usize::from(l)]);
            }
        },
        b"",
    );
    assert_eq!(
        verdict_mid_stream(&z, n, "code length"),
        Err(ZlibError::Block)
    );
}

/// A back-reference 513 bytes back with 400 written: refused as a
/// distance past the first byte, where one read meets it inside the
/// stream's margins.
#[test]
fn a_distance_too_far_back_is_refused_inside_the_fast_loop() {
    let (z, n) = mid_stream(
        |w| {
            let (lit, dist) = (fixed_lit(), fixed_dist());
            w.put(element(0, 1)).put(element(1, 2));
            // Length 3, distance code 18: 513 and eight extra bits of zero.
            w.code(&lit[257]).code(&dist[18]).put(element(0, 8));
            w.code(&lit[256]);
        },
        b"xyz",
    );
    assert_eq!(
        verdict_mid_stream(&z, n, "too far"),
        Err(ZlibError::Distance)
    );
}

/// 3.2.4: NLEN "is the one's complement of LEN". A stored block whose
/// lengths disagree, mid-stream, is refused as a damaged block is.
#[test]
fn a_stored_length_and_its_complement_must_agree_mid_stream() {
    let (z, n) = mid_stream(
        |w| {
            w.put(element(0, 1)).put(element(0, 2)).align();
            w.put(element(5, 16))
                .put(element((!5 & 0xffff) ^ 0x100, 16));
            for &b in b"hello" {
                w.put(element(usize::from(b), 8));
            }
        },
        b"hello",
    );
    assert_eq!(verdict_mid_stream(&z, n, "nlen"), Err(ZlibError::Block));
}

/// A stream cut inside a block's codes, far from either end of what it
/// wrote: truncated, never accepted, wherever the reads fall.
#[test]
fn a_stream_truncated_inside_the_fast_loop_is_truncated() {
    let (z, n) = mid_stream(|w| literal_block(w, b"abc", Bfinal::No), b"abc");
    let whole = one_read(&z, n);
    assert_eq!(whole.verdict, Ok(()));
    for cut in [z.len() / 3, z.len() / 2, z.len() - 70] {
        assert_eq!(
            verdict_mid_stream(&z[..cut], n, "truncated"),
            Err(ZlibError::Truncated),
            "cut at {cut}"
        );
    }
}

/// Literal/length codes 286 and 287 and distance codes 30 and 31 "will
/// never actually occur" (3.2.6): a fixed block that sends one is refused
/// as a damaged block is.
#[test]
fn an_undefined_code_is_refused_inside_the_fast_loop() {
    let (z, n) = mid_stream(
        |w| {
            let lit = fixed_lit();
            w.put(element(0, 1)).put(element(1, 2));
            w.code(&lit[286]).code(&lit[256]);
        },
        b"",
    );
    assert_eq!(verdict_mid_stream(&z, n, "lit 286"), Err(ZlibError::Block));
    let (z, n) = mid_stream(
        |w| {
            let (lit, dist) = (fixed_lit(), fixed_dist());
            w.put(element(0, 1)).put(element(1, 2));
            w.code(&lit[65]).code(&lit[257]).code(&dist[30]);
            w.put(element(0, 13)).code(&lit[256]);
        },
        b"AAAA",
    );
    assert_eq!(verdict_mid_stream(&z, n, "dist 30"), Err(ZlibError::Block));
}

/// A stream fed in one read into an `Inflate` already in some state:
/// `finish`'s verdict, the buffer, the excess, and `written`.
fn inflate_from(mut inflate: Inflate, z: &[u8], n: usize) -> (End, usize) {
    let mut out = vec![0u8; n];
    let _ = inflate.feed(z, &mut out);
    let end = End {
        verdict: inflate.finish(),
        out,
        excess: Excess(inflate.excess()),
    };
    (end, inflate.written())
}

/// A restarted `Inflate` is a fresh one: after a dynamic stream, a fixed
/// stream, a stored stream and a stream refused mid-block, every icat
/// stream and every corpus stream inflates through it as through
/// [`Inflate::NEW`], verdict, bytes, excess and `written` alike.
#[test]
fn a_restarted_inflate_inflates_as_a_fresh_one() {
    let data = sample(5000, 600, 9);
    let shape = |level, strategy| Shape {
        level: Level(level),
        strategy,
        flushes: vec![],
    };
    let dynamic = compress(&data, &shape(6, CompressionStrategy::Default));
    let fixed = compress(&data, &shape(1, CompressionStrategy::Fixed));
    let stored = compress(&data, &shape(0, CompressionStrategy::Default));
    assert_eq!(first_block_kind(&dynamic), 2);
    assert_eq!(first_block_kind(&fixed), 1);
    assert_eq!(first_block_kind(&stored), 0);
    let mut refused = dynamic.clone();
    // A flipped byte mid-block: the block runs past the buffer.
    refused[dynamic.len() / 2] ^= 0x55;
    let mut targets: Vec<(Vec<u8>, usize)> = icat_streams()
        .into_iter()
        .step_by(4)
        .map(|(_, z, n)| (z, n))
        .collect();
    targets.extend(corpus().into_iter().map(|(_, d, z)| (z, d.len())));
    for (what, before, verdict) in [
        ("dynamic", &dynamic, Ok(())),
        ("fixed", &fixed, Ok(())),
        ("stored", &stored, Ok(())),
        ("refused", &refused, Err(ZlibError::Overrun)),
    ] {
        let mut used = Inflate::NEW;
        let mut out = vec![0u8; data.len()];
        let _ = used.feed(before, &mut out);
        assert_eq!(used.finish(), verdict, "{what}");
        used.restart();
        for (z, n) in &targets {
            assert_eq!(
                inflate_from(used, z, *n),
                inflate_from(Inflate::NEW, z, *n),
                "after {what}"
            );
        }
    }
}
