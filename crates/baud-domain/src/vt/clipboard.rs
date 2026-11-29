//! `OSC 52`, read a byte at a time.
//!
//! `[[source: ctlseqs]]` (2156-2180): "Ps = 5 2 -> Manipulate Selection Data
//! ... The parameter Pt is parsed as Pc ; Pd". `Pc` "may contain zero or more
//! characters from the set c , p , q , s , 0 , 1 , 2 , 3 , 4 , 5 , 6 , and 7
//! ... for clipboard, primary, secondary, select, or cut-buffers 0 through 7
//! respectively ... If the parameter is empty, xterm uses s 0". `Pd` "Normally
//! ... is a string encoded in base64 (RFC-4648)"; "If the second parameter is
//! a ? , xterm replies to the host with the selection data"; and "If the
//! second parameter is neither a base64 string nor ? , then the selection is
//! cleared."
//!
//! **Streamed, not parsed whole**, because `Pd` is unbounded and an OSC body
//! is otherwise kept in 512 bytes (`OSC_MAX` in the core). The core hands each
//! byte after `52;` to [`Osc52::push`] as it arrives, writes the octets it
//! releases wherever it keeps them, and asks [`Osc52::finish`] at the
//! terminator what the string was. The state is a few bytes and `Copy`, so it
//! lives in whatever outlives a read, and a body split anywhere is the same
//! sequence of calls as one that is not.

use crate::{Base64, Base64Step, Octets, ReadLen};

/// One of `Pc`'s selection parameters.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Selection {
    /// `c`, the clipboard.
    Clipboard,
    /// `p`, the primary selection.
    Primary,
    /// `q`, the secondary selection.
    Secondary,
    /// `s`, xterm's "configurable primary/clipboard selection".
    Select,
    /// `0` to `7`, the X cut buffers.
    CutBuffer(CutBuffer),
}

/// Which of the eight cut buffers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CutBuffer {
    B0,
    B1,
    B2,
    B3,
    B4,
    B5,
    B6,
    B7,
}

impl Selection {
    /// The selection a `Pc` character names, or `None` for a character
    /// outside ctlseqs' set.
    pub const fn of(b: u8) -> Option<Selection> {
        Some(match b {
            b'c' => Selection::Clipboard,
            b'p' => Selection::Primary,
            b'q' => Selection::Secondary,
            b's' => Selection::Select,
            b'0' => Selection::CutBuffer(CutBuffer::B0),
            b'1' => Selection::CutBuffer(CutBuffer::B1),
            b'2' => Selection::CutBuffer(CutBuffer::B2),
            b'3' => Selection::CutBuffer(CutBuffer::B3),
            b'4' => Selection::CutBuffer(CutBuffer::B4),
            b'5' => Selection::CutBuffer(CutBuffer::B5),
            b'6' => Selection::CutBuffer(CutBuffer::B6),
            b'7' => Selection::CutBuffer(CutBuffer::B7),
            _ => return None,
        })
    }

    const fn bit(self) -> u16 {
        1 << match self {
            Selection::Clipboard => 0,
            Selection::Primary => 1,
            Selection::Secondary => 2,
            Selection::Select => 3,
            Selection::CutBuffer(b) => {
                4 + match b {
                    CutBuffer::B0 => 0,
                    CutBuffer::B1 => 1,
                    CutBuffer::B2 => 2,
                    CutBuffer::B3 => 3,
                    CutBuffer::B4 => 4,
                    CutBuffer::B5 => 5,
                    CutBuffer::B6 => 6,
                    CutBuffer::B7 => 7,
                }
            }
        }
    }
}

/// The selections a `Pc` names, as a set.
///
/// **Order is not kept.** ctlseqs builds the list "in the order given", and
/// the order matters only to a read, which "uses the first selection found by
/// asking successively for each item" -- and a read is refused. A write sets
/// every selection named, and a set says that.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Selections(u16);

