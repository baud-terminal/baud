//! The values an `OSC 5522` clipboard exchange carries, and a write's parts
//! gathered from its packets (`[[source: kitty-clipboard]]` 105-171).
//!
//! A write is `type=write`, then `type=wdata` chunks for each MIME type in
//! turn, `type=walias` packets anywhere among them, and an empty `type=wdata`
//! that ends it. [`ClipParts`] decodes each chunk into an area its caller
//! lends on each call and, at the end, resolves the aliases against the
//! parts that came, whichever order they came in. It holds only where each
//! part lies, so a write's state outlives any one borrow of the area.

use super::osc::{Osc, kitty_clip};
use crate::{
    Base64, Base64Padding, Base64Step, KittyWriteStatus, MIME_MAX, MIME_PARTS_MAX, MimePart,
    MimeParts, MimeRefusal, MimeType, MimeTypeBuf, NOTICE_ID_MAX, Selection,
};

/// The longest id an answer echoes, in bytes, once sanitised.
pub const REPLY_ID_MAX: usize = NOTICE_ID_MAX;

/// An id a request sent, sanitised for echoing in its answer: every byte
/// outside `[a-zA-Z0-9_\-+.]` removed (`[[source: kitty-notifications-py]]`,
/// `sanitize_id`; `[[source: kitty-clipboard]]` 245-252). Built only by
/// [`ReplyId::new`], which refuses an id too long once sanitised rather than
/// echo a different one.
///
/// Named break: a public field -- an id nobody sanitised is echoed, and this
/// witness compiles:
///
/// ```compile_fail,E0451
/// let _ = baud_domain::ReplyId { bytes: [0; 128], len: 0 };
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ReplyId {
    bytes: [u8; REPLY_ID_MAX],
    len: usize,
}

impl ReplyId {
    /// `id` with every byte outside the set removed, or `None` when what is
    /// left is longer than [`REPLY_ID_MAX`].
    pub fn new(id: &[u8]) -> Option<ReplyId> {
        let mut r = ReplyId {
            bytes: [0; REPLY_ID_MAX],
            len: 0,
        };
        for &b in id {
            if b.is_ascii_alphanumeric() || b"_-+.".contains(&b) {
                *r.bytes.get_mut(r.len)? = b;
                r.len += 1;
            }
        }
        Some(r)
    }

    /// The sanitised id, as the answer spells it.
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

/// The selection an `OSC 5522` clipboard request names with `loc`: the
/// clipboard unless it names the primary selection.
///
/// Named break: a conversion from the bytes sent -- a value nobody matched
/// against the two names becomes a selection, and this witness compiles:
///
/// ```compile_fail,E0277
/// let _: baud_domain::ClipLoc = b"primary".as_slice().into();
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ClipLoc {
    /// No `loc`, or `loc=clipboard`.
    Clipboard,
    /// `loc=primary`.
    Primary,
}

impl From<ClipLoc> for Selection {
    fn from(loc: ClipLoc) -> Selection {
        match loc {
            ClipLoc::Clipboard => Selection::Clipboard,
            ClipLoc::Primary => Selection::Primary,
        }
    }
}

/// The answer an `OSC 5522` clipboard read gets in place of its data, sent
/// as its [`token`](KittyReadStatus::token). The terminal chooses it;
/// nothing read off the wire becomes one.
///
/// Named break: a `FromStr` impl -- a status echoed by the program becomes
/// one the terminal never chose, and this witness compiles:
///
/// ```compile_fail,E0277
/// let _: baud_domain::KittyReadStatus = "EPERM".parse().unwrap();
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum KittyReadStatus {
    /// The read was refused by the user or by policy.
    Eperm,
    /// The read named a selection the terminal does not keep.
    Enosys,
    /// Another read holds the prompt.
    Ebusy,
}

impl KittyReadStatus {
    /// The status as the answer spells it.
    pub const fn token(self) -> &'static [u8] {
        match self {
            KittyReadStatus::Eperm => b"EPERM",
            KittyReadStatus::Enosys => b"ENOSYS",
            KittyReadStatus::Ebusy => b"EBUSY",
        }
    }
}

