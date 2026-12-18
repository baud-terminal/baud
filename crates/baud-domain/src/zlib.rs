//! zlib over deflate, inflated a read at a time (`[[source: rfc1950-zlib]]`,
//! `[[source: rfc1951-deflate]]`).
//!
//! **Resumable, because both callers' streams span reads.** A PNG's zlib
//! stream is cut into `IDAT` chunks wherever its encoder chose, and a kitty
//! `o=z` payload arrives in protocol chunks that cross `read(2)` boundaries
//! wherever the kernel cut them (`[[source: kitty-graphics]]`, "only RFC
//! 1950 ZLIB based deflate compression is supported"). So [`Inflate`] is a
//! state the caller keeps across its reads, [`Inflate::feed`] takes whatever
//! bytes arrived, and the output is the same wherever the boundaries fell --
//! errors included. [`Inflate::run`] is the same over any source of slices,
//! which is how the PNG decoder feeds it its `IDAT` chunks.
//!
//! **How a read boundary is survived.** The decoder advances in steps that
//! each need at most 48 bits: the zlib header, a block header, a stored
//! block's lengths, one field of a dynamic block's header, one literal, or one
//! length with its distance. Before a step the bit accumulator is filled to
//! at least 56 bits or until the input runs out, and the step runs on a copy
//! of it, committed only when the step completes. A step that runs out of bits
//! therefore leaves the state as it was, every input byte already held in the
//! accumulator, and resumes on the next feed; and a step is only short of bits
//! when the input is spent, so it is decided on exactly the bits a one-shot
//! decode would have decided it on. No input is retained but the accumulator.
//!
//! **The output is the caller's buffer, sized exactly.** Nothing is allocated:
//! the whole inflated stream lands in `out`, which is also deflate's window,
//! and its length is the stream's expected length. A stream that would write
//! past it is refused at the step that would ([`ZlibError::Overrun`]), and one
//! that ends short of it is refused at its last block
//! ([`ZlibError::Short`]): the bound on a decompression bomb is the size the
//! caller declared, never what the stream claims.
//!
//! **What 2.3 requires is checked.** "A compliant decompressor must check CMF,
//! FLG, and ADLER32" (RFC 1950 2.3): CM must be 8, "Values of CINFO above 7
//! are not allowed", FCHECK must make the pair a multiple of 31, and FDICT is
//! refused because no caller's format defines a preset dictionary ("When the
//! other format does not use the preset dictionary feature, a compliant
//! decompressor must reject any stream in which the FDICT flag is set").
//!
//! **Huffman decoding is two levels of table.** Each code is assigned as RFC
//! 1951 3.2.2 assigns it, and a symbol is looked up by the next 10 bits (8
//! for a distance, 7 for the code length code): an entry holds what the
//! code those bits begin decodes to and the code's length, or points to a
//! subtable indexed by the bits after them for the codes longer than the
//! root. The fixed codes' tables are built at compile time and read in
//! place, and a dynamic block's are built once, after its lengths pass the
//! check that refuses an over-subscribed or incomplete set; the canonical
//! walk 3.2.2 describes stays as the tests' oracle for every entry and
//! every decode.
//!
//! **A fast loop runs where no step can starve or overrun.** While a feed
//! holds an 8-byte load and the output room for a pass's writes, a block's
//! symbols are decoded from a whole-word refill, up to three literals at a
//! time, and committed at each symbol's end; at the edges, and for every
//! refusal, the steps above run. Each symbol it decodes is the one a step
//! would decode from the same bits, so where it runs depends on how the
//! reads fell and what it writes does not.

/// Why a stream was refused. Every variant is a property of the bytes, or of
/// the bytes against the caller's declared length.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ZlibError {
    /// CMF and FLG: CM not 8, CINFO above 7, FCHECK wrong, or FDICT set.
    Header,
    /// A block type of 3, a stored block whose NLEN is not LEN's complement,
    /// an over-subscribed, incomplete or impossible code, or a symbol no
    /// code defines.
    Block,
    /// A back-reference to before the first byte written.
    Distance,
    /// The stream would write past the caller's buffer.
    Overrun,
    /// The final block ended with the caller's buffer not full.
    Short,
    /// The Adler-32 in the trailer does not match the inflated bytes.
    Adler,
    /// The input ended before the stream did ([`Inflate::finish`]).
    Truncated,
}

/// What a feed left the stream as.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Inflated {
    /// Every byte was taken and the stream continues: feed the next read.
    More,
    /// The trailer was read and checked. Bytes after it are counted by
    /// [`Inflate::excess`], not inflated.
    Done,
}

/// Whether the block being read is the stream's last (BFINAL).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Last {
    No,
    Yes,
}

/// Where the stream stands between steps.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    /// CMF and FLG.
    Zlib,
    /// BFINAL and BTYPE.
    Block,
    /// A stored block's LEN and NLEN, after the byte boundary.
    StoredLen,
    /// A stored block's bytes, this many still to copy.
    Stored(StoredLeft),
    /// A dynamic block's HLIT, HDIST and HCLEN.
    Counts,
    /// The code length code's lengths, this many read.
    CodeLengths(Index),
    /// The literal/length and distance code lengths, this many read.
    Lengths(Index),
    /// A compressed block's symbols.
    Codes,
    /// The Adler-32, after the byte boundary.
    Trailer,
    /// The trailer was read and matched.
    Done,
    /// Refused. Sticky: no later byte makes the stream valid.
    Failed(ZlibError),
}

/// Bytes of a stored block still to copy: at most 65,535 (3.2.4).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct StoredLeft(usize);

/// A position in one of the dynamic header's arrays.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Index(usize);

/// Deflate's bits, least significant first from each byte (3.1.1): up to 63
/// held, the bits above `count` always zero between steps.
#[derive(Clone, Copy)]
struct Bits {
    acc: u64,
    count: u32,
}

impl Bits {
    /// Fills to at least 56 bits, or until `input` is spent: enough for any
    /// one step when there is input to give it, and never past 63, the most
    /// the fast loop's refill can shift by.
    #[inline(always)]
    fn refill(&mut self, input: &mut Input<'_>) {
        while self.count < 56 {
            let Some(&b) = input.bytes.get(input.at) else {
                return;
            };
            input.at += 1;
            self.acc |= u64::from(b) << self.count;
            self.count += 8;
        }
    }

    /// The next `n` bits, or `None` when fewer are held.
    #[inline(always)]
    fn take(&mut self, n: u32) -> Option<u32> {
        if n > self.count {
            return None;
        }
        let v = self.acc & ((1u64 << n) - 1);
        self.acc >>= n;
        self.count -= n;
        u32::try_from(v).ok()
    }

    /// Drops the bits left in the current byte (a stored block, the trailer).
    fn align(&mut self) {
        let partial = self.count % 8;
        self.acc >>= partial;
        self.count -= partial;
    }
}

/// One feed's bytes and how far the accumulator has taken them.
struct Input<'a> {
    bytes: &'a [u8],
    at: usize,
}

const MAX_BITS: usize = 15;
const MAX_LIT: usize = 288;
const MAX_DIST: usize = 32;
const MAX_CODE_LENGTHS: usize = 19;

/// Which codes a set of lengths may leave unassigned.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Unused {
    /// None: the set is complete. A dynamic block's code length code.
    Nothing,
    /// None, but for a set of no codes at all or of a single code of length
    /// one, whose other one-bit code is unused (3.2.7: "If only one distance
    /// code is used, it is encoded using one bit, not zero bits; in this
    /// case there is a single code length of one, with one unused code. One
    /// distance code of zero bits means that there are no distance codes
    /// used at all"). A dynamic block's literal/length and distance codes.
    OneBitCode,
    /// Any: the fixed distance code, whose codes 30 and 31 are left out.
    Any,
}

/// How many codes a set of lengths has of each length, and how many codes
/// of length fifteen it leaves unused: zero for a complete code.
struct Counts {
    count: [u16; MAX_BITS + 1],
    left: i32,
}

/// Counts a set of lengths, refusing an over-subscribed one and an
/// incomplete one that leaves unused more than `unused` allows. A `const
/// fn`, so the fixed codes are built at compile time; the casts widen a
/// length of at most 15 and a count of at most 288, so none loses a bit.
const fn counts(lengths: &[u8], unused: Unused) -> Result<Counts, ZlibError> {
    let mut count = [0u16; MAX_BITS + 1];
    let mut i = 0;
    while i < lengths.len() {
        count[lengths[i] as usize] += 1;
        i += 1;
    }
    count[0] = 0;
    let mut left = 1i32;
    let mut len = 1;
    while len <= MAX_BITS {
        left <<= 1;
        left -= count[len] as i32;
        if left < 0 {
            return Err(ZlibError::Block);
        }
        len += 1;
    }
    // `left` counts the unused codes of length fifteen: all of them for
    // a set of no codes, half for a single code of length one.
    let allowed = match unused {
        Unused::Nothing => left == 0,
        Unused::OneBitCode => {
            left == 0 || left == 1 << MAX_BITS || (count[1] == 1 && left == 1 << (MAX_BITS - 1))
        }
        Unused::Any => true,
    };
    if !allowed {
        return Err(ZlibError::Block);
    }
    Ok(Counts { count, left })
}

/// What a table entry decodes to: bits 13-15 of an [`Entry`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    /// A literal byte, or a distance or code length symbol.
    Symbol = 0,
    /// A length symbol: its index into [`LEN_BASE`] is the value.
    Length = 1,
    EndOfBlock = 2,
    /// A subtable: its offset past the root is the value, and its width in
    /// bits the length.
    Subtable = 3,
    /// No code begins with these bits. The walk's verdict: short of
    /// fifteen held bits the code may still be arriving, past it the bits
    /// spell no code.
    Invalid = 4,
    /// A code for literal/length 286 or 287, which "will never actually
    /// occur" (3.2.6): decoded, then refused.
    Undefined = 5,
}