/// Set once any character of `Pc` arrived, named or not: what tells an
/// empty `Pc`, which means `s 0`, from one that named nothing ctlseqs knows.
const SPELLED: u16 = 1 << 12;

impl Selections {
    /// Nothing named, nothing spelled.
    pub const NONE: Selections = Selections(0);

    /// One more `Pc` character: its selection, if it names one.
    pub const fn push(self, b: u8) -> Selections {
        let named = match Selection::of(b) {
            Some(s) => s.bit(),
            None => 0,
        };
        Selections(self.0 | named | SPELLED)
    }

    /// `Pc` complete: an empty one is `s 0`, ctlseqs' "If the parameter is
    /// empty, xterm uses s 0".
    pub const fn resolve(self) -> Selections {
        match self.0 & SPELLED {
            0 => Selections(
                Selection::Select.bit() | Selection::CutBuffer(CutBuffer::B0).bit() | SPELLED,
            ),
            _ => self,
        }
    }

    /// Whether `s` is among them.
    pub const fn contains(self, s: Selection) -> bool {
        self.0 & s.bit() != 0
    }

    /// Whether any selection ctlseqs knows is named. A `Pc` of characters
    /// outside the set names none, and a write to it goes nowhere.
    pub const fn names_any(self) -> bool {
        self.0 & !SPELLED != 0
    }
}

/// Where in `Pc ; Pd` the string is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Part {
    /// Before the `;` that ends `Pc`.
    Targets,
    /// After it, with no `Pd` byte yet.
    Empty,
    /// `Pd` is exactly `?` so far.
    Question,
    /// `Pd` is data, and the decoder has every byte of it.
    Data,
}

/// An `OSC 52` body after its `52;`, a byte at a time.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Osc52 {
    targets: Selections,
    part: Part,
    data: Base64,
}

/// What a complete `OSC 52` asked for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Osc52End {
    /// No `;` after `Pc`: there is no `Pd`, so the string is not ctlseqs'
    /// form at all.
    Malformed,
    /// `Pd` is `?`: a read of the first of these selections.
    Read(Selections),
    /// `Pd` is base64, and every octet it decoded to has been released --
    /// the last of them in the [`Octets`] [`Osc52::finish`] returns with
    /// this. An empty `Pd` is base64 of nothing, and is a write of nothing.
    Write(Selections),
    /// `Pd` is neither base64 nor `?`: "the selection is cleared". Octets the
    /// decoder released before it found that out are not the data.
    Clear(Selections),
}

impl Osc52 {
    /// The body's first byte after `52;` is next.
    pub const NEW: Osc52 = Osc52 {
        targets: Selections::NONE,
        part: Part::Targets,
        data: Base64::NEW,
    };

    /// One body byte: the octets of `Pd` a completed quantum released, as
    /// [`Base64::push`] answers. `Need` for every byte of `Pc`, and
    /// `Invalid` once `Pd` is known not to be base64.
    pub fn push(&mut self, b: u8) -> Base64Step {
        match self.part {
            Part::Targets => {
                if b == b';' {
                    self.part = Part::Empty;
                } else {
                    self.targets = self.targets.push(b);
                }
                Base64Step::Need
            }
            Part::Empty if b == b'?' => {
                self.part = Part::Question;
                Base64Step::Need
            }
            // A byte after a `?` makes `Pd` neither `?` nor base64, which the
            // decoder says when it is handed the `?` it was not given.
            Part::Question => {
                self.part = Part::Data;
                let _ = self.data.push(b'?');
                self.data.push(b)
            }
            Part::Empty | Part::Data => {
                self.part = Part::Data;
                self.data.push(b)
            }
        }
    }

    /// The terminator arrived: what the string asked for, and the octets of
    /// an unpadded final quantum to append to a write.
    pub fn finish(self) -> (Osc52End, Octets) {
        let targets = self.targets.resolve();
        let none = Octets::NONE;
        match self.part {
            Part::Targets => (Osc52End::Malformed, none),
            Part::Question => (Osc52End::Read(targets), none),
            Part::Empty => (Osc52End::Write(targets), none),
            Part::Data => match self.data.finish() {
                Ok(tail) => (Osc52End::Write(targets), tail),
                Err(_) => (Osc52End::Clear(targets), none),
            },
        }
    }
}