/// `input` decoded as padded base64 into `out`, and how many octets it
/// took: [`KittyWriteStatus::Einval`] for anything outside the alphabet,
/// whitespace included, or a quantum without its pads
/// (`[[source: kitty-clipboard]]` 26-39), [`KittyWriteStatus::Efbig`] past `out`.
pub(crate) fn decode_padded(input: &[u8], out: &mut [u8]) -> Result<usize, KittyWriteStatus> {
    let mut d = Base64::new(Base64Padding::Required);
    let mut n = 0;
    for &b in input {
        match d.push(b) {
            Base64Step::Invalid => return Err(KittyWriteStatus::Einval),
            Base64Step::Octets(o) => n = put(out, n, o.as_slice())?,
            _ => {}
        }
    }
    let tail = d.finish().map_err(|_| KittyWriteStatus::Einval)?;
    put(out, n, tail.as_slice())
}

fn put(out: &mut [u8], at: usize, b: &[u8]) -> Result<usize, KittyWriteStatus> {
    let end = at + b.len();
    out.get_mut(at..end)
        .ok_or(KittyWriteStatus::Efbig)?
        .copy_from_slice(b);
    Ok(end)
}

/// The longest alias list one `type=walias` packet carries once decoded:
/// a full write's worth of names and their separators.
const ALIAS_LIST_MAX: usize = MIME_PARTS_MAX * (MIME_MAX + 1);

/// Where in the lent area a part's octets lie.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Span {
    at: usize,
    len: usize,
}

impl Span {
    /// The octets it names in `area`, or [`KittyWriteStatus::Efbig`] when
    /// `area` is shorter than the span reaches.
    fn of(self, area: &[u8]) -> Result<&[u8], KittyWriteStatus> {
        area.get(self.at..self.at + self.len)
            .ok_or(KittyWriteStatus::Efbig)
    }
}

/// A part as it is gathered: its type and its octets so far.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Part {
    mime: MimeTypeBuf,
    span: Span,
}

/// An alias as it arrived: the name offered and the type whose data it
/// offers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Alias {
    name: MimeTypeBuf,
    target: MimeTypeBuf,
}

/// An `OSC 5522` clipboard write's parts as its packets arrive: each part's
/// chunks decoded into an area the caller lends on each call, at most
/// [`MIME_PARTS_MAX`] parts, and the aliases kept until the end. It holds
/// where each part lies in the area, not the area, so it lives across
/// packets while the area is lent again for each one.
///
/// Named break: a public field -- a part past the bound, or octets nobody
/// decoded, reach the embedder, and this witness compiles:
///
/// ```compile_fail,E0451
/// let _ = baud_domain::ClipParts { used: 0, ..todo!() };
/// ```
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ClipParts {
    used: usize,
    parts: [Part; MIME_PARTS_MAX],
    n_parts: usize,
    aliases: [Alias; MIME_PARTS_MAX],
    n_aliases: usize,
    stream: Stream,
}

/// The `type=wdata` packet whose data arrives in pieces: none, or one open,
/// with the base64 decoder's carry kept between its pieces so a quantum split
/// across two decodes whole, and where the gathered octets and parts stood
/// when it opened, so a dropped packet leaves none of its octets in a part.
#[derive(Clone, PartialEq, Eq, Debug)]
enum Stream {
    Idle,
    Open {
        b64: Base64,
        at: usize,
        n_parts: usize,
    },
}

impl ClipParts {
    /// No parts yet.
    pub fn new() -> ClipParts {
        let none = MimeTypeBuf::NONE;
        ClipParts {
            used: 0,
            parts: [Part {
                mime: none,
                span: Span { at: 0, len: 0 },
            }; MIME_PARTS_MAX],
            n_parts: 0,
            aliases: [Alias {
                name: none,
                target: none,
            }; MIME_PARTS_MAX],
            n_aliases: 0,
            stream: Stream::Idle,
        }
    }

