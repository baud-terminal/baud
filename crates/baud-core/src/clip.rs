//! `OSC 52` writes: the clipboard body, streamed past `OSC_MAX` into its own
//! areas, decoded as it arrives, and published at the terminator for the
//! embedder to read.
//!
//! **Routed by a prefix, not a graph action.** Every other string kind is
//! named by the graph -- `Act::DcsQuery` and `Act::SixelStart` in `write.rs`
//! -- because each is told apart before its body begins. An OSC's number is
//! its body's first bytes, so `str_put` names this one when the third byte
//! makes the body `52;` and hands every byte after it here. Cancellation needs
//! no rule of its own: `CAN`, `SUB` and `ESC` start no new string and reach no
//! terminator, so nothing is published, and the next `52;` starts afresh.
//!
//! **Two areas**, because the embedder polls after each read and a second
//! copy may begin in the read the first one ended in.
//! The first half of [`StrBuf::clip_area`] collects the copy in flight; the
//! second holds the last one finished, written only at a terminator that
//! publishes.
//!
//! **What is refused and what is cleared.** A write is refused whole and
//! counted -- never cut -- when the storage has no area, when `Pc` names no
//! selection, and when the copy outgrows the area. A `Pd` that is neither
//! base64 nor `?` is not refused: `[[source: ctlseqs]]` says "the selection is
//! cleared", and a clear is published like any write.
//!
//! [`StrBuf::clip_area`]: crate::storage::StrBuf

use crate::paint::Paint;
use baud_domain::*;

/// A count of the `OSC 52` writes the terminal has published, as a reading
/// to compare: an embedder that reads it after a read and finds it moved
/// reads [`crate::Term::clipboard`] for the latest. Two writes finished in one
/// read move it by two and leave the second, which is what the selection
/// would hold after both.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ClipboardWrites(u32);

impl ClipboardWrites {
    pub(crate) const FIRST: ClipboardWrites = ClipboardWrites(0);

    fn next(self) -> ClipboardWrites {
        ClipboardWrites(self.0.wrapping_add(1))
    }
}

/// What the last published write left: which selections, what kind, and how
/// many octets of the second area are its.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Shown {
    Nothing,
    Set(Selections, ReadLen),
    Cleared(Selections),
    /// An `OSC 5522` write, its parts in [`TypedClip`].
    Typed(Selections),
}

/// The clipboard's state, in [`StrBuf`] beside its areas: the string in
/// flight, the octets it has decoded so far, what was last published, and the
/// counts.
///
/// **Not in `Cold`**, whose size is pinned and which the per-glyph write
/// dereferences: this is written only inside a clipboard string, and `StrBuf`
/// is reached only through a control string. Moving it here was not what took
/// `ingest2`'s `cat` back to base, though: with the state in either struct
/// the per-byte loop was instruction for instruction base's, and the cost
/// followed the decoder's placement (`Base64::push`).
///
/// [`StrBuf`]: crate::storage::StrBuf
#[derive(Clone, Copy)]
pub(crate) struct Clip {
    /// `Pc ; Pd` after the `52;`, with the base64 decoder's carry.
    osc: Osc52,
    /// Octets decoded so far. Keeps rising past the area, as `sixel_len`
    /// does, so a copy that outgrew it is seen whole at the terminator.
    len: ReadLen,
    shown: Shown,
    writes: ClipboardWrites,
    refusals: ClipboardRefusals,
    /// Which message the string in flight is.
    via: Via,
    /// iTerm2's segmented copy, open or not.
    segment: Segment,
}

/// The longest `uid` a segmented copy is kept under: `it2copy`'s is
/// `$RANDOM$RANDOM`, ten digits at most.
pub(crate) const UID_MAX: usize = 32;

