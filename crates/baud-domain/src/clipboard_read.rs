//! A clipboard read, `OSC 5522 ; type=read`: what a program asks for, what
//! the user grants, and the body of the reply.
//!
//! `[[source: kitty-clipboard]]` (47-102, 183-221, 242-252). A read names the
//! MIME types it wants, or the list `.` for the types the clipboard holds;
//! `loc=primary` reads the primary selection; `pw` and `name` ask for later
//! reads on the same tty to be allowed, and "Specifying a password without a
//! human friendly name is equivalent to not specifying a password"; `id` is
//! echoed with "only characters from the set: `[a-zA-Z0-9-_+.]`". A reply
//! opens `status=OK`, or is one of `ENOSYS`, `EPERM` and `EBUSY` instead.
//!
//! Every type here is inline and owns no allocation. The core parses a read
//! into a [`ReadRequest`]; the app grants it or not, and the answer's
//! [`ReadAnswer::reply`] is the body the core frames as an `OSC`.

use core::fmt;

use crate::{
    ClipLoc, ClusterBreak, Codepoint, KittyReadStatus, MIME_PARTS_MAX, MimeType, MimeTypeBuf,
    ReplyId, is_shown_as_replacement,
};

/// The types a read asks for, in the order it named them: one to
/// [`MIME_PARTS_MAX`].
///
/// ```compile_fail,E0451
/// let none = baud_domain::MimeTypes { kinds: todo!(), len: 0 };
/// ```
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct MimeTypes {
    kinds: [MimeTypeBuf; MIME_PARTS_MAX],
    len: usize,
}

impl MimeTypes {
    /// Each type, in the request's order.
    pub fn iter(&self) -> impl Iterator<Item = MimeType<'_>> {
        self.kinds[..self.len].iter().map(MimeTypeBuf::as_type)
    }
}

/// What a read asks for: the list of types the clipboard holds (the payload
/// `.`), or the data of the types it names.
#[derive(Clone, PartialEq, Eq, Debug)]
#[expect(
    clippy::large_enum_variant,
    reason = "a request carries up to sixteen MIME types inline"
)]
pub enum MimeList {
    List,
    Types(MimeTypes),
}

impl MimeList {
    /// A read of `kinds`, or `None` when it names none or more than
    /// [`MIME_PARTS_MAX`].
    pub fn types<'a>(kinds: impl IntoIterator<Item = MimeType<'a>>) -> Option<MimeList> {
        let mut t = MimeTypes {
            kinds: [MimeTypeBuf::NONE; MIME_PARTS_MAX],
            len: 0,
        };
        for k in kinds {
            *t.kinds.get_mut(t.len)? = MimeTypeBuf::from(k);
            t.len += 1;
        }
        (t.len > 0).then_some(MimeList::Types(t))
    }
}

/// The longest `pw` kept; a longer one is treated as no `pw`.
pub const PASSWORD_MAX: usize = 128;

/// A read's `pw`. It is never shown: it has no `Display`, its `Debug` is
/// redacted, and two are compared in time that does not depend on where they
/// differ.
///
/// ```
/// let a = baud_domain::Password::new(b"pw").expect("a password");
/// assert_eq!(format!("{a:?}"), "Password(<redacted>)");
/// ```
///
/// ```compile_fail,E0451
/// let p = baud_domain::Password { bytes: [0; 128], len: 0 };
/// ```
///
/// ```compile_fail,E0277
/// let p = baud_domain::Password::new(b"pw").expect("a password");
/// let shown = format!("{p}");
/// ```
#[derive(Clone)]
pub struct Password {
    bytes: [u8; PASSWORD_MAX],
    len: usize,
}

impl Password {
    /// `pw` as a password; `None` when it is empty or longer than
    /// [`PASSWORD_MAX`].
    pub fn new(pw: &[u8]) -> Option<Password> {
        if pw.is_empty() || pw.len() > PASSWORD_MAX {
            return None;
        }
        let mut bytes = [0; PASSWORD_MAX];
        bytes[..pw.len()].copy_from_slice(pw);
        Some(Password {
            bytes,
            len: pw.len(),
        })
    }
}

impl PartialEq for Password {
    /// Every byte of both, and both lengths, folded before one test.
    fn eq(&self, other: &Password) -> bool {
        let mut d = 0u8;
        for (a, b) in self.bytes.iter().zip(&other.bytes) {
            d |= a ^ b;
        }
        for b in (self.len ^ other.len).to_le_bytes() {
            d |= b;
        }
        core::hint::black_box(d) == 0
    }
}

impl Eq for Password {}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Password(<redacted>)")
    }
}