    /// One `type=wdata` chunk of `mime`'s data, as sent. A chunk of the type
    /// before it continues that part; a type already ended is
    /// [`KittyWriteStatus::Einval`], since each type's chunks come together
    /// (`[[source: kitty-clipboard]]` 119-121), and a seventeenth type,
    /// octets past `area`, or an `area` shorter than the octets gathered
    /// into it so far, [`KittyWriteStatus::Efbig`]. `area` is the same
    /// bytes on every call of one write. While a packet is open
    /// ([`Self::data_head`]), [`KittyWriteStatus::Einval`], and the open
    /// packet is dropped.
    pub fn data(
        &mut self,
        area: &mut [u8],
        mime: MimeType<'_>,
        chunk: &[u8],
    ) -> Result<(), KittyWriteStatus> {
        self.drop_open()?;
        self.data_start(area, mime)?;
        if let Err(st) = self.data_feed(area, chunk) {
            self.stream = Stream::Idle;
            return Err(st);
        }
        self.data_end(area)
    }

    /// A `type=wdata` packet whose data comes in pieces: `head` is its body
    /// after `5522;`, up to and with the `;` the data follows. The part is
    /// chosen as [`Self::data`] chooses it, and the packet is then open and
    /// takes the data ([`Self::data_feed`], then [`Self::data_end`]). While a
    /// packet is already open, [`KittyWriteStatus::Einval`], and that packet
    /// is dropped. `None` when `head` begins no such packet.
    pub fn data_head(
        &mut self,
        area: &mut [u8],
        head: &[u8],
    ) -> Option<Result<(), KittyWriteStatus>> {
        match kitty_clip(head) {
            Osc::KittyClipData { mime, chunk: [] } => Some(
                self.drop_open()
                    .and_then(|()| self.data_start(area, mime.as_type())),
            ),
            _ => None,
        }
    }

    /// The start of one packet's data: `mime`'s part continued or opened,
    /// and the packet open.
    fn data_start(&mut self, area: &[u8], mime: MimeType<'_>) -> Result<(), KittyWriteStatus> {
        let (at, n_parts) = (self.used, self.n_parts);
        if self.used > area.len() {
            return Err(KittyWriteStatus::Efbig);
        }
        let open = &self.parts[..self.n_parts];
        if open.last().is_none_or(|p| p.mime.as_type() != mime) {
            if open.iter().any(|p| p.mime.as_type() == mime) {
                return Err(KittyWriteStatus::Einval);
            }
            let slot = self
                .parts
                .get_mut(self.n_parts)
                .ok_or(KittyWriteStatus::Efbig)?;
            *slot = Part {
                mime: MimeTypeBuf::from(mime),
                span: Span {
                    at: self.used,
                    len: 0,
                },
            };
            self.n_parts += 1;
        }
        self.stream = Stream::Open {
            b64: Base64::new(Base64Padding::Required),
            at,
            n_parts,
        };
        Ok(())
    }

    /// Drops an open packet, its octets and any part it opened forgotten, and
    /// answers [`KittyWriteStatus::Einval`]; with none open, nothing.
    fn drop_open(&mut self) -> Result<(), KittyWriteStatus> {
        let Stream::Open { at, n_parts, .. } = core::mem::replace(&mut self.stream, Stream::Idle)
        else {
            return Ok(());
        };
        let continued = self.n_parts == n_parts;
        let fed = self.used - at;
        if let Some(p) = self.parts[..n_parts].last_mut().filter(|_| continued) {
            p.span.len -= fed;
        }
        self.n_parts = n_parts;
        self.used = at;
        Err(KittyWriteStatus::Einval)
    }

    /// One piece of the packet's data, decoded into `area` after the octets
    /// gathered so far, the decoder's carry kept for the next piece. Octets
    /// past `area` are [`KittyWriteStatus::Efbig`]; a character outside the
    /// alphabet, whitespace included, is [`KittyWriteStatus::Einval`], and so
    /// is a piece with no packet open ([`Self::data_head`]).
    pub fn data_feed(&mut self, area: &mut [u8], piece: &[u8]) -> Result<(), KittyWriteStatus> {
        let Stream::Open { b64, .. } = &mut self.stream else {
            return Err(KittyWriteStatus::Einval);
        };
        let free = area.get_mut(self.used..).ok_or(KittyWriteStatus::Efbig)?;
        let fed = b64
            .feed(piece, free)
            .map_err(|_| KittyWriteStatus::Einval)?;
        self.used += fed.wrote;
        if let Some(p) = self.parts[..self.n_parts].last_mut() {
            p.span.len += fed.wrote;
        }
        if fed.read == piece.len() {
            Ok(())
        } else {
            Err(KittyWriteStatus::Efbig)
        }
    }