/// One table entry: bits 0-3 the code's whole length, 4-12 the value, 13-15
/// the [`Kind`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Entry(u16);

impl Entry {
    const INVALID: Entry = Entry::new(Kind::Invalid, 0, 0);

    const fn new(kind: Kind, value: u16, len: u16) -> Entry {
        Entry(((kind as u16) << 13) | (value << 4) | len)
    }

    /// A literal or a distance symbol: the test the fast loop branches on.
    #[inline(always)]
    fn is_symbol(self) -> bool {
        self.0 >> 13 == Kind::Symbol as u16
    }

    #[inline(always)]
    fn kind(self) -> Kind {
        match self.0 >> 13 {
            0 => Kind::Symbol,
            1 => Kind::Length,
            2 => Kind::EndOfBlock,
            3 => Kind::Subtable,
            5 => Kind::Undefined,
            _ => Kind::Invalid,
        }
    }

    #[inline(always)]
    fn len(self) -> u32 {
        u32::from(self.0 & 0xf)
    }

    #[inline(always)]
    fn value(self) -> usize {
        usize::from((self.0 >> 4) & 0x1ff)
    }

    /// A literal's byte: the value's low eight bits.
    #[inline(always)]
    fn byte(self) -> u8 {
        (self.0 >> 4).to_le_bytes()[0]
    }
}

/// Which alphabet a table decodes: a literal/length code's symbols are
/// sorted into kinds when the table is built.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Alphabet {
    LitLen,
    Other,
}

/// The entry for `symbol`'s code of `len` bits. The casts narrow a symbol
/// below 288 and a length of at most 15.
const fn entry_for(alphabet: Alphabet, symbol: usize, len: usize) -> Entry {
    let len = len as u16;
    match alphabet {
        Alphabet::LitLen if symbol < 256 => Entry::new(Kind::Symbol, symbol as u16, len),
        Alphabet::LitLen if symbol == 256 => Entry::new(Kind::EndOfBlock, 0, len),
        Alphabet::LitLen if symbol <= 285 => Entry::new(Kind::Length, (symbol - 257) as u16, len),
        Alphabet::LitLen => Entry::new(Kind::Undefined, symbol as u16, len),
        Alphabet::Other => Entry::new(Kind::Symbol, symbol as u16, len),
    }
}

/// A canonical code's lookup table: a root indexed by the next `ROOT` bits
/// of the stream, and subtables, indexed by the bits after those, for the
/// codes longer than the root.
#[derive(Clone, Copy)]
struct Table<const ROOT: u32, const LEN: usize> {
    e: [Entry; LEN],
}

/// The literal/length table: a 10-bit root and at most 308 subtable entries
/// for any code a dynamic block can send.
type Lit = Table<10, 1332>;
/// The distance table: an 8-bit root and at most 146 subtable entries.
type Dist = Table<8, 402>;
/// The code length code's table: its codes are at most seven bits.
type Pre = Table<7, 128>;

impl<const ROOT: u32, const LEN: usize> Table<ROOT, LEN> {
    const EMPTY: Self = Table {
        e: [Entry::INVALID; LEN],
    };
    const ROOT_SIZE: usize = 1 << ROOT;

    /// Fills the table from a length per symbol, refused as [`counts`]
    /// refuses the set. Codes are assigned as 3.2.2's steps 2 and 3 assign
    /// them; a code of at most `ROOT` bits fills every root slot whose low
    /// bits are the code reversed ("Huffman codes are packed starting with
    /// the most-significant bit of the code", 3.1.1, so its first bit is
    /// the index's lowest), and a longer one its subtable's slots likewise.
    /// A subtable opens where the root prefix of the codes changes, as wide
    /// as the codes left fill. Only an incomplete code's slots are written
    /// [`Entry::INVALID`] first, so a complete code writes each slot once.
    const fn fill(
        &mut self,
        lengths: &[u8],
        unused: Unused,
        alphabet: Alphabet,
    ) -> Result<(), ZlibError> {
        let Counts { mut count, left } = match counts(lengths, unused) {
            Ok(c) => c,
            Err(e) => return Err(e),
        };
        // Step 2: the smallest code of each length; and where each
        // length's symbols start in code order.
        let mut next = [0u32; MAX_BITS + 1];
        let mut offs = [0usize; MAX_BITS + 2];
        let mut code = 0u32;
        let mut max = 0;
        let mut len = 1;
        while len <= MAX_BITS {
            code = (code + count[len - 1] as u32) << 1;
            next[len] = code;
            offs[len + 1] = offs[len] + count[len] as usize;
            if count[len] != 0 {
                max = len;
            }
            len += 1;
        }
        let mut sorted = [0u16; MAX_LIT];
        let mut i = 0;
        while i < lengths.len() {
            let l = lengths[i] as usize;
            if l != 0 {
                sorted[offs[l]] = i as u16;
                offs[l] += 1;
            }
            i += 1;
        }
        let incomplete = left != 0;
        if incomplete {
            self.invalidate(0, Self::ROOT_SIZE);
        }
        let root = ROOT as usize;
        let mut used = Self::ROOT_SIZE;
        let (mut prefix, mut base, mut width) = (usize::MAX, 0, 0);
        // Step 3: consecutive codes of each length in symbol order.
        let mut k = 0;
        while k < offs[MAX_BITS + 1] {
            let symbol = sorted[k] as usize;
            let l = lengths[symbol] as usize;
            let c = next[l];
            next[l] += 1;
            let mut rev = 0usize;
            let mut b = 0;
            while b < l {
                rev |= (((c >> (l - 1 - b)) & 1) as usize) << b;
                b += 1;
            }
            let entry = entry_for(alphabet, symbol, l);
            if l <= root {
                while rev < Self::ROOT_SIZE {
                    self.e[rev] = entry;
                    rev += 1 << l;
                }
            } else {
                let p = rev & (Self::ROOT_SIZE - 1);
                if p != prefix {
                    // As wide as the codes left, from this length on, fill.
                    let mut w = l - root;
                    let mut room = 1i32 << w;
                    loop {
                        room -= count[root + w] as i32;
                        if room <= 0 || root + w >= max {
                            break;
                        }
                        w += 1;
                        room <<= 1;
                    }
                    if used + (1 << w) > LEN || used - Self::ROOT_SIZE > 0x1ff {
                        return Err(ZlibError::Block);
                    }
                    if incomplete {
                        self.invalidate(used, used + (1 << w));
                    }
                    self.e[p] =
                        Entry::new(Kind::Subtable, (used - Self::ROOT_SIZE) as u16, w as u16);
                    (prefix, base, width) = (p, used, w);
                    used += 1 << w;
                }
                let mut s = rev >> root;
                while s < 1 << width {
                    self.e[base + s] = entry;
                    s += 1 << (l - root);
                }
            }
            count[l] -= 1;
            k += 1;
        }
        Ok(())
    }

    const fn invalidate(&mut self, from: usize, to: usize) {
        let mut i = from;
        while i < to {
            self.e[i] = Entry::INVALID;
            i += 1;
        }
    }

    /// The entry the next bits index: the root's, or its subtable's. The
    /// `as` keeps the low bits of the accumulator on any target, and those
    /// are the index.
    #[inline(always)]
    fn entry(&self, acc: u64) -> Entry {
        let e = self.e[(acc as usize) & (Self::ROOT_SIZE - 1)];
        if e.0 >> 13 != Kind::Subtable as u16 {
            return e;
        }
        let sub = ((acc >> ROOT) as usize) & ((1 << e.len()) - 1);
        self.e[Self::ROOT_SIZE + e.value() + sub]
    }

    /// One code out of `bits`: its entry, `Ok(None)` when the code runs past
    /// the bits held, which a step treats as running out of input, and the
    /// walk's verdict where no code begins with the bits. Bits past `count`
    /// are zero, and in a canonical code the zero extension of the held
    /// bits is the smallest code at each length, so bits that begin no code
    /// would begin none with any continuation either. Waiting for fifteen
    /// bits changes only which feed reports `Block`, never the verdict: a
    /// truncated stream reads `Truncated` instead.
    #[inline(always)]
    fn decode(&self, bits: &mut Bits) -> Result<Option<Entry>, ZlibError> {
        let e = self.entry(bits.acc);
        if e.kind() == Kind::Invalid {
            return if bits.count < 15 {
                Ok(None)
            } else {
                Err(ZlibError::Block)
            };
        }
        let len = e.len();
        if len > bits.count {
            return Ok(None);
        }
        bits.acc >>= len;
        bits.count -= len;
        Ok(Some(e))
    }
}

/// The fixed literal/length code's lengths (3.2.6).
const FIXED_LIT_LENGTHS: [u8; MAX_LIT] = {
    let mut l = [8u8; MAX_LIT];
    let mut i = 144;
    while i < 256 {
        l[i] = 9;
        i += 1;
    }
    while i < 280 {
        l[i] = 7;
        i += 1;
    }
    l
};

/// The fixed codes' tables (3.2.6), built at compile time and read in
/// place. Distance codes 30 and 31 "will never actually occur", and are
/// left out, so their bits are [`Kind::Invalid`].
static FIXED_LIT: Lit = {
    let mut t = Lit::EMPTY;
    match t.fill(&FIXED_LIT_LENGTHS, Unused::Nothing, Alphabet::LitLen) {
        Ok(()) => t,
        Err(_) => panic!("the fixed literal/length code is complete"),
    }
};
static FIXED_DIST: Dist = {
    let mut t = Dist::EMPTY;
    match t.fill(&[5u8; 30], Unused::Any, Alphabet::Other) {
        Ok(()) => t,
        Err(_) => panic!("the fixed distance code is not over-subscribed"),
    }
};

/// The order the code length code's lengths are sent in (3.2.7).
const ORDER: [usize; MAX_CODE_LENGTHS] = [
    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
];