/// **iTerm2's segmented copy** (`baud_domain::CopyHeader`): `Copy=2;uid`
/// opens it, each `Copy=3;uid:base64` adds a piece to the collecting area
/// with the decoder's carry kept between them, and `Copy=4` publishes it as
/// a whole copy is published. Other output between the pieces leaves it
/// open, as iTerm2's segmented mode "allow[s] unexpected tokens"
/// (`[[source: iterm2-964a75d-vt100terminal]]`). It shares the collecting
/// area with `OSC 52` and `Copy=:`, so either arriving while it is open
/// abandons it, counted under the key.
#[derive(Clone, Copy)]
pub(crate) enum Segment {
    Closed,
    Open { uid: [u8; UID_MAX], len: ByteLen },
}

/// The message a clipboard string came in.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Via {
    Osc52,
    /// iTerm2's `OSC 1337 ; Copy=:`, or its segmented copy at its end.
    Iterm,
    /// A piece of iTerm2's segmented copy: its terminator publishes
    /// nothing.
    Segment,
}

impl Clip {
    pub(crate) const NEW: Clip = Clip {
        osc: Osc52::NEW,
        len: ReadLen::ZERO,
        shown: Shown::Nothing,
        writes: ClipboardWrites::FIRST,
        refusals: ClipboardRefusals::NONE,
        via: Via::Osc52,
        segment: Segment::Closed,
    };

    pub(crate) fn writes(&self) -> ClipboardWrites {
        self.writes
    }

    pub(crate) fn refusals(&self) -> ClipboardRefusals {
        self.refusals
    }

    /// The last write published, read from the second half of `area`, an
    /// `OSC 5522` write's parts through `typed`.
    pub(crate) fn shown<'a>(
        &self,
        area: &'a [u8],
        typed: Option<&'a TypedClip>,
    ) -> Option<ClipboardWrite<'a>> {
        let done = &area[area.len() / 2..];
        match self.shown {
            Shown::Nothing => None,
            Shown::Set(targets, len) => Some(ClipboardWrite {
                targets,
                content: ClipboardContent::Set(&done[..len.index()]),
            }),
            Shown::Cleared(targets) => Some(ClipboardWrite {
                targets,
                content: ClipboardContent::Cleared,
            }),
            Shown::Typed(targets) => Some(ClipboardWrite {
                targets,
                content: ClipboardContent::Typed(typed?.shown.as_ref()?.parts(done)?),
            }),
        }
    }
}

impl<M: crate::bands::BandMode> Paint<'_, '_, M> {
    /// The body just became `52;`: what follows is a clipboard string.
    #[cold]
    #[inline(never)]
    pub(crate) fn clip_start(&mut self) {
        self.close_segment();
        self.cold.str_kind = crate::osc::StrKind::Clipboard;
        self.strs.clip.osc = Osc52::NEW;
        self.strs.clip.len = ReadLen::ZERO;
        self.strs.clip.via = Via::Osc52;
    }

    /// **The body just became `1337;Copy=:`**: what follows is iTerm2's
    /// "base64-encoded string to copy to the pasteboard", the general one
    /// (`[[source: iterm2-escape-codes]]`), so the decoder starts past an
    /// `OSC 52` `c;` and the write takes `OSC 52`'s path and its rules.
    #[cold]
    #[inline(never)]
    pub(crate) fn copy_start(&mut self) {
        self.close_segment();
        self.cold.str_kind = crate::osc::StrKind::Clipboard;
        self.prime_copy();
    }

    /// The decoder past an `OSC 52` `c;`, the area empty: a copy to the
    /// general pasteboard begins.
    fn prime_copy(&mut self) {
        let mut osc = Osc52::NEW;
        let _ = osc.push(b'c');
        let _ = osc.push(b';');
        self.strs.clip.osc = osc;
        self.strs.clip.len = ReadLen::ZERO;
        self.strs.clip.via = Via::Iterm;
    }

    /// One body byte after `52;`.
    #[cold]
    #[inline(never)]
    pub(crate) fn clip_put(&mut self, b: StreamByte) {
        if self
            .strs
            .typed_clip
            .as_deref()
            .is_some_and(|k| k.route == WdataRoute::Data)
        {
            return self.typed_put(b);
        }
        if let Base64Step::Octets(o) = self.strs.clip.osc.push(b.raw_byte()) {
            self.clip_keep(o);
        }
    }