    /// The packet's end: its padding checked, since each packet's data is
    /// padded base64 on its own (a quantum without its pads is
    /// [`KittyWriteStatus::Einval`]), and any octets the decoder held written.
    /// With no packet open, [`KittyWriteStatus::Einval`].
    pub fn data_end(&mut self, area: &mut [u8]) -> Result<(), KittyWriteStatus> {
        let Stream::Open { b64, .. } = core::mem::replace(&mut self.stream, Stream::Idle) else {
            return Err(KittyWriteStatus::Einval);
        };
        let tail = b64.finish().map_err(|_| KittyWriteStatus::Einval)?;
        let t = tail.as_slice();
        let to = self.used + t.len();
        area.get_mut(self.used..to)
            .ok_or(KittyWriteStatus::Efbig)?
            .copy_from_slice(t);
        self.used = to;
        if let Some(p) = self.parts[..self.n_parts].last_mut() {
            p.span.len += t.len();
        }
        Ok(())
    }

    /// One `type=walias` packet: each of the space-separated names `list`
    /// decodes to offers `target`'s data, resolved at the end, since an
    /// alias may come before its target (`[[source: kitty-clipboard]]`
    /// 163-171). A list that is not padded base64, or a name that is not a
    /// MIME type, is [`KittyWriteStatus::Einval`]; past the bounds,
    /// [`KittyWriteStatus::Efbig`].
    /// While a `type=wdata` packet is open, [`KittyWriteStatus::Einval`], and
    /// the open packet is dropped.
    pub fn alias(&mut self, target: MimeType<'_>, list: &[u8]) -> Result<(), KittyWriteStatus> {
        self.drop_open()?;
        let mut buf = [0u8; ALIAS_LIST_MAX];
        let n = decode_padded(list, &mut buf)?;
        for name in buf[..n].split(|&b| b == b' ').filter(|s| !s.is_empty()) {
            let name = MimeType::parse(name).map_err(MimeRefusal::status)?;
            let slot = self
                .aliases
                .get_mut(self.n_aliases)
                .ok_or(KittyWriteStatus::Efbig)?;
            *slot = Alias {
                name: MimeTypeBuf::from(name),
                target: MimeTypeBuf::from(target),
            };
            self.n_aliases += 1;
        }
        Ok(())
    }

    /// The write at its empty final `type=wdata`: the parts in the order they
    /// came, then each alias whose target came, offering that target's
    /// octets. An alias whose target never came is dropped and counted;
    /// more than [`MIME_PARTS_MAX`] parts in all, or an `area` shorter than
    /// the octets gathered into it, is [`KittyWriteStatus::Efbig`]. While a
    /// `type=wdata` packet is open, [`KittyWriteStatus::Einval`], and nothing
    /// is published.
    pub fn end(&self, area: &[u8]) -> Result<ClipWritten, KittyWriteStatus> {
        if matches!(self.stream, Stream::Open { .. }) {
            return Err(KittyWriteStatus::Einval);
        }
        let mut w = ClipWritten::new();
        let parts = &self.parts[..self.n_parts];
        for p in parts {
            w.push(&p.mime, p.span, area)?;
        }
        for a in &self.aliases[..self.n_aliases] {
            match parts.iter().find(|p| p.mime == a.target) {
                Some(p) => w.push(&a.name, p.span, area)?,
                None => w.dropped += 1,
            }
        }
        Ok(w)
    }

    /// Forgets every part and alias gathered, so the next write starts from
    /// none.
    pub fn reset(&mut self) {
        *self = ClipParts::new();
    }
}

