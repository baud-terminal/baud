//! **The wire: requests into an outbox, replies, events and errors read
//! from borrowed bytes.** Every integer is little-endian, because baud
//! sends `l` as its byte order in the connection setup.
//!
//! A request is written whole or not at all: its encoder sizes it before
//! writing a byte, and one that does not fit the server's limit is refused
//! with `TooLong`. A decoder checks every length it reads before it hands
//! anything out, so a short or inconsistent message is `Malformed` and
//! never a panic.

use alloc::vec::Vec;
use core::marker::PhantomData;

/// An extension's major opcode, which QueryExtension reports.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct MajorOpcode(pub u8);

/// A request's minor opcode within its extension; for a core request, its
/// opcode.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct MinorOpcode(pub u8);

/// An extension's first event code, which QueryExtension reports; the
/// extension's events are numbered from it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct FirstEvent(pub u8);

/// A length in bytes.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct WireLen(pub usize);

/// How many file descriptors travel beside a request's bytes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct FdCount(pub u8);

/// The longest request the server takes, in 4-byte units: the setup's
/// `maximum_request_length`, or BigReqEnable's once BIG-REQUESTS is on.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct MaxRequest(pub u32);

/// What an encoder wrote: the file descriptors the transport sends beside
/// this request's bytes, on the same send.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Encoded {
    /// The descriptors this request carries.
    pub fds: FdCount,
}

/// A request longer than `MaxRequest`, even in the BIG-REQUESTS form.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TooLong;

/// Bytes that do not decode as what they were read as.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Malformed {
    /// Fewer bytes than the message's own lengths require.
    Short {
        /// The bytes the message needs.
        need: WireLen,
        /// The bytes there were.
        have: WireLen,
    },
    /// A length inside the message that its own frame cannot hold.
    BadLength,
    /// A first byte, or an error's code, that is not this message's.
    WrongCode,
}

/// A request: its opcode, its reply, and its encoder.
pub trait Request {
    /// The minor opcode; for a core request, the opcode.
    const MINOR: MinorOpcode;
    /// The reply's decoder, or `()` when the request has no reply.
    type Reply<'b>;
    /// Appends the request to `out`: header, padding, length, and the
    /// BIG-REQUESTS extended length when the request needs it.
    fn encode(&self, out: &mut Outbox, major: MajorOpcode) -> Result<Encoded, TooLong>;
}

/// A reply's decoder: what a `Cookie` opens its reply through.
pub trait Reply<'b>: Sized {
    /// Decodes the reply from its bytes, its 32 and the length its header
    /// gives.
    fn parse(bytes: &'b [u8]) -> Result<Self, Malformed>;
}

/// A resource id: the 32-bit value the client allocates from its base and
/// mask, and the wire carries.
pub trait Xid: Sized {
    /// The id the value `id` names.
    fn from_wire(id: XidValue) -> Self;
}

/// An error's code: a core error's, or an extension's counted from its
/// first error.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ErrorCode(pub u8);

/// A resource id as the wire carries it: what the allocator hands out and
/// each resource type is made from.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct XidValue(pub u32);

/// A Generic Event's type within its extension.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct GenericType(pub u16);

/// A list element: decoded from the front of `bytes`, with the bytes it
/// used.
pub trait Item<'b>: Sized {
    /// Decodes one element from the front of `bytes`.
    fn read(bytes: &'b [u8]) -> Result<(Self, usize), Malformed>;
}

macro_rules! item {
    ($($t:ty),*) => {$(
        impl<'b> Item<'b> for $t {
            fn read(bytes: &'b [u8]) -> Result<(Self, usize), Malformed> {
                const N: usize = core::mem::size_of::<$t>();
                let mut a = [0u8; N];
                a.copy_from_slice(bytes.get(..N).ok_or(short(N, bytes.len()))?);
                Ok((<$t>::from_le_bytes(a), N))
            }
        }
    )*};
}
item!(u8, u16, u32, u64, i8, i16, i32, i64);