/// The random bytes a [`OneTime`] is made from.
pub const ONE_TIME_LEN: usize = 16;

/// The one-time `pw` sent with a paste's list of types: the app draws its
/// bytes from the operating system's random source at each paste, and the
/// first read that presents it consumes it.
///
/// ```
/// let o = baud_domain::OneTime::from_random([0xab; 16]);
/// let pw = baud_domain::Password::new(&o.text()).expect("a password");
/// assert!(o.matches(&pw));
/// assert_eq!(format!("{o:?}"), "OneTime(<redacted>)");
/// ```
///
/// ```compile_fail,E0451
/// let o = baud_domain::OneTime { bytes: [0; 16] };
/// ```
pub struct OneTime {
    bytes: [u8; ONE_TIME_LEN],
}

impl OneTime {
    /// A one-time password from `bytes`, which the caller draws from the
    /// operating system's random source.
    pub fn from_random(bytes: [u8; ONE_TIME_LEN]) -> OneTime {
        OneTime { bytes }
    }

    /// The password as sent, its bytes in lowercase hexadecimal.
    pub fn text(&self) -> [u8; 2 * ONE_TIME_LEN] {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = [0; 2 * ONE_TIME_LEN];
        for (pair, b) in out.as_chunks_mut::<2>().0.iter_mut().zip(self.bytes) {
            pair[0] = HEX[usize::from(b >> 4)];
            pair[1] = HEX[usize::from(b & 0xf)];
        }
        out
    }

    /// Whether `pw` is this password, compared as [`Password`]s are.
    pub fn matches(&self, pw: &Password) -> bool {
        Password::new(&self.text()).is_some_and(|t| t == *pw)
    }
}

impl fmt::Debug for OneTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("OneTime(<redacted>)")
    }
}

/// The most characters of a `name` kept.
pub const NAME_CHARS: usize = 40;

const NAME_BYTES: usize = 4 * NAME_CHARS;

/// The `name` a program gives itself: its own claim, which baud cannot
/// check. It has no `Display`; [`ClaimedName::escaped`] is the only way to
/// its text, which holds at most [`NAME_CHARS`] characters cut where a
/// grapheme cluster ends, with every C0 and C1 control, `DEL` and bidi
/// control shown as U+FFFD, as is malformed UTF-8.
///
/// ```
/// let n = baud_domain::ClaimedName::new(b"ed\x1b[2J");
/// assert_eq!(n.escaped(), "ed\u{fffd}[2J");
/// ```
///
/// ```compile_fail,E0451
/// let n = baud_domain::ClaimedName { text: [0; 160], len: 0 };
/// ```
///
/// ```compile_fail,E0277
/// let n = baud_domain::ClaimedName::new(b"ed");
/// let shown = format!("{n}");
/// ```
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ClaimedName {
    text: [u8; NAME_BYTES],
    len: usize,
}

impl ClaimedName {
    /// The name sent, escaped and cut.
    pub fn new(name: &[u8]) -> ClaimedName {
        let mut out = ClaimedName {
            text: [0; NAME_BYTES],
            len: 0,
        };
        let mut brk = ClusterBreak::new();
        let mut cut = 0;
        let mut chars = 0;
        let mut whole = true;
        'all: for chunk in name.utf8_chunks() {
            let malformed = (!chunk.invalid().is_empty()).then_some(char::REPLACEMENT_CHARACTER);
            for c in chunk.valid().chars().map(shown).chain(malformed) {
                if brk.is_break(Codepoint::from_char(c)) {
                    cut = out.len;
                }
                if chars == NAME_CHARS {
                    whole = false;
                    break 'all;
                }
                out.len += c.encode_utf8(&mut out.text[out.len..]).len();
                chars += 1;
            }
        }
        if whole {
            cut = out.len;
        }
        out.text[cut..].fill(0);
        out.len = cut;
        out
    }

    /// The name as the prompt shows it.
    pub fn escaped(&self) -> &str {
        core::str::from_utf8(&self.text[..self.len]).unwrap_or_default()
    }
}

/// `c`, or U+FFFD for a character that is never shown as itself.
fn shown(c: char) -> char {
    if is_shown_as_replacement(c) {
        char::REPLACEMENT_CHARACTER
    } else {
        c
    }
}