impl Default for ClipParts {
    fn default() -> ClipParts {
        ClipParts::new()
    }
}

/// A finished `OSC 5522` clipboard write: each part's type and where its
/// octets lie in the area lent to [`ClipParts`], aliases after the parts they
/// offer, and how many aliases named a type that never came. It holds no
/// octets; [`ClipWritten::parts`] reads them from the area.
///
/// Named break: a public field -- more parts than a write carries, or a span
/// nobody checked against the area, reach the embedder, and this witness
/// compiles:
///
/// ```compile_fail,E0451
/// let _ = baud_domain::ClipWritten { table: todo!(), len: 0, dropped: 0 };
/// ```
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ClipWritten {
    table: [(MimeTypeBuf, Span); MIME_PARTS_MAX],
    len: usize,
    dropped: usize,
}

impl ClipWritten {
    /// No parts and none dropped.
    fn new() -> ClipWritten {
        ClipWritten {
            table: [(MimeTypeBuf::NONE, Span { at: 0, len: 0 }); MIME_PARTS_MAX],
            len: 0,
            dropped: 0,
        }
    }

    /// `mime` offering the octets `span` names, after the others, or
    /// [`KittyWriteStatus::Efbig`] past [`MIME_PARTS_MAX`] or past `area`.
    fn push(
        &mut self,
        mime: &MimeTypeBuf,
        span: Span,
        area: &[u8],
    ) -> Result<(), KittyWriteStatus> {
        span.of(area)?;
        let slot = self
            .table
            .get_mut(self.len)
            .ok_or(KittyWriteStatus::Efbig)?;
        *slot = (*mime, span);
        self.len += 1;
        Ok(())
    }

    /// The parts, their octets read from `area`, the area lent while the
    /// write was gathered; none when a part runs past it.
    pub fn parts<'a>(&'a self, area: &'a [u8]) -> Option<MimeParts<'a>> {
        self.table[..self.len]
            .iter()
            .all(|(_, span)| span.of(area).is_ok())
            .then_some(MimeParts::lend(self, area))
    }

    /// How many aliases were dropped because their target never came.
    pub fn dropped(&self) -> usize {
        self.dropped
    }

