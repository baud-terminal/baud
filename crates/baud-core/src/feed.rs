//! Ingest: one lookup a character, and the loop is one line.
//!
//! **The whole decision is in the table.** `graph` says what a byte does and
//! where that leaves the parser; the action says how many bytes it eats. So a
//! three-byte character is one lookup and one step, not three -- which is what
//! makes a table-driven loop competitive with a hand-written one instead of
//! several times slower.
//!
//! This replaced a block classifier and about two hundred lines of walk: six
//! mask extractions a block, run detection, run-length extension past the
//! block boundary, whole-block fast paths and three specialised writers.
//! Everything they did is either in the table now or in one of nine action
//! arms. Several of those pieces were worth real percentages, and the next
//! person should know what was given up for the simplicity.

use crate::graph::{Edge, Node, split};
// `Act` names the ASCII-only ladder's arms and nothing else in this file, so
// the import carries the same gate the block does.
#[cfg(feature = "ascii-only")]
use crate::graph::Act;
use crate::paint::Paint;
use crate::term::Term;
use crate::write::{Csi, act};
use baud_domain::*;

/// **What a feed of a slot reports** ([`Term::feed_slot`]): the stamp of the
/// read's arrival. It borrows the slot, so the slot cannot be refilled while
/// it is held. The rest of the read a hold kept back is
/// [`Term::take_held`]'s alone, which plays a macrograph its reports stopped
/// on before it hands the rest back.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[must_use]
pub struct Fed<'s> {
    stamp: HostTime,
    slot: core::marker::PhantomData<&'s mut [u8]>,
}

impl Fed<'_> {
    /// When the read arrived, as the caller stamped it.
    pub fn stamp(&self) -> HostTime {
        self.stamp
    }
}

/// Where a read's parse starts: [`Fresh`] at its first byte, every read's;
/// [`AfterStop`] after playing on a macrograph its reports stopped
/// (`Term::feed_playing_on`).
trait ReadStart {
    fn start<M: crate::bands::BandMode>(
        p: &mut Paint<'_, '_, M>,
        base: BytePos,
        n: ReadLen,
    ) -> ReadLen;
}

/// A read parsed from its first byte.
struct Fresh;

impl ReadStart for Fresh {
    #[inline(always)]
    fn start<M: crate::bands::BandMode>(
        _: &mut Paint<'_, '_, M>,
        _: BytePos,
        _: ReadLen,
    ) -> ReadLen {
        ReadLen::ZERO
    }
}

/// A read that may follow a macrograph its reports stopped
/// (`Paint::regis_play_on`): how much of it the playing on took, the whole
/// read if it stopped again.
struct AfterStop;

impl ReadStart for AfterStop {
    #[inline(always)]
    fn start<M: crate::bands::BandMode>(
        p: &mut Paint<'_, '_, M>,
        base: BytePos,
        n: ReadLen,
    ) -> ReadLen {
        match p.strs.regis.waits_on_replies() {
            false => ReadLen::ZERO,
            true => p.regis_play_on(base, n),
        }
    }
}