/// Length and distance bases and extra bits (3.2.5).
const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LEN_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

/// A dynamic block's header as far as it has been read (3.2.7).
#[derive(Clone, Copy)]
struct Dynamic {
    nlen: usize,
    ndist: usize,
    ncode: usize,
    lengths: [u8; MAX_LIT + MAX_DIST],
    code_lengths: Pre,
}

/// Which codes the current compressed block reads: the fixed tables in
/// place, or the dynamic block's own.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Codes {
    Fixed,
    Dynamic,
}

/// What one pass over a compressed block's symbols ended on.
enum Symbols {
    Starved,
    EndOfBlock,
}

/// Output bytes it keeps ahead of it: two literals and a longest match, the
/// most one pass of the loop writes.
const FAST_OUT: usize = 2 + 258;
/// Bits a length and its distance take at most: a code, five extra bits, a
/// code and thirteen.
const MATCH_BITS: u32 = 15 + 5 + 15 + 13;
// After a refill at least 56 bits are held: a third literal's code always
// fits behind two, and a match fits after a refill.
const _: () = assert!(3 * 15 <= 56 && MATCH_BITS <= 56 && 56 - 2 * 15 >= 15);

#[cfg(test)]
extern crate std;
#[cfg(test)]
std::thread_local! {
    /// Symbols the fast loop decoded on this thread: the tests' check that
    /// it ran.
    static FAST_DECODED: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
}

/// A zlib stream part-way through: what [`Inflate::feed`] resumes from.
/// 4,136 bytes on a 64-bit target, almost all of it the current dynamic
/// block's tables; `Copy`, so a caller keeps it in whatever state outlives
/// its reads.
#[derive(Clone, Copy)]
pub struct Inflate {
    bits: Bits,
    /// Bytes written to the caller's buffer.
    len: usize,
    /// Bytes fed after the trailer.
    excess: usize,
    /// Adler-32 over the whole blocks of the caller's buffer summed so far.
    adler: Adler,
    phase: Phase,
    last: Last,
    codes: Codes,
    lit: Lit,
    dist: Dist,
    dynamic: Dynamic,
}

impl Inflate {
    /// Nothing read.
    pub const NEW: Inflate = Inflate {
        bits: Bits { acc: 0, count: 0 },
        len: 0,
        excess: 0,
        adler: Adler::NEW,
        phase: Phase::Zlib,
        last: Last::No,
        codes: Codes::Fixed,
        lit: Lit::EMPTY,
        dist: Dist::EMPTY,
        dynamic: Dynamic {
            nlen: 0,
            ndist: 0,
            ncode: 0,
            lengths: [0; MAX_LIT + MAX_DIST],
            code_lengths: Pre::EMPTY,
        },
    };

    /// Back to [`Self::NEW`] for the next stream, the tables' storage left
    /// as it is: every block builds or selects its tables before it reads a
    /// symbol, so no table of an earlier stream is read.
    pub fn restart(&mut self) {
        self.bits = Bits { acc: 0, count: 0 };
        self.len = 0;
        self.excess = 0;
        self.adler = Adler::NEW;
        self.phase = Phase::Zlib;
        self.last = Last::No;
        self.codes = Codes::Fixed;
    }

    /// Inflates the next bytes of the stream into `out`, which is the same
    /// buffer on every feed and exactly as long as the inflated stream.
    ///
    /// Returns [`Inflated::More`] when every byte was taken and the stream
    /// continues, [`Inflated::Done`] once the trailer is read; a refusal is
    /// returned again by every later feed.
    ///
    /// Each feed first carries Adler-32 over the whole blocks the earlier
    /// feeds wrote, so the trailer's feed sums less than a block of them.
    pub fn feed(&mut self, input: &[u8], out: &mut [u8]) -> Result<Inflated, ZlibError> {
        self.adler.carry(&out[..self.len]);
        let mut input = Input {
            bytes: input,
            at: 0,
        };
        match self.steps::<true>(&mut input, out) {
            Ok(done) => Ok(done),
            Err(e) => {
                self.phase = Phase::Failed(e);
                Err(e)
            }
        }
    }

    /// [`Self::feed`] with the step machine alone: the fast loop's oracle.
    #[cfg(test)]
    fn feed_steps(&mut self, input: &[u8], out: &mut [u8]) -> Result<Inflated, ZlibError> {
        self.adler.carry(&out[..self.len]);
        let mut input = Input {
            bytes: input,
            at: 0,
        };
        match self.steps::<false>(&mut input, out) {
            Ok(done) => Ok(done),
            Err(e) => {
                self.phase = Phase::Failed(e);
                Err(e)
            }
        }
    }

    /// [`Self::feed`] over every slice `source` yields, in order, stopping
    /// at the trailer: the stream generic over where its bytes come from.
    pub fn run<'s, S>(&mut self, source: S, out: &mut [u8]) -> Result<Inflated, ZlibError>
    where
        S: IntoIterator<Item = &'s [u8]>,
    {
        for bytes in source {
            if self.feed(bytes, out)? == Inflated::Done {
                return Ok(Inflated::Done);
            }
        }
        Ok(Inflated::More)
    }

    /// The input has ended: whether the stream ended with it.
    pub fn finish(&self) -> Result<(), ZlibError> {
        match self.phase {
            Phase::Done => Ok(()),
            Phase::Failed(e) => Err(e),
            _ => Err(ZlibError::Truncated),
        }
    }

    /// Bytes fed after the trailer: what a format that ends with its zlib
    /// stream decides about.
    pub fn excess(&self) -> usize {
        self.excess
    }

    /// Bytes written to the caller's buffer so far.
    pub fn written(&self) -> usize {
        self.len
    }

    /// The tables the current compressed block reads.
    #[inline(always)]
    fn tables(&self) -> (&Lit, &Dist) {
        match self.codes {
            Codes::Fixed => (&FIXED_LIT, &FIXED_DIST),
            Codes::Dynamic => (&self.lit, &self.dist),
        }
    }

    /// The step machine, with the fast loop in front of a block's symbols
    /// where `FAST`.
    fn steps<const FAST: bool>(
        &mut self,
        input: &mut Input<'_>,
        out: &mut [u8],
    ) -> Result<Inflated, ZlibError> {
        loop {
            match self.phase {
                Phase::Failed(e) => return Err(e),
                Phase::Done => {
                    // Checked before the accumulator is filled, so every
                    // byte after the trailer is counted here or below.
                    self.excess += input.bytes.len() - input.at;
                    input.at = input.bytes.len();
                    return Ok(Inflated::Done);
                }
                _ => {}
            }
            self.bits.refill(input);
            let mut b = self.bits;
            match self.phase {
                Phase::Failed(e) => return Err(e),
                Phase::Done => return Ok(Inflated::Done),
                Phase::Codes => match self.symbols::<FAST>(input, out)? {
                    Symbols::Starved => return Ok(Inflated::More),
                    Symbols::EndOfBlock => {
                        self.end_block(out)?;
                        continue;
                    }
                },
                Phase::Stored(left) => {
                    if self.stored(left, input, out)? {
                        self.end_block(out)?;
                        continue;
                    }
                    return Ok(Inflated::More);
                }
                Phase::Zlib => {
                    let (Some(cmf), Some(flg)) = (b.take(8), b.take(8)) else {
                        return Ok(Inflated::More);
                    };
                    let cm = cmf & 0x0f;
                    let cinfo = cmf >> 4;
                    if cm != 8 || cinfo > 7 || (cmf * 256 + flg) % 31 != 0 || flg & 0x20 != 0 {
                        return Err(ZlibError::Header);
                    }
                    self.phase = Phase::Block;
                }
                Phase::Block => {
                    let (Some(last), Some(kind)) = (b.take(1), b.take(2)) else {
                        return Ok(Inflated::More);
                    };
                    self.last = if last == 1 { Last::Yes } else { Last::No };
                    self.phase = match kind {
                        0 => Phase::StoredLen,
                        1 => {
                            self.codes = Codes::Fixed;
                            Phase::Codes
                        }
                        2 => Phase::Counts,
                        _ => return Err(ZlibError::Block),
                    };
                }
                Phase::StoredLen => {
                    b.align();
                    let (Some(len), Some(nlen)) = (b.take(16), b.take(16)) else {
                        return Ok(Inflated::More);
                    };
                    if len != !nlen & 0xffff {
                        return Err(ZlibError::Block);
                    }
                    let len = usize::try_from(len).map_err(|_| ZlibError::Block)?;
                    if len > out.len() - self.len {
                        return Err(ZlibError::Overrun);
                    }
                    self.phase = Phase::Stored(StoredLeft(len));
                }
                Phase::Counts => {
                    let (Some(nlen), Some(ndist), Some(ncode)) = (b.take(5), b.take(5), b.take(4))
                    else {
                        return Ok(Inflated::More);
                    };
                    let d = &mut self.dynamic;
                    d.nlen = small(nlen)? + 257;
                    d.ndist = small(ndist)? + 1;
                    d.ncode = small(ncode)? + 4;
                    if d.nlen > 286 || d.ndist > 30 {
                        return Err(ZlibError::Block);
                    }
                    d.lengths = [0; MAX_LIT + MAX_DIST];
                    self.phase = Phase::CodeLengths(Index(0));
                }
                Phase::CodeLengths(Index(k)) => {
                    let d = &mut self.dynamic;
                    let Some(l) = b.take(3) else {
                        return Ok(Inflated::More);
                    };
                    d.lengths[ORDER[k]] = u8::try_from(l).map_err(|_| ZlibError::Block)?;
                    self.phase = if k + 1 < d.ncode {
                        Phase::CodeLengths(Index(k + 1))
                    } else {
                        let Dynamic {
                            lengths,
                            code_lengths,
                            ..
                        } = d;
                        code_lengths.fill(
                            &lengths[..MAX_CODE_LENGTHS],
                            Unused::Nothing,
                            Alphabet::Other,
                        )?;
                        d.lengths[..MAX_CODE_LENGTHS].fill(0);
                        Phase::Lengths(Index(0))
                    };
                }
                Phase::Lengths(Index(i)) => {
                    let Some(next) = self.length(&mut b, i)? else {
                        return Ok(Inflated::More);
                    };
                    let d = &self.dynamic;
                    if next < d.nlen + d.ndist {
                        self.phase = Phase::Lengths(Index(next));
                    } else {
                        // The end-of-block code must exist.
                        if d.lengths[256] == 0 {
                            return Err(ZlibError::Block);
                        }
                        self.lit.fill(
                            &d.lengths[..d.nlen],
                            Unused::OneBitCode,
                            Alphabet::LitLen,
                        )?;
                        self.dist.fill(
                            &d.lengths[d.nlen..d.nlen + d.ndist],
                            Unused::OneBitCode,
                            Alphabet::Other,
                        )?;
                        self.codes = Codes::Dynamic;
                        self.phase = Phase::Codes;
                    }
                }
                Phase::Trailer => {
                    b.align();
                    let mut adler = 0u32;
                    for _ in 0..4 {
                        let Some(byte) = b.take(8) else {
                            return Ok(Inflated::More);
                        };
                        adler = (adler << 8) | byte;
                    }
                    if self.adler.over(&out[..self.len]) != adler {
                        return Err(ZlibError::Adler);
                    }
                    self.phase = Phase::Done;
                    // The whole bytes still held came after the trailer.
                    self.excess += usize::try_from(b.count / 8).map_err(|_| ZlibError::Block)?;
                    b = Bits { acc: 0, count: 0 };
                }
            }
            self.bits = b;
        }
    }