impl<'b> Item<'b> for bool {
    fn read(bytes: &'b [u8]) -> Result<(Self, usize), Malformed> {
        u8::read(bytes).map(|(v, n)| (v != 0, n))
    }
}

/// A decoded list: its elements in order, read from bytes its message
/// already checked.
#[derive(Clone, Copy, Debug)]
pub struct List<'b, T> {
    bytes: &'b [u8],
    left: usize,
    item: PhantomData<T>,
}

impl<'b, T> List<'b, T> {
    pub(crate) fn new(bytes: &'b [u8], count: usize) -> Self {
        List {
            bytes,
            left: count,
            item: PhantomData,
        }
    }
}

impl<'b, T: Item<'b>> Iterator for List<'b, T> {
    type Item = T;
    fn next(&mut self) -> Option<T> {
        if self.left == 0 {
            return None;
        }
        let (v, used) = T::read(self.bytes).ok()?;
        self.bytes = self.bytes.get(used..).unwrap_or(&[]);
        self.left -= 1;
        Some(v)
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left, Some(self.left))
    }
}

impl<'b, T: Item<'b>> ExactSizeIterator for List<'b, T> {}

/// The requests waiting to be sent, appended in order.
#[derive(Clone, Debug)]
pub struct Outbox {
    buf: Vec<u8>,
    max: MaxRequest,
}

impl Default for Outbox {
    fn default() -> Self {
        Self::new()
    }
}

/// A request being written: where it starts, the bytes it will take
/// without padding, and whether it carries the extended length.
pub(crate) struct Started {
    start: usize,
    len: usize,
    units: u32,
    big: Big,
}

#[derive(Clone, Copy, PartialEq)]
enum Big {
    No,
    Yes,
}

impl Outbox {
    /// An empty outbox, holding requests to the core protocol's limit of
    /// 65535 units until the setup says otherwise.
    pub fn new() -> Self {
        Outbox {
            buf: Vec::new(),
            max: MaxRequest(0xffff),
        }
    }

    /// The bytes written so far.
    pub fn as_bytes(&self) -> &[u8] {
        &self.buf
    }

    /// Forgets what has been written, once it has been sent.
    pub fn clear(&mut self) {
        self.buf.clear();
    }

    /// The server's limit, from the setup or from BigReqEnable.
    pub fn set_max_request(&mut self, max: MaxRequest) {
        self.max = max;
    }

    /// Drops every byte after the first `len`: a request taken back whole.
    #[cfg(feature = "std")]
    pub(crate) fn truncate(&mut self, len: WireLen) {
        self.buf.truncate(len.0);
    }

    /// Starts a request of `len` bytes, its 4-byte header included and its
    /// padding not: the plain form when its units fit 16 bits and the
    /// limit, the BIG-REQUESTS form when a limit above 16 bits takes it
    /// with the extra word, and `TooLong` otherwise.
    pub(crate) fn frame(&mut self, len: usize) -> Result<Started, TooLong> {
        let units = u32::try_from(len.div_ceil(4)).map_err(|_| TooLong)?;
        let big = if units <= 0xffff && units <= self.max.0 {
            Big::No
        } else if self.max.0 > 0xffff && units.checked_add(1).is_some_and(|u| u <= self.max.0) {
            Big::Yes
        } else {
            return Err(TooLong);
        };
        Ok(Started {
            start: self.buf.len(),
            len,
            units,
            big,
        })
    }

    /// Writes the header: the opcode byte, the data byte, and the length.
    pub(crate) fn header(&mut self, s: &Started, b0: u8, b1: u8) {
        self.buf.push(b0);
        self.buf.push(b1);
        match s.big {
            Big::No => self.buf.extend_from_slice(&(s.units as u16).to_le_bytes()),
            Big::Yes => {
                self.buf.extend_from_slice(&[0, 0]);
                self.buf.extend_from_slice(&(s.units + 1).to_le_bytes());
            }
        }
    }