/// Whether the embedder puts a program's `OSC 52` write on the system's
/// clipboard: `On` until it says otherwise, and `Off` where its own
/// setting refuses them after the core has stored one (the app's
/// `[clipboard] osc52 = "off"`). Read by `OSC 61` alone, which names
/// `SetSelection` while it is off.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Osc52Writes {
    #[default]
    On,
    Off,
}

/// **Which control characters the embedder replaces in a paste**, which
/// `OSC 61 ; allowPasteControls` names: `Untold` until it says, and the
/// core claims nothing; `XtermDefault` for xterm's default
/// `disallowedPasteControls`, "BS,DEL,ENQ,EOT,ESC,NUL,STTY", each
/// replaced by a space while `allowPasteControls` is false, its default
/// (`[[source: xterm-man]]`; `removeControls`, `[[source: xterm-button]]`
/// 2582-2690), where every other C0 control passes unchanged.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum PasteControls {
    #[default]
    Untold,
    XtermDefault,
}

/// xterm's default set: each name, and the byte it is when it is one;
/// `STTY` is the tty's special characters, read when a paste is sent.
const XTERM_DISALLOWED: [(&[u8], Option<u8>); 7] = [
    (b"BS", Some(0x08)),
    (b"DEL", Some(0x7f)),
    (b"ENQ", Some(0x05)),
    (b"EOT", Some(0x04)),
    (b"ESC", Some(0x1b)),
    (b"NUL", Some(0x00)),
    (b"STTY", None),
];

impl PasteControls {
    /// Whether the paste-control subcategory `name` is disallowed.
    pub fn disallows(self, name: &[u8]) -> bool {
        match self {
            PasteControls::Untold => false,
            PasteControls::XtermDefault => XTERM_DISALLOWED.iter().any(|(n, _)| *n == name),
        }
    }

    /// Whether a paste replaces `byte` whatever the tty says: one of the
    /// six named characters.
    pub fn replaces(self, byte: u8) -> bool {
        match self {
            PasteControls::Untold => false,
            PasteControls::XtermDefault => XTERM_DISALLOWED.iter().any(|(_, b)| *b == Some(byte)),
        }
    }

    /// Whether the tty's special characters are replaced too (`STTY`).
    pub fn stty(self) -> bool {
        self.disallows(b"STTY")
    }
}

/// How much clipboard memory a terminal is given: the largest copy it will
/// hold, in octets of text.
///
/// The core keeps two areas of that size -- the copy being collected and the
/// last one finished -- because the embedder reads a finished copy after the
/// read it ended in, and a second copy may begin in that same read. So the
/// buffer is twice the text, and a copy longer than the
/// text area is refused whole rather than cut.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ClipboardBudget {
    text: usize,
}

impl ClipboardBudget {
    /// Room for a copy of `text` octets.
    pub const fn of_text(text: usize) -> ClipboardBudget {
        ClipboardBudget { text }
    }

    /// Room for a copy whose base64 body is `body` bytes: three octets for
    /// every four characters, the ratio of section 4 of
    /// `[[source: rfc4648-base64]]`.
    pub const fn of_body(body: usize) -> ClipboardBudget {
        ClipboardBudget { text: body / 4 * 3 }
    }

    /// The largest copy, in octets.
    pub const fn text(self) -> usize {
        self.text
    }

    /// The bytes the two areas take together.
    pub const fn buffer(self) -> usize {
        self.text * 2
    }
}