    /// Decoded octets into the collecting half, counted past its end.
    fn clip_keep(&mut self, o: Octets) {
        let half = self.strs.clip_area.len() / 2;
        for &x in o.as_slice() {
            let n = self.strs.clip.len.index();
            if n < half {
                self.strs.clip_area[n] = x;
            }
            self.strs.clip.len = ReadLen::from_index(n + 1);
        }
    }

    /// The terminator: publish the write, refuse it, or count the read.
    #[cold]
    #[inline(never)]
    pub(crate) fn clip_end(&mut self) {
        if self
            .strs
            .typed_clip
            .as_deref_mut()
            .is_some_and(|k| core::mem::replace(&mut k.route, WdataRoute::Off) == WdataRoute::Data)
        {
            return self.typed_end();
        }
        // A piece of a segmented copy: the rest comes in later messages.
        if self.strs.clip.via == Via::Segment {
            return;
        }
        let (end, tail) = self.strs.clip.osc.finish();
        self.clip_keep(tail);
        let half = self.strs.clip_area.len() / 2;
        let len = self.strs.clip.len;
        let (targets, shown) = match end {
            // `52;c` with no second `;`: not ctlseqs' form, so counted where
            // any OSC this core does not act on is.
            Osc52End::Malformed => {
                self.strings_ignored += 1;
                self.unsupported_total += 1;
                return;
            }
            // A `Copy=:` whose data is not base64 copies nothing, as iTerm2's
            // `dataWithBase64EncodedString` gives it nothing to copy, and is
            // counted under its key: it is no `OSC 52` and clears nothing.
            Osc52End::Read(_) | Osc52End::Clear(_) if self.strs.clip.via == Via::Iterm => {
                return self.not_acted(ItermKey::Copy);
            }
            // Silence, and counted. Any reply, empty included, tells a remote
            // program the feature works, and what it would read back is
            // whatever the user last copied.
            Osc52End::Read(_) => {
                self.clipboard_reads_refused += 1;
                return;
            }
            Osc52End::Write(t) => (t, Shown::Set(t, len)),
            Osc52End::Clear(t) => (t, Shown::Cleared(t)),
        };
        let refused = if half == 0 {
            Some(ClipboardRefusal::Unprovisioned)
        } else if !targets.names_any() {
            Some(ClipboardRefusal::NoSelection)
        } else if matches!(shown, Shown::Set(..)) && len.index() > half {
            Some(ClipboardRefusal::Body(len))
        } else {
            None
        };
        if let Some(why) = refused {
            self.strs.clip.refusals.count(why);
            self.clipboard_writes_refused += 1;
            return;
        }
        if let Shown::Set(_, n) = shown {
            let (collect, done) = self.strs.clip_area.split_at_mut(half);
            done[..n.index()].copy_from_slice(&collect[..n.index()]);
        }
        self.strs.clip.shown = shown;
        self.strs.clip.writes = self.strs.clip.writes.next();
    }
}

impl<M: crate::bands::BandMode> Paint<'_, '_, M> {
    /// **A `1337;Copy=` body reached its `:`**, the header before it in
    /// `pending` up to `colon`: a whole copy streams from here, and so does
    /// a piece of the segmented copy open under its `uid`. Any other header
    /// stays in `pending` for the dispatcher.
    #[cold]
    #[inline(never)]
    pub(crate) fn copy_route(&mut self, colon: ByteLen) {
        let header = &self.strs.pending[10..colon.index()];
        let route = match CopyHeader::parse(header) {
            CopyHeader::Whole => Some(Via::Iterm),
            CopyHeader::Segment(uid) if self.segment_is(uid) => Some(Via::Segment),
            _ => None,
        };
        match route {
            Some(Via::Iterm) => self.copy_start(),
            Some(_) => {
                self.cold.str_kind = crate::osc::StrKind::Clipboard;
                self.strs.clip.via = Via::Segment;
            }
            None => {}
        }
    }