    /// One symbol of the code length alphabet, at position `i` of the
    /// lengths: where the next one goes, or `None` when the bits ran out.
    fn length(&mut self, b: &mut Bits, i: usize) -> Result<Option<usize>, ZlibError> {
        let d = &mut self.dynamic;
        let total = d.nlen + d.ndist;
        let Some(sym) = d.code_lengths.decode(b)?.map(Entry::value) else {
            return Ok(None);
        };
        let (n, value) = match sym {
            0..=15 => (1, u8::try_from(sym).map_err(|_| ZlibError::Block)?),
            16 => {
                if i == 0 {
                    return Err(ZlibError::Block);
                }
                let Some(extra) = b.take(2) else {
                    return Ok(None);
                };
                (3 + small(extra)?, d.lengths[i - 1])
            }
            17 => {
                let Some(extra) = b.take(3) else {
                    return Ok(None);
                };
                (3 + small(extra)?, 0)
            }
            18 => {
                let Some(extra) = b.take(7) else {
                    return Ok(None);
                };
                (11 + small(extra)?, 0)
            }
            _ => return Err(ZlibError::Block),
        };
        if i + n > total {
            return Err(ZlibError::Block);
        }
        d.lengths[i..i + n].fill(value);
        Ok(Some(i + n))
    }

    /// A compressed block's symbols until end-of-block, or until the bits
    /// run out with the input spent (3.2.3): the fast loop first where
    /// `FAST`, then a step at a time to the end of the feed.
    fn symbols<const FAST: bool>(
        &mut self,
        input: &mut Input<'_>,
        out: &mut [u8],
    ) -> Result<Symbols, ZlibError> {
        if FAST {
            self.fast(input, out)?;
        }
        let mut bits = self.bits;
        let mut len = self.len;
        let (lit, dist) = self.tables();
        let ended = loop {
            bits.refill(input);
            let mut b = bits;
            let Some(e) = lit.decode(&mut b)? else {
                break Symbols::Starved;
            };
            match e.kind() {
                Kind::Symbol => {
                    *out.get_mut(len).ok_or(ZlibError::Overrun)? = e.byte();
                    len += 1;
                }
                Kind::EndOfBlock => {
                    bits = b;
                    break Symbols::EndOfBlock;
                }
                Kind::Length => {
                    let i = e.value();
                    let Some(extra) = b.take(u32::from(LEN_EXTRA[i])) else {
                        break Symbols::Starved;
                    };
                    let run = usize::from(LEN_BASE[i]) + small(extra)?;
                    let Some(d) = dist.decode(&mut b)? else {
                        break Symbols::Starved;
                    };
                    let d = d.value();
                    if d >= 30 {
                        return Err(ZlibError::Block);
                    }
                    let Some(extra) = b.take(u32::from(DIST_EXTRA[d])) else {
                        break Symbols::Starved;
                    };
                    let back = usize::from(DIST_BASE[d]) + small(extra)?;
                    copy(out, &mut len, Run(run), Back(back))?;
                }
                Kind::Undefined | Kind::Subtable | Kind::Invalid => {
                    return Err(ZlibError::Block);
                }
            }
            bits = b;
        };
        self.bits = bits;
        self.len = len;
        Ok(ended)
    }

    /// Symbols while the input holds an 8-byte load and the output a pass's
    /// writes, committing the bits, the input and the output at each
    /// symbol's end: each symbol is the one the step machine would decode
    /// from the same bits, with the same bytes written. A refill loads
    /// eight bytes and keeps the whole ones that fit below 64 bits, so at
    /// least 56 are held after it; the bits above `count` are the stream's
    /// next or zero, and are cleared on the way out. End-of-block, a code no
    /// table defines, and a distance past the first byte leave the loop
    /// before the symbol, for the step machine to decide.
    #[inline(always)]
    fn fast(&mut self, input: &mut Input<'_>, out: &mut [u8]) -> Result<(), ZlibError> {
        let (lit, dist) = self.tables();
        let bytes = input.bytes;
        let (mut acc, mut count, mut at, mut len) =
            (self.bits.acc, self.bits.count, input.at, self.len);
        #[cfg(test)]
        let mut decoded = 0usize;
        while out.len() - len >= FAST_OUT {
            let Some(word) = bytes.get(at..).and_then(<[u8]>::first_chunk::<8>) else {
                break;
            };
            acc |= u64::from_le_bytes(*word) << count;
            at += ((63 - count) >> 3) as usize;
            count |= 56;
            let mut e = lit.entry(acc);
            if e.is_symbol() {
                (acc, count) = (acc >> e.len(), count - e.len());
                out[len] = e.byte();
                len += 1;
                e = lit.entry(acc);
                if e.is_symbol() {
                    (acc, count) = (acc >> e.len(), count - e.len());
                    out[len] = e.byte();
                    len += 1;
                    e = lit.entry(acc);
                    if e.is_symbol() {
                        (acc, count) = (acc >> e.len(), count - e.len());
                        out[len] = e.byte();
                        len += 1;
                        #[cfg(test)]
                        {
                            decoded += 3;
                        }
                        continue;
                    }
                    #[cfg(test)]
                    {
                        decoded += 1;
                    }
                }
                #[cfg(test)]
                {
                    decoded += 1;
                }
            }
            if e.kind() != Kind::Length {
                break;
            }
            if count < MATCH_BITS {
                let Some(word) = bytes.get(at..).and_then(<[u8]>::first_chunk::<8>) else {
                    break;
                };
                acc |= u64::from_le_bytes(*word) << count;
                at += ((63 - count) >> 3) as usize;
                count |= 56;
            }
            let (acc0, count0) = (acc, count);
            (acc, count) = (acc >> e.len(), count - e.len());
            let i = e.value();
            let n = u32::from(LEN_EXTRA[i]);
            let run = usize::from(LEN_BASE[i]) + (acc & ((1 << n) - 1)) as usize;
            (acc, count) = (acc >> n, count - n);
            let d = dist.entry(acc);
            let (Some(&extra), Some(&base), true) = (
                DIST_EXTRA.get(d.value()),
                DIST_BASE.get(d.value()),
                d.is_symbol(),
            ) else {
                (acc, count) = (acc0, count0);
                break;
            };
            (acc, count) = (acc >> d.len(), count - d.len());
            let n = u32::from(extra);
            let back = usize::from(base) + (acc & ((1 << n) - 1)) as usize;
            (acc, count) = (acc >> n, count - n);
            if back > len {
                (acc, count) = (acc0, count0);
                break;
            }
            copy_body(out, len, run, back)?;
            len += run;
            #[cfg(test)]
            {
                decoded += 1;
            }
        }
        acc &= (1u64 << count) - 1;
        (self.bits, self.len, input.at) = (Bits { acc, count }, len, at);
        #[cfg(test)]
        FAST_DECODED.with(|c| c.set(c.get() + decoded));
        Ok(())
    }
    /// A stored block's bytes: first those the accumulator holds, then
    /// straight from the input. Whether the block is complete.
    fn stored(
        &mut self,
        left: StoredLeft,
        input: &mut Input<'_>,
        out: &mut [u8],
    ) -> Result<bool, ZlibError> {
        let mut left = left.0;
        // The accumulator is byte-aligned here, so it holds whole bytes.
        while left > 0 {
            let Some(byte) = self.bits.take(8) else {
                break;
            };
            *out.get_mut(self.len).ok_or(ZlibError::Overrun)? =
                u8::try_from(byte).map_err(|_| ZlibError::Block)?;
            self.len += 1;
            left -= 1;
        }
        let n = left.min(input.bytes.len() - input.at);
        // **A loop, not `copy_from_slice`, and that is measured.** With
        // `[u8]` `copy_from_slice` calls in this module, `png.rs` and
        // `Base64::feed`, LLVM compiled `View::put_ascii_run` and
        // `put_narrow_run` differently, their source unchanged, and `ingest2`
        // retired 740.6 M instructions on `cat` against the base's 734.9 M.
        // Written as loops and array stores, its `__TEXT,__text` is the
        // base's byte for byte.
        let dst = out
            .get_mut(self.len..self.len + n)
            .ok_or(ZlibError::Overrun)?;
        for (d, &s) in dst.iter_mut().zip(&input.bytes[input.at..input.at + n]) {
            *d = s;
        }
        input.at += n;
        self.len += n;
        left -= n;
        self.phase = Phase::Stored(StoredLeft(left));
        Ok(left == 0)
    }