    pub(crate) fn put(&mut self, b: &[u8]) {
        self.buf.extend_from_slice(b);
    }

    pub(crate) fn pad(&mut self, n: usize) {
        self.buf.resize(self.buf.len() + n, 0);
    }

    /// The request's offset, not counting the extended length's word.
    fn logical(&self, s: &Started) -> usize {
        let extra = if s.big == Big::Yes { 4 } else { 0 };
        self.buf.len() - s.start - extra
    }

    pub(crate) fn align(&mut self, s: &Started, a: usize) {
        let at = self.logical(s);
        self.pad(at.div_ceil(a) * a - at);
    }

    /// Pads the request to its 4-byte units.
    pub(crate) fn end(&mut self, s: &Started) {
        debug_assert_eq!(
            self.logical(s),
            s.len,
            "the encoder wrote other than it sized"
        );
        let at = self.logical(s);
        self.pad(at.div_ceil(4) * 4 - at);
    }
}

/// Whether a decoder's bytes are bounded by its own length field (a reply,
/// a 32-byte event or error), so that running past them is a bad length,
/// or are the front of a longer buffer, so that running past them is short.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Frame {
    Open,
    Closed,
}

fn short(need: usize, have: usize) -> Malformed {
    Malformed::Short {
        need: WireLen(need),
        have: WireLen(have),
    }
}

pub(crate) fn fit(b: &[u8], end: usize, f: Frame) -> Result<(), Malformed> {
    match (end <= b.len(), f) {
        (true, _) => Ok(()),
        (false, Frame::Open) => Err(short(end, b.len())),
        (false, Frame::Closed) => Err(Malformed::BadLength),
    }
}

/// An element decoder, as `Item::read` is.
type Read<'b, T> = fn(&'b [u8]) -> Result<(T, usize), Malformed>;

/// Reads an element at `off`, its shortfall counted from the front of `b`.
pub(crate) fn within<'b, T>(
    b: &'b [u8],
    off: usize,
    f: Frame,
    read: Read<'b, T>,
) -> Result<(T, usize), Malformed> {
    read(b.get(off..).unwrap_or(&[])).map_err(|e| match (e, f) {
        (Malformed::Short { need, .. }, Frame::Open) => short(need.0 + off, b.len()),
        (Malformed::Short { .. }, Frame::Closed) => Malformed::BadLength,
        (other, _) => other,
    })
}

/// A reply's bytes, cut to the 32 bytes and the length its header gives.
pub(crate) fn reply_frame(b: &[u8]) -> Result<&[u8], Malformed> {
    fit(b, 32, Frame::Open)?;
    if r8(b, 0) != 1 {
        return Err(Malformed::WrongCode);
    }
    let total = usize::try_from(r32(b, 4))
        .ok()
        .and_then(|n| n.checked_mul(4))
        .and_then(|n| n.checked_add(32))
        .ok_or(Malformed::BadLength)?;
    fit(b, total, Frame::Open)?;
    Ok(&b[..total])
}

/// An event's 32 bytes; a core event's code is checked, the bit SendEvent
/// sets aside.
pub(crate) fn event_frame(b: &[u8], code: Option<u8>) -> Result<&[u8], Malformed> {
    fit(b, 32, Frame::Open)?;
    match code {
        Some(c) if r8(b, 0) & 0x7f != c => Err(Malformed::WrongCode),
        _ => Ok(&b[..32]),
    }
}