    /// Whether the segmented copy open is `uid`'s.
    fn segment_is(&self, uid: &[u8]) -> bool {
        match &self.strs.clip.segment {
            Segment::Open { uid: u, len } => &u[..len.index()] == uid,
            Segment::Closed => false,
        }
    }

    /// `Copy=2;uid`: a segmented copy opens, replacing one open before it
    /// as iTerm2's `terminalBeginCopyToPasteboard` starts afresh. A `uid`
    /// past [`UID_MAX`] opens none and is counted.
    pub(crate) fn segment_begin(&mut self, uid: &[u8]) {
        if uid.len() > UID_MAX {
            self.strs.clip.segment = Segment::Closed;
            return self.not_acted(ItermKey::Copy);
        }
        self.prime_copy();
        let mut u = [0u8; UID_MAX];
        u[..uid.len()].copy_from_slice(uid);
        self.strs.clip.segment = Segment::Open {
            uid: u,
            len: ByteLen::from_index(uid.len()),
        };
    }

    /// `Copy=3;uid:base64` reaching the dispatcher whole: a piece of the
    /// copy open under `uid`, or, under any other, the copy abandoned, as
    /// iTerm2 leaves copy mode when the `uid` differs.
    pub(crate) fn segment_whole(&mut self, uid: &[u8], data: &[u8]) {
        if !self.segment_is(uid) {
            return self.segment_abandon();
        }
        for &b in data {
            self.clip_put(StreamByte::from_stream(b));
        }
    }

    /// `Copy=4`: the segmented copy is published as a whole copy is, or,
    /// with none open, counted.
    pub(crate) fn segment_end(&mut self) {
        if matches!(self.strs.clip.segment, Segment::Closed) {
            return self.not_acted(ItermKey::Copy);
        }
        self.strs.clip.segment = Segment::Closed;
        self.strs.clip.via = Via::Iterm;
        self.clip_end();
    }

    /// The segmented copy abandoned, and counted.
    pub(crate) fn segment_abandon(&mut self) {
        self.strs.clip.segment = Segment::Closed;
        self.not_acted(ItermKey::Copy);
    }

    /// Another clipboard string begins: an open segmented copy, whose area
    /// it takes, is abandoned.
    fn close_segment(&mut self) {
        if matches!(self.strs.clip.segment, Segment::Open { .. }) {
            self.segment_abandon();
        }
    }
}

/// Where an `OSC 5522` clipboard write stands. After an error its packets
/// are ignored until the next `type=write` (`[[source: kitty-clipboard]]`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum WriteStage {
    /// No write open.
    Idle,
    /// A write open to `loc`, its answers to echo `id`.
    Open { loc: ClipLoc, id: Option<ReplyId> },
    /// The write open failed and was answered.
    Failed,
}

/// An `OSC 5522` clipboard write that fits in one body: where it stands, the
/// parts gathered into the clipboard's collecting area, and the write last
/// published, whose octets are copied to the second area. Boxed beside the
/// areas.
#[derive(Debug)]
#[cfg_attr(not(feature = "alloc"), allow(dead_code))]
pub(crate) struct TypedClip {
    stage: WriteStage,
    parts: ClipParts,
    shown: Option<ClipWritten>,
    /// Whether a `type=wdata` packet's data is routed here at its `;`; its
    /// decoder lives in `parts`.
    route: WdataRoute,
}

/// Where a `type=wdata` packet's data goes: nowhere, or into the packet open
/// in a write's `parts`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum WdataRoute {
    Off,
    Data,
}

impl TypedClip {
    /// No write open and none published.
    #[cfg_attr(not(feature = "alloc"), allow(dead_code))]
    pub(crate) fn new() -> TypedClip {
        TypedClip {
            stage: WriteStage::Idle,
            parts: ClipParts::new(),
            shown: None,
            route: WdataRoute::Off,
        }
    }
}

/// The selection an `OSC 5522` write's `loc` names.
fn selections(loc: ClipLoc) -> Selections {
    match loc {
        ClipLoc::Clipboard => Selections::NONE.push(b'c'),
        ClipLoc::Primary => Selections::NONE.push(b'p'),
    }
}