    /// After a block's last byte: the next block, or, after the final one,
    /// the check that the caller's buffer is exactly full and the trailer.
    fn end_block(&mut self, out: &[u8]) -> Result<(), ZlibError> {
        self.phase = match self.last {
            Last::No => Phase::Block,
            Last::Yes if self.len != out.len() => return Err(ZlibError::Short),
            Last::Yes => Phase::Trailer,
        };
        Ok(())
    }
}

/// How many bytes a back-reference copies (3.2.5's length).
#[derive(Clone, Copy)]
struct Run(usize);

/// How far behind the write position it copies from (3.2.5's distance);
/// the two are the same width and a swapped pair decodes to plausible
/// garbage, so they do not share a type.
#[derive(Clone, Copy)]
struct Back(usize);

/// A back-reference: `run` bytes from `back` behind the write position
/// (3.2.5), the bytes 3.2.3 says it adds: "the referenced string may
/// overlap the current position", and an overlapping copy repeats.
#[inline(always)]
fn copy(out: &mut [u8], len: &mut usize, run: Run, back: Back) -> Result<(), ZlibError> {
    if back.0 == 0 || back.0 > *len {
        return Err(ZlibError::Distance);
    }
    if run.0 > out.len() - *len {
        return Err(ZlibError::Overrun);
    }
    copy_body(out, *len, run.0, back.0)?;
    *len += run.0;
    Ok(())
}

/// The bytes of a back-reference whose distance and length are in range,
/// written exactly to the run's end and never past it.
///
/// **Eight bytes a move where the distance allows it.** A move of eight
/// bytes from `back` behind reads only bytes already written when `back`
/// is at least eight, so a run of any length -- overlapping its source or
/// not -- is the byte-at-a-time copy's result, eight at a time, the last
/// move ending at the run's end. A distance of one is one byte repeated,
/// stored eight at a time. A distance `d` from two to seven repeats a
/// pattern of `d` bytes, and so does a distance `D`, the multiple of `d`
/// from eight to fourteen, once `D - d` bytes of the run exist: those go a
/// byte at a time and the rest as moves from `D` behind. A run too short
/// for a move goes a byte at a time. The moves are array loads and stores,
/// not `copy_from_slice` (see [`Inflate::stored`]).
#[inline(always)]
fn copy_body(out: &mut [u8], start: usize, run: usize, back: usize) -> Result<(), ZlibError> {
    let end = start + run;
    let mut at = start;
    let mut back = back;
    if back == 1 {
        let v = [out[start - 1]; 8];
        while end - at >= 8 {
            *<&mut [u8; 8]>::try_from(&mut out[at..at + 8]).map_err(|_| ZlibError::Overrun)? = v;
            at += 8;
        }
        while at < end {
            out[at] = v[0];
            at += 1;
        }
        return Ok(());
    }
    if back < 8 {
        let wide = back * 8usize.div_ceil(back);
        let lead = (start + wide - back).min(end);
        while at < lead {
            out[at] = out[at - back];
            at += 1;
        }
        back = wide;
    }
    if end - at >= 8 {
        while end - at > 8 {
            move8(out, at, Back(back))?;
            at += 8;
        }
        // The last move ends at `end`. Any bytes it shares with the one
        // before are written again with the values they already hold: its
        // source is all before `end - 8`, written by then, and at least
        // `D - d` bytes into the run.
        move8(out, end - 8, Back(back))?;
    } else {
        while at < end {
            out[at] = out[at - back];
            at += 1;
        }
    }
    Ok(())
}
/// The eight bytes from `back` behind `at` to `at`; `back` is at least
/// eight, so they are all written already.
#[inline(always)]
fn move8(out: &mut [u8], at: usize, back: Back) -> Result<(), ZlibError> {
    let from = at - back.0;
    let chunk = <[u8; 8]>::try_from(&out[from..from + 8]).map_err(|_| ZlibError::Overrun)?;
    let to = <&mut [u8; 8]>::try_from(&mut out[at..at + 8]).map_err(|_| ZlibError::Overrun)?;
    *to = chunk;
    Ok(())
}

/// A field of at most a few bits as a count.
fn small(v: u32) -> Result<usize, ZlibError> {
    usize::try_from(v).map_err(|_| ZlibError::Block)
}

/// Adler-32's modulus, "the largest prime smaller than 65536" (RFC 1950
/// 9).
const BASE: u32 = 65521;

/// The most bytes whose sums fit a `u32` before the modulo: "The modulo on
/// unsigned long accumulators can be delayed for 5552 bytes" (RFC 1950
/// 8.2). From sums of `BASE - 1` each, 5552 bytes of 255 take the second
/// sum to 4,294,690,200, and a 5553rd past `u32::MAX`. It is 347 steps of
/// sixteen.
const NMAX: usize = 5552;

/// **Adler-32 carried over the output a whole block at a time** (RFC 1950
/// 8.2): the two sums, each below [`BASE`], over the first `summed` bytes,
/// which are always whole [`NMAX`] blocks. Those are the blocks
/// [`adler_update`] splits one whole buffer into, so the sums and the work
/// are the whole buffer's, done a block at a time.
#[derive(Clone, Copy)]
struct Adler {
    s1: u32,
    s2: u32,
    /// Bytes of the output the sums are over.
    summed: usize,
}

impl Adler {
    /// Over no bytes: the sums start at 1 and 0.
    const NEW: Adler = Adler {
        s1: 1,
        s2: 0,
        summed: 0,
    };

    /// The sums carried over the whole blocks of `written` not yet summed;
    /// the bytes past the last whole block wait for more.
    fn carry(&mut self, written: &[u8]) {
        let whole = (written.len() - self.summed) / NMAX * NMAX;
        if whole > 0 {
            let to = self.summed + whole;
            (self.s1, self.s2) = adler_update(self.s1, self.s2, &written[self.summed..to]);
            self.summed = to;
        }
    }

    /// The checksum of all of `written`: the carried sums over the rest.
    fn over(&self, written: &[u8]) -> u32 {
        let (s1, s2) = adler_update(self.s1, self.s2, &written[self.summed..]);
        (s2 << 16) | s1
    }
}

/// Adler-32 (RFC 1950 8.2), over the inflated bytes.
#[cfg(test)]
fn adler32(bytes: &[u8]) -> u32 {
    let (s1, s2) = adler_update(1, 0, bytes);
    (s2 << 16) | s1
}

/// The two sums of 8.2, each below [`BASE`], carried over `bytes`.
///
/// **Sixteen bytes a step, with the modulo once a [`NMAX`] block.** Over a
/// block of `n` bytes the first sum gains every byte and the second gains
/// `n` times the first sum it started with plus each byte weighted by how
/// many sums follow it, `n - j` for the byte at `j`. Sixteen lanes keep
/// each lane's byte sum and the sum of those sums before each step, and
/// the weights are put back once a block: the byte in lane `i` of step `t`
/// of `k` is weighted `16 (k - t) - i`. A lane's sum of sums is at most
/// 255 * 347 * 346 / 2, below 2^24, and the block's second sum is the one
/// the RFC's bound is for: from sums of `BASE - 1` and 5552 bytes of 255
/// it is 4,294,690,200, and a block of 348 steps would wrap it. The few
/// bytes past the last whole step go one at a time.
fn adler_update(mut s1: u32, mut s2: u32, bytes: &[u8]) -> (u32, u32) {
    use core::simd::Simd;
    use core::simd::num::SimdUint as _;
    const LANES: usize = 16;
    const WEIGHT: Simd<u32, LANES> =
        Simd::from_array([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]);
    for block in bytes.chunks(NMAX) {
        let (steps, tail) = block.as_chunks::<LANES>();
        let mut sum = Simd::<u32, LANES>::splat(0);
        let mut sums = Simd::<u32, LANES>::splat(0);
        for step in steps {
            sums += sum;
            sum += Simd::<u8, LANES>::from_array(*step).cast::<u32>();
        }
        let n = u32::try_from(steps.len() * LANES).unwrap_or(u32::MAX);
        let bytes_sum = sum.reduce_sum();
        let weighted = 16 * (sums.reduce_sum() + bytes_sum) - (sum * WEIGHT).reduce_sum();
        // Below 2^32 exactly when the block is at most NMAX bytes: the
        // second sum's bound, which the RFC's 5552 is.
        let b = s2.wrapping_add(n.wrapping_mul(s1)).wrapping_add(weighted);
        s1 = (s1 + bytes_sum) % BASE;
        s2 = b % BASE;
        for &x in tail {
            s1 += u32::from(x);
            s2 += s1;
        }
        s1 %= BASE;
        s2 %= BASE;
    }
    (s1, s2)
}

/// The lookup tables against the canonical walk, which stays as the oracle:
/// every slot of every table, and every decode at the bit counts a step can
/// meet, over the fixed codes and generated dynamic ones -- complete and
/// incomplete, with codes longer than a table reads.
#[cfg(test)]
mod tests {
    // The no_std crate's tests run hosted: the checks below build buffers.
    extern crate std;
    use super::*;