/// What a finished clipboard write -- `OSC 52`, or an `OSC 5522` clipboard write
/// (`[[source: kitty-clipboard]]`) -- leaves the selections holding.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ClipboardContent<'a> {
    /// These octets: a base64 `Pd` decoded, empty for an empty `Pd`. Bytes,
    /// not text: whether they are UTF-8 is the embedder's to judge.
    Set(&'a [u8]),
    /// Nothing: `Pd` was neither base64 nor `?`, and ctlseqs says "the
    /// selection is cleared".
    Cleared,
    /// An `OSC 5522` clipboard write's parts, each a MIME type and its octets.
    /// Which of them the selection can hold is the embedder's to judge.
    Typed(MimeParts<'a>),
}

/// The last `OSC 52` write the terminal honoured: which selections it named
/// and what they now hold.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ClipboardWrite<'a> {
    pub targets: Selections,
    pub content: ClipboardContent<'a>,
}

/// Why a clipboard write, or a part of one, was refused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ClipboardRefusal {
    /// The storage was given no clipboard area.
    Unprovisioned,
    /// `Pc` named no selection ctlseqs knows.
    NoSelection,
    /// The decoded copy ran past the text area: its true length, which keeps
    /// counting after the area stops holding octets.
    Body(ReadLen),
    /// An `OSC 5522` write was refused, and answered with its status.
    Typed,
    /// A published `OSC 5522` write dropped this many aliases, their target
    /// never having come.
    AliasesDropped(usize),
}

/// The refused clipboard writes split by why, the [`ImageRefusals`] shape:
/// the `OSC 52` ones total the core's `clipboard_writes_refused`, and
/// `typed` and `aliases_dropped` count `OSC 5522`'s.
///
/// [`ImageRefusals`]: crate::ImageRefusals
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ClipboardRefusals {
    /// Writes refused because the storage had no clipboard area.
    pub unprovisioned: usize,
    /// Writes refused because `Pc` named no selection.
    pub no_selection: usize,
    /// Writes refused because the copy ran past the text area.
    pub body: usize,
    /// The true length of the last copy refused for it, so a reader can see
    /// how far to raise the budget. Zero until one is.
    pub body_len: ReadLen,
    /// `OSC 5522` writes refused, each answered with its status.
    pub typed: usize,
    /// Aliases published `OSC 5522` writes dropped because their target
    /// never came.
    pub aliases_dropped: usize,
}

impl ClipboardRefusals {
    /// Nothing refused.
    pub const NONE: ClipboardRefusals = ClipboardRefusals {
        unprovisioned: 0,
        no_selection: 0,
        body: 0,
        body_len: ReadLen::ZERO,
        typed: 0,
        aliases_dropped: 0,
    };

    /// One more refusal.
    pub fn count(&mut self, why: ClipboardRefusal) {
        match why {
            ClipboardRefusal::Unprovisioned => self.unprovisioned += 1,
            ClipboardRefusal::NoSelection => self.no_selection += 1,
            ClipboardRefusal::Body(len) => {
                self.body += 1;
                self.body_len = len;
            }
            ClipboardRefusal::Typed => self.typed += 1,
            ClipboardRefusal::AliasesDropped(n) => self.aliases_dropped += n,
        }
    }

    /// Every refused clipboard write, `OSC 52`'s and `OSC 5522`'s, whatever
    /// its cause. A dropped alias is not a refused write: the write it came
    /// with is published, so `aliases_dropped` is not counted here.
    pub fn total(&self) -> usize {
        self.unprovisioned + self.no_selection + self.body + self.typed
    }
}

/// The longest MIME type an `OSC 5522` clipboard request names, in bytes.
pub const MIME_MAX: usize = 256;

const MIME_NAME_MAX: usize = MIME_MAX;

/// The most parts an `OSC 5522` clipboard write carries.
pub const MIME_PARTS_MAX: usize = 16;