impl Term<'_> {
    /// Ingest `n` bytes starting at `base`.
    ///
    /// **`ReadLen`, not `ByteLen`.** `ByteLen` is a `u16` that saturates, and
    /// taking one here silently discarded everything past 65,535 bytes of a
    /// read -- which read as a chunk-invariance bug in the parser and was a
    /// length lost before it arrived.
    #[inline(always)]
    pub(crate) fn feed(&mut self, base: BytePos, n: ReadLen) {
        let arena = core::mem::take(&mut self.store.arena);
        self.feed_src(arena, base, n);
        self.store.arena = arena;
    }

    /// **Ingest the read in `slot` from `from` on, parsed where it lies**:
    /// no byte is copied into the terminal, and a strip of the eighth bit
    /// is made in the slot itself.
    ///
    /// Positions the feed reports count from the slot's first byte, so a
    /// read fed in parts keeps one numbering. The [`Fed`] borrows the slot:
    /// it cannot be refilled while the feed's report is held.
    ///
    /// ```compile_fail,E0506
    /// fn f(t: &mut baud_core::Term<'_>, slot: &mut [u8]) {
    ///     let fed = t.feed_slot(slot, baud_core::BytePos::ZERO, baud_domain::HostTime::ZERO);
    ///     slot[0] = b'x';
    ///     let _ = fed.stamp();
    /// }
    /// ```
    ///
    /// ```
    /// fn f(t: &mut baud_core::Term<'_>, slot: &mut [u8]) {
    ///     let fed = t.feed_slot(slot, baud_core::BytePos::ZERO, baud_domain::HostTime::ZERO);
    ///     let _ = fed.stamp();
    ///     slot[0] = b'x';
    /// }
    /// ```
    ///
    /// **Only a slot feeds an embedder's terminal**: the arena is the
    /// core's own.
    ///
    /// ```compile_fail,E0624
    /// fn f(t: &mut baud_core::Term<'_>) {
    ///     t.write_at(baud_core::BytePos::ZERO, b"x");
    /// }
    /// ```
    ///
    /// # Panics
    /// If `from` is past the slot's end.
    #[inline(always)]
    pub fn feed_slot<'s>(&mut self, slot: &'s mut [u8], from: BytePos, stamp: HostTime) -> Fed<'s> {
        let n = ReadLen::from_index(slot.len() - from.index());
        self.feed_src(slot, from, n);
        Fed {
            stamp,
            slot: core::marker::PhantomData,
        }
    }

    #[inline(always)]
    fn feed_src(&mut self, src: &mut [u8], base: BytePos, n: ReadLen) {
        // **A banded terminal takes its own copy of the feed**
        // ([`crate::bands::ManyBands`]): one compare a read.
        // **So does a read that starts on an alternate screen whose
        // window-slot index is not the identity**, reading the screen
        // through it ([`crate::bands::OnAlt`]): the two tests are one
        // branch, so the copy that reads through the identity is laid out
        // as the only one inline.
        let slots = self.slots_up();
        if self.store.bands.is_banded() | (slots == crate::bands::SlotsUp::Indexed) {
            return self.feed_other(src, base, n, slots);
        }
        self.feed_in::<crate::bands::OneBand>(src, base, n);
    }

    /// **How a read that starts now reads the screen up**
    /// ([`crate::bands::SlotsUp`]): through the alternate screen's index
    /// when that screen is up, the store lent it one, and a region move
    /// would turn it: the index is off the identity, or the region set
    /// turns it ([`crate::term::Cold::region_turns_index`]). A read through
    /// the identity that brings the screen up with such a region, or sets
    /// one on it, stops there and feeds the rest again
    /// (`Paint::up_through_index`), and leaving the screen puts the index
    /// back to the identity, so a region move rotates or copies by the
    /// same rule wherever the reads end.
    #[inline(always)]
    pub(crate) fn slots_up(&self) -> crate::bands::SlotsUp {
        match self.cold.screen {
            Screen::Normal => crate::bands::SlotsUp::Identity,
            Screen::Alternate => self.slots_up_on_alt(),
        }
    }

    /// [`Term::slots_up`] with the alternate screen up, out of line: a read
    /// on the primary pays one compare, and the read loop it is inlined
    /// into keeps its registers.
    #[inline(never)]
    fn slots_up_on_alt(&self) -> crate::bands::SlotsUp {
        use crate::bands::SlotsUp;
        if !self.store.surfaces.slots().is_empty()
            && (self.store.surfaces.slot_state() == SlotState::Permuted
                || self.cold.region_turns_index(self.rows))
        {
            return SlotsUp::Indexed;
        }
        debug_assert!(
            self.store.surfaces.slots().is_identity(),
            "an alternate screen read through the identity is at the identity"
        );
        SlotsUp::Identity
    }

    #[cold]
    #[inline(never)]
    fn feed_other(
        &mut self,
        src: &mut [u8],
        base: BytePos,
        n: ReadLen,
        slots: crate::bands::SlotsUp,
    ) {
        use crate::bands::{ManyBands, OnAlt, OneBand, SlotsUp};
        match (self.store.bands.is_banded(), slots) {
            (true, SlotsUp::Identity) => self.feed_in::<ManyBands>(src, base, n),
            (true, SlotsUp::Indexed) => self.feed_in::<OnAlt<ManyBands>>(src, base, n),
            // Reached indexed alone; an index at the identity reads rightly
            // through this copy too.
            (false, _) => self.feed_in::<OnAlt<OneBand>>(src, base, n),
        }
    }

    #[inline(always)]
    fn feed_in<M: crate::bands::BandMode>(&mut self, src: &mut [u8], base: BytePos, n: ReadLen) {
        // **Level 1 under ISO 8859-1 strips the eighth bit** "before any
        // processing occurs" (`Cold::strips`), and a control in a read can
        // start or end the strip (`Paint::restrip_from`): both out of line,
        // so the read is parsed here as it always was, one compare before it
        // and one after.
        if self.cold.strips() == crate::term::Strip::Seven {
            return self.feed_stripping::<M>(src, base, n);
        }
        self.feed_read::<Fresh, M>(src, base, n);
        if self.cold.restrip != crate::term::Restrip::Clear {
            self.feed_restripped::<M>(src);
        }
    }

    /// The rest a change of the strip held, parsed as the strip now says;
    /// or the rest the alternate screen coming up held, fed as a read of its
    /// own ([`crate::term::Restrip::Redispatch`]).
    #[cold]
    #[inline(never)]
    fn feed_restripped<M: crate::bands::BandMode>(&mut self, src: &mut [u8]) {
        let how = self.cold.restrip;
        self.cold.restrip = crate::term::Restrip::Clear;
        if let Some(r) = self.cold.width.held.take() {
            match how {
                crate::term::Restrip::Redispatch => self.feed_again(src, r.at, r.len),
                _ => self.feed_stripping::<M>(src, r.at, r.len),
            }
        }
    }

    /// **The rest of a read fed as a read of its own**, in the mode the
    /// screen now up asks for ([`Term::slots_up`]).
    #[inline(never)]
    fn feed_again(&mut self, src: &mut [u8], base: BytePos, n: ReadLen) {
        if n.index() != 0 {
            self.feed_src(src, base, n);
        }
    }

    /// A read parsed while a strip is in force or may change: a byte at a
    /// time while it strips, each stripped as it is reached, and whole once
    /// it does not; a change held the rest, which goes on here, and an
    /// embedder's hold hands the rest of the read to the embedder.
    #[cold]
    #[inline(never)]
    fn feed_stripping<M: crate::bands::BandMode>(
        &mut self,
        src: &mut [u8],
        base: BytePos,
        n: ReadLen,
    ) {
        let (mut at, mut left) = (base, n);
        loop {
            let step = match (self.cold.strips(), left.index()) {
                (crate::term::Strip::Seven, 1..) => {
                    src[at.index()] &= 0x7f;
                    ReadLen::ONE
                }
                _ => left,
            };
            self.feed_read_outlined::<M>(src, at, step);
            at = at.advance_read(step);
            left = left.less(step);
            let held = self.cold.width.held.take();
            match (self.cold.restrip, held) {
                (crate::term::Restrip::Redispatch, held) => {
                    self.cold.restrip = crate::term::Restrip::Clear;
                    match held {
                        Some(r) => self.feed_again(src, r.at, r.len.plus(left)),
                        None => self.feed_again(src, at, left),
                    }
                    return;
                }
                (crate::term::Restrip::Held, Some(r)) => {
                    self.cold.restrip = crate::term::Restrip::Clear;
                    at = r.at;
                    left = r.len.plus(left);
                }
                (crate::term::Restrip::Held, None) => {
                    self.cold.restrip = crate::term::Restrip::Clear;
                }
                (crate::term::Restrip::Clear, Some(r)) => {
                    self.cold.width.held = Some(crate::term::Rest {
                        at: r.at,
                        len: r.len.plus(left),
                    });
                    return;
                }
                (crate::term::Restrip::Clear, None) => {}
            }
            if left.index() == 0 {
                return;
            }
        }
    }

    #[inline(never)]
    fn feed_read_outlined<M: crate::bands::BandMode>(
        &mut self,
        src: &[u8],
        base: BytePos,
        n: ReadLen,
    ) {
        self.feed_read::<Fresh, M>(src, base, n);
    }

    /// **A macrograph its reports stopped, played on** before the rest of
    /// the read it stopped, once the embedder has sent them
    /// (`Term::take_held`): a read of no bytes that starts by playing on
    /// (`Paint::regis_play_on`), and holds no bytes if it stops again.
    #[cold]
    #[inline(never)]
    pub(crate) fn feed_playing_on(&mut self, at: BytePos) {
        use crate::bands::{ManyBands, OnAlt, OneBand, SlotsUp};
        let z = ReadLen::ZERO;
        // A read of no bytes: the parse is lent none.
        let src: &[u8] = &[];
        match (self.store.bands.is_banded(), self.slots_up()) {
            (true, SlotsUp::Identity) => self.feed_read::<AfterStop, ManyBands>(src, at, z),
            (true, SlotsUp::Indexed) => self.feed_read::<AfterStop, OnAlt<ManyBands>>(src, at, z),
            (false, SlotsUp::Identity) => self.feed_read::<AfterStop, OneBand>(src, at, z),
            (false, SlotsUp::Indexed) => self.feed_read::<AfterStop, OnAlt<OneBand>>(src, at, z),
        }
    }

    #[inline(always)]
    fn feed_read<S: ReadStart, M: crate::bands::BandMode>(
        &mut self,
        src: &[u8],
        base: BytePos,
        n: ReadLen,
    ) {
        self.bytes_in += n.index();
        // Where this read starts, for a hide looking back past it
        // (`placed.rs`).
        self.cold.placement.begin(base);
        // A rest no one took is the previous read's.
        self.cold.width.held = None;
        let mut p = Paint::<M>::new(
            &mut self.store,
            self.cy,
            self.cx,
            self.rows,
            self.cols,
            self.cell_height,
            self.cell_width,
            self.rot,
            self.style,
            self.style_raw,
            self.flags,
            self.charset,
            self.cluster,
            self.last_cp,
            &mut self.cold,
            self.title_len,
            self.icon_len,
            self.link,
            src,
        );
        // **A read that goes on writing the status line** takes the line's
        // state back: the terminal between reads is the main display's
        // (`status.rs`). One compare a read, never a byte.
        if p.strs.status.active == baud_domain::ActiveDisplay::Status {
            p.swap_display();
        }
        // The ASCII-only ladder never leaves `Ground`, so it advances none of
        // these; the graph loop below does.
        #[cfg_attr(feature = "ascii-only", allow(unused_mut, unused_variables))]
        // **`enc` is `mut` because `ESC % @` can change it mid-read**, and a
        // stream that switches encoding between two bytes of one `read(2)`
        // must have the second byte parsed by the table the first byte
        // selected. Bound once and copied into `step`, the switch would take
        // effect on the *next* read -- which is a screen that depends on where
        // the reads fell, the exact class chunk invariance exists to catch.
        let (mut enc, mut node, mut utf8, mut min) =
            (p.cold.encoding, self.node, self.utf8, self.utf8_min);
        let csi = &mut self.csi;
        // **One induction variable, as the untyped draft had.** Carrying a
        // position *and* a remaining count, each updated per step, cost 4% of
        // `cat-cjk.raw` and **13% of `asciiquarium.raw`** -- the payload with
        // the most steps per byte. Two counters where the loop needs one is
        // not a typing cost, and the newtypes are free the moment the shape
        // matches: `advance_read` and `less` are an add and a subtract on the
        // same value the untyped loop computed.
        // **The ASCII-only arm: one table, one lookup, one cell, per byte.**
        //
        // No decode, no run scan, no multi-byte nodes -- every byte is a single
        // index into a 256-entry table and the action it names. This is the
        // O(1)-per-byte shape in its purest form, and it exists to answer what
        // that shape actually delivers before any encoding is layered on.
        //
        // Incorrect for any non-ASCII byte by construction, so `cells_written`
        // moves on a payload that has one; `ascii/cat-scroll.raw` is 403
        // non-ASCII bytes in 448,460 and `ascii/git-log.raw` 444 in 501,185.
        #[cfg(feature = "ascii-only")]
        {
            let _ = &csi;
            let mut i = 0usize;
            while i < n.index() {
                let b = StreamByte::from_stream(p.arena[base.index() + i]);
                #[cfg(feature = "diag")]
                {
                    self.iters += 1;
                }
                // **The same ceiling arm, on the ASCII loop.** The lookup and
                // the dispatch still run and nothing reaches the grid, so the
                // pair brackets what a one-byte-an-iteration loop costs
                // against what its per-cell write costs -- which is the only
                // way to tell "the table is slow" from "the write is not
                // vectored".
                #[cfg(feature = "ceiling-no-act")]
                {
                    core::hint::black_box(crate::graph::ascii(b));
                    i += 1;
                    continue;
                }
                #[allow(unreachable_code)]
                match crate::graph::ascii(b) {
                    Act::Text => p.glyph(Codepoint::from_ascii(b), Width::NARROW),
                    Act::Index => {
                        p.index();
                    }
                    Act::LineTab => p.vertical_tab(),
                    Act::Return => p.set_col(CursorCol::moved(Col::ZERO)),
                    Act::Backspace if p.cx.raw() > Col::ZERO => p.set_col(p.cx.before()),
                    _ => {}
                }
                i += 1;
            }
            // The status line's end of a read: one compare while none is shown.
            if p.strs.status.kind != baud_domain::StatusType::None {
                p.read_ends();
            }
            self.cy = p.cy;
            self.cx = p.cx;
            let rots = (p.view.rot(), p.other.rot());
            self.cells_written += p.cells.index();
            p.strs.link_book.read_ends(p.cells, n);
            // The read's borrow ends here, as below: its `Drop` stores each
            // surface's last write.
            drop(p);
            self.set_rots(rots);
            return;
        }
        // The segment arm below consumes the whole read itself and leaves
        // nothing for the main loop, so the initialiser is dead under it.
        // **A macrograph its reports stopped plays on before the read's
        // first byte** (`Paint::regis_play_on`), and holds the whole read if
        // it stops again: only in the empty read `Term::take_held` makes for
        // it (`AfterStop`), so every other read starts at zero as it always
        // did (`Fresh`).
        #[cfg_attr(feature = "ceiling-segment-cache", allow(unused_assignments))]
        #[allow(unreachable_code)]
        let mut done = S::start(&mut p, base, n);
        #[cfg(feature = "diag")]
        let mut iters = 0usize;

        // **Ceiling arm: a repeated redraw costs a hash instead of the loop.**
        //
        // A TUI redraws the same regions over and over. Split `btop.raw` at
        // every absolute cursor move -- the unit it repaints -- and **41.3% of
        // its bytes lie in segments whose exact bytes have been seen before**
        // (vim 61.7%, and asciiquarium only 5.7%). Its loop is 93% of its
        // clock, so this arm asks what is left if those bytes are hashed and
        // skipped rather than parsed.
        //
        // Incorrect by construction -- a skipped segment is never drawn, so
        // the screen is wrong and `cells_written` falls, which is the arm
        // announcing itself. The hash is *inside* the timing, so this is a
        // realistic ceiling rather than an infinite one.
        //
        // **Valid only at whole-file reads.** A segment split across two
        // `read(2)`s would be hashed as two different segments, which prices a
        // different program. Run it at `CHUNK=400000`; the same precondition
        // `probe-pinned-node` carries.
        #[cfg(feature = "ceiling-segment-cache")]
        {
            let bytes = StreamByte::slice_from(&p.arena[base.index()..base.index() + n.index()]);
            let mut at = 0usize;
            while at < bytes.len() {
                // The segment runs to the next absolute cursor move.
                let mut end = at + 1;
                while end < bytes.len() {
                    if bytes[end] == StreamByte::ESC
                        && end + 1 < bytes.len()
                        && bytes[end + 1] == StreamByte::CSI_BRACKET
                        && is_redraw_start(&bytes[end..])
                    {
                        break;
                    }
                    end += 1;
                }
                let h = SegHash::of(&bytes[at..end]);
                let slot = h.slot(SEGS);
                match self.seen[slot] == h {
                    // Seen: the whole segment is free, and the screen is wrong.
                    true => {}
                    false => {
                        self.seen[slot] = h;
                        let mut d = ReadLen::ZERO;
                        let seg = ReadLen::from_index(end - at);
                        while d < seg {
                            d = d.plus(step(
                                &mut p,
                                &mut enc,
                                &mut node,
                                &mut utf8,
                                &mut min,
                                csi,
                                base.advance_read(ReadLen::from_index(at)).advance_read(d),
                                seg.less(d),
                            ));
                        }
                    }
                }
                at = end;
            }
            done = n;
        }

        while done < n {
            #[cfg(feature = "diag")]
            {
                iters += 1;
            }
            done = done.plus(step(
                &mut p,
                &mut enc,
                &mut node,
                &mut utf8,
                &mut min,
                csi,
                base.advance_read(done),
                n.less(done),
            ));
        }

        // **`last_cp` survives the read, and it did not.** `Paint` is built
        // once per `feed` with `last_cp: None`, and nothing wrote it back --
        // so "the preceding graphic character" meant *preceding within this
        // `read(2)`*, and `ab` then `CSI 3 b` in two reads repeated nothing
        // where the same bytes in one read repeat correctly. A screen that
        // depends on where the reads fell.
        //
        // Written back here rather than kept in `Cold`, which is where it used
        // to live and cost **16% of `cat-scroll`**: this is once a read, and
        // that was once a character.
        // The status line's end of a read: one compare while none is shown.
        if p.strs.status.kind != baud_domain::StatusType::None {
            p.read_ends();
        }
        // **The stored Sixels take the shared registers this read
        // redefined, once** (`SixelStream::recolour`): a recolour at each
        // body's end rewrote every shared picture, 8.1-9.6 ms a body over
        // two 3840x2160 ones, so a read of palettes paid it a body. A
        // shared body still open gives what it defined so far first, so the
        // frame after this read shows each definition the read carried, as
        // a VT340's colour map, read at each refresh, does. A compare of
        // the register mode and of a 256-register set (four words) while no
        // colour is owed.
        p.strs.sixel.recolour(p.images);
        self.last_cp = p.last_cp;
        self.cy = p.cy;
        self.cx = p.cx;
        let rots = (p.view.rot(), p.other.rot());
        self.style = p.style;
        self.style_raw = p.style_raw;
        self.flags = p.flags;
        self.charset = p.charset;
        self.cluster = p.cluster;
        // Control-string results, carried back like the cursor. The three
        // states are assignments and the four counters accumulate, which is
        // the same split every counter here has: a length is where the string
        // got to, a count is how many times something was refused.
        self.title_len = p.title_len;
        self.icon_len = p.icon_len;
        self.link = p.link;
        self.vt52_unsupported += p.vt52_unsupported;
        if p.bells > 0 {
            p.bells_read_out();
        }
        self.bells += p.bells;
        self.margin_bells += p.margin_bells;
        self.charset_unsupported += p.charset_unsupported;
        self.unsupported += p.unsupported_total;
        self.unsupported_param += p.unsupported_param;
        self.replacements += p.replacements;
        self.string_truncations += p.string_truncations;
        self.links_refused += p.links_refused;
        self.links_clipped += p.links_clipped;
        self.strings_ignored += p.strings_ignored;
        self.clipboard_reads_refused += p.clipboard_reads_refused;
        self.semantic_marks += p.semantic_marks;
        self.prompt_erases += p.prompt_erases;
        self.clipboard_writes_refused += p.clipboard_writes_refused;
        self.checksums_refused += p.checksums_refused;
        self.marks_dropped = p.clusters.refused;
        self.cells_written += p.cells.index();
        p.strs.link_book.read_ends(p.cells, n);
        #[cfg(feature = "diag")]
        {
            self.iters += iters;
            self.table_hits += p.table_hits;
            self.hist.add(&p.hist);
            for (a, b) in self
                .unsupported_by_final
                .iter_mut()
                .zip(p.unsupported_by_final.iter())
            {
                *a += *b;
            }
            self.scroll_rot += p.scroll_rot;
            self.scroll_copy += p.scroll_copy;
            self.repair_cells = self.repair_cells.plus(p.repair_cells.index());
            self.repair_rows = Rows::of_count(self.repair_rows.index() + p.repair_rows.index());
            self.fast_try += p.fast_try;
            self.fast_hit += p.fast_hit;
            #[cfg(feature = "sgr-table")]
            {
                self.sgr_hit += p.sgr_hit;
            }
            for (a, b) in self.runs.iter_mut().zip(p.runs.iter()) {
                *a += *b;
            }
            for (a, b) in self.stride_scan.iter_mut().zip(p.stride_scan.iter()) {
                *a += b.get();
            }
            for (a, b) in self.run_len.iter_mut().zip(p.run_len.iter()) {
                *a += *b;
            }
        }
        // **The read's borrow of the store ends here**: its `Drop` writes each
        // surface's last write once, for every store the read made
        // (`baud_domain::Stamped`), and the rest of this function reads the
        // terminal again.
        drop(p);
        // **A request that was the read's last byte holds an empty rest**:
        // the parser is still `Held`, with no byte left to take the action
        // that would have said so, and the next read goes on from the node
        // the request's sequence left (`WidthAsk::resume`), VT52's after a
        // DECANM beside it.
        if node == Node::Held {
            node = self.cold.width.resume;
            self.cold.width.held = Some(crate::term::Rest {
                at: base.advance_read(n),
                len: ReadLen::ZERO,
            });
        }
        self.node = node;
        self.utf8 = utf8;
        self.utf8_min = min;
        self.set_rots(rots);
        // **What a hold kept back was not parsed**: it is
        // neither in this read's count nor in its tail, and the feed that
        // takes it counts it (`Term::take_held`).
        let held = self.cold.width.held.map_or(ReadLen::ZERO, |r| r.len);
        self.bytes_in -= held.index();
        // The read's last bytes, for a hide in the next one to look back into:
        // one short copy a read (`placed.rs`). A read of no bytes, a
        // macrograph played on, is lent no slot and looks back at nothing.
        let read = src
            .get(base.index()..base.index() + n.less(held).index())
            .unwrap_or(&[]);
        self.cold.placement.end(StreamByte::slice_from(read));
        // **`?1010`, scroll to the bottom on output**: a read sends the
        // primary's window over the history live, as xterm's scrollTtyOutput
        // does on every read from the pty (`[[source: xterm-reset]]`'s file,
        // the read loop). Once a read, never a byte; reset at power-on.
        // **Here, after the read, and not before it**: the same test at the
        // read's start moved the inlined write loop's code, +0.9% to +1.1%
        // of `ingest2`'s instructions on cat, vim and btop, out of line or
        // not; here it reads within 0.1% of none. A read that ends on the
        // alternate screen leaves the primary's window.
        if n.index() != 0
            && self.cold.screen == baud_domain::Screen::Normal
            && self
                .cold
                .resources
                .is_set(baud_domain::Resource::ScrollOnOutput)
        {
            self.store.book.window = crate::storage::HistoryWindow::Live;
        }
        // **A ReGIS envelope this read cancelled takes its cursors with
        // it**, and displays the first surface again: `CAN`, `SUB` and a
        // stray `ESC` leave the string with no terminator to say so. Once a
        // read, never a byte.
        let regis = &self.store.strs.regis;
        if regis.is_drawn() || regis.surfaces().1 == baud_domain::RegisSurface::Second {
            self.regis_read_ends();
        }
        // **The fence may lag a line the cursor left, never one it is on**:
        // a fence above the line's own would let a write past a double
        // line's half (`Paint::enter_row`), and a sized line exists only
        // with `DECLRMM` reset (`[[source: dec-std-070]]` p. 5-29).
        debug_assert!(
            self.cold.fence <= self.line_fence(),
            "the fence {:?} is past the cursor line's {:?}",
            self.cold.fence,
            self.line_fence()
        );
        // **Under side margins the fence is the right margin unless SLL's
        // limit bounds or the cursor's row is outside the scroll area**,
        // where it is the line's end (`crate::paint::row_fence`): no line
        // is sized while DECLRMM is set (`[[source: dec-std-070]]` p.
        // 5-29), and a display swapped in takes its fence again
        // (`crate::status`).
        debug_assert!(
            self.cold.fence == self.cold.right
                || !self.cold.modes.is_set(ModeBit::SideMargins)
                || self.cold.modes.is_set(ModeBit::LineBounded)
                || self.cold.fence == self.line_fence(),
            "a fence off the right margin under side margins with no line limit bounding \
             and the cursor's row inside the scroll area"
        );
    }
}