impl<M: crate::bands::BandMode> Paint<'_, '_, M> {
    /// `type=write`: a write opens with no parts, and the write shown until
    /// now is shown no longer. With no clipboard area, or no write state
    /// lent, it is refused with `EPERM`; while another is open, with `EBUSY`,
    /// and that one stays open.
    #[cold]
    #[inline(never)]
    pub(crate) fn clip_write_open(&mut self, loc: ClipLoc, id: Option<ReplyId>) {
        if self.strs.clip_area.len() / 2 == 0 {
            return self.clip_write_fail(KittyWriteStatus::Eperm, id);
        }
        let Some(k) = self.strs.typed_clip.as_deref_mut() else {
            return self.clip_write_fail(KittyWriteStatus::Eperm, id);
        };
        if matches!(k.stage, WriteStage::Open { .. }) {
            return self.clip_write_refuse(KittyWriteStatus::Ebusy, id);
        }
        k.parts.reset();
        k.shown = None;
        k.stage = WriteStage::Open { loc, id };
    }

    /// One `type=wdata` chunk of the open write, gathered into the
    /// collecting area. An error answers it and fails the write.
    #[cold]
    #[inline(never)]
    pub(crate) fn clip_write_data(&mut self, mime: MimeType<'_>, chunk: &[u8]) {
        let half = self.strs.clip_area.len() / 2;
        let Some(k) = self.strs.typed_clip.as_deref_mut() else {
            return;
        };
        let WriteStage::Open { id, .. } = k.stage else {
            return;
        };
        if let Err(s) = k.parts.data(&mut self.strs.clip_area[..half], mime, chunk) {
            self.clip_write_fail(s, id);
        }
    }

    /// `type=walias`: the open write offers `target`'s octets under each
    /// name `list` encodes. An error answers it and fails the write.
    #[cold]
    #[inline(never)]
    pub(crate) fn clip_write_alias(&mut self, target: MimeType<'_>, list: &[u8]) {
        let Some(k) = self.strs.typed_clip.as_deref_mut() else {
            return;
        };
        let WriteStage::Open { id, .. } = k.stage else {
            return;
        };
        if let Err(s) = k.parts.alias(target, list) {
            self.clip_write_fail(s, id);
        }
    }

    /// The empty final `type=wdata`: the open write is published as an
    /// `OSC 52` write is, its octets copied to the second area, and answered
    /// `DONE`; an error answers it and fails the write.
    #[cold]
    #[inline(never)]
    pub(crate) fn clip_write_end(&mut self) {
        let half = self.strs.clip_area.len() / 2;
        let Some(k) = self.strs.typed_clip.as_deref_mut() else {
            return;
        };
        let WriteStage::Open { loc, id } = k.stage else {
            return;
        };
        let (collect, done) = self.strs.clip_area.split_at_mut(half);
        match k.parts.end(collect) {
            Err(s) => self.clip_write_fail(s, id),
            Ok(w) => {
                self.strs
                    .clip
                    .refusals
                    .count(ClipboardRefusal::AliasesDropped(w.dropped()));
                done[..half].copy_from_slice(collect);
                k.shown = Some(w);
                k.stage = WriteStage::Idle;
                self.strs.clip.shown = Shown::Typed(selections(loc));
                self.strs.clip.writes = self.strs.clip.writes.next();
                self.clip_write_answer(KittyWriteStatus::Done, id);
            }
        }
    }

    /// A write packet the parser refused: answered with `status`, failing
    /// the open write. Ignored after an error, until the next `type=write`.
    #[cold]
    #[inline(never)]
    pub(crate) fn clip_write_refused(&mut self, status: KittyWriteStatus) {
        let id = match self.strs.typed_clip.as_deref().map(|k| k.stage) {
            Some(WriteStage::Failed) => return,
            Some(WriteStage::Open { id, .. }) => id,
            _ => None,
        };
        self.clip_write_fail(status, id);
    }