/// A Generic Event's bytes, cut to the 32 bytes and the length its header
/// gives: code 35, the bit SendEvent sets aside, and, for an extension's
/// event, its type in bytes 8 and 9.
pub(crate) fn generic_frame(b: &[u8], evtype: Option<u16>) -> Result<&[u8], Malformed> {
    fit(b, 32, Frame::Open)?;
    if r8(b, 0) & 0x7f != 35 {
        return Err(Malformed::WrongCode);
    }
    if evtype.is_some_and(|t| r16(b, 8) != t) {
        return Err(Malformed::WrongCode);
    }
    let total = usize::try_from(r32(b, 4))
        .ok()
        .and_then(|n| n.checked_mul(4))
        .and_then(|n| n.checked_add(32))
        .ok_or(Malformed::BadLength)?;
    fit(b, total, Frame::Open)?;
    Ok(&b[..total])
}

/// An error's 32 bytes; a core error's code is checked.
pub(crate) fn error_frame(b: &[u8], code: Option<u8>) -> Result<&[u8], Malformed> {
    fit(b, 32, Frame::Open)?;
    if r8(b, 0) != 0 {
        return Err(Malformed::WrongCode);
    }
    match code {
        Some(c) if r8(b, 1) != c => Err(Malformed::WrongCode),
        _ => Ok(&b[..32]),
    }
}

fn get<const N: usize>(b: &[u8], off: usize) -> [u8; N] {
    let mut a = [0u8; N];
    if let Some(s) = b.get(off..off.saturating_add(N)) {
        a.copy_from_slice(s);
    }
    a
}

fn set(b: &mut [u8], off: usize, v: &[u8]) {
    if let Some(s) = b.get_mut(off..off.saturating_add(v.len())) {
        s.copy_from_slice(v);
    }
}

pub(crate) fn r8(b: &[u8], off: usize) -> u8 {
    u8::from_le_bytes(get(b, off))
}
pub(crate) fn r16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes(get(b, off))
}
pub(crate) fn r32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(get(b, off))
}
pub(crate) fn r64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(get(b, off))
}
pub(crate) fn w8(b: &mut [u8], off: usize, v: u8) {
    set(b, off, &[v]);
}
pub(crate) fn w16(b: &mut [u8], off: usize, v: u16) {
    set(b, off, &v.to_le_bytes());
}
pub(crate) fn w32(b: &mut [u8], off: usize, v: u32) {
    set(b, off, &v.to_le_bytes());
}
pub(crate) fn w64(b: &mut [u8], off: usize, v: u64) {
    set(b, off, &v.to_le_bytes());
}
pub(crate) fn sub(b: &[u8], off: usize) -> &[u8] {
    b.get(off..).unwrap_or(&[])
}
pub(crate) fn sub_mut(b: &mut [u8], off: usize) -> &mut [u8] {
    let len = b.len();
    b.get_mut(off.min(len)..).unwrap_or_default()
}

/// A generated decoder, as the truncation property drives it.
#[cfg(test)]
pub(crate) struct Decoder {
    pub(crate) name: &'static str,
    /// The bytes that make a message's header its own: a reply's first
    /// byte, a core event's code, an error's first two.
    pub(crate) head: &'static [u8],
    /// The decoder, answering the bytes the message used.
    pub(crate) run: fn(&[u8]) -> Result<usize, Malformed>,
}

/// The bytes a reply's header says it holds.
#[cfg(test)]
pub(crate) fn reply_len(b: &[u8]) -> usize {
    32 + 4 * r32(b, 4) as usize
}

/// The protocol's BOOLEAN: `False` is sent as 0 and `True` as 1, and a
/// received byte reads as `False` when it is 0 and as `True` when it is
/// anything else.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Boolean {
    /// 0.
    False,
    /// 1.
    True,
}

impl Boolean {
    /// The value a wire byte names: 0 is `False`, any other byte `True`.
    pub fn from_wire(v: u32) -> Self {
        if v == 0 {
            Boolean::False
        } else {
            Boolean::True
        }
    }
    /// The wire byte: 0 or 1.
    pub fn to_wire(self) -> u32 {
        match self {
            Boolean::False => 0,
            Boolean::True => 1,
        }
    }
}