/// One step: look the byte up, move where it says, do what it says, and report
/// how much of the read it consumed.
///
/// **Never zero.** Every action eats at least the byte it was found by, so the
/// loop cannot stall on malformed input.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn step<M: crate::bands::BandMode>(
    p: &mut Paint<'_, '_, M>,
    enc: &mut InputEncoding,
    node: &mut Node,
    utf8: &mut Utf8Acc,
    min: &mut Utf8Min,
    csi: &mut Csi,
    from: BytePos,
    left: ReadLen,
) -> ReadLen {
    let b = StreamByte::from_stream(p.arena[from.index()]);
    // **Phase 0b: is the node a loop-carried chain?** `graph[node][byte]` is
    // one load whose *address* needs `node`, which the previous iteration's
    // load produced -- a load-to-load dependence once an iteration that
    // nothing can overlap. This arm indexes the Ground row unconditionally.
    //
    // **The claim that this is exact on a whole-file read is false, and the
    // counters say so.** It read: "the non-Ground nodes exist only for a
    // character a `read(2)` cut in half, so with one read there are none".
    // That is true of the *UTF-8* nodes and of nothing else -- `Escape`,
    // `CsiParam`, `CsiInter`, `CsiIgnore`, the three string bodies and
    // `StrEsc` are entered by every escape sequence in the stream, whatever
    // the read size. Pinned at
    // `Ground` an escape is never parsed and its parameter bytes are drawn as
    // text: at `CHUNK=400000`, `asciiquarium.raw` goes **3,389,132 cells to
    // 29,325,329** and `btop.raw` **7,482,240 to 53,034,740**.
    //
    // So this arm prices the node chain only on a payload with **no escapes**
    // -- `utf8/cat-cjk.raw` and `ascii/cat-scroll.raw` are the two -- and on
    // anything else it is timing a different program that happens to compile.
    // The stated precondition was checked against the UTF-8 half of the graph
    // and never against the half that produced it.
    #[cfg(feature = "probe-pinned-node")]
    let mut e = Edge::of_graph(p.graph, Node::Ground, b);
    #[cfg(not(feature = "probe-pinned-node"))]
    let mut e = Edge::of_graph(p.graph, *node, b);
    // **The graph follows the encoding, the version and a SAPV form's
    // state**: a writer of any that did not `reselect` is caught here, in
    // every debug run.
    debug_assert!(core::ptr::eq(
        p.graph,
        crate::graph::graph_of(
            *enc,
            p.cold.widths.widths(),
            crate::variants::form_read(p.cold.modes)
        )
    ));
    // **Whether a character fits is a property of the read, not of the byte**,
    // so the table cannot answer it and the loop does. A lead whose
    // continuations have not arrived becomes a `Begin`, which parks the
    // accumulator and waits -- at most once per `read(2)`.
    //
    // Bounded by the *read*, not by the arena. Bounding a forward scan by
    // `arena.len()` was a real bug here: it consumed a character before it had
    // arrived, and `cells_written` then depended on the read size -- 8,325,429
    // at 4 KB chunks against 3,322,229 at 256 KB, the same bytes and two
    // answers.
    if !left.holds(e.act.width()) {
        e = split(e.act, *node);
    }
    #[cfg(feature = "diag")]
    {
        crate::graph::count_node(&mut p.hist, *node);
        crate::graph::count_act(&mut p.hist, e.act);
        p.hist.take(*enc, *node, b);
    }
    *node = e.next;
    act(p, e.act, node, enc, utf8, min, csi, from, left)
}