/// A read request, as the core parses it.
///
/// ```
/// use baud_domain::{ClaimedName, ClipLoc, MimeList, Password, ReadRequest, ReplyId};
/// let pw = Password::new(b"pw");
/// let r = ReadRequest::new(MimeList::List, ClipLoc::Clipboard, pw, None, ReplyId::new(b"").expect("fits"));
/// assert!(r.pw().is_none(), "a pw without a name is no pw");
/// ```
///
/// ```compile_fail,E0451
/// use baud_domain::{ClipLoc, MimeList, ReadRequest, ReplyId};
/// let r = ReadRequest { kinds: MimeList::List, loc: ClipLoc::Primary, pw: None, name: None, id: ReplyId::new(b"").expect("fits") };
/// ```
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ReadRequest {
    kinds: MimeList,
    loc: ClipLoc,
    pw: Option<Password>,
    name: Option<ClaimedName>,
    id: ReplyId,
}

impl ReadRequest {
    /// The request; `pw` is dropped when there is no `name`.
    pub fn new(
        kinds: MimeList,
        loc: ClipLoc,
        pw: Option<Password>,
        name: Option<ClaimedName>,
        id: ReplyId,
    ) -> ReadRequest {
        let pw = pw.filter(|_| name.is_some());
        ReadRequest {
            kinds,
            loc,
            pw,
            name,
            id,
        }
    }

    /// The list, or the types to read.
    pub fn kinds(&self) -> &MimeList {
        &self.kinds
    }

    /// Which clipboard.
    pub fn loc(&self) -> ClipLoc {
        self.loc
    }

    /// The `pw`, present only with a `name`.
    pub fn pw(&self) -> Option<&Password> {
        self.pw.as_ref()
    }

    /// The `name`.
    pub fn name(&self) -> Option<&ClaimedName> {
        self.name.as_ref()
    }

    /// The id every reply to it echoes.
    pub fn id(&self) -> &ReplyId {
        &self.id
    }
}

/// What lets a read through: the user allowing it once, a `pw` the user
/// allowed for the pty session, or a paste's one-time `pw`.
#[derive(Debug)]
pub enum ReadGrant {
    Once,
    Session(Password),
    Paste(OneTime),
}

/// How a read is answered: with its data, which opens `status=OK`, or with
/// an error code. It is made only from a grant or a refusal.
///
/// ```
/// use baud_domain::{KittyReadStatus, ReadAnswer, ReplyId};
/// let a = ReadAnswer::refused(KittyReadStatus::Eperm);
/// assert_eq!(a.reply(&ReplyId::new(b"").expect("fits")).as_bytes(), b"type=read:status=EPERM");
/// ```
///
/// ```compile_fail,E0451
/// let a = baud_domain::ReadAnswer { outcome: todo!() };
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ReadAnswer {
    outcome: Outcome,
}

/// What a read is answered with: its data, or an error code.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Outcome {
    Data,
    Refused(KittyReadStatus),
}

impl ReadAnswer {
    /// The answer to a granted read: its data.
    pub fn granted(_grant: &ReadGrant) -> ReadAnswer {
        ReadAnswer {
            outcome: Outcome::Data,
        }
    }

    /// The answer to a read that is not granted.
    pub fn refused(status: KittyReadStatus) -> ReadAnswer {
        ReadAnswer {
            outcome: Outcome::Refused(status),
        }
    }

    /// The error code, or `None` for data.
    pub fn status(&self) -> Option<KittyReadStatus> {
        match self.outcome {
            Outcome::Data => None,
            Outcome::Refused(status) => Some(status),
        }
    }

    /// The reply's body, `type=read[:id=..]:status=X`, with `OK` opening
    /// data; the core frames it as an `OSC 5522`.
    pub fn reply(&self, id: &ReplyId) -> ReadReplyBody {
        let mut r = ReadReplyBody {
            bytes: [0; READ_REPLY_MAX],
            len: 0,
        };
        r.put(b"type=read");
        if !id.as_bytes().is_empty() {
            r.put(b":id=");
            r.put(id.as_bytes());
        }
        r.put(b":status=");
        r.put(match self.outcome {
            Outcome::Data => b"OK",
            Outcome::Refused(status) => status.token(),
        });
        r
    }
}

/// The longest reply body: `type=read`, `:id=` and the id, `:status=` and
/// the longest code.
pub const READ_REPLY_MAX: usize = 9 + 4 + crate::REPLY_ID_MAX + 8 + 6;

/// A reply's body, without the `OSC 5522 ;` before it or the `ST` after.
///
/// ```compile_fail,E0451
/// let r = baud_domain::ReadReplyBody { bytes: [0; 155], len: 0 };
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ReadReplyBody {
    bytes: [u8; READ_REPLY_MAX],
    len: usize,
}

impl ReadReplyBody {
    fn put(&mut self, b: &[u8]) {
        self.bytes[self.len..self.len + b.len()].copy_from_slice(b);
        self.len += b.len();
    }

    /// The body's bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}