    /// A xorshift, so every set is the same on every run.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        fn below(&mut self, n: usize) -> usize {
            usize::try_from(self.next() % u64::try_from(n).expect("small")).expect("small")
        }
    }

    /// Whether a generated set is filled to a complete code.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Fill {
        Complete,
        AsDrawn,
    }

    /// A code's Kraft sum in units of 2^-15: 32,768 is complete.
    fn kraft(lengths: &[u8]) -> u32 {
        lengths
            .iter()
            .filter(|&&l| l != 0)
            .map(|&l| 1u32 << (15 - u32::from(l)))
            .sum()
    }

    /// Lengths drawn from 0..=15, lengthened at random until the set is not
    /// over-subscribed, which leaves most codes long; then, for
    /// [`Fill::Complete`], unused symbols given codes and codes shortened
    /// until the sum is one.
    fn draw(rng: &mut Rng, out: &mut [u8], fill: Fill) {
        for l in out.iter_mut() {
            *l = if rng.below(4) == 0 {
                0
            } else {
                u8::try_from(1 + rng.below(15)).expect("small")
            };
        }
        while kraft(out) > 1 << 15 {
            let i = rng.below(out.len());
            if (1..15).contains(&out[i]) {
                out[i] += 1;
            }
        }
        if fill == Fill::AsDrawn {
            return;
        }
        while kraft(out) < 1 << 15 {
            let left = (1u32 << 15) - kraft(out);
            let i = rng.below(out.len());
            let l = u32::from(out[i]);
            if l == 0 {
                out[i] = 15;
            } else if l > 1 && 1u32 << (15 - l) <= left {
                out[i] -= 1;
            }
        }
    }

    /// The root widths the sets are drawn to reach past.
    const LIT_FAST: usize = 10;
    const DIST_FAST: usize = 8;

    /// A canonical Huffman code as the specification defines it (3.2.2):
    /// how many codes there are of each length, and the symbols in code
    /// order. The tables' oracle.
    struct Code<const N: usize> {
        count: [u16; MAX_BITS + 1],
        symbol: [u16; N],
    }

    impl<const N: usize> Code<N> {
        /// The code from a length per symbol, refused as [`counts`] refuses
        /// the set.
        fn build(lengths: &[u8], unused: Unused) -> Result<Code<N>, ZlibError> {
            let Counts { count, .. } = counts(lengths, unused)?;
            let mut code = Code {
                count,
                symbol: [0; N],
            };
            let mut offs = [0usize; MAX_BITS + 2];
            for len in 1..=MAX_BITS {
                offs[len + 1] = offs[len] + usize::from(count[len]);
            }
            for (i, &l) in lengths.iter().enumerate() {
                if l != 0 {
                    let at = &mut offs[usize::from(l)];
                    *code.symbol.get_mut(*at).ok_or(ZlibError::Block)? =
                        u16::try_from(i).expect("small");
                    *at += 1;
                }
            }
            Ok(code)
        }

        /// One symbol, a bit at a time out of `bits`: at each length,
        /// `first` is the first code of that length and `index` where its
        /// symbols start. `Ok(None)` when the code runs past the bits held;
        /// a walk of fifteen held bits that finds no symbol is refused.
        fn decode(&self, bits: &mut Bits) -> Result<Option<u16>, ZlibError> {
            let mut acc = bits.acc;
            let mut code = 0i32;
            let mut first = 0i32;
            let mut index = 0i32;
            for len in 1..=MAX_BITS {
                code |= i32::from(acc & 1 != 0);
                acc >>= 1;
                let count = i32::from(self.count[len]);
                if code - count < first {
                    let used = u32::try_from(len).expect("small");
                    if used > bits.count {
                        return Ok(None);
                    }
                    bits.acc >>= used;
                    bits.count -= used;
                    let at = usize::try_from(index + (code - first)).expect("in range");
                    return self
                        .symbol
                        .get(at)
                        .copied()
                        .map(Some)
                        .ok_or(ZlibError::Block);
                }
                index += count;
                first += count;
                first <<= 1;
                code <<= 1;
            }
            if bits.count < 15 {
                Ok(None)
            } else {
                Err(ZlibError::Block)
            }
        }
    }

    /// The symbol an entry decodes to, as the walk names it.
    fn symbol(e: Entry, alphabet: Alphabet) -> u16 {
        let v = u16::try_from(e.value()).expect("small");
        match (alphabet, e.kind()) {
            (Alphabet::LitLen, Kind::Length) => 257 + v,
            (Alphabet::LitLen, Kind::EndOfBlock) => 256,
            _ => v,
        }
    }

    /// The table of a set, or `None` where its subtables pass `LEN`, which
    /// only an incomplete set the fixed distance code's rule accepts can
    /// do. The sets below are drawn incomplete too, so the walk is checked
    /// against [`Kind::Invalid`] on wider tables than any block reads.
    fn table<const ROOT: u32, const LEN: usize>(
        lengths: &[u8],
        alphabet: Alphabet,
    ) -> Option<std::boxed::Box<Table<ROOT, LEN>>> {
        let mut t = std::boxed::Box::new(Table::<ROOT, LEN>::EMPTY);
        t.fill(lengths, Unused::Any, alphabet).ok().map(|()| t)
    }

    /// Every root slot holds what the walk finds in the slot's own bits:
    /// the symbol and its length where a code of at most the root's width
    /// begins them, a subtable or [`Kind::Invalid`] where none does.
    fn slots_agree<const ROOT: u32, const LEN: usize, const N: usize>(
        lengths: &[u8],
        alphabet: Alphabet,
    ) -> usize {
        let Some(t) = table::<ROOT, LEN>(lengths, alphabet) else {
            assert!(kraft(lengths) < 1 << 15, "a complete set fits: {lengths:?}");
            return 0;
        };
        let walk = Code::<N>::build(lengths, Unused::Any).expect("an accepted set");
        for (i, &e) in t.e[..1usize << ROOT].iter().enumerate() {
            let mut b = Bits {
                acc: u64::try_from(i).expect("small"),
                count: ROOT,
            };
            match walk.decode(&mut b) {
                Ok(Some(sym)) => {
                    assert_eq!(symbol(e, alphabet), sym, "slot {i:#b} of {lengths:?}");
                    assert_eq!(e.len(), ROOT - b.count, "slot {i:#b} of {lengths:?}");
                }
                Ok(None) => assert!(
                    matches!(e.kind(), Kind::Subtable | Kind::Invalid),
                    "slot {i:#b} of {lengths:?}"
                ),
                Err(e) => panic!("{e:?} on {ROOT} held bits"),
            }
        }
        1
    }

    /// The bit counts a decode can meet: none, fewer than any code, about a
    /// table's width, fewer than fifteen and more, and a full accumulator.
    const COUNTS: [u32; 12] = [0, 1, 4, 7, 8, 9, 10, 11, 14, 15, 16, 63];

    /// The table's verdict and the bits it leaves equal the walk's for
    /// every pattern of the next fifteen bits at every count: the symbol,
    /// `Ok(None)` short of bits, and `Err(Block)` on fifteen bits that
    /// spell no code.
    fn decodes_agree<const ROOT: u32, const LEN: usize, const N: usize>(
        lengths: &[u8],
        alphabet: Alphabet,
    ) -> usize {
        let Some(t) = table::<ROOT, LEN>(lengths, alphabet) else {
            assert!(kraft(lengths) < 1 << 15, "a complete set fits: {lengths:?}");
            return 0;
        };
        let walk = Code::<N>::build(lengths, Unused::Any).expect("an accepted set");
        for count in COUNTS {
            let held = count.min(15);
            for p in 0..1u64 << held {
                let acc = if count == 63 {
                    p | ((p.wrapping_mul(0x9e37_79b9_7f4a_7c15) << 15) >> 1)
                } else {
                    p
                };
                let (mut a, mut b) = (Bits { acc, count }, Bits { acc, count });
                let mine = t.decode(&mut a).map(|o| o.map(|e| symbol(e, alphabet)));
                assert_eq!(
                    mine,
                    walk.decode(&mut b),
                    "{p:#b} at {count} of {lengths:?}"
                );
                assert_eq!((a.acc, a.count), (b.acc, b.count), "{p:#b} at {count}");
            }
        }
        1
    }

    /// The sets: the fixed codes, a single one-bit distance code and none
    /// (3.2.7), and generated literal/length and distance sets of every
    /// size, complete and as drawn.
    fn each_set(mut check: impl FnMut(&[u8], &[u8])) {
        check(&FIXED_LIT_LENGTHS, &[5u8; 30]);
        check(&FIXED_LIT_LENGTHS, &[1]);
        check(&FIXED_LIT_LENGTHS, &[0, 1]);
        check(&FIXED_LIT_LENGTHS, &[0]);
        let mut rng = Rng(0x2545_f491_4f6c_dd1d);
        for k in 0..48 {
            let fill = if k % 2 == 0 {
                Fill::Complete
            } else {
                Fill::AsDrawn
            };
            let mut lit = [0u8; MAX_LIT];
            let mut dist = [0u8; 30];
            let nlit = 257 + rng.below(30);
            let ndist = 1 + rng.below(30);
            draw(&mut rng, &mut lit[..nlit], fill);
            draw(&mut rng, &mut dist[..ndist], fill);
            check(&lit[..nlit], &dist[..ndist]);
        }
    }

    #[test]
    fn the_sets_reach_codes_past_each_table_and_incomplete_codes() {
        // The positive control: a table whose sets all fit it never takes
        // the walk, and agreeing there would test nothing.
        let (mut long_lit, mut long_dist, mut incomplete, mut sets) = (0, 0, 0, 0);
        each_set(|lit, dist| {
            sets += 1;
            long_lit += usize::from(lit.iter().any(|&l| usize::from(l) > LIT_FAST));
            long_dist += usize::from(dist.iter().any(|&l| usize::from(l) > DIST_FAST));
            incomplete += usize::from(kraft(lit) < 1 << 15);
            incomplete += usize::from(kraft(dist) < 1 << 15);
        });
        assert_eq!(sets, 52);
        assert!(
            long_lit >= 24,
            "{long_lit} literal sets past {LIT_FAST} bits"
        );
        assert!(
            long_dist >= 12,
            "{long_dist} distance sets past {DIST_FAST} bits"
        );
        assert!(incomplete >= 24, "{incomplete} incomplete sets");
    }

    /// A dynamic block's literal/length and distance codes are complete,
    /// empty or a single one-bit code (3.2.7); its code length code is
    /// complete; the fixed distance code may leave any code unused. The
    /// verdict on each set is read from its Kraft sum.
    #[test]
    fn a_dynamic_code_is_complete_empty_or_one_bit() {
        let mut refused = 0;
        each_set(|lit, dist| {
            for set in [lit, dist] {
                let codes: std::vec::Vec<u8> = set.iter().copied().filter(|&l| l != 0).collect();
                let complete = kraft(set) == 1 << 15;
                let one_bit = complete || codes.is_empty() || codes == [1];
                let built = Code::<MAX_LIT>::build(set, Unused::OneBitCode);
                assert_eq!(built.is_ok(), one_bit, "{set:?}");
                let built = Code::<MAX_LIT>::build(set, Unused::Nothing);
                assert_eq!(built.is_ok(), complete, "{set:?}");
                assert!(Code::<MAX_LIT>::build(set, Unused::Any).is_ok(), "{set:?}");
                refused += usize::from(!one_bit);
            }
        });
        // The positive control: the generated incomplete sets reach the
        // refusal.
        assert!(refused >= 40, "{refused} sets refused");
        assert!(Code::<MAX_LIT>::build(&[1, 1, 1], Unused::Any).is_err());
    }

    #[test]
    fn every_slot_holds_what_the_canonical_walk_finds() {
        let mut checked = 0;
        each_set(|lit, dist| {
            checked += slots_agree::<10, 1567, MAX_LIT>(lit, Alphabet::LitLen);
            checked += slots_agree::<8, 799, MAX_DIST>(dist, Alphabet::Other);
        });
        // The control: the drawn sets reach the tables, not only the skip.
        assert!(checked >= 90, "{checked} sets checked");
    }

    #[test]
    fn the_lookup_decodes_as_the_walk_at_every_bit_count() {
        let mut checked = 0;
        each_set(|lit, dist| {
            checked += decodes_agree::<10, 1567, MAX_LIT>(lit, Alphabet::LitLen);
            checked += decodes_agree::<8, 799, MAX_DIST>(dist, Alphabet::Other);
        });
        assert!(checked >= 90, "{checked} sets checked");
    }

    #[test]
    fn the_fixed_tables_are_the_fixed_codes() {
        // 3.2.6's own rows: literal 0 is 00110000, 144 is 110010000, 256
        // is 0000000 and 280 is 11000000, each read from its first bit.
        let rows: [(usize, u16, usize); 4] = [
            (0, 0b0011_0000, 8),
            (144, 0b1_1001_0000, 9),
            (256, 0, 7),
            (280, 0b1100_0000, 8),
        ];
        for (sym, code, len) in rows {
            let mut rev = 0usize;
            for k in 0..len {
                rev |= usize::from((code >> (len - 1 - k)) & 1) << k;
            }
            assert_eq!(
                FIXED_LIT.e[rev],
                entry_for(Alphabet::LitLen, sym, len),
                "{sym}"
            );
        }
        assert_eq!(FIXED_DIST.e[0b11111].kind(), Kind::Invalid);
        assert_eq!(FIXED_DIST.e[0b10000], Entry::new(Kind::Symbol, 1, 5));
        // 286 and 287 have codes, refused once read: 11000110 and 11000111.
        assert_eq!(FIXED_LIT.e[0b0110_0011].kind(), Kind::Undefined);
        assert_eq!(FIXED_LIT.e[0b1110_0011].value(), 287);
    }

    /// **The trailer's feed sums none of the blocks an earlier feed
    /// carried**: each feed first carries Adler-32 over the whole blocks
    /// the feeds before it wrote, so a byte of such a block changed after
    /// it was carried is not read again at the trailer, and the trailer's
    /// feed sums less than a block of the earlier bytes. The first feeds
    /// write a whole block a byte at a time, the next carries it and
    /// inflates the rest. Fails if the trailer's feed sums the whole
    /// output: the changed byte is refused as `Adler`.
    #[test]
    fn the_trailer_feed_sums_none_of_the_blocks_carried_before_it() {
        let (z, n) = icat_streams().swap_remove(0);
        assert!(n > NMAX, "the root frame is past a block: {n} bytes");
        let (body, trailer) = z.split_at(z.len() - 4);
        let mut inflate = Inflate::NEW;
        let mut out = std::vec![0u8; n];
        let mut at = 0;
        while inflate.written() < NMAX {
            assert_eq!(inflate.feed(&body[at..=at], &mut out), Ok(Inflated::More));
            at += 1;
        }
        assert_eq!(inflate.feed(&body[at..], &mut out), Ok(Inflated::More));
        assert_eq!(inflate.written(), n);
        out[0] ^= 0xff;
        assert_eq!(inflate.feed(trailer, &mut out), Ok(Inflated::Done));
        assert_eq!(inflate.finish(), Ok(()));
    }

    /// **The carry sums whole blocks and the rest waits**: over a written
    /// prefix that grows, [`Adler::carry`] leaves its sums over the most
    /// whole [`NMAX`] blocks it holds, the split [`adler_update`] makes of
    /// one whole buffer, and [`Adler::over`] finishes them to the prefix's
    /// Adler-32. Fails if the carry sums past the last whole block.
    #[test]
    fn the_carry_sums_whole_blocks_and_the_rest_waits() {
        let bytes = adler_bytes(7, 3 * NMAX + 100, 0);
        for len in [
            0,
            1,
            NMAX - 1,
            NMAX,
            NMAX + 1,
            2 * NMAX + 17,
            3 * NMAX + 100,
        ] {
            let mut adler = Adler::NEW;
            for cut in [len / 3, len / 2, len] {
                adler.carry(&bytes[..cut]);
                assert_eq!(
                    adler.summed,
                    cut / NMAX * NMAX,
                    "{len} bytes, carried at {cut}"
                );
            }
            assert_eq!(
                adler.over(&bytes[..len]),
                adler32(&bytes[..len]),
                "{len} bytes"
            );
        }
    }

    /// The state is the dynamic tables and a few words: a restart writes
    /// the words alone.
    #[test]
    fn the_state_is_its_tables_and_a_few_words() {
        assert_eq!(core::mem::size_of::<Inflate>(), 4136);
    }

    /// Complete codes of every alphabet size with codes to fifteen bits,
    /// drawn and built shapes, fit the product's tables: the subtable
    /// bounds are met by every code a dynamic block can send.
    #[test]
    fn the_subtables_fit_their_bounds_on_the_largest_shapes() {
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        let mut deep = 0;
        for k in 0..240 {
            let mut lit = [0u8; 286];
            let mut dist = [0u8; 30];
            let nlit = 257 + k % 30;
            let ndist = 2 + k % 29;
            draw(&mut rng, &mut lit[..nlit], Fill::Complete);
            draw(&mut rng, &mut dist[..ndist], Fill::Complete);
            let mut t = std::boxed::Box::new(Lit::EMPTY);
            t.fill(&lit[..nlit], Unused::OneBitCode, Alphabet::LitLen)
                .expect("a complete code fits");
            let mut t = std::boxed::Box::new(Dist::EMPTY);
            t.fill(&dist[..ndist], Unused::OneBitCode, Alphabet::Other)
                .expect("a complete code fits");
            deep += usize::from(lit.iter().any(|&l| l > 10));
        }
        // Built shapes: one code of each length from one to fourteen and
        // the rest of the space in fifteen-bit codes, spread over the most
        // roots, at every alphabet size.
        for n in [30usize, 286] {
            for top in 11..=15u8 {
                let mut l = std::vec![0u8; n];
                let mut i = 0;
                for len in 1..top {
                    if i + 2 < n && kraft(&l) + (1 << (15 - u32::from(len))) < 1 << 15 {
                        l[i] = len;
                        i += 1;
                    }
                }
                while i < n && kraft(&l) < 1 << 15 {
                    l[i] = 15;
                    i += 1;
                }
                if kraft(&l) != 1 << 15 {
                    continue;
                }
                if n == 30 {
                    let mut t = std::boxed::Box::new(Dist::EMPTY);
                    t.fill(&l, Unused::OneBitCode, Alphabet::Other)
                        .expect("fits");
                } else {
                    let mut t = std::boxed::Box::new(Lit::EMPTY);
                    t.fill(&l, Unused::OneBitCode, Alphabet::LitLen)
                        .expect("fits");
                }
                deep += 1;
            }
        }
        assert!(deep >= 200, "{deep} shapes past the root");
    }

    /// Bytes deflate finds every kind of match in: runs, short periods of
    /// one to seven, text, and stretches repeated from far back.
    fn stream_data(len: usize, seed: u64) -> std::vec::Vec<u8> {
        let mut rng = Rng(seed | 1);
        let mut v = std::vec::Vec::with_capacity(len);
        while v.len() < len {
            match rng.below(5) {
                0 => v.push(rng.next().to_le_bytes()[2]),
                1 => {
                    let b = rng.next().to_le_bytes()[3];
                    v.extend(std::iter::repeat_n(b, rng.below(300)));
                }
                2 if !v.is_empty() => {
                    let d = 1 + rng.below(7.min(v.len()));
                    for _ in 0..rng.below(200) {
                        v.push(v[v.len() - d]);
                    }
                }
                3 if v.len() > 40 => {
                    let back = 1 + rng.below(v.len().min(32_768));
                    let start = v.len() - back;
                    for i in 0..rng.below(258) {
                        v.push(v[start + i]);
                    }
                }
                _ => v.extend_from_slice(b"the quick brown fox "),
            }
        }
        v.truncate(len);
        v
    }

    /// The icat recording's `o=z` streams, decoded from its untouched bytes
    /// by baud's own base64, each with the bytes it inflates to.
    fn icat_streams() -> std::vec::Vec<(std::vec::Vec<u8>, usize)> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tools/tests/recordings/kitty/icat-logo-dark-140.raw");
        let raw = std::fs::read(path).expect("the recording");
        let find = |hay: &[u8], n: &[u8]| hay.windows(n.len()).position(|w| w == n);
        let mut v = std::vec::Vec::new();
        let mut at = 0;
        while let Some(s) = find(&raw[at..], b"\x1b_G") {
            let body = at + s + 3;
            let end = body + find(&raw[body..], b"\x1b\\").expect("a terminator");
            at = end + 2;
            let cmd = &raw[body..end];
            let Some(semi) = cmd.iter().position(|&b| b == b';') else {
                continue;
            };
            let keys = core::str::from_utf8(&cmd[..semi]).expect("ASCII");
            if !keys.split(',').any(|kv| kv == "o=z") {
                continue;
            }
            let key = |k: &str| -> usize {
                keys.split(',')
                    .find_map(|kv| kv.strip_prefix(k)?.strip_prefix('='))
                    .map_or(0, |v| v.parse().expect("a number"))
            };
            let px = if key("f") == 24 { 3 } else { 4 };
            let mut z = std::vec![0u8; cmd.len()];
            let mut b64 = crate::Base64::NEW;
            let fed = b64.feed(&cmd[semi + 1..], &mut z).expect("base64");
            z.truncate(fed.wrote);
            z.extend_from_slice(b64.finish().expect("whole").as_slice());
            v.push((z, key("s") * key("v") * px));
        }
        v
    }

    /// A stream fed in reads of `read` bytes, through the fast loop or the
    /// step machine alone: the verdict, the bytes and the excess.
    fn inflate_by(
        z: &[u8],
        n: usize,
        read: usize,
        fast: Fast,
    ) -> (Result<(), ZlibError>, std::vec::Vec<u8>, usize) {
        let mut inflate = Inflate::NEW;
        let mut out = std::vec![0u8; n];
        for chunk in z.chunks(read) {
            let r = match fast {
                Fast::On => inflate.feed(chunk, &mut out),
                Fast::Off => inflate.feed_steps(chunk, &mut out),
            };
            if r.is_err() {
                break;
            }
        }
        (inflate.finish(), out, inflate.excess())
    }

    /// Whether a feed runs the fast loop.
    #[derive(Clone, Copy)]
    enum Fast {
        On,
        Off,
    }

    /// The fast loop and the step machine agree on every verdict, every
    /// byte and every excess: the icat streams at one read and at 1536,
    /// every eighth one damaged at every 97th bit and cut at ten points,
    /// and generated streams at every level, with and without trailing
    /// bytes. The control: the fast loop decoded the symbols.
    #[test]
    fn the_fast_loop_and_the_step_machine_agree_on_every_stream() {
        let mut cases: std::vec::Vec<(std::vec::Vec<u8>, usize)> = std::vec::Vec::new();
        let icat = icat_streams();
        assert_eq!(icat.len(), 320);
        for (i, (z, n)) in icat.iter().enumerate() {
            cases.push((z.clone(), *n));
            if i % 8 == 0 {
                for bit in (0..z.len() * 8).step_by(97) {
                    let mut d = z.clone();
                    d[bit / 8] ^= 1 << (bit % 8);
                    cases.push((d, *n));
                }
                for k in 0..10 {
                    cases.push((z[..z.len() * k / 10].to_vec(), *n));
                }
            }
        }
        for level in 0..=10u8 {
            for (len, seed) in [(0, 1), (1, 2), (300, 3), (5000, 4), (70_000, 5)] {
                let data = stream_data(len, seed + u64::from(level));
                let mut z = miniz_oxide::deflate::compress_to_vec_zlib(&data, level);
                cases.push((z.clone(), len));
                z.extend_from_slice(b"after");
                cases.push((z, len));
            }
        }
        let before = FAST_DECODED.with(core::cell::Cell::get);
        for (z, n) in &cases {
            for read in [z.len().max(1), 1536] {
                assert_eq!(
                    inflate_by(z, *n, read, Fast::On),
                    inflate_by(z, *n, read, Fast::Off),
                    "{} bytes at reads of {read}",
                    z.len()
                );
            }
        }
        let decoded = FAST_DECODED.with(core::cell::Cell::get) - before;
        assert!(decoded > 500_000, "the fast loop decoded {decoded} symbols");
    }
    /// Adler-32 as 8.2 defines it, both sums reduced at every byte, from
    /// any pair of sums: the oracle for [`adler_update`].
    fn adler_per_byte(mut s1: u32, mut s2: u32, bytes: &[u8]) -> (u32, u32) {
        for &x in bytes {
            s1 = (s1 + u32::from(x)) % 65521;
            s2 = (s2 + s1) % 65521;
        }
        (s1, s2)
    }

    /// Bytes for the checksum: random, all 255 (the largest sums), or
    /// 255 with random bytes among them.
    fn adler_bytes(seed: u64, len: usize, kind: u8) -> std::vec::Vec<u8> {
        let mut rng = Rng(seed | 1);
        (0..len)
            .map(|_| {
                let r = rng.next().to_le_bytes()[3];
                match kind % 3 {
                    0 => r,
                    1 => 255,
                    _ if r < 32 => r,
                    _ => 255,
                }
            })
            .collect()
    }

    #[test]
    fn adler_32_defers_the_modulo_no_further_than_its_sums_fit() {
        // From the largest sums a pair can hold, 255s fill a `u32` second
        // sum in exactly NMAX bytes: one block more would wrap it.
        for len in [
            NMAX - 1,
            NMAX,
            NMAX + 1,
            2 * NMAX,
            2 * NMAX + 1,
            3 * NMAX + 17,
        ] {
            let ff = std::vec![255u8; len];
            assert_eq!(
                adler_update(65520, 65520, &ff),
                adler_per_byte(65520, 65520, &ff),
                "{len} bytes of 255 from the largest sums"
            );
        }
        // Every length up to well past a step, and across each block edge.
        for len in (0..200)
            .chain(NMAX - 20..NMAX + 20)
            .chain(2 * NMAX - 20..2 * NMAX + 20)
        {
            for kind in 0..3 {
                let b = adler_bytes(0x9e37_79b9 ^ u64::try_from(len).expect("small"), len, kind);
                assert_eq!(
                    adler_update(1, 0, &b),
                    adler_per_byte(1, 0, &b),
                    "{len}, {kind}"
                );
                assert_eq!(
                    adler_update(65520, 65520, &b),
                    adler_per_byte(65520, 65520, &b),
                    "{len}, {kind}, from the largest sums"
                );
            }
        }
        // RFC 1950 8.2: bytes a, b, c make the second sum 3a + 2b + c + 3.
        assert_eq!(
            adler32(&[7, 11, 13]),
            ((3 * 7 + 2 * 11 + 13 + 3) << 16) | (1 + 7 + 11 + 13)
        );
    }

    /// A back-reference a byte at a time, as 3.2.3 adds it.
    fn copy_per_byte(out: &mut [u8], len: usize, run: usize, back: usize) {
        for i in len..len + run {
            out[i] = out[i - back];
        }
    }

    #[test]
    fn a_back_reference_copies_as_a_byte_at_a_time_at_every_distance() {
        let mut rng = Rng(0x5851_f42d_4c95_7f2d);
        let mut seen = std::vec::Vec::new();
        for back in 1..=40 {
            for run in (3..=40).chain([63, 64, 65, 127, 128, 129, 255, 256, 257, 258]) {
                // Room before the write position for the distance, and a
                // byte past the run that must stay as it was.
                let len = back + rng.below(8);
                let mut a = std::vec![0u8; len + run + 1];
                for b in &mut a {
                    *b = rng.next().to_le_bytes()[5];
                }
                let mut b = a.clone();
                let mut at = len;
                let limit = len + run;
                copy(&mut a[..=limit], &mut at, Run(run), Back(back)).expect("in range");
                copy_per_byte(&mut b, len, run, back);
                assert_eq!(at, len + run);
                assert_eq!(a, b, "run {run} from {back} back");
                seen.push(back);
            }
        }
        // The control: distances below, at and past each move's width,
        // with runs longer than the distance.
        assert!(seen.contains(&7) && seen.contains(&8) && seen.contains(&16));
        // Refusals stay where they were.
        let mut out = [0u8; 8];
        let mut at = 2;
        assert_eq!(
            copy(&mut out, &mut at, Run(3), Back(3)),
            Err(ZlibError::Distance)
        );
        assert_eq!(
            copy(&mut out, &mut at, Run(7), Back(1)),
            Err(ZlibError::Overrun)
        );
        assert_eq!(at, 2);
    }

    proptest::proptest! {
        /// Adler-32 equals 8.2's per-byte definition on any bytes, from
        /// the start and from the largest sums.
        #[test]
        fn adler_32_equals_its_per_byte_definition(
            seed in proptest::prelude::any::<u64>(),
            len in 0usize..3 * NMAX + 100,
            kind in 0u8..3,
            s1 in 0u32..65521,
            s2 in 0u32..65521,
        ) {
            let b = adler_bytes(seed, len, kind);
            proptest::prop_assert_eq!(adler_update(1, 0, &b), adler_per_byte(1, 0, &b));
            proptest::prop_assert_eq!(adler_update(s1, s2, &b), adler_per_byte(s1, s2, &b));
        }

        /// A back-reference of any length from any distance copies as a
        /// byte at a time, and leaves the byte past it alone.
        #[test]
        fn a_back_reference_equals_its_per_byte_copy(
            seed in proptest::prelude::any::<u64>(),
            back in 1usize..=300,
            more in 0usize..40,
            run in 3usize..=258,
        ) {
            let len = back + more;
            let mut a = adler_bytes(seed, len + run + 1, 0);
            let mut b = a.clone();
            let mut at = len;
            copy(&mut a[..len + run], &mut at, Run(run), Back(back)).expect("in range");
            copy_per_byte(&mut b, len, run, back);
            proptest::prop_assert_eq!(at, len + run);
            proptest::prop_assert_eq!(a, b);
        }
    }
}