/// How many segment hashes the ceiling arm remembers. The btop capture of
/// 2026-08-27 had 1,126 distinct redraw segments, so 4096 held them all; the
/// capture of 2026-10-28 has not been counted.
#[cfg(feature = "ceiling-segment-cache")]
pub(crate) const SEGS: usize = 4096;

/// Whether a redraw unit begins at the front of `b`: a `CSI` whose final byte
/// moves the cursor somewhere absolute (`CUP`, `VPA`/`HVP`), which is what a
/// TUI emits before repainting a region.
///
/// **It takes the slice, not an index.** The first version took a `Count`,
/// which is a `u16`, so every position past 65,535 saturated and the scan
/// inspected the wrong byte -- the arm then found 8% of `btop.raw`'s repeats
/// instead of 39% and read as a much worse ceiling than it is. Same failure as
/// `feed` taking a `ByteLen` for a read length, which this file already
/// records; a bounded type on an unbounded quantity does not fail loudly.
#[cfg(feature = "ceiling-segment-cache")]
#[inline(always)]
fn is_redraw_start(b: &[StreamByte]) -> bool {
    let mut j = 2;
    while j < b.len() && FinalByte::from_stream(b[j]).is_none() {
        j += 1;
    }
    match j < b.len() {
        false => false,
        true => matches!(
            FinalByte::from_stream(b[j]),
            Some(FinalByte::CUP) | Some(FinalByte::VPA) | Some(FinalByte::HVP)
        ),
    }
}