    /// **A `type=wdata` packet's `;` in an `OSC 5522` body**: while a write is
    /// open, the data after it is decoded into the collecting half as it
    /// arrives, the carry kept from byte to byte, so a part is bounded by the
    /// area and not by one body. Any other packet stays a body.
    #[cold]
    #[inline(never)]
    pub(crate) fn typed_route(&mut self) {
        let half = self.strs.clip_area.len() / 2;
        let len = self.cold.str_len.index();
        let Some(k) = self.strs.typed_clip.as_deref_mut() else {
            return;
        };
        let WriteStage::Open { id, .. } = k.stage else {
            return;
        };
        match k
            .parts
            .data_head(&mut self.strs.clip_area[..half], &self.strs.pending[5..len])
        {
            None => {}
            Some(Ok(())) => {
                k.route = WdataRoute::Data;
                self.cold.str_kind = crate::osc::StrKind::Clipboard;
            }
            Some(Err(st)) => self.clip_write_fail(st, id),
        }
    }

    /// One byte of a routed packet's data. An error answers it and fails the
    /// write, whose later bytes are then ignored.
    fn typed_put(&mut self, b: StreamByte) {
        let half = self.strs.clip_area.len() / 2;
        let Some(k) = self.strs.typed_clip.as_deref_mut() else {
            return;
        };
        let WriteStage::Open { id, .. } = k.stage else {
            return;
        };
        if let Err(st) = k
            .parts
            .data_feed(&mut self.strs.clip_area[..half], &[b.raw_byte()])
        {
            self.clip_write_fail(st, id);
        }
    }

    /// A routed packet's terminator: its padding checked and its last octets
    /// kept. An error answers it and fails the write.
    fn typed_end(&mut self) {
        let half = self.strs.clip_area.len() / 2;
        let Some(k) = self.strs.typed_clip.as_deref_mut() else {
            return;
        };
        let WriteStage::Open { id, .. } = k.stage else {
            return;
        };
        if let Err(st) = k.parts.data_end(&mut self.strs.clip_area[..half]) {
            self.clip_write_fail(st, id);
        }
    }

    /// **A routed packet cut off before its terminator**, by `CAN`, `SUB`, an
    /// `ESC` that is not `ST`, or the start of another string: the open packet
    /// and the write's data are discarded, the write fails, and it is answered
    /// [`KittyWriteStatus::Einval`] once, so no part of it is ever published
    /// and no later string's bytes are read as its data. With no packet
    /// routed, nothing.
    pub(crate) fn typed_cut(&mut self) {
        let Some(k) = self.strs.typed_clip.as_deref_mut() else {
            return;
        };
        if core::mem::replace(&mut k.route, WdataRoute::Off) != WdataRoute::Data {
            return;
        }
        let WriteStage::Open { id, .. } = k.stage else {
            return;
        };
        k.parts.reset();
        self.clip_write_fail(KittyWriteStatus::Einval, id);
    }

    /// Refuse, and ignore the write's packets until the next `type=write`.
    fn clip_write_fail(&mut self, status: KittyWriteStatus, id: Option<ReplyId>) {
        if let Some(k) = self.strs.typed_clip.as_deref_mut() {
            k.stage = WriteStage::Failed;
        }
        self.clip_write_refuse(status, id);
    }

    /// Answer `status` and count the refusal.
    fn clip_write_refuse(&mut self, status: KittyWriteStatus, id: Option<ReplyId>) {
        self.strs.clip.refusals.count(ClipboardRefusal::Typed);
        self.clip_write_answer(status, id);
    }

    /// `OSC 5522 ; type=write:status=..`, the id echoed when one was sent
    /// (`[[source: kitty-clipboard]]` 245-252).
    fn clip_write_answer(&mut self, status: KittyWriteStatus, id: Option<ReplyId>) {
        let frame = StringReply::osc(StringTerm::St);
        let mut b = self.reply.lend(self.cold).body(frame);
        b.put(b"5522;type=write:status=");
        b.put(status.token());
        if let Some(i) = id {
            b.put(b":id=");
            b.put(i.as_bytes());
        }
        b.finish();
    }
}