/// The answer to an `OSC 5522` clipboard write, `[[source: kitty-clipboard]]`: one
/// of seven, each sent as its [`token`](KittyWriteStatus::token). The terminal
/// chooses it; nothing read off the wire becomes one.
///
/// Named break: a `FromStr` impl -- an answer echoed back by the program
/// becomes a status the terminal never chose, and this witness compiles:
///
/// ```compile_fail,E0277
/// let _: baud_domain::KittyWriteStatus = "DONE".parse().unwrap();
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum KittyWriteStatus {
    /// The write was taken.
    Done,
    /// The write was malformed: its base64, or a MIME type.
    Einval,
    /// The write ran past a bound: a part, a MIME type or the part count.
    Efbig,
    /// The write was refused by policy.
    Eperm,
    /// A write arrived while the answer to another was open.
    Ebusy,
    /// The embedder could not set the selection.
    Eio,
    /// The write named a selection the terminal does not keep.
    Enosys,
}

impl KittyWriteStatus {
    /// The status as the answer spells it.
    pub const fn token(self) -> &'static [u8] {
        match self {
            KittyWriteStatus::Done => b"DONE",
            KittyWriteStatus::Einval => b"EINVAL",
            KittyWriteStatus::Efbig => b"EFBIG",
            KittyWriteStatus::Eperm => b"EPERM",
            KittyWriteStatus::Ebusy => b"EBUSY",
            KittyWriteStatus::Eio => b"EIO",
            KittyWriteStatus::Enosys => b"ENOSYS",
        }
    }
}

/// Why a MIME type was refused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MimeRefusal {
    /// Not `type/subtype`, with optional parameters after a `;`.
    Malformed,
    /// Longer than the bound on a MIME type.
    TooLong,
}

impl MimeRefusal {
    /// The answer the write gets: [`KittyWriteStatus::Einval`] for a
    /// malformed type, [`KittyWriteStatus::Efbig`] past a bound.
    pub const fn status(self) -> KittyWriteStatus {
        match self {
            MimeRefusal::Malformed => KittyWriteStatus::Einval,
            MimeRefusal::TooLong => KittyWriteStatus::Efbig,
        }
    }
}

/// A MIME type an `OSC 5522` clipboard write names: `type/subtype`, each a name
/// that starts with a letter or digit and goes on in letters, digits and
/// `! # $ & - ^ _ . +`, then any parameters after a `;` in visible ASCII, at
/// most 256 bytes in all. Built only by [`MimeType::parse`].
///
/// Named break: a public field -- a type nobody checked reaches the embedder,
/// and this witness compiles:
///
/// ```compile_fail,E0451
/// let _ = baud_domain::MimeType { name: b"not a type" };
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MimeType<'a> {
    name: &'a [u8],
}

impl MimeType<'static> {}

impl<'a> MimeType<'a> {
    /// `name` as a MIME type, or why it is refused.
    pub fn parse(name: &'a [u8]) -> Result<MimeType<'a>, MimeRefusal> {
        if name.len() > MIME_NAME_MAX {
            return Err(MimeRefusal::TooLong);
        }
        let end = name.iter().position(|&b| b == b';').unwrap_or(name.len());
        let (essence, params) = name.split_at(end);
        let Some(slash) = essence.iter().position(|&b| b == b'/') else {
            return Err(MimeRefusal::Malformed);
        };
        let (ty, sub) = (&essence[..slash], &essence[slash + 1..]);
        let named = |part: &[u8]| {
            part.first().is_some_and(u8::is_ascii_alphanumeric)
                && part
                    .iter()
                    .all(|c| c.is_ascii_alphanumeric() || b"!#$&-^_.+".contains(c))
        };
        if named(ty) && named(sub) && params.iter().all(u8::is_ascii_graphic) {
            Ok(MimeType { name })
        } else {
            Err(MimeRefusal::Malformed)
        }
    }

    /// The type as written, parameters included.
    pub fn as_bytes(self) -> &'a [u8] {
        self.name
    }

    /// `type/subtype`, without the parameters.
    pub fn essence(self) -> &'a [u8] {
        let end = self.name.iter().position(|&b| b == b';');
        &self.name[..end.unwrap_or(self.name.len())]
    }
}

/// One part of an `OSC 5522` clipboard write: a MIME type and its octets.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MimePart<'a> {
    pub mime: MimeType<'a>,
    pub data: &'a [u8],
}