    /// How many parts it offers.
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    /// Part `i` with its octets in `area`, or none past the parts or past
    /// `area`.
    pub(crate) fn part<'a>(&'a self, i: usize, area: &'a [u8]) -> Option<MimePart<'a>> {
        let (mime, span) = self.table[..self.len].get(i)?;
        let data = span.of(area).ok()?;
        Some(MimePart {
            mime: mime.as_type(),
            data,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Osc;

    fn mime(name: &[u8]) -> MimeType<'_> {
        MimeType::parse(name).unwrap()
    }

    fn parse(b: &[u8]) -> Osc<'_> {
        Osc::parse(crate::OscBody::Whole(b))
    }

    fn buf(name: &[u8]) -> MimeTypeBuf {
        MimeTypeBuf::from(mime(name))
    }

    #[test]
    fn a_write_and_its_wdata_parse_to_typed_variants() {
        assert_eq!(
            parse(b"5522;type=write:loc=primary:id=a$b"),
            Osc::KittyClipWrite {
                loc: ClipLoc::Primary,
                id: ReplyId::new(b"ab"),
            }
        );
        assert_eq!(
            parse(b"5522;type=write"),
            Osc::KittyClipWrite {
                loc: ClipLoc::Clipboard,
                id: None,
            }
        );
        assert_eq!(
            parse(b"5522;type=wdata:mime=dGV4dC9wbGFpbg==;aGk="),
            Osc::KittyClipData {
                mime: buf(b"text/plain"),
                chunk: b"aGk=",
            }
        );
        assert_eq!(parse(b"5522;type=wdata"), Osc::KittyClipEnd);
        assert_eq!(
            parse(b"5522;type=walias:mime=aW1hZ2UvcG5n;YS9iIGMvZA=="),
            Osc::KittyClipAlias {
                target: buf(b"image/png"),
                aliases: b"YS9iIGMvZA==",
            }
        );
        let einval = Osc::KittyClipWriteRefused(KittyWriteStatus::Einval);
        // "not a type", padded base64 of no MIME type.
        assert_eq!(parse(b"5522;type=wdata:mime=bm90IGEgdHlwZQ==;aGk="), einval);
        assert_eq!(parse(b"5522;type=wdata:mime=dGV4dC9wbGFpbg;aGk="), einval);
        assert_eq!(parse(b"5522;type=wdata;aGk="), einval);
        assert_eq!(parse(b"5522;type=walias;YS9i"), einval);
        assert_eq!(parse(b"5522;type=write:loc=elsewhere"), einval);
    }

    #[test]
    fn an_alias_before_its_target_resolves_at_the_end() {
        let mut area = [0u8; 64];
        let mut w = ClipParts::new();
        w.alias(mime(b"image/png"), b"YS9iIGMvZA==").unwrap();
        w.data(&mut area, mime(b"image/png"), b"aGk=").unwrap();
        let done = w.end(&area).unwrap();
        let got: [(&[u8], &[u8]); 3] = core::array::from_fn(|i| {
            let p = done.parts(&area).unwrap().iter().nth(i).unwrap();
            (p.mime.as_bytes(), p.data)
        });
        assert_eq!(
            got,
            [
                (&b"image/png"[..], &b"hi"[..]),
                (b"a/b", b"hi"),
                (b"c/d", b"hi")
            ]
        );
        assert_eq!(done.parts(&area).unwrap().len(), 3);
        assert_eq!(done.dropped(), 0);
    }

    #[test]
    fn an_alias_with_no_target_is_dropped_and_counted() {
        let mut area = [0u8; 64];
        let mut w = ClipParts::new();
        w.alias(mime(b"text/html"), b"YS9i").unwrap();
        w.data(&mut area, mime(b"text/plain"), b"aGk=").unwrap();
        w.data(&mut area, mime(b"text/plain"), b"aGk=").unwrap();
        let done = w.end(&area).unwrap();
        assert_eq!(done.parts(&area).unwrap().len(), 1);
        assert_eq!(done.parts(&area).and_then(|p| p.text()), Some("hihi"));
        assert_eq!(done.dropped(), 1);
    }

    #[test]
    fn a_seventeenth_part_is_efbig() {
        let names: [[u8; 3]; 17] = core::array::from_fn(|i| [b'a', b'/', b'a' + i as u8]);
        let mut area = [0u8; 64];
        let mut w = ClipParts::new();
        for n in &names[..16] {
            w.data(&mut area, mime(n), b"aGk=").unwrap();
        }
        assert_eq!(
            w.data(&mut area, mime(&names[16]), b"aGk="),
            Err(KittyWriteStatus::Efbig)
        );
        assert_eq!(
            w.data(&mut area, mime(&names[0]), b"aGk="),
            Err(KittyWriteStatus::Einval)
        );
        let mut small = [0u8; 1];
        let mut w = ClipParts::new();
        assert_eq!(
            w.data(&mut small, mime(b"a/b"), b"aGk="),
            Err(KittyWriteStatus::Efbig)
        );
    }

    #[test]
    fn whitespace_in_a_wdata_chunk_is_einval() {
        let mut area = [0u8; 64];
        let mut w = ClipParts::new();
        assert_eq!(
            w.data(&mut area, mime(b"a/b"), b"aG k="),
            Err(KittyWriteStatus::Einval)
        );
        assert_eq!(
            w.data(&mut area, mime(b"a/b"), b"aGk=\n"),
            Err(KittyWriteStatus::Einval)
        );
        assert_eq!(
            w.data(&mut area, mime(b"a/b"), b"aGk"),
            Err(KittyWriteStatus::Einval)
        );
        assert_eq!(
            w.alias(mime(b"a/b"), b"YS9i "),
            Err(KittyWriteStatus::Einval)
        );
    }

    #[test]
    fn a_mime_type_buf_is_made_only_from_a_mime_type() {
        let t = mime(b"text/plain;charset=utf-8");
        assert_eq!(MimeTypeBuf::from(t).as_type(), t);
        let mut long = [b'a'; MIME_MAX];
        long[1] = b'/';
        assert_eq!(
            MimeTypeBuf::from(mime(&long)).as_type().as_bytes(),
            &long[..]
        );
    }

    #[test]
    fn a_reply_id_is_the_sanitised_id() {
        assert_eq!(ReplyId::new(b"a$b(c)").unwrap().as_bytes(), b"abc");
        assert_eq!(ReplyId::new(b"").unwrap().as_bytes(), b"");
        assert_eq!(
            ReplyId::new(&[b'a'; REPLY_ID_MAX])
                .unwrap()
                .as_bytes()
                .len(),
            REPLY_ID_MAX
        );
        assert_eq!(ReplyId::new(&[b'a'; REPLY_ID_MAX + 1]), None);
        assert_eq!(Selection::from(ClipLoc::Primary), Selection::Primary);
        assert_eq!(KittyReadStatus::Eperm.token(), b"EPERM");
    }

    #[test]
    fn a_lent_area_shorter_than_the_parts_is_efbig_not_a_panic() {
        let mut area = [0u8; 64];
        let mut w = ClipParts::new();
        w.data(&mut area, mime(b"text/plain"), b"aGk=").unwrap();
        w.data(&mut area, mime(b"text/plain"), b"aGk=").unwrap();
        let mut short = [0u8; 2];
        assert_eq!(
            w.data(&mut short, mime(b"text/plain"), b"aGk="),
            Err(KittyWriteStatus::Efbig)
        );
        assert_eq!(w.end(&short), Err(KittyWriteStatus::Efbig));
        let done = w.end(&area).unwrap();
        assert_eq!(done.parts(&area).and_then(|p| p.text()), Some("hihi"));
        assert_eq!(done.parts(&short), None);
    }

    #[test]
    fn a_write_s_state_lives_across_lent_areas() {
        let mut area = [0u8; 64];
        let mut w = ClipParts::new();
        w.data(&mut area, mime(b"text/plain"), b"aGk=").unwrap();
        w.alias(mime(b"image/png"), b"YS9i").unwrap();
        w.data(&mut area, mime(b"image/png"), b"aGk=").unwrap();
        let kept = w;
        let bytes = area;
        let done = kept.end(&bytes).unwrap();
        let parts = done.parts(&bytes).unwrap();
        let mut each = parts.iter();
        let got: [(&[u8], &[u8]); 3] = core::array::from_fn(|_| {
            let p = each.next().unwrap();
            (p.mime.as_bytes(), p.data)
        });
        assert_eq!(
            got,
            [
                (&b"text/plain"[..], &b"hi"[..]),
                (b"image/png", b"hi"),
                (b"a/b", b"hi")
            ]
        );
        assert_eq!(parts.len(), 3);
        let again = kept.end(&area).unwrap();
        assert!(again.parts(&area).unwrap().iter().eq(parts.iter()));
    }

    #[test]
    fn a_second_write_after_reset_holds_only_its_own_parts_and_aliases() {
        let mut area = [0u8; 64];
        let mut w = ClipParts::new();
        w.data(&mut area, mime(b"text/plain"), b"aGk=").unwrap();
        w.alias(mime(b"image/png"), b"YS9i").unwrap();
        w.reset();
        w.data(&mut area, mime(b"image/png"), b"eW8=").unwrap();
        let done = w.end(&area).unwrap();
        let parts = done.parts(&area).unwrap();
        assert_eq!(parts.len(), 1);
        let first = parts.iter().next().unwrap();
        assert_eq!(first.mime.as_bytes(), b"image/png");
        assert_eq!(first.data, b"yo");
    }

    /// A `type=wdata` packet's head, up to and with the `;` its data follows.
    const HEAD: &[u8] = b"type=wdata:mime=dGV4dC9wbGFpbg==;";

    /// The type and data of the one part `w` ends with.
    fn only_part(w: &ClipParts, area: &[u8]) -> (MimeTypeBuf, [u8; 2]) {
        let done = w.end(area).unwrap();
        let parts = done.parts(area).unwrap();
        assert_eq!(parts.len(), 1);
        let p = parts.iter().next().unwrap();
        (buf(p.mime.as_bytes()), <[u8; 2]>::try_from(p.data).unwrap())
    }

    #[test]
    fn a_feed_with_no_open_packet_is_einval() {
        let mut area = [0u8; 64];
        let mut w = ClipParts::new();
        assert!(matches!(
            w.data_feed(&mut area, b"eW9leW8="),
            Err(super::KittyWriteStatus::Einval)
        ));
        w.data(&mut area, mime(b"text/plain"), b"aGk=").unwrap();
        assert_eq!(only_part(&w, &area), (buf(b"text/plain"), *b"hi"));
    }

    #[test]
    fn an_end_with_no_open_packet_is_einval() {
        let mut area = [0u8; 64];
        let mut w = ClipParts::new();
        assert!(matches!(
            w.data_end(&mut area),
            Err(super::KittyWriteStatus::Einval)
        ));
        w.data(&mut area, mime(b"text/plain"), b"aGk=").unwrap();
        assert_eq!(only_part(&w, &area), (buf(b"text/plain"), *b"hi"));
    }

    #[test]
    fn a_head_while_a_packet_is_open_is_einval_and_drops_it() {
        let mut area = [0u8; 64];
        let mut w = ClipParts::new();
        w.data(&mut area, mime(b"text/plain"), b"aGk=").unwrap();
        assert!(matches!(w.data_head(&mut area, HEAD), Some(Ok(()))));
        w.data_feed(&mut area, b"eW9leW8=").unwrap();
        assert!(matches!(
            w.data_head(&mut area, HEAD),
            Some(Err(super::KittyWriteStatus::Einval))
        ));
        assert!(matches!(
            w.data_feed(&mut area, b"eW8="),
            Err(super::KittyWriteStatus::Einval)
        ));
        assert_eq!(only_part(&w, &area), (buf(b"text/plain"), *b"hi"));
    }

    #[test]
    fn an_alias_while_a_packet_is_open_is_einval_and_drops_it() {
        let mut area = [0u8; 64];
        let mut w = ClipParts::new();
        w.data(&mut area, mime(b"text/plain"), b"aGk=").unwrap();
        assert!(matches!(w.data_head(&mut area, HEAD), Some(Ok(()))));
        w.data_feed(&mut area, b"eW9leW8=").unwrap();
        assert!(matches!(
            w.alias(mime(b"text/plain"), b"YS9i"),
            Err(super::KittyWriteStatus::Einval)
        ));
        assert!(matches!(
            w.data_end(&mut area),
            Err(super::KittyWriteStatus::Einval)
        ));
        assert_eq!(only_part(&w, &area), (buf(b"text/plain"), *b"hi"));
    }

    #[test]
    fn data_while_a_packet_is_open_is_einval_and_drops_it() {
        let mut area = [0u8; 64];
        let mut w = ClipParts::new();
        w.data(&mut area, mime(b"text/plain"), b"aGk=").unwrap();
        assert!(matches!(w.data_head(&mut area, HEAD), Some(Ok(()))));
        w.data_feed(&mut area, b"eW9leW8=").unwrap();
        assert!(matches!(
            w.data(&mut area, mime(b"image/png"), b"aGk="),
            Err(super::KittyWriteStatus::Einval)
        ));
        assert!(matches!(
            w.data_feed(&mut area, b"eW8="),
            Err(super::KittyWriteStatus::Einval)
        ));
        assert_eq!(only_part(&w, &area), (buf(b"text/plain"), *b"hi"));
    }

    #[test]
    fn an_end_while_a_packet_is_open_is_einval() {
        let mut area = [0u8; 64];
        let mut w = ClipParts::new();
        w.data(&mut area, mime(b"text/plain"), b"aGk=").unwrap();
        assert!(matches!(w.data_head(&mut area, HEAD), Some(Ok(()))));
        w.data_feed(&mut area, b"eW9leW8=").unwrap();
        assert!(matches!(w.end(&area), Err(super::KittyWriteStatus::Einval)));
        w.data_end(&mut area).unwrap();
        assert!(w.end(&area).is_ok());
    }
}