/// The parts of an `OSC 5522` clipboard write, aliases after the parts they
/// offer, each read from the area the write was gathered into. Built only by
/// [`ClipWritten::parts`](crate::ClipWritten::parts), which checks every part
/// lies within that area.
///
/// Named break: a public field -- a part read from an area nobody checked it
/// against reaches the embedder, and this witness compiles:
///
/// ```compile_fail,E0451
/// let _ = baud_domain::MimeParts { table: todo!(), area: &[] };
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MimeParts<'a> {
    table: &'a crate::ClipWritten,
    area: &'a [u8],
}

impl<'a> MimeParts<'a> {
    /// `table`'s parts read from `area`, which every part lies within.
    pub(crate) fn lend(table: &'a crate::ClipWritten, area: &'a [u8]) -> MimeParts<'a> {
        MimeParts { table, area }
    }

    /// How many parts.
    pub fn len(&self) -> usize {
        self.table.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The parts, in the order the write sent them, aliases after.
    pub fn iter(&self) -> MimePartsIter<'a> {
        MimePartsIter {
            parts: *self,
            next: 0,
        }
    }

    /// The first `text/plain` part whose octets are UTF-8, as text.
    pub fn text(&self) -> Option<&'a str> {
        self.iter()
            .filter(|p| p.mime.essence().eq_ignore_ascii_case(b"text/plain"))
            .find_map(|p| core::str::from_utf8(p.data).ok())
    }
}

/// The parts of an `OSC 5522` clipboard write in order, from
/// [`MimeParts::iter`].
///
/// Named break: a public field -- a position past the parts is read, and this
/// witness compiles:
///
/// ```compile_fail,E0451
/// let _ = baud_domain::MimePartsIter { parts: todo!(), next: 0 };
/// ```
#[derive(Clone, Debug)]
pub struct MimePartsIter<'a> {
    parts: MimeParts<'a>,
    next: usize,
}

impl<'a> Iterator for MimePartsIter<'a> {
    type Item = MimePart<'a>;

    fn next(&mut self) -> Option<MimePart<'a>> {
        let part = self.parts.table.part(self.next, self.parts.area)?;
        self.next += 1;
        Some(part)
    }
}

/// A [`MimeType`] held by value, at most [`MIME_MAX`] bytes inline, for a
/// request that outlives the body that named it. Made only from a
/// `MimeType`, so what it holds was checked.
///
/// Named break: a public field -- bytes nobody checked are held as a type,
/// and this witness compiles:
///
/// ```compile_fail,E0451
/// let _ = baud_domain::MimeTypeBuf { bytes: [0; 256], len: 3 };
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MimeTypeBuf {
    bytes: [u8; MIME_MAX],
    len: usize,
}

impl MimeTypeBuf {
    /// No type: a filler in a table of parts, never offered.
    pub(crate) const NONE: MimeTypeBuf = MimeTypeBuf {
        bytes: [0; MIME_MAX],
        len: 0,
    };

    /// The type it holds.
    pub fn as_type(&self) -> MimeType<'_> {
        MimeType {
            name: &self.bytes[..self.len],
        }
    }
}

impl From<MimeType<'_>> for MimeTypeBuf {
    fn from(t: MimeType<'_>) -> MimeTypeBuf {
        let mut b = MimeTypeBuf::NONE;
        let n = t.name.len().min(MIME_MAX);
        b.bytes[..n].copy_from_slice(&t.name[..n]);
        b.len = n;
        b
    }
}

#[cfg(test)]
mod refusal_total {
    use super::*;

    #[test]
    fn total_counts_typed_refusals_and_not_dropped_aliases() {
        let mut r = ClipboardRefusals::NONE;
        r.count(ClipboardRefusal::Typed);
        r.count(ClipboardRefusal::Typed);
        r.count(ClipboardRefusal::AliasesDropped(4));
        r.body = 1;
        assert_eq!(r.typed, 2);
        assert_eq!(r.aliases_dropped, 4);
        assert_eq!(r.total(), 3);
    }
}
