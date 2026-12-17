//! The child's reads into the core, and the core's answers out behind them.
//! Pure -- reads in, a `Term` and a sink, bytes out -- because both drivers'
//! loops are platform-bound and no test reaches them, the shape `wheel.rs`
//! took for the wheel.

use baud_core::{BytePos, NoticeAsked, PrinterAsked, ReadLen, Rest, Term};
use baud_domain::RegisInput;
use baud_domain::{DecodeBudget, DecodeProgress, KittyFileFailed, KittyFileOwed};
use std::time::{Duration, Instant};

/// [`paced`] with no delay to hold: what a test feeds, its terminal's
/// `RegisHold` off.
#[cfg(test)]
pub fn feed<'r>(
    term: &mut Term<'_>,
    reads: impl IntoIterator<Item = &'r [u8]>,
    sink: impl FnMut(&[u8]),
    after: impl FnMut(&mut Term<'_>),
    log: &mut impl crate::hostlog::Tee,
) {
    let tagged = reads.into_iter().map(|r| (r, ()));
    let _ = feed_parts(term, tagged, sink, after, log);
}

/// [`feed`] with each read's tag, and each part's tag as [`paced`] fed it
/// returned: what the film's tap files a read under, as the app does.
#[cfg(test)]
pub fn feed_parts<'r, T: Part>(
    term: &mut Term<'_>,
    reads: impl IntoIterator<Item = (&'r [u8], T)>,
    sink: impl FnMut(&[u8]),
    after: impl FnMut(&mut Term<'_>),
    log: &mut impl crate::hostlog::Tee,
) -> Vec<T> {
    let mut pace = Pace::new();
    let mut took = Vec::new();
    let mut after = after;
    let _ = paced(
        term,
        &mut pace,
        Instant::now(),
        reads,
        sink,
        |t, _| after(t),
        log,
        &mut took,
    );
    assert!(
        pace.deadline().is_none(),
        "a delay held: feed it with `paced`"
    );
    took
}

/// **The reads a ReGIS delay holds back, and when they go on.** An `S(T)`
/// suspends interpretation for its ticks, "measured from the time the
/// S(T<n>) is interpreted by the device" (`[[source: dec-std-070]]` 070-8
/// § 8.7.1.4.3), and under `RegisHold::On` the core stops the read there
/// (`Term::take_held`, `Term::take_regis_wait`). What is left of the read
/// and every read after it wait here, in order, until the deadline, which
/// the driver's loop schedules -- a wake posted for it on macOS
/// (`Driver::pace_wake`), the `poll` timeout on Linux -- and nothing
/// sleeps.
///
/// **Bounded at [`HELD_MAX`]**: a program that keeps writing through a
/// long delay ends it early once that much waits, counted in `cut`.
///
/// **And a one-shot ReGIS input** (`Term::regis_input`): "no further data
/// from the application (screen output) is processed until the locator
/// input is complete" (`[[source: dec-std-070]]` 070-13 § 5.1). The reads
/// wait with no deadline until a key or a button ends the input, and are
/// fed by the next call after it, which the driver makes at once: Linux's
/// loop on [`Pace::released`], the macOS driver on the wake
/// [`Pace::release`] asks for. Past [`HELD_MAX`] the input is given up
/// with the empty report (`Term::regis_input_abandon`), counted in the
/// core.
///
/// **And the reads behind a DSR `?15` the core holds** (`Term::printer_asked`,
/// under `PrinterHold::On`): they wait until the driver, which reads its
/// printer list off the main thread, answers it through `Term::set_printer`,
/// or at [`PRINTER_WAIT`] are answered from the printer it last had.
///
/// **And the reads behind a `p=alive` the core holds**
/// (`Term::notices_alive_asked`, under `NoticeHold::On`): they wait until
/// the driver, which asks its platform which notifications it still shows,
/// answers it through `Term::answer_notices_alive`, or at [`NOTICE_WAIT`]
/// are answered from the live table as it stands.
///
/// **And the reads behind a file medium the core holds**
/// (`Term::kitty_file_owed`, under `Term::hold_kitty_files`): the file is
/// read on a thread of its own (`kitty_files::FileReader`), its pieces
/// handed to the core a turn's worth at a time as they come, and the reads
/// wait until the read ends, or at [`KITTY_FILE_WAIT`] or [`HELD_MAX`] the
/// read is given up with the one file error and its thread left to end on
/// its own.
///
/// **Each read held keeps its tag**, `T`, with its bytes: what the driver
/// took the read with (`probe::Writers`), so the read is filed under its own
/// verdict when its bytes are fed, not under the read that released it
/// ([`paced`]'s `took`).
pub struct Pace<T = ()> {
    /// **The slot a read is parsed in**, refilled for each read and never
    /// zeroed again.
    slot: Vec<u8>,
    held: std::collections::VecDeque<(Vec<u8>, T)>,
    /// **The bytes `held` holds, all its reads together**, kept as each
    /// read is held and as the reads are taken to be fed.
    held_len: ReadLen,
    until: Option<Instant>,
    input: Input,
    why: Why,
    /// What reads a held file medium.
    files: crate::kitty_files::FileReader,
    /// The held file medium's read, while it runs, and the tag its end
    /// is filed under ([`file_end`]).
    reading: Option<(crate::kitty_files::Reading, T)>,
    /// What the reading thread wakes the driver with.
    wake: Option<crate::kitty_files::Wake>,
    /// Delays ended early by [`HELD_MAX`].
    pub cut: DelaysCut,
    /// The looks at the held bytes (`Pace::waiting`).
    pub looks: HeldLooks,
    /// **What the shell's marks have left open**, stepped over each
    /// part's record as it is taken ([`Taken::ran`]), in the order the
    /// parts ran.
    pub marks: crate::ran::Fold,
    /// **What each re-cut of the primary a call's parts asked for moved**
    /// (`paths::Recuts`): one buffer, cleared as each call starts and
    /// reused, each part's share named on its [`Taken`]. A window resize
    /// between calls takes its own from it as well.
    pub recuts: crate::paths::Recuts,
    /// **A held `p=alive` answered at its wait's end**, not by the driver
    /// ([`notice_wait`]), for the frame rig's door the macOS driver opens
    /// (`probe::AliveAnswered::Bound`): this file names no AppKit crate.
    #[cfg(all(feature = "effect-probe", target_os = "macos"))]
    pub notices_bound: NoticesBound,
}

/// Whether a held `p=alive` was answered at [`NOTICE_WAIT`]'s end since the
/// driver last took it ([`Pace::notices_bound`]).
#[cfg(all(feature = "effect-probe", target_os = "macos"))]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NoticesBound {
    No,
    Answered,
}

/// Whether the held reads wait on a one-shot ReGIS input.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Input {
    Free,
    Waits,
    /// The input an event ended, its held reads owed a feed on the wake
    /// [`Pace::release`] asked for.
    #[cfg(any(target_os = "macos", test))]
    Ended,
}

/// **What an input event owes the reads a one-shot input held**
/// ([`Pace::release`]): a wake, once, for the input it ended.
#[cfg(any(target_os = "macos", test))]
#[must_use]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Release {
    Nothing,
    Wake,
}

/// Whether a [`paced`] call with no read has anything to act on
/// ([`Pace::idle`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Idle {
    Yes,
    No,
}

impl<T> Pace<T> {
    /// **Whether a call with no read would act on nothing**: no read held,
    /// no deadline -- a ReGIS delay's, a held DSR `?15`'s or a held
    /// `p=alive`'s, the only way a printer or notice answer is owed across
    /// calls -- no one-shot input waited on, and no reply the core queued
    /// between calls, which [`paced`] hands on ahead of everything else. A
    /// driver's answer to a held question comes while its deadline stands,
    /// so the call that sends it is never skipped.
    fn idle(&self, term: &Term<'_>) -> Idle {
        let waits = self.until.is_some() || self.input != Input::Free || !self.held.is_empty();
        match waits || !term.reply().is_empty() {
            true => Idle::No,
            false => Idle::Yes,
        }
    }
}

/// What holds the reads while [`Pace`] has a deadline.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Why {
    Delay,
    Printer,
    Notices,
    KittyFile,
}

/// How long a held DSR `?15` waits for the driver's look at its printers
/// before it is answered from the last one: `printerNames` took 0.3-0.8
/// ms a call off a process's first, 3.5-8.6 ms on its first with the
/// print system's daemon running, and 40-78 ms, inside this wait, when
/// that call had to start the daemon.
pub const PRINTER_WAIT: Duration = Duration::from_millis(100);

/// **How long a held `p=alive` waits for the driver's platform list**
/// before it is answered from the live table as it stands: the list is
/// the platform's answer to an asynchronous ask, its time unmeasured here,
/// and this is the most a program's wait for its answer costs.
pub const NOTICE_WAIT: Duration = Duration::from_millis(250);

/// **How long a held file medium's read may go without a piece** before
/// it is given up with the one file error: a path on a mount that never
/// answers would otherwise hold its window's output for good, while a
/// large file still arriving reads through, the wait counted again from
/// each piece taken. An `a=q` through a file that stalls is answered
/// within it ("reply to query actions immediately",
/// `[[source: kitty-graphics]]`, "Querying support").
pub const KITTY_FILE_WAIT: Duration = Duration::from_secs(2);

/// How many delays [`HELD_MAX`] ended early.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct DelaysCut(usize);

impl DelaysCut {
    pub const NONE: DelaysCut = DelaysCut(0);
}

/// **How many times the bytes the reads hold were looked at**: one look per
/// held read walked, or per look at their total, each time a wait asks how
/// many bytes wait.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct HeldLooks(usize);

impl HeldLooks {
    pub const NONE: HeldLooks = HeldLooks(0);
}

/// The bytes a delay may hold before it ends early: four mebibytes, 1,024
/// reads of `READ_CHUNK`.
pub const HELD_MAX: usize = 4 << 20;

impl<T: Copy> Pace<T> {
    pub fn new() -> Pace<T> {
        Pace {
            slot: Vec::new(),
            held: std::collections::VecDeque::new(),
            held_len: ReadLen::ZERO,
            until: None,
            input: Input::Free,
            why: Why::Delay,
            files: crate::kitty_files::FileReader::new(),
            reading: None,
            wake: None,
            cut: DelaysCut::NONE,
            looks: HeldLooks::NONE,
            marks: crate::ran::Fold::default(),
            recuts: crate::paths::Recuts::default(),
            #[cfg(all(feature = "effect-probe", target_os = "macos"))]
            notices_bound: NoticesBound::No,
        }
    }

    /// Whether the reads wait for the driver's printer.
    #[cfg(test)]
    pub fn waits_for_printer(&self) -> bool {
        self.until.is_some() && self.why == Why::Printer
    }

    /// Whether the reads wait for the driver's answer to a `p=alive`.
    #[cfg(test)]
    pub fn waits_for_notices(&self) -> bool {
        self.until.is_some() && self.why == Why::Notices
    }

    /// When the held reads go on, while a delay holds them.
    pub fn deadline(&self) -> Option<Instant> {
        self.until
    }

    /// **Whether reads are held, read and not yet decoded**: a delay's, a
    /// held query's or a one-shot input's, which no byte of has reached the
    /// screen (`history_keys::decide`), on either system.
    pub fn holds(&self) -> bool {
        !self.held.is_empty()
    }

    /// **Whether the held reads are owed a feed at `now`**: a delay's at
    /// its deadline, and a held file medium's on every turn while its read
    /// runs, for what its thread queued since the last.
    #[cfg(any(target_os = "linux", test))]
    pub fn due(&self, now: Instant) -> bool {
        self.until.is_some_and(|t| t <= now) || self.reading.is_some()
    }

    /// **Whether a one-shot input the reads waited on has ended**, so they
    /// are owed a feed now.
    #[cfg(any(target_os = "linux", test))]
    pub fn released(&self, term: &Term<'_>) -> bool {
        self.input != Input::Free && term.regis_input() != RegisInput::OneShot
    }

    /// **A one-shot input this event ended**: its held reads are owed a
    /// feed on a turn of their own, asked once -- "no further data from
    /// the application (screen output) is processed until the locator
    /// input is complete" (`[[source: dec-std-070]]` 070-13 § 5.1), and
    /// once it is, nothing else is waited on. An event that ended no input,
    /// or a second event before the wake's turn, asks for nothing.
    #[cfg(any(target_os = "macos", test))]
    pub fn release(&mut self, term: &Term<'_>) -> Release {
        match self.input == Input::Waits && term.regis_input() != RegisInput::OneShot {
            true => {
                self.input = Input::Ended;
                Release::Wake
            }
            false => Release::Nothing,
        }
    }

    /// **The bytes the reads hold**, as each wait weighs them against
    /// [`HELD_MAX`], counted in [`Pace::looks`].
    fn waiting(&mut self) -> ReadLen {
        self.looks = HeldLooks(self.looks.0 + 1);
        self.held_len
    }

    fn keep(&mut self, bytes: &[u8], tag: T) {
        if !bytes.is_empty() {
            self.held.push_back((bytes.to_vec(), tag));
            self.held_len = self.held_len.plus(ReadLen::of(bytes));
        }
    }

    /// **Every read held, taken to be fed**, the total with them.
    fn take_held(&mut self) -> std::collections::VecDeque<(Vec<u8>, T)> {
        self.held_len = ReadLen::ZERO;
        core::mem::take(&mut self.held)
    }
}

/// **What the core did as a part ran, and where the primary's window stood
/// as it ended**: the part's record (`Term::take_record`), the line at the
/// window's top (`HistoryMark::line`), whether the cursor's row holds
/// cells (`vouch::EndRow`) and whether the part placed an image
/// (`vouch::Drew`), read at the same moment, so each part's lines
/// are placed against its own top -- a page-width request between two
/// parts of one batch re-cuts the lines under the later one -- and the
/// line it ended on is judged by what is on it (`vouch::Below`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Taken {
    pub record: baud_core::ReadRecord,
    pub top: baud_domain::LineIdx,
    pub end_row: crate::vouch::EndRow,
    pub drew: crate::vouch::Drew,
    /// The re-cuts `after` made for the part ([`Pace::recuts`]), told
    /// line by line: none where it made none.
    pub recut: Option<crate::paths::RecutAt>,
    /// **What the shell's marks the core recorded of the part say**
    /// (`ran::Fold::part`), folded as the record is taken.
    pub ran: crate::ran::Folded,
}

/// **A read's tag, cut to a part of its bytes**: what a read carries of
/// its bytes by where they are in it, as the shell's marks are carried by
/// where each ends (`ran::Timeline`), so a part fed files only what its own
/// bytes said, and a part held keeps the rest.
pub trait Part: Copy + PartialEq {
    /// The tag of the bytes from `from` to `to` of its read, fed.
    fn part(self, from: BytePos, to: BytePos) -> Self;
    /// The tag of the bytes from `from` on, held, counted from there.
    fn rest(self, from: BytePos) -> Self;
    /// The tag of a part fed while the pen held `pens`.
    fn under(self, pens: crate::paths::Pens) -> Self;
    /// **Where the read is to be cut at the shell's `D`** (`cut::Plan`):
    /// none for a tag that carries no cut.
    fn plan(&self) -> Option<crate::cut::Plan> {
        None
    }
    /// The tag of a part before the cut, as it is pushed: no plan.
    fn before_cut(self) -> Self {
        self
    }
    /// The running tag after a part before the cut was fed, its record's
    /// verdict folded into the plan's (`vouch::CutAt`).
    fn pre_cut(self, _vouch: crate::vouch::Vouch<crate::vouch::CutAt>) -> Self {
        self
    }
    /// The tag from the cut on, taken with the terminal at `spot`.
    fn after_cut(self, _spot: crate::cut::Spot) -> Self {
        self
    }
    /// The tag where the record did not vouch for the cut: no cut, the read
    /// filed whole as it would have been without one.
    fn uncut(self) -> Self {
        self
    }
    /// **The core placed the shell's `D` where the cut was taken**: the
    /// tag from the cut on is what the bytes from the `D` say, `after`,
    /// and, uncut, what the whole part says, `whole`.
    fn cut_taken(self, _after: crate::ran::Ran, _whole: crate::ran::Ran) -> Self {
        self
    }
    /// **The core did not place the shell's `D` where the cut was taken**:
    /// no cut, the tag as it would have been without one.
    fn cut_refused(self) -> Self {
        self
    }
    /// **The tag of a part fed, carrying what the core did as it ran the
    /// part's bytes** ([`Taken`]), or none: each part fed has its own.
    fn recorded(self, _taken: Option<Taken>) -> Self {
        self
    }
}

/// **Whether a part's record says the core did nothing a reader files**:
/// the cursor's line unchanged, no line written off the forward path, no
/// move, mark, folder report, clear or renumbering, every line feed moved,
/// the parser where it was and every byte under UTF-8. Only such a part
/// may share the tag of the part before it ([`paced`]): two parts that
/// each moved a band by one are two moves, not one.
fn quiet(rec: &baud_core::ReadRecord) -> bool {
    use baud_core::{Cleared, Feeds, Fill, ReadEncoding, Screen};
    let (began, ended) = rec.grounded();
    rec.start() == rec.end()
        && rec.off_path(Screen::Normal).is_none()
        && rec.off_path(Screen::Alternate).is_none()
        && rec.moves().iter().next().is_none()
        && rec.moves().fill() == Fill::Room
        && rec.marks().iter().next().is_none()
        && rec.marks().fill() == Fill::Room
        && rec.folders().iter().next().is_none()
        && rec.folders().fill() == Fill::Room
        && rec.cleared() == Cleared::No
        && rec.renumbered().is_none()
        && rec.feeds() == Feeds::Moved
        && began == ended
        && rec.encoding() == ReadEncoding::Utf8
}

/// No tag: nothing to cut.
impl Part for () {
    fn part(self, _: BytePos, _: BytePos) {}
    fn rest(self, _: BytePos) {}
    fn under(self, _: crate::paths::Pens) {}
}

/// Two tags, the first cut and the second carried whole.
impl<A: Part, B: Copy + PartialEq> Part for (A, B) {
    fn part(self, from: BytePos, to: BytePos) -> (A, B) {
        (self.0.part(from, to), self.1)
    }
    fn rest(self, from: BytePos) -> (A, B) {
        (self.0.rest(from), self.1)
    }
    fn under(self, pens: crate::paths::Pens) -> (A, B) {
        (self.0.under(pens), self.1)
    }
    fn plan(&self) -> Option<crate::cut::Plan> {
        self.0.plan()
    }
    fn before_cut(self) -> (A, B) {
        (self.0.before_cut(), self.1)
    }
    fn pre_cut(self, vouch: crate::vouch::Vouch<crate::vouch::CutAt>) -> (A, B) {
        (self.0.pre_cut(vouch), self.1)
    }
    fn after_cut(self, spot: crate::cut::Spot) -> (A, B) {
        (self.0.after_cut(spot), self.1)
    }
    fn uncut(self) -> (A, B) {
        (self.0.uncut(), self.1)
    }
    fn recorded(self, taken: Option<Taken>) -> (A, B) {
        (self.0.recorded(taken), self.1)
    }
    fn cut_taken(self, after: crate::ran::Ran, whole: crate::ran::Ran) -> (A, B) {
        (self.0.cut_taken(after, whole), self.1)
    }
    fn cut_refused(self) -> (A, B) {
        (self.0.cut_refused(), self.1)
    }
}

/// Whether [`paced`] fed the core anything.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fed {
    Nothing,
    Some,
}

impl Fed {
    fn or(self, other: Fed) -> Fed {
        match (self, other) {
            (Fed::Nothing, Fed::Nothing) => Fed::Nothing,
            _ => Fed::Some,
        }
    }
}

/// Feed each read to the core, in order, and hand `sink` every byte it
/// answered, behind whatever it already owed.
///
/// **The reply buffer is drained after every read**, not once after the
/// batch, and once before the first, so answers an earlier writer left owed
/// do not share it with the first read's. The macOS pump fed every read the
/// reader thread had queued and then drained once, so the answers of all
/// but the first reads were dropped: a burst of `OSC 4` palette queries,
/// one to each 600 bytes of drawing, had 10 of 256 answered. **And inside
/// a read, wherever the core stops it for its answers to go out**
/// ([`hold_replies`]), so one read that asks more than the buffer holds is
/// answered whole too. `sink` is the outbox's `push`, which makes no
/// system call, so draining a part at a time writes no more often than
/// draining a batch did.
///
/// **`after` sees the core after each read**, for what is an event rather
/// than state: an `OSC 52` write (`clip.rs`). The core keeps only the last
/// write it finished, so a batch whose reads each finish one would hand a
/// poll after the batch only the last; a title is state and is read once
/// after the batch, beside this.
///
/// **And the rest of a read a page-width request held** (`Term::take_held`,
/// under `WidthHold::On`): `after` sees the core at the request, resizes it
/// if it honours one, and the rest of the read is fed after -- so a program
/// that asks for 132 columns and draws in the same read draws at 132.
///
/// **And a ReGIS delay** (`Term::take_regis_wait`, under
/// `RegisHold::On`): the reads it holds wait in `pace` until its deadline,
/// and are fed first, in order, by the first call at or after it. `now` is
/// the call's time, which a delay met here is measured from.
///
/// **And a DSR `?15` under `PrinterHold::On`**: the core stops the read
/// there with the answer owed, `after` asks the driver's printer list off
/// the main thread, and the rest of the read and every read after it wait
/// in `pace` until the driver answers through `Term::set_printer` or
/// [`PRINTER_WAIT`] passes; the answer goes to `sink` ahead of them.
///
/// **And a program's log** (`hostlog.rs`): the core stops a read at each
/// change of `?46` too, so each part is handed to `log` if the core was
/// logging when it was fed, and `log` follows the core after it -- the
/// bytes from the one after `?46 h` up to the end of `?46 l`, as xterm
/// logs them. A part a delay holds is logged when it is fed.
///
/// **And what was fed, read by read** (`took`): each read's tag, pushed
/// once for every part of it fed in this call and cut to that part's bytes
/// ([`Part`]), a held read's when its bytes go on, so the driver files the
/// rows this call wrote under the reads that wrote them, none under a read
/// still held, and a folder report's verdict with the part that fed it.
///
/// **And nothing but the re-cuts' clearing, with no read on an idle pace**
/// ([`Pace::idle`]): the macOS pump calls this on every turn, a caret's
/// tick included, and the waits' checks, the reply's hand-on and the log's
/// follow would each act on nothing. A log the writer failed, or a `?46`
/// the core left, is followed at the next read, before any of its bytes.
#[allow(clippy::too_many_arguments)]
pub fn paced<'r, T: Part>(
    term: &mut Term<'_>,
    pace: &mut Pace<T>,
    now: Instant,
    reads: impl IntoIterator<Item = (&'r [u8], T)>,
    mut sink: impl FnMut(&[u8]),
    mut after: impl FnMut(&mut Term<'_>, &mut crate::paths::Recuts),
    log: &mut impl crate::hostlog::Tee,
    took: &mut Vec<T>,
) -> Fed {
    // The re-cuts first, so a window resize's between calls is not read
    // again after this one, idle or not.
    pace.recuts.clear();
    let mut reads = reads.into_iter().peekable();
    if reads.peek().is_none() && pace.idle(term) == Idle::Yes {
        return Fed::Nothing;
    }
    printer_wait(term, pace, now);
    notice_wait(term, pace, now);
    let ended = kitty_wait(term, pace, now, took);
    owed(term, &mut sink);
    log.follow(term);
    if pace.input != Input::Free {
        let waiting = pace.waiting().index();
        if term.regis_input() == RegisInput::OneShot {
            if waiting <= HELD_MAX {
                for (bytes, tag) in reads {
                    pace.keep(bytes, tag);
                }
                return Fed::Nothing;
            }
            term.regis_input_abandon();
            owed(term, &mut sink);
        }
        pace.input = Input::Free;
    }
    if let Some(t) = pace.until {
        let waiting = pace.waiting().index();
        if now < t && waiting <= HELD_MAX {
            for (bytes, tag) in reads {
                pace.keep(bytes, tag);
            }
            return Fed::Nothing;
        }
        if now < t {
            pace.cut = DelaysCut(pace.cut.0 + 1);
        }
        pace.until = None;
    }
    let held = pace.take_held();
    let mut fed = ended;
    for (bytes, tag) in held.iter() {
        fed = paced_one(
            term,
            pace,
            now,
            (bytes, *tag),
            &mut sink,
            &mut after,
            log,
            took,
        )
        .or(fed);
    }
    for (bytes, tag) in reads {
        fed = paced_one(
            term,
            pace,
            now,
            (bytes, tag),
            &mut sink,
            &mut after,
            log,
            took,
        )
        .or(fed);
    }
    fed
}

/// **A held DSR `?15`'s wait ends**: answered by the driver, or past
/// [`PRINTER_WAIT`] or [`HELD_MAX`] answered here from the printer the core
/// last had, so a driver whose look never lands holds nothing for long.
fn printer_wait<T: Copy>(term: &mut Term<'_>, pace: &mut Pace<T>, now: Instant) {
    let Some(t) = pace.until.filter(|_| pace.why == Why::Printer) else {
        return;
    };
    let waiting = pace.waiting().index();
    if term.printer_asked() == PrinterAsked::Owed && (now >= t || waiting > HELD_MAX) {
        let last = term.printer();
        term.set_printer(last);
    }
    if term.printer_asked() == PrinterAsked::No {
        pace.until = None;
    }
}

/// **A held `p=alive`'s wait ends**: answered by the driver, or past
/// [`NOTICE_WAIT`] or [`HELD_MAX`] answered here from the live table as it
/// stands, so a platform whose list never comes holds nothing for long.
fn notice_wait<T: Copy>(term: &mut Term<'_>, pace: &mut Pace<T>, now: Instant) {
    let Some(t) = pace.until.filter(|_| pace.why == Why::Notices) else {
        return;
    };
    let waiting = pace.waiting().index();
    if term.notices_alive_asked() == NoticeAsked::Owed && (now >= t || waiting > HELD_MAX) {
        term.answer_notices_alive();
        #[cfg(all(feature = "effect-probe", target_os = "macos"))]
        {
            pace.notices_bound = NoticesBound::Answered;
        }
    }
    if term.notices_alive_asked() == NoticeAsked::No {
        pace.until = None;
    }
}

/// **A held file medium's read goes on**: what its thread has read so far
/// to the core, a turn's worth, and its end. A piece taken counts the wait
/// again from `now`; at [`KITTY_FILE_WAIT`] with no piece since, or past
/// [`HELD_MAX`], everything queued is taken and a read still running is
/// given up with the one file error, its thread left to end on its own.
/// A read that ends is a part of its own in `took` ([`file_end`]), and the
/// call has fed the core.
fn kitty_wait<T: Part>(
    term: &mut Term<'_>,
    pace: &mut Pace<T>,
    now: Instant,
    took: &mut Vec<T>,
) -> Fed {
    let Some(t) = pace.until.filter(|_| pace.why == Why::KittyFile) else {
        return Fed::Nothing;
    };
    let waiting = pace.waiting().index();
    let due = now >= t || waiting > HELD_MAX;
    let drain = match due {
        true => crate::kitty_files::Drain::All,
        false => crate::kitty_files::Drain::Step,
    };
    let mut moved = Moved::No;
    let taken = match pace.reading.as_mut() {
        Some((r, _)) => r.take(drain, &mut |b| {
            moved = Moved::Yes;
            term.kitty_file_piece(b)
        }),
        None => crate::kitty_files::Took::Ended(Err(KittyFileFailed)),
    };
    let read = match taken {
        crate::kitty_files::Took::Ended(read) => read,
        crate::kitty_files::Took::Running if waiting <= HELD_MAX && moved == Moved::Yes => {
            pace.until = Some(now + KITTY_FILE_WAIT);
            return Fed::Nothing;
        }
        crate::kitty_files::Took::Running if due => {
            crate::warn!("kitty graphics: a file read given up at its deadline");
            Err(KittyFileFailed)
        }
        crate::kitty_files::Took::Running => return Fed::Nothing,
    };
    match pace.reading.take() {
        Some((_, tag)) => {
            file_end(term, &mut pace.marks, read, tag, took);
        }
        None => term.kitty_file_end(read),
    }
    pace.until = None;
    Fed::Some
}

/// Whether a turn took a piece of a held file medium's read.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Moved {
    No,
    Yes,
}

/// **A file medium's read ends, a part of its own of none of the read's
/// bytes**, as a resize's part is: the image its end places, the cursor it
/// moves and the reply it owes are on this part's record, read at once,
/// with whether it placed an image (`vouch::Drew`), filed under `tag` --
/// none of them on the part before it, which was recorded as the
/// terminator stopped it, or on the part after. A part with a quiet
/// record that placed nothing is not pushed. What it pushed, if anything.
fn file_end<T: Part>(
    term: &mut Term<'_>,
    marks: &mut crate::ran::Fold,
    read: Result<(), KittyFileFailed>,
    tag: T,
    took: &mut Vec<T>,
) -> Option<Taken> {
    let images = crate::vouch::ImagesAt::of(term);
    term.kitty_file_end(read);
    let record = term.take_record();
    let drew = crate::vouch::Drew::of(images, term);
    if quiet(&record) && drew == crate::vouch::Drew::Nothing {
        return None;
    }
    let at = BytePos::ZERO;
    let taken = Taken {
        record,
        top: term.history_mark().line(),
        end_row: crate::vouch::EndRow::of(term),
        drew,
        recut: None,
        ran: marks.part(&record, at, at),
    };
    took.push(tag.recorded(Some(taken)));
    Some(taken)
}

/// **A file medium the core holds is read**: on a thread of its own, the
/// rest of the read and the reads after it held until it ends, its end
/// filed under `tag` -- or, ended at once or refused unread, how it ended,
/// for the caller to end it ([`file_end`]) and feed the rest on in this
/// call.
fn kitty_read<T: Copy>(term: &mut Term<'_>, pace: &mut Pace<T>, now: Instant, tag: T) -> FileRead {
    let started = term
        .kitty_file_asked()
        .map(|req| pace.files.start(&req, pace.wake.clone()));
    let Some(mut reading) = started else {
        return FileRead::Ended(Err(KittyFileFailed));
    };
    let took = reading.take(crate::kitty_files::Drain::Step, &mut |b| {
        term.kitty_file_piece(b)
    });
    match took {
        crate::kitty_files::Took::Ended(read) => FileRead::Ended(read),
        crate::kitty_files::Took::Running => {
            pace.reading = Some((reading, tag));
            pace.until = Some(now + KITTY_FILE_WAIT);
            pace.why = Why::KittyFile;
            FileRead::Running
        }
    }
}

/// Whether [`kitty_read`] left the reads held, or how the read ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FileRead {
    Ended(Result<(), KittyFileFailed>),
    Running,
}

/// One read for [`paced`]: held behind a delay this call met, or fed, its
/// tag pushed to `took`, and what is left of it held, with its tag, if it
/// meets one.
#[allow(clippy::too_many_arguments)]
fn paced_one<T: Part>(
    term: &mut Term<'_>,
    pace: &mut Pace<T>,
    now: Instant,
    (bytes, tag): (&[u8], T),
    sink: &mut impl FnMut(&[u8]),
    after: &mut impl FnMut(&mut Term<'_>, &mut crate::paths::Recuts),
    log: &mut impl crate::hostlog::Tee,
    took: &mut Vec<T>,
) -> Fed {
    if bytes.is_empty() {
        return Fed::Nothing;
    }
    // A delay or a one-shot input met in this call holds the rest of the
    // batch behind it.
    if pace.until.is_some() || pace.input == Input::Waits {
        pace.keep(bytes, tag);
        return Fed::Nothing;
    }
    pace.slot.clear();
    pace.slot.extend_from_slice(bytes);
    // The tag of the part last fed, without its record: a stop that
    // changes nothing of it, a reply hold's or a `?46` one's, pushes no
    // tag of its own unless the core did something in the part (`quiet`).
    let mut last = None;
    let mut last_end = None;
    // The read's tag, the shell's from the cut on (`cut.rs`).
    let mut tag = tag;
    // Where the cut was taken at the shell's `D`, until the part from it
    // is recorded: its record must place that `D` there too.
    let mut at_cut = None;
    let mut next = Some(Rest {
        at: BytePos::ZERO,
        len: ReadLen::from_index(bytes.len()),
    });
    while let Some(r) = next {
        let end = r.at.index() + r.len.index();
        // **The cut, where this part begins at it**: at zsh's run if it may
        // take it there, read from the terminal now, else at the `D`; taken
        // only where every part before it and the cut's own point vouch
        // that the bytes before it wrote only forward (`vouch::CutAt`), the
        // point by a record of nothing taken there, which says where the
        // parser stands and under which encoding.
        if let Some(plan) = tag.plan() {
            let eol = plan
                .eol()
                .is_some_and(|e| e.at() == r.at && crate::cut::eol_holds(term, e));
            if eol || plan.d() == r.at {
                let here = term.take_record();
                let here = crate::vouch::CutAt::of(
                    &here,
                    crate::vouch::Matched::of(&here, &crate::ran::Timeline::default()),
                );
                tag = match plan.before().map_or(here, |b| b.and(here)) {
                    crate::vouch::Vouch::Yes(_) => {
                        at_cut = Some(plan.d());
                        tag.after_cut(crate::cut::Spot::of(term))
                    }
                    crate::vouch::Vouch::No(_) => tag.uncut(),
                };
            }
        }
        // The part stops where the cut may come inside it.
        let stop = tag
            .plan()
            .and_then(|p| {
                [p.eol().map(crate::cut::Eol::at), Some(p.d())]
                    .into_iter()
                    .flatten()
                    .map(BytePos::index)
                    .filter(|&s| s > r.at.index() && s < end)
                    .min()
            })
            .unwrap_or(end);
        let logging = term.log_mode();
        let pen = crate::paths::Pen::of(term);
        let images = crate::vouch::ImagesAt::of(term);
        let _ = term.feed_slot(&mut pace.slot[..stop], r.at, baud_domain::HostTime::ZERO);
        owed(term, sink);
        let held = term.take_held();
        let fed_to = held.map_or(stop, |n| n.at.index());
        next = match (held, stop < end) {
            // No hold stops the bytes before a cut, which hold nothing that
            // asks or waits; were one to, the rest is the read's.
            (Some(n), true) => Some(Rest {
                at: n.at,
                len: ReadLen::from_index(end - n.at.index()),
            }),
            (Some(n), false) => Some(n),
            (None, true) => Some(Rest {
                at: BytePos::from_index(stop),
                len: ReadLen::from_index(end - stop),
            }),
            (None, false) => None,
        };
        let pens = crate::paths::Pens::of(pen, crate::paths::Pen::of(term));
        if logging == baud_core::LogMode::Started {
            log.take(&bytes[r.at.index()..fed_to]);
        }
        log.follow(term);
        // The part's record, taken before `after`, so the lines its bytes
        // wrote are named on the numbers they were written at, and the
        // window's top with it: once per part, never per byte. What its
        // marks say is folded from it, in the order the parts ran.
        let rec = term.take_record();
        let folded = pace.marks.part(&rec, r.at, BytePos::from_index(fed_to));
        // **The part from the cut is the shell's only where the core placed
        // its `D` where the sniff did**, the shell's with its token: any
        // other record of it, and there is no cut.
        if let Some(d) = at_cut.take() {
            tag = match folded.after_at(d) {
                Some(after) => tag.cut_taken(after, folded.ran),
                None => tag.cut_refused(),
            };
        }
        // A part before the cut is pushed with no plan; the line it ended
        // on is judged by its own record (`vouch::Below`).
        let piece = match tag.plan() {
            Some(_) => tag.before_cut(),
            None => tag,
        };
        let fed = piece
            .part(r.at, BytePos::from_index(fed_to))
            .under(pens)
            .recorded(None);
        let top = term.history_mark().line();
        let end_row = crate::vouch::EndRow::of(term);
        let drew = crate::vouch::Drew::of(images, term);
        let grid = term.geometry();
        after(term, &mut pace.recuts);
        let made = pace.recuts.seal();
        // **A resize the embedder made for the part** -- a page-width
        // request's -- is a part of its own after it, of none of its bytes:
        // its record says the lines were renumbered, and what the resize
        // told of its re-cut rides with it (`paths::RecutAt`), so the lines
        // the part wrote are filed on the old numbers and then carried. One
        // that told nothing renumbers them for every reader after it.
        let resized = (made == crate::paths::Sealed::Yes || term.geometry() != grid).then(|| {
            let end = BytePos::from_index(fed_to);
            let resize = piece.part(end, end).under(pens);
            let rec = term.take_record();
            let taken = Taken {
                record: rec,
                top: term.history_mark().line(),
                end_row: crate::vouch::EndRow::of(term),
                drew: crate::vouch::Drew::Nothing,
                recut: (made == crate::paths::Sealed::Yes)
                    .then_some(crate::paths::RecutAt::before(top)),
                ran: pace.marks.part(&rec, end, end),
            };
            (resize, taken)
        });
        // A part before the cut folds its verdict into the plan's. Its
        // record was taken before `after`, so a page-width request's resize
        // is not on it and does not refuse the cut here: the resize's own
        // part says the lines were renumbered, and a cut a re-cut came
        // among is refused where the parts are filed
        // (`Probes::drain_segment`).
        if tag.plan().is_some() {
            tag = tag.pre_cut(crate::vouch::CutAt::of(
                &rec,
                crate::vouch::Matched::of(&rec, &folded.marks),
            ));
        }
        // A quiet part that left text on a row the part before left empty,
        // took the cursor to the status line or placed an image is not
        // quiet: the part before may have vouched its row clean.
        let filled = (last_end == Some(crate::vouch::EndRow::Empty)
            && end_row != crate::vouch::EndRow::Empty)
            || drew == crate::vouch::Drew::Image;
        if last != Some(fed) || !quiet(&rec) || filled {
            took.push(fed.recorded(Some(Taken {
                record: rec,
                top,
                end_row,
                drew,
                recut: None,
                ran: folded,
            })));
            last = Some(fed);
            last_end = Some(end_row);
        }
        if let Some((resize, taken)) = resized {
            took.push(resize.recorded(Some(taken)));
            last = Some(resize);
            last_end = Some(taken.end_row);
        }
        if let Some(w) = term.take_regis_wait() {
            pace.until = Some(now + Duration::from_micros(w.micros()));
            pace.why = Why::Delay;
            if let Some(r) = next.take() {
                pace.keep(
                    &bytes[r.at.index()..r.at.index() + r.len.index()],
                    tag.rest(r.at),
                );
            }
        }
        // `after` saw the question and asked the driver's printer list.
        if term.printer_asked() == PrinterAsked::Owed {
            pace.until = Some(now + PRINTER_WAIT);
            pace.why = Why::Printer;
            if let Some(r) = next.take() {
                pace.keep(
                    &bytes[r.at.index()..r.at.index() + r.len.index()],
                    tag.rest(r.at),
                );
            }
        } else if term.notices_alive_asked() == NoticeAsked::Owed {
            // The driver saw the question and asked its platform's list.
            pace.until = Some(now + NOTICE_WAIT);
            pace.why = Why::Notices;
            if let Some(r) = next.take() {
                pace.keep(
                    &bytes[r.at.index()..r.at.index() + r.len.index()],
                    tag.rest(r.at),
                );
            }
        } else if term.kitty_file_owed() == KittyFileOwed::Yes {
            // The terminator stopped the read with its file owed; its end
            // is a part of its own after this one, of none of its bytes.
            let end = BytePos::from_index(fed_to);
            let ending = piece.part(end, end).under(pens);
            match kitty_read(term, pace, now, ending) {
                FileRead::Running => {
                    if let Some(r) = next.take() {
                        pace.keep(
                            &bytes[r.at.index()..r.at.index() + r.len.index()],
                            tag.rest(r.at),
                        );
                    }
                }
                // Ended at once: its answer goes out ahead of the rest,
                // and in this call when no rest follows.
                FileRead::Ended(read) => {
                    if let Some(taken) = file_end(term, &mut pace.marks, read, ending, took) {
                        last = Some(ending);
                        last_end = Some(taken.end_row);
                    }
                    owed(term, sink)
                }
            }
        } else if pace.until.is_none() && term.regis_input() == RegisInput::OneShot {
            // A delay taken in this feed holds the reads first.
            pace.input = Input::Waits;
            if let Some(r) = next.take() {
                pace.keep(
                    &bytes[r.at.index()..r.at.index() + r.len.index()],
                    tag.rest(r.at),
                );
            }
        }
    }
    Fed::Some
}

/// **A read stops for its answers to go out** (`Term::set_reply_hold`),
/// and [`paced`] sends them and feeds the rest: one read of questions that
/// owes more than the core's reply buffer holds -- a multiplexer's palette, a
/// DECRQSS for each seven bytes -- is answered whole and in order, where
/// the answers past the buffer were dropped. Both drivers set it.
pub fn hold_replies(term: &mut Term<'_>) {
    term.set_reply_hold(baud_core::ReplyHold::On);
}

/// **A window's kitty file mediums are read off the thread that feeds
/// it** (`Term::hold_kitty_files`): a `t=f`, `t=t` or `t=s` terminator
/// holds the read, `pace`'s reader reads the file on a thread of its own,
/// and `wake` gives the driver a turn at each piece and at the read's end,
/// on which [`paced`], called with no read, hands them to the core. The
/// read's deadline is [`Pace::deadline`], which a driver waits on as it
/// waits on a delay's. Both drivers set it.
pub fn hold_kitty_files<T>(
    term: &mut Term<'_>,
    pace: &mut Pace<T>,
    wake: crate::kitty_files::Wake,
) {
    term.hold_kitty_files();
    pace.wake = Some(wake);
}

/// One input event's answer -- a key, a focus report -- queued into an empty
/// buffer, and handed to `sink` behind everything the core already owed.
/// Returns what `queue` said: whether the event put anything in.
///
/// **Drained first, so the event always fits.** A key is at most
/// `KeyBytes::MAX_LEN` = 48 bytes and a report `Report::MAX_LEN` = 29, both
/// under `REPLY` (asserted below), so into an empty buffer neither can
/// overflow, and a `false` is only an event that sends nothing: a key
/// ctlseqs gives no encoding, a repeat DECARM refuses, a focus change the
/// application did not ask for. That keeps every key without a retry, which
/// could not tell those apart from a full buffer -- `Term::key` answers
/// `false` for all of them. The Linux loop queued keys behind a read's
/// answers and drained once after both, and behind 252 bytes of them a
/// six-byte key was dropped.
pub fn input(
    term: &mut Term<'_>,
    queue: impl FnOnce(&mut Term<'_>) -> bool,
    mut sink: impl FnMut(&[u8]),
) -> bool {
    owed(term, &mut sink);
    let queued = queue(term);
    owed(term, &mut sink);
    queued
}

const _: () = assert!(baud_domain::KeyBytes::MAX_LEN <= baud_core::REPLY);
const _: () = assert!(baud_domain::Report::MAX_LEN <= baud_core::REPLY);

/// The core's reply buffer to `sink`, and emptied.
pub fn owed(term: &mut Term<'_>, sink: &mut impl FnMut(&[u8])) {
    if !term.reply().is_empty() {
        sink(term.reply());
        term.clear_reply();
    }
}

/// How much of a deferred kitty decode one turn of a driver's loop does: a
/// MiB of compressed input fed or of scanlines made. mosaic-blue's
/// 1920x1080 decode is 31 ms over 60 steps of a quarter of this
/// (`baud-bench`'s `kitty_image`), so a turn spends about 2 ms of a 120 Hz
/// frame's 8.3.
/// The probe's rig steps by a byte instead (`step`).
#[cfg_attr(all(feature = "effect-probe", not(test)), allow(dead_code))]
pub const KITTY_DECODE_STEP: DecodeBudget = DecodeBudget::MIB;

/// The step [`decode_step`] takes: [`KITTY_DECODE_STEP`].
#[cfg(any(not(feature = "effect-probe"), test))]
fn step() -> DecodeBudget {
    KITTY_DECODE_STEP
}

/// **The step under the effect probe's rig: a byte of work**, so the event
/// rig's picture takes several turns to decode, and the turn each step
/// owes the next is what its row exercises. Not in the probe's unit tests,
/// which step the real size.
#[cfg(all(feature = "effect-probe", not(test)))]
fn step() -> DecodeBudget {
    DecodeBudget::of(1)
}

/// Whether a step changed what the images show: a picture completed, or a
/// failed one freed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shown {
    Same,
    Changed,
}

/// **One step of a deferred decode for the terminal graphics protocol
/// (APC G)**, deferred inside the core, in bounded steps: a picture is
/// placed when its size
/// is known and its pixels are made here, [`KITTY_DECODE_STEP`] a call.
/// The macOS pump calls it on each turn that is not the display link's
/// tick, owing itself the next turn while more is left, and the Linux loop
/// on each turn, between reads; the reply a decode owes is in the core's
/// reply buffer for the caller's flush. A command that arrives first finishes the
/// decode itself, so a late step only shows it late.
pub fn decode_step(term: &mut Term<'_>) -> (DecodeProgress, Shown) {
    let epoch = term.images().generation();
    let progress = term.decode_step(step());
    match term.images().generation() == epoch {
        true => (progress, Shown::Same),
        false => (progress, Shown::Changed),
    }
}

/// **How long a loop that waits on descriptors may block while a decode is
/// pending: not at all.** The next turn is scheduled at once, so the step
/// runs between reads rather than after the next one, and nothing sleeps;
/// with nothing pending the wait is the loop's own. The macOS loop waits on
/// no descriptor: its steps ride the effect queue's turns.
#[cfg(any(target_os = "linux", test))]
pub fn decode_wait(progress: DecodeProgress) -> Option<std::time::Duration> {
    match progress {
        DecodeProgress::More => Some(std::time::Duration::ZERO),
        DecodeProgress::Idle => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use baud_core::{Owned, READ_CHUNK, REPLY, WinSize};
    use std::time::Duration;

    /// [`super::paced`] with no tags, as most of these tests feed: what it
    /// fed is not asked.
    fn paced<'r>(
        term: &mut Term<'_>,
        pace: &mut Pace,
        now: Instant,
        reads: impl IntoIterator<Item = &'r [u8]>,
        sink: impl FnMut(&[u8]),
        after: impl FnMut(&mut Term<'_>),
        log: &mut impl crate::hostlog::Tee,
    ) -> Fed {
        let tagged = reads.into_iter().map(|r| (r, ()));
        let mut after = after;
        super::paced(
            term,
            pace,
            now,
            tagged,
            sink,
            |t, _| after(t),
            log,
            &mut Vec::new(),
        )
    }

    /// A log that keeps each part it is handed, and the core's mode each
    /// time it was told to follow it.
    #[derive(Default)]
    struct Parts {
        parts: Vec<Vec<u8>>,
        follows: Vec<baud_core::LogMode>,
    }

    impl crate::hostlog::Tee for Parts {
        fn take(&mut self, part: &[u8]) {
            self.parts.push(part.to_vec());
        }
        fn follow(&mut self, t: &mut Term<'_>) {
            self.follows.push(t.log_mode());
        }
    }

    /// **Each part of a read goes to the log by the mode it was fed
    /// under**: the core stops the read at each `?46` change, so the part
    /// ending in `?46 h` is not the log's and the one ending in `?46 l` is,
    /// and the log follows the core before the batch and after every part.
    #[test]
    fn each_part_goes_to_the_log_by_the_mode_it_was_fed_under() {
        let ws = WinSize {
            ws_row: 4,
            ws_col: 20,
        };
        let mut s = Owned::new(&ws);
        let mut t = Term::new(s.storage(), &ws);
        t.set_logging(baud_core::Logging::On);
        let mut log = Parts::default();
        feed(
            &mut t,
            [&b"a\x1b[?46hb\x1b[?46lc"[..], b"d"],
            |_| {},
            |_| {},
            &mut log,
        );
        assert_eq!(log.parts, [b"b\x1b[?46l".to_vec()]);
        use baud_core::LogMode::{Started, Stopped};
        assert_eq!(
            log.follows,
            [Stopped, Started, Stopped, Stopped, Stopped],
            "before the batch, and after each of the four parts"
        );
    }

    const WS: WinSize = WinSize {
        ws_row: 40,
        ws_col: 120,
    };

    /// **Every palette query is answered, in order, however many reads the
    /// pump takes at once.** A multiplexer asks `OSC 4 ; n ; ?` for every `n`
    /// at startup and after a resize. Here each query sits in 600 bytes of
    /// drawing, so no read of `READ_CHUNK` holds more answers than the
    /// reply buffer -- the test asserts that -- and a loss can only
    /// be the pump's. The macOS pump fed every queued read and drained once,
    /// so the answers to every read but the first few were dropped.
    #[test]
    fn a_burst_of_reads_has_every_palette_query_answered_in_order() {
        let mut s = Owned::new(&WS);
        let mut t = Term::new(s.storage(), &WS);
        let table: [(u8, u8, u8); 256] = core::array::from_fn(|i| {
            let i = u8::try_from(i).expect("256 entries");
            (i, 255 - i, i ^ 0x5a)
        });
        t.set_default_palette(&table);
        // Even indices end in `BEL`, odd in `ST`: the answer carries the
        // query's own terminator.
        let (mut stream, mut want, mut ends) = (Vec::new(), Vec::new(), Vec::new());
        for (n, &(r, g, b)) in table.iter().enumerate() {
            let end = if n % 2 == 0 { "\x07" } else { "\x1b\\" };
            stream.extend_from_slice(format!("\x1b]4;{n};?{end}").as_bytes());
            ends.push(stream.len());
            stream.extend_from_slice(&[b'x'; 600]);
            want.extend_from_slice(
                format!("\x1b]4;{n};rgb:{r:02x}{r:02x}/{g:02x}{g:02x}/{b:02x}{b:02x}{end}")
                    .as_bytes(),
            );
        }
        // The precondition: the queries that complete in any one read
        // answer in at most `REPLY` bytes, at the longest answer's 28.
        let longest = "\x1b]4;255;rgb:ffff/ffff/ffff\x1b\\".len();
        let mut at = 0;
        for read in stream.chunks(READ_CHUNK) {
            let done = ends
                .iter()
                .filter(|&&e| e > at && e <= at + read.len())
                .count();
            assert!(done * longest <= REPLY, "a read holds {done} queries");
            at += read.len();
        }
        let before = t.reply_counts().overflows;
        let mut child = Vec::new();
        feed(
            &mut t,
            stream.chunks(READ_CHUNK),
            |b| child.extend_from_slice(b),
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        let answered = child.windows(4).filter(|w| w == b"\x1b]4;").count();
        assert_eq!(answered, 256, "every index is answered");
        assert_eq!(child, want, "in order, each with its query's terminator");
        assert_eq!(t.reply_counts().overflows, before, "and nothing overflowed");
        assert!(t.reply().is_empty(), "nothing is left behind");
    }

    /// **One read that owes more than the reply buffer holds is answered
    /// whole and in order**: a DECRQSS for each seven bytes of four reads,
    /// 75 bytes an answer: 2,340 questions owe 175,500 bytes, over eight
    /// times the buffer.
    /// The control is the same reads with the hold off, which drop.
    #[test]
    fn a_read_of_questions_owing_more_than_the_buffer_is_answered_whole() {
        let rich = b"\x1b[1;2;3;4:3;5;7;8;9;53;58:2::1:2:3;38:2::100:200:255;48:2::10:20:30m";
        let query = b"\x1bP$qm\x1b\\";
        let stream = query.repeat(4 * READ_CHUNK / query.len());
        let run = |hold: bool| {
            let mut s = Owned::new(&WS);
            let mut t = Term::new(s.storage(), &WS);
            if hold {
                hold_replies(&mut t);
            }
            let _ = t.feed_slot(
                &mut <[u8]>::to_vec(rich),
                BytePos::ZERO,
                baud_domain::HostTime::ZERO,
            );
            let _ = t.feed_slot(
                &mut <[u8]>::to_vec(query),
                BytePos::ZERO,
                baud_domain::HostTime::ZERO,
            );
            let one = t.reply().to_vec();
            t.clear_reply();
            let mut child = Vec::new();
            feed(
                &mut t,
                stream.chunks(READ_CHUNK),
                |b| child.extend_from_slice(b),
                |_| {},
                &mut crate::hostlog::NoLog,
            );
            (one, child, t.reply_counts().overflows)
        };
        let (one, child, lost) = run(true);
        let n = stream.len() / query.len();
        assert!(
            n * one.len() > 3 * REPLY,
            "the reads owe {} bytes",
            n * one.len()
        );
        assert_eq!(child, one.repeat(n), "every answer, whole and in order");
        assert_eq!(lost, 0, "and none dropped");
        let (_, child, lost) = run(false);
        assert!(lost > 0 && child.len() < one.len() * n, "the control drops");
    }

    /// **A stop that changes nothing of a part's tag pushes none of its
    /// own**: two reads of DECRQSS questions, each stopped by the reply
    /// hold many times, push one tag each. Named break: push a tag at
    /// every stop -- each read pushes one for every stop.
    #[test]
    fn a_stop_that_changes_nothing_pushes_no_tag() {
        let rich = b"\x1b[1;2;3;4:3;5;7;8;9;53;58:2::1:2:3;38:2::100:200:255;48:2::10:20:30m";
        let query = b"\x1bP$qm\x1b\\";
        let stream = query.repeat(READ_CHUNK / query.len());
        let mut s = Owned::new(&WS);
        let mut t = Term::new(s.storage(), &WS);
        hold_replies(&mut t);
        let _ = t.feed_slot(
            &mut <[u8]>::to_vec(rich),
            BytePos::ZERO,
            baud_domain::HostTime::ZERO,
        );
        let mut child = Vec::new();
        let took = feed_parts(
            &mut t,
            [
                (stream.as_slice(), ((), 1u8)),
                (stream.as_slice(), ((), 2u8)),
            ],
            |b| child.extend_from_slice(b),
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        assert!(
            child.len() > 4 * REPLY,
            "the hold stopped each read: {} bytes answered",
            child.len()
        );
        assert_eq!(took, [((), 1), ((), 2)], "one tag a read");
    }

    /// A tag that keeps only the record its part was fed with.
    #[derive(Clone, Copy, PartialEq, Debug)]
    struct Rec(Option<baud_core::ReadRecord>);

    impl Part for Rec {
        fn part(self, _: BytePos, _: BytePos) -> Rec {
            self
        }
        fn rest(self, _: BytePos) -> Rec {
            self
        }
        fn under(self, _: crate::paths::Pens) -> Rec {
            self
        }
        fn recorded(self, taken: Option<Taken>) -> Rec {
            Rec(taken.map(|t| t.record))
        }
    }

    /// The lines of the primary a record begins and ends on, as numbers.
    fn lines_of(rec: &baud_core::ReadRecord) -> (u64, u64) {
        (rec.start().line.value(), rec.end().line.value())
    }

    /// **Each part fed carries the record of its own bytes**: a read the
    /// core stops at a `?46` change after `a` and a line feed is two parts,
    /// the first from line 0 to line 1 and the second, `b` and a line feed,
    /// from 1 to 2. Named break: push the tag without its record -- none.
    #[test]
    fn each_part_fed_carries_the_record_of_its_own_bytes() {
        let mut s = Owned::new(&WS);
        let mut t = Term::new(s.storage(), &WS);
        t.set_logging(baud_core::Logging::On);
        let took = feed_parts(
            &mut t,
            [(&b"a\r\n\x1b[?46hb\r\n"[..], Rec(None))],
            |_| {},
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        let lines: Vec<_> = took.iter().map(|r| r.0.as_ref().map(lines_of)).collect();
        assert_eq!(lines, [Some((0, 1)), Some((1, 2))], "a record a part");
    }

    /// **Two parts the core moved lines in are two tags, though their
    /// records are alike**: a scroll inside a region, stopped at a `?46`
    /// change, then the same again, leaves the cursor where it was each
    /// time, so the two parts' tags and records are equal -- and filing one
    /// would move the band once where the core moved it twice. Named
    /// break: share a tag on equality alone, as before records -- one tag.
    #[test]
    fn two_parts_that_each_moved_lines_are_two_tags() {
        let mut s = Owned::new(&WS);
        let mut t = Term::new(s.storage(), &WS);
        t.set_logging(baud_core::Logging::On);
        let setup = b"\x1b[2;5r\x1b[3H";
        let _ = t.feed_slot(
            &mut <[u8]>::to_vec(setup),
            BytePos::ZERO,
            baud_domain::HostTime::ZERO,
        );
        let _ = t.take_record();
        let took = feed_parts(
            &mut t,
            [(&b"\x1b[S\x1b[?46h\x1b[S\x1b[?46l"[..], Rec(None))],
            |_| {},
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        let recs: Vec<_> = took.iter().filter_map(|r| r.0).collect();
        assert_eq!(recs.len(), 2, "a tag for each scroll: {took:?}");
        assert_eq!(recs[0], recs[1], "the two records are alike");
        assert!(
            recs[0].moves().iter().next().is_some(),
            "and each holds its move: {:?}",
            recs[0]
        );
    }

    /// **A stop the core did nothing in shares the tag before it**: a
    /// `?46` change with nothing after it but another is one tag with the
    /// part before it, the control for the test above.
    #[test]
    fn a_quiet_stop_shares_the_tag_before_it() {
        let mut s = Owned::new(&WS);
        let mut t = Term::new(s.storage(), &WS);
        t.set_logging(baud_core::Logging::On);
        let took = feed_parts(
            &mut t,
            [(&b"x\x1b[?46h\x1b[?46l"[..], Rec(None))],
            |_| {},
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        assert_eq!(took.len(), 1, "one tag: {took:?}");
    }

    /// **What the core already owed goes ahead of a read's answers, and out
    /// of their way.** Answers left pending by an earlier writer -- 228 bytes
    /// of `DSR 5` here -- plus a read's two palette answers, 25 and 26 bytes,
    /// are more than the buffer holds, though either alone fits; `feed`
    /// drains before the first read as well as after each.
    #[test]
    fn what_the_core_already_owed_goes_ahead_of_a_reads_answers() {
        let mut s = Owned::new(&WS);
        let mut t = Term::new(s.storage(), &WS);
        t.set_default_palette(&[(0x12, 0x34, 0x56); 256]);
        let earlier = b"\x1b[5n".repeat(57);
        let _ = t.feed_slot(
            &mut <[u8]>::to_vec(&earlier),
            BytePos::ZERO,
            baud_domain::HostTime::ZERO,
        );
        assert_eq!(t.reply().len(), 228, "the answers are pending");
        let before = t.reply_counts().overflows;
        let read = b"\x1b]4;1;?\x07\x1b]4;2;?\x1b\\";
        let mut child = Vec::new();
        feed(
            &mut t,
            [read.as_slice()],
            |b| child.extend_from_slice(b),
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        let mut want = b"\x1b[0n".repeat(57);
        want.extend_from_slice(b"\x1b]4;1;rgb:1212/3434/5656\x07");
        want.extend_from_slice(b"\x1b]4;2;rgb:1212/3434/5656\x1b\\");
        assert_eq!(child, want, "the earlier answers, then the read's");
        assert_eq!(t.reply_counts().overflows, before, "and nothing overflowed");
    }

    /// **A read a page-width request held is fed on after `after`**, which
    /// resized the core between the two: the mark drawn after the request
    /// lands at the width asked for. The control: `after` runs twice, at the
    /// request and after the rest, and the width it saw first is the old one.
    #[test]
    fn the_rest_of_a_held_read_is_fed_after_the_embedder_resizes() {
        use baud_core::{Row, WidthHold};
        let room = WinSize {
            ws_row: 40,
            ws_col: 132,
        };
        let mut s = Owned::new(&room);
        let mut t = Term::new(s.storage(), &WS);
        t.set_width_hold(WidthHold::On);
        let read = b"\x1b[132$|\x1b[1;132HX";
        let mut widths = Vec::new();
        feed(
            &mut t,
            [read.as_slice()],
            |_| {},
            |t| {
                widths.push(t.geometry().0.index());
                if t.geometry().0.index() != 132 {
                    assert_eq!(t.resize(&room), baud_core::Resized::Ok);
                }
            },
            &mut crate::hostlog::NoLog,
        );
        assert_eq!(widths, [120, 132], "at the request, then after the rest");
        let row = t.row(Row::ZERO).expect("row 0");
        assert_eq!(
            row[131].content.as_codepoint().map(|c| c.value()),
            Some(u32::from(b'X'))
        );
    }

    /// **A resize the embedder makes for a part is a part of its own after
    /// it**: a read ending in a page-width request, which `after` answers
    /// by resizing, has nothing after it to carry the re-cut, so the resize
    /// is pushed as a part whose record says the lines were renumbered --
    /// else it waits for a read that may not come -- after the part whose
    /// bytes asked, whose record names its lines on the numbers they were
    /// written at. Named breaks: no part for the resize -- the renumbering
    /// is in no record; the record taken after `after`, one part -- the
    /// bytes' lines are named on no number.
    #[test]
    fn a_resize_after_a_part_is_in_that_parts_record() {
        use baud_core::{Renumbered, WidthHold};
        let room = WinSize {
            ws_row: 40,
            ws_col: 132,
        };
        let mut s = Owned::new(&room);
        let mut t = Term::new(s.storage(), &WS);
        t.set_width_hold(WidthHold::On);
        let took = feed_parts(
            &mut t,
            [(&b"one\r\ntwo\r\n\x1b[132$|"[..], Rec(None))],
            |_| {},
            |t| {
                if t.geometry().0.index() != 132 {
                    assert_eq!(t.resize(&room), baud_core::Resized::Ok);
                }
            },
            &mut crate::hostlog::NoLog,
        );
        let said: Vec<_> = took
            .iter()
            .map(|r| r.0.and_then(|r| r.renumbered()))
            .collect();
        assert_eq!(said, [None, Some(Renumbered::Resize)], "{took:?}");
    }

    /// Row 0's text.
    fn row0(t: &Term<'_>) -> String {
        t.row(baud_core::Row::ZERO)
            .expect("row 0")
            .iter()
            .filter_map(|c| c.content.as_codepoint())
            .filter_map(|c| char::from_u32(c.value()))
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    /// **A delay a macrograph meets after its reports stopped it still
    /// holds the reads behind it.** The reports fill the buffer past
    /// `REPLY_MOST` before the `S(T60)`, so the read stops inside the
    /// playing and `Term::take_held` plays the rest on, delay and all: the
    /// 600 reports before it go out at once, the five after it and the text
    /// after the envelope only once its second has passed.
    #[test]
    fn a_delay_in_a_macrograph_its_reports_stopped_still_holds() {
        let far = b"\x1bPpS(A[-9999999,-9999999][9999999,9999999])P[-9999999,-9999999]";
        let r = |n: usize| b"R(P)".repeat(n);
        let read = [
            far.as_slice(),
            b"@:A",
            &r(600),
            b"S(T60)",
            &r(5),
            b"@;@A\x1b\\AB",
        ]
        .concat();
        let report: &[u8] = b"[-9999999,-9999999]\r";
        let mut s = Owned::new(&WS);
        let mut t = Term::new(s.storage(), &WS);
        hold_replies(&mut t);
        t.set_regis_hold(baud_core::RegisHold::On);
        let mut pace = Pace::new();
        let mut child = Vec::new();
        let t0 = Instant::now();
        let mut run = |t: &mut Term<'_>, pace: &mut Pace, now, reads: &[&[u8]]| {
            paced(
                t,
                pace,
                now,
                reads.iter().copied(),
                |b| child.extend_from_slice(b),
                |_| {},
                &mut crate::hostlog::NoLog,
            );
            // What the driver's tick flushes (`flush_reply`).
            child.extend_from_slice(t.reply());
            t.clear_reply();
            child.len()
        };
        let sent = run(&mut t, &mut pace, t0, &[&read]);
        assert!(600 * report.len() > REPLY / 2, "the reports stop the read");
        assert_eq!(pace.deadline(), Some(t0 + Duration::from_secs(1)));
        assert_eq!(sent, 600 * report.len(), "the reports before the delay");
        assert_eq!(row0(&t), "", "nothing after the delay yet");
        let done = t0 + Duration::from_secs(1);
        let sent = run(&mut t, &mut pace, done, &[]);
        assert_eq!(sent, 605 * report.len(), "and the five after it");
        assert_eq!(row0(&t), "AB");
        assert_eq!(t.reply_counts().overflows, 0);
        assert!(child.chunks(report.len()).all(|c| c == report));
    }

    /// **A ReGIS delay holds the rest of its read and every read after it
    /// until its deadline**, then feeds them in order: the text after
    /// `S(T60)` is not on the screen half a second in, and is a second in.
    /// The control: unpaced, the same reads end on the same screen.
    #[test]
    fn a_delay_holds_the_reads_behind_it_until_its_deadline() {
        let reads: [&[u8]; 2] = [b"\x1bPpS(T60)\x1b\\AB", b"CD"];
        let mut s = Owned::new(&WS);
        let mut t = Term::new(s.storage(), &WS);
        t.set_regis_hold(baud_core::RegisHold::On);
        let mut pace = Pace::new();
        let t0 = Instant::now();
        let fed = paced(
            &mut t,
            &mut pace,
            t0,
            reads,
            |_| {},
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        assert_eq!(fed, Fed::Some);
        assert_eq!(pace.deadline(), Some(t0 + Duration::from_secs(1)));
        assert_eq!(row0(&t), "", "nothing after the delay yet");
        let half = t0 + Duration::from_millis(500);
        assert!(!pace.due(half));
        let fed = paced(
            &mut t,
            &mut pace,
            half,
            [&b"EF"[..]],
            |_| {},
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        assert_eq!((fed, row0(&t).as_str()), (Fed::Nothing, ""));
        let done = t0 + Duration::from_secs(1);
        assert!(pace.due(done));
        let fed = paced(
            &mut t,
            &mut pace,
            done,
            [],
            |_| {},
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        assert_eq!((fed, row0(&t).as_str()), (Fed::Some, "ABCDEF"));
        assert_eq!(pace.deadline(), None);
        // The control.
        let mut s2 = Owned::new(&WS);
        let mut u = Term::new(s2.storage(), &WS);
        feed(
            &mut u,
            reads.into_iter().chain([&b"EF"[..]]),
            |_| {},
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        assert_eq!(row0(&u), "ABCDEF");
        assert_eq!(pace.cut, DelaysCut::NONE);
    }

    /// **A one-shot ReGIS input holds the rest of its read and every read
    /// after it until a key ends it**, with no deadline, and the next call
    /// feeds them: "no further data from the application (screen output)
    /// is processed until the locator input is complete" (070-13 § 5.1).
    /// The report goes before any of the held output.
    #[test]
    fn a_one_shot_input_holds_the_reads_until_a_key_ends_it() {
        let reads: [&[u8]; 2] = [b"\x1bPpR(P(I))\x1b\\AB", b"CD"];
        let mut s = Owned::new(&WS);
        let mut t = Term::new(s.storage(), &WS);
        t.set_regis_hold(baud_core::RegisHold::On);
        let mut pace = Pace::new();
        let t0 = Instant::now();
        let mut child = Vec::new();
        paced(
            &mut t,
            &mut pace,
            t0,
            reads,
            |b| child.extend_from_slice(b),
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        assert_eq!((row0(&t).as_str(), child.as_slice()), ("", &b""[..]));
        assert_eq!(pace.deadline(), None, "no deadline: the user ends it");
        assert!(!pace.released(&t));
        let later = t0 + Duration::from_secs(60);
        let fed = paced(
            &mut t,
            &mut pace,
            later,
            [&b"EF"[..]],
            |_| {},
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        assert_eq!((fed, row0(&t).as_str()), (Fed::Nothing, ""));
        let key = baud_core::KeyEvent::press(
            baud_domain::KeyCode::Char(baud_domain::Codepoint::from_char('q')),
            baud_domain::Modifiers::NONE,
        );
        input(&mut t, |t| t.key(key), |b| child.extend_from_slice(b));
        assert_eq!(child, b"q[0,0]\r");
        assert!(pace.released(&t), "owed a feed now");
        let fed = paced(
            &mut t,
            &mut pace,
            later,
            [],
            |_| {},
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        assert_eq!((fed, row0(&t).as_str()), (Fed::Some, "ABCDEF"));
        assert!(!pace.released(&t));
    }

    /// **A one-shot input an event ended asks for one wake, and the wake's
    /// call feeds what it held** ([`Pace::release`]): the macOS driver's
    /// funnels ask after every key and button, so an event that ends no
    /// input -- an arrow moves the input cursor (070-8 § 8.8.5.3) -- asks
    /// for nothing, the key that ends it asks once, a second ask before
    /// the wake's turn asks for nothing, and the wake's call with no read
    /// feeds the held output behind the report. Perturbations: `release`
    /// not marking the input ended (the second ask wakes again), and
    /// `release` not asking whether the input still runs (the first ask
    /// wakes while it waits).
    #[test]
    fn a_one_shot_input_ended_asks_one_wake() {
        use baud_core::{KeyCode, KeyEvent, Modifiers};
        let mut s = Owned::new(&WS);
        let mut t = Term::new(s.storage(), &WS);
        t.set_regis_hold(baud_core::RegisHold::On);
        let mut pace = Pace::new();
        let t0 = Instant::now();
        let mut child = Vec::new();
        paced(
            &mut t,
            &mut pace,
            t0,
            [&b"\x1bPpR(P(I))\x1b\\AB"[..]],
            |b| child.extend_from_slice(b),
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        let mut asked = vec![pace.release(&t)];
        let right = KeyEvent::press(KeyCode::Right, Modifiers::NONE);
        input(&mut t, |t| t.key(right), |b| child.extend_from_slice(b));
        asked.push(pace.release(&t));
        assert_eq!(child, b"", "an arrow ends nothing");
        let q = KeyEvent::press(
            KeyCode::Char(baud_domain::Codepoint::from_char('q')),
            Modifiers::NONE,
        );
        input(&mut t, |t| t.key(q), |b| child.extend_from_slice(b));
        assert!(
            child.starts_with(b"q[") && child.ends_with(b"]\r"),
            "{child:?}"
        );
        asked.push(pace.release(&t));
        asked.push(pace.release(&t));
        let fed = paced(
            &mut t,
            &mut pace,
            t0,
            [],
            |_| {},
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        assert_eq!((fed, row0(&t).as_str()), (Fed::Some, "AB"));
        asked.push(pace.release(&t));
        assert_eq!(
            asked,
            [
                Release::Nothing,
                Release::Nothing,
                Release::Wake,
                Release::Nothing,
                Release::Nothing
            ]
        );
    }

    /// **The wake an ended input asked for is not idle**: the read ends
    /// where the input holds it, after `R(P(I))`, so nothing is held
    /// behind the input, no deadline stands and no reply is owed, and the
    /// ended input alone keeps its call from being idle ([`Pace::idle`]).
    /// That call takes the ended input off, so the pace waits on nothing
    /// after it. Perturbation: `idle` asking `== Waits`, and the wake's
    /// call is idle and the ended input outlives it.
    #[test]
    fn an_ended_input_is_not_idle() {
        let mut s = Owned::new(&WS);
        let mut t = Term::new(s.storage(), &WS);
        t.set_regis_hold(baud_core::RegisHold::On);
        let mut pace = Pace::new();
        let t0 = Instant::now();
        let mut child = Vec::new();
        paced(
            &mut t,
            &mut pace,
            t0,
            [&b"\x1bPpR(P(I))"[..]],
            |b| child.extend_from_slice(b),
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        assert_eq!(
            (t.regis_input(), pace.input),
            (RegisInput::OneShot, Input::Waits)
        );
        let key = baud_core::KeyEvent::press(
            baud_domain::KeyCode::Char(baud_domain::Codepoint::from_char('q')),
            baud_domain::Modifiers::NONE,
        );
        input(&mut t, |t| t.key(key), |b| child.extend_from_slice(b));
        assert_eq!(pace.release(&t), Release::Wake);
        assert!(pace.held.is_empty(), "the read ended at the hold");
        assert_eq!((pace.deadline(), t.reply().is_empty()), (None, true));
        assert_eq!((pace.input, pace.idle(&t)), (Input::Ended, Idle::No));
        paced(
            &mut t,
            &mut pace,
            t0,
            [],
            |_| {},
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        assert_eq!((pace.input, pace.idle(&t)), (Input::Free, Idle::Yes));
    }

    /// **A program writing more than [`HELD_MAX`] while one-shot input
    /// waits gives the input up** with the empty report, a carriage return
    /// alone (070-8 § 8.8.5.3), counted in the core, and its output is fed.
    #[test]
    fn a_one_shot_input_is_given_up_past_the_bound() {
        let mut s = Owned::new(&WS);
        let mut t = Term::new(s.storage(), &WS);
        t.set_regis_hold(baud_core::RegisHold::On);
        let mut pace = Pace::new();
        let t0 = Instant::now();
        let mut child = Vec::new();
        paced(
            &mut t,
            &mut pace,
            t0,
            [&b"\x1bPpR(P(I))\x1b\\"[..]],
            |b| child.extend_from_slice(b),
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        let chunk = vec![b'x'; READ_CHUNK];
        let n = HELD_MAX / READ_CHUNK + 1;
        paced(
            &mut t,
            &mut pace,
            t0,
            (0..n).map(|_| &chunk[..]),
            |b| child.extend_from_slice(b),
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        assert_eq!(child, b"", "at the bound, still waiting");
        let fed = paced(
            &mut t,
            &mut pace,
            t0,
            [],
            |b| child.extend_from_slice(b),
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        assert_eq!((fed, child.as_slice()), (Fed::Some, &b"\r"[..]));
        assert_eq!(t.regis_counts().inputs_abandoned, 1);
        assert_eq!(row0(&t).len(), usize::from(WS.ws_col), "the output fed");
    }

    /// An `APC G` with `ctrl` and `payload` in base64.
    fn kitty_apc(ctrl: &str, payload: &[u8]) -> Vec<u8> {
        const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut v = b"\x1b_G".to_vec();
        v.extend_from_slice(ctrl.as_bytes());
        v.push(b';');
        for q in payload.chunks(3) {
            let mut b = [0u8; 3];
            b[..q.len()].copy_from_slice(q);
            let n = u32::from_be_bytes([0, b[0], b[1], b[2]]);
            for k in 0..4 {
                match k <= q.len() {
                    true => v.push(A[usize::try_from((n >> (18 - 6 * k)) & 63).unwrap()]),
                    false => v.push(b'='),
                }
            }
        }
        v.extend_from_slice(b"\x1b\\");
        v
    }

    /// **A held file medium holds the reads behind it, never the feed**:
    /// the file is read on a thread a stalled mount holds, so the call that
    /// met the terminator returns with nothing answered and the text after
    /// it unparsed; at [`KITTY_FILE_WAIT`] the one file error goes out
    /// ahead of that text -- for `a=T`, and for `a=q`, answered within the
    /// wait. A file after it, on a thread nothing holds, is answered when
    /// its thread ends, the text after it drawn after the reply.
    #[test]
    fn a_held_file_read_holds_the_reads_behind_it_never_the_feed() {
        use std::os::unix::ffi::OsStrExt;
        let dir = kitty_dir("kfh");
        let rgba = [7u8; 3 * 2 * 4];
        let stalled = dir.join("stalled.raw");
        let good = dir.join("good.raw");
        std::fs::write(&stalled, rgba).unwrap();
        std::fs::write(&good, rgba).unwrap();
        for act in ['T', 'q'] {
            let (release, gate) = std::sync::mpsc::channel::<()>();
            let gate = std::sync::Mutex::new(gate);
            let at = stalled.clone();
            let stall: crate::kitty_files::Stall =
                std::sync::Arc::new(move |p: &std::path::Path| {
                    if p == at {
                        let _ = gate.lock().unwrap().recv();
                    }
                });
            let running: &'static crate::kitty_files::Running =
                Box::leak(Box::new(crate::kitty_files::Running::new()));
            let mut s = Owned::new(&WS).with_images(baud_domain::ImageBudget::of(4096));
            let mut t = Term::new(s.storage(), &WS);
            t.set_cell_size(baud_domain::ImagePx::of(10), baud_domain::ImagePx::of(20));
            t.hold_kitty_files();
            let mut pace = Pace::new();
            pace.files = crate::kitty_files::FileReader::for_test(
                std::slice::from_ref(&dir),
                running,
                Some(stall),
            );
            let mut out = Vec::new();
            let t0 = Instant::now();
            let mut first = kitty_apc(
                &format!("a={act},i=1,t=f,f=32,s=3,v=2"),
                stalled.as_os_str().as_bytes(),
            );
            first.extend_from_slice(b"AB");
            let reads: [&[u8]; 2] = [&first, b"CD"];
            paced(
                &mut t,
                &mut pace,
                t0,
                reads,
                |b| out.extend_from_slice(b),
                |_| {},
                &mut crate::hostlog::NoLog,
            );
            assert_eq!((out.as_slice(), row0(&t).as_str()), (&b""[..], ""), "{act}");
            assert_eq!(pace.deadline(), Some(t0 + KITTY_FILE_WAIT), "{act}");
            paced(
                &mut t,
                &mut pace,
                t0 + KITTY_FILE_WAIT / 2,
                [],
                |b| out.extend_from_slice(b),
                |_| {},
                &mut crate::hostlog::NoLog,
            );
            assert_eq!((out.as_slice(), row0(&t).as_str()), (&b""[..], ""), "{act}");
            let fed = paced(
                &mut t,
                &mut pace,
                t0 + KITTY_FILE_WAIT,
                [],
                |b| out.extend_from_slice(b),
                |_| {},
                &mut crate::hostlog::NoLog,
            );
            let err: &[u8] = b"\x1b_Gi=1;EBADF:Failed to read image file\x1b\\";
            assert_eq!((fed, out.as_slice()), (Fed::Some, err), "{act}");
            assert_eq!(row0(&t), "ABCD", "{act}");
            assert_eq!(pace.deadline(), None, "{act}");
            drop(release);
            let later = t0 + KITTY_FILE_WAIT;
            let mut second = kitty_apc(
                &format!("a={act},i=2,t=f,f=32,s=3,v=2"),
                good.as_os_str().as_bytes(),
            );
            second.extend_from_slice(b"E");
            paced(
                &mut t,
                &mut pace,
                later,
                [second.as_slice()],
                |b| out.extend_from_slice(b),
                |_| {},
                &mut crate::hostlog::NoLog,
            );
            let end = Instant::now() + Duration::from_secs(10);
            while pace.reading.is_some() {
                assert!(Instant::now() < end, "{act}: the read never ended");
                std::thread::yield_now();
                paced(
                    &mut t,
                    &mut pace,
                    later,
                    [],
                    |b| out.extend_from_slice(b),
                    |_| {},
                    &mut crate::hostlog::NoLog,
                );
            }
            let ok: &[u8] = b"\x1b_Gi=2;OK\x1b\\";
            assert_eq!(out, [err, ok].concat(), "{act}");
            assert_eq!(row0(&t), "ABCDE", "{act}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **Past the readers a file medium is answered in the call that met
    /// it**: with every reader held by a stalled read, a `t=f` with
    /// nothing after it is refused unread, the one file error goes out
    /// before the call returns, and nothing waits behind it.
    #[test]
    fn past_the_readers_the_one_error_goes_out_in_the_call_that_met_it() {
        use std::os::unix::ffi::OsStrExt;
        let dir = kitty_dir("kfc");
        let rgba = [7u8; 3 * 2 * 4];
        let stalled = dir.join("stalled.raw");
        let good = dir.join("good.raw");
        std::fs::write(&stalled, rgba).unwrap();
        std::fs::write(&good, rgba).unwrap();
        let (release, gate) = std::sync::mpsc::channel::<()>();
        let gate = std::sync::Mutex::new(gate);
        let at = stalled.clone();
        let stall: crate::kitty_files::Stall = std::sync::Arc::new(move |p: &std::path::Path| {
            if p == at {
                let _ = gate.lock().unwrap().recv();
            }
        });
        let running: &'static crate::kitty_files::Running =
            Box::leak(Box::new(crate::kitty_files::Running::new()));
        let files = crate::kitty_files::FileReader::for_test(
            std::slice::from_ref(&dir),
            running,
            Some(stall),
        );
        let req = baud_domain::KittyFileRequest {
            medium: baud_domain::KittyMedium::File,
            path: stalled.as_os_str().as_bytes(),
            offset: 0,
            size: 0,
            limit: 1 << 20,
            past: baud_domain::KittyPastLimit::Refuse,
        };
        let readings: Vec<crate::kitty_files::Reading> = (0..crate::kitty_files::READERS)
            .map(|_| files.start(&req, None))
            .collect();
        let mut s = Owned::new(&WS).with_images(baud_domain::ImageBudget::of(4096));
        let mut t = Term::new(s.storage(), &WS);
        t.set_cell_size(baud_domain::ImagePx::of(10), baud_domain::ImagePx::of(20));
        t.hold_kitty_files();
        let mut pace = Pace::new();
        pace.files = files;
        let cmd = kitty_apc("a=T,i=1,t=f,f=32,s=3,v=2", good.as_os_str().as_bytes());
        let mut out = Vec::new();
        let t0 = Instant::now();
        let fed = paced(
            &mut t,
            &mut pace,
            t0,
            [cmd.as_slice()],
            |b| out.extend_from_slice(b),
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        let err: &[u8] = b"\x1b_Gi=1;EBADF:Failed to read image file\x1b\\";
        assert_eq!((fed, out.as_slice()), (Fed::Some, err));
        assert_eq!(pace.deadline(), None, "nothing waits");
        assert!(pace.reading.is_none(), "no read runs");
        paced(
            &mut t,
            &mut pace,
            t0,
            [&b"X"[..]],
            |b| out.extend_from_slice(b),
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        assert_eq!((out.as_slice(), row0(&t).as_str()), (err, "X"));
        drop(readings);
        drop(release);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A tag that keeps only whether its part placed an image.
    #[derive(Clone, Copy, PartialEq, Debug)]
    struct Drawn(Option<crate::vouch::Drew>);

    impl Part for Drawn {
        fn part(self, _: BytePos, _: BytePos) -> Drawn {
            self
        }
        fn rest(self, _: BytePos) -> Drawn {
            self
        }
        fn under(self, _: crate::paths::Pens) -> Drawn {
            self
        }
        fn recorded(self, taken: Option<Taken>) -> Drawn {
            Drawn(taken.map(|t| t.drew))
        }
    }

    /// **A file read's end is a part of its own**: the image an `a=T`
    /// through a held file places when its read ends, in a call with no
    /// read, is filed with what it drew (`vouch::Drew`), and that call says
    /// it fed the core, so the frame after it is owed and draws the image.
    /// The command is the read's last bytes, so nothing is held behind it
    /// to say so instead.
    #[test]
    fn a_file_reads_end_is_filed_with_its_image_and_owes_the_frame() {
        use std::os::unix::ffi::OsStrExt;
        let dir = kitty_dir("kfd");
        let good = dir.join("good.raw");
        std::fs::write(&good, [7u8; 3 * 2 * 4]).unwrap();
        let (release, gate) = std::sync::mpsc::channel::<()>();
        let gate = std::sync::Mutex::new(gate);
        let at = good.clone();
        let stall: crate::kitty_files::Stall = std::sync::Arc::new(move |p: &std::path::Path| {
            if p == at {
                let _ = gate.lock().unwrap().recv();
            }
        });
        let running: &'static crate::kitty_files::Running =
            Box::leak(Box::new(crate::kitty_files::Running::new()));
        let mut s = Owned::new(&WS).with_images(baud_domain::ImageBudget::of(4096));
        let mut t = Term::new(s.storage(), &WS);
        t.set_cell_size(baud_domain::ImagePx::of(10), baud_domain::ImagePx::of(20));
        t.hold_kitty_files();
        let mut pace: Pace<Drawn> = Pace::new();
        pace.files = crate::kitty_files::FileReader::for_test(
            std::slice::from_ref(&dir),
            running,
            Some(stall),
        );
        let cmd = kitty_apc("a=T,i=1,t=f,f=32,s=3,v=2", good.as_os_str().as_bytes());
        let mut out = Vec::new();
        let mut took = Vec::new();
        let t0 = Instant::now();
        super::paced(
            &mut t,
            &mut pace,
            t0,
            [(cmd.as_slice(), Drawn(None))],
            |b| out.extend_from_slice(b),
            |_, _| {},
            &mut crate::hostlog::NoLog,
            &mut took,
        );
        assert!(pace.reading.is_some(), "the read is held");
        assert!(
            !took.contains(&Drawn(Some(crate::vouch::Drew::Image))),
            "nothing placed before the read ends"
        );
        let before = t.images().last_serial();
        drop(release);
        let end = Instant::now() + Duration::from_secs(10);
        let mut fed = Fed::Nothing;
        while pace.reading.is_some() {
            assert!(Instant::now() < end, "the read never ended");
            std::thread::yield_now();
            took.clear();
            fed = super::paced(
                &mut t,
                &mut pace,
                t0,
                [],
                |b| out.extend_from_slice(b),
                |_, _| {},
                &mut crate::hostlog::NoLog,
                &mut took,
            );
        }
        assert_eq!(out, b"\x1b_Gi=1;OK\x1b\\", "the read ended whole");
        assert!(
            t.images().last_serial() != before,
            "the end placed the image"
        );
        assert_eq!(fed, Fed::Some, "the call the read ended in fed the core");
        assert_eq!(
            took,
            [Drawn(Some(crate::vouch::Drew::Image))],
            "the end is a part of its own, with what it drew"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A directory of its own for a test's files, `tag` naming the test:
    /// one count for every call, so no two calls share a name and no
    /// test's removal takes another's files.
    fn kitty_dir(tag: &str) -> std::path::PathBuf {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!(
                "baud-{tag}-{}-{}",
                std::process::id(),
                N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// **Every test directory here is [`kitty_dir`]'s**: a name built
    /// elsewhere counts on its own and can meet one `kitty_dir` made, and
    /// whichever test ends first removes the other's files under its read.
    /// The control: `kitty_dir`'s own name is found.
    #[test]
    fn every_test_directory_here_is_kitty_dirs() {
        let at: String = ['"', 'b', 'a', 'u', 'd', '-'].iter().collect();
        let src = include_str!("reads.rs")
            .split_once("mod tests {")
            .expect("the tests")
            .1;
        let names: Vec<&str> = src
            .match_indices(at.as_str())
            .map(|(i, _)| &src[i..i + at.len() + 5])
            .collect();
        assert_eq!(names, [format!("{at}{{tag}}")]);
    }

    /// A reader for `dir` whose read of `at` waits, once its path is
    /// resolved, until the sender handed back is dropped -- a mount that
    /// does not answer -- counted in readers of its own.
    fn stalled_at(
        dir: &std::path::Path,
        at: &std::path::Path,
    ) -> (crate::kitty_files::FileReader, std::sync::mpsc::Sender<()>) {
        let (release, gate) = std::sync::mpsc::channel::<()>();
        let gate = std::sync::Mutex::new(gate);
        let at = at.to_path_buf();
        let stall: crate::kitty_files::Stall = std::sync::Arc::new(move |p: &std::path::Path| {
            if p == at {
                let _ = gate.lock().unwrap().recv();
            }
        });
        let running: &'static crate::kitty_files::Running =
            Box::leak(Box::new(crate::kitty_files::Running::new()));
        let files =
            crate::kitty_files::FileReader::for_test(&[dir.to_path_buf()], running, Some(stall));
        (files, release)
    }

    /// A terminal and its pace as a window's driver sets them
    /// ([`hold_kitty_files`]), the reader `files`, each wake sent on the
    /// channel handed back.
    fn window_pace(
        t: &mut Term<'_>,
        files: crate::kitty_files::FileReader,
    ) -> (Pace, std::sync::mpsc::Receiver<()>) {
        let (woke, wakes) = std::sync::mpsc::channel::<()>();
        let woke = std::sync::Mutex::new(woke);
        let mut pace = Pace::new();
        hold_kitty_files(
            t,
            &mut pace,
            std::sync::Arc::new(move || {
                let _ = woke.lock().unwrap().send(());
            }),
        );
        pace.files = files;
        (pace, wakes)
    }

    /// **A window's stalled file read leaves the window live**: under the
    /// hold both drivers set, the call that met a `t=f` on a mount that
    /// does not answer returns with nothing answered and the text after it
    /// unparsed; a key typed then reaches the program at once; the deadline
    /// is the one a driver waits on, and on the Linux loop each turn feeds
    /// while the read runs; at the deadline the one file error goes out and
    /// the text is drawn.
    #[test]
    fn a_windows_stalled_file_read_leaves_its_keys_going_out_and_answers_at_the_deadline() {
        use std::os::unix::ffi::OsStrExt;
        let dir = kitty_dir("kfw");
        let stalled = dir.join("stalled.raw");
        std::fs::write(&stalled, [7u8; 3 * 2 * 4]).unwrap();
        let (files, release) = stalled_at(&dir, &stalled);
        let mut s = Owned::new(&WS).with_images(baud_domain::ImageBudget::of(4096));
        let mut t = Term::new(s.storage(), &WS);
        t.set_cell_size(baud_domain::ImagePx::of(10), baud_domain::ImagePx::of(20));
        let (mut pace, _wakes) = window_pace(&mut t, files);
        let mut out = Vec::new();
        let t0 = Instant::now();
        let mut read = kitty_apc("a=T,i=1,t=f,f=32,s=3,v=2", stalled.as_os_str().as_bytes());
        read.extend_from_slice(b"AB");
        paced(
            &mut t,
            &mut pace,
            t0,
            [read.as_slice()],
            |b| out.extend_from_slice(b),
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        assert_eq!((out.as_slice(), row0(&t).as_str()), (&b""[..], ""));
        let key = baud_core::KeyEvent::press(
            baud_domain::KeyCode::Char(baud_domain::Codepoint::from_char('q')),
            baud_domain::Modifiers::NONE,
        );
        let mut child = Vec::new();
        assert!(input(
            &mut t,
            |t| t.key(key),
            |b| child.extend_from_slice(b)
        ));
        assert_eq!(
            child, b"q",
            "the key reaches the program while the read is held"
        );
        assert_eq!(pace.deadline(), Some(t0 + KITTY_FILE_WAIT));
        assert!(
            pace.due(t0),
            "the Linux loop feeds each turn while the read runs"
        );
        let fed = paced(
            &mut t,
            &mut pace,
            t0 + KITTY_FILE_WAIT,
            [],
            |b| out.extend_from_slice(b),
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        let err: &[u8] = b"\x1b_Gi=1;EBADF:Failed to read image file\x1b\\";
        assert_eq!(
            (fed, out.as_slice(), row0(&t).as_str()),
            (Fed::Some, err, "AB")
        );
        assert!(!pace.due(t0 + KITTY_FILE_WAIT), "nothing is owed after it");
        drop(release);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **A file read's thread gives the driver its turns, and the turn its
    /// read ends on owes a frame**: with nothing after the terminator, the
    /// read is taken only on the turns its thread's wakes give, before any
    /// deadline, and the call that hands the core its end says the core was
    /// fed -- the macOS pump owes a frame on that alone -- with the reply
    /// out in it.
    #[test]
    fn a_file_reads_wakes_give_the_driver_its_turns_and_its_end_owes_a_frame() {
        use std::os::unix::ffi::OsStrExt;
        let dir = kitty_dir("kfe");
        let good = dir.join("good.raw");
        std::fs::write(&good, [7u8; 3 * 2 * 4]).unwrap();
        let (files, release) = stalled_at(&dir, &good);
        let mut s = Owned::new(&WS).with_images(baud_domain::ImageBudget::of(4096));
        let mut t = Term::new(s.storage(), &WS);
        t.set_cell_size(baud_domain::ImagePx::of(10), baud_domain::ImagePx::of(20));
        let (mut pace, wakes) = window_pace(&mut t, files);
        let mut out = Vec::new();
        let t0 = Instant::now();
        let read = kitty_apc("a=T,i=1,t=f,f=32,s=3,v=2", good.as_os_str().as_bytes());
        paced(
            &mut t,
            &mut pace,
            t0,
            [read.as_slice()],
            |b| out.extend_from_slice(b),
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        assert_eq!(out, b"", "held at the stall");
        drop(release);
        let mut turns = 0;
        let fed = loop {
            wakes
                .recv_timeout(Duration::from_secs(10))
                .expect("the read's thread wakes the driver");
            turns += 1;
            let fed = paced(
                &mut t,
                &mut pace,
                t0,
                [],
                |b| out.extend_from_slice(b),
                |_| {},
                &mut crate::hostlog::NoLog,
            );
            if pace.deadline().is_none() {
                break fed;
            }
            assert_eq!(fed, Fed::Nothing, "a piece alone feeds no text");
        };
        let ok: &[u8] = b"\x1b_Gi=1;OK\x1b\\";
        assert_eq!(
            (fed, out.as_slice()),
            (Fed::Some, ok),
            "after {turns} turns"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **A large file still arriving reads through past the wait**: the
    /// wait is counted again from each piece taken, so pieces 1.5 s apart
    /// over 5 s, each inside [`KITTY_FILE_WAIT`] of the last, read to `OK`
    /// and the text held behind them is drawn after the reply; a turn with
    /// no piece in between gives nothing up, and the deadline a driver
    /// waits on moves with each piece. The pieces come from the test, at
    /// the moments it picks, in place of the reading thread.
    #[test]
    fn a_large_file_still_arriving_reads_through_past_the_wait() {
        use std::os::unix::ffi::OsStrExt;
        let dir = kitty_dir("kfl");
        let file = dir.join("large.raw");
        std::fs::write(&file, [7u8; 3 * 2 * 4]).unwrap();
        let (files, release) = stalled_at(&dir, &file);
        let mut s = Owned::new(&WS).with_images(baud_domain::ImageBudget::of(4096));
        let mut t = Term::new(s.storage(), &WS);
        t.set_cell_size(baud_domain::ImagePx::of(10), baud_domain::ImagePx::of(20));
        let (mut pace, _wakes) = window_pace(&mut t, files);
        let mut out = Vec::new();
        let t0 = Instant::now();
        let mut read = kitty_apc("a=T,i=1,t=f,f=32,s=3,v=2", file.as_os_str().as_bytes());
        read.extend_from_slice(b"AB");
        paced(
            &mut t,
            &mut pace,
            t0,
            [read.as_slice()],
            |b| out.extend_from_slice(b),
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        let (reading, feeder) = crate::kitty_files::Reading::fed_by_test();
        pace.reading = Some((reading, ()));
        let apart = Duration::from_millis(1500);
        for k in 1..=3 {
            let at = t0 + apart * k;
            feeder.piece(&[7u8; 8]);
            paced(
                &mut t,
                &mut pace,
                at,
                [],
                |b| out.extend_from_slice(b),
                |_| {},
                &mut crate::hostlog::NoLog,
            );
            assert_eq!((out.as_slice(), row0(&t).as_str()), (&b""[..], ""), "{k}");
            assert_eq!(pace.deadline(), Some(at + KITTY_FILE_WAIT), "{k}");
            paced(
                &mut t,
                &mut pace,
                at + apart / 3,
                [],
                |b| out.extend_from_slice(b),
                |_| {},
                &mut crate::hostlog::NoLog,
            );
            assert_eq!(out, b"", "{k}: no piece, nothing given up");
        }
        feeder.end(Ok(()));
        let fed = paced(
            &mut t,
            &mut pace,
            t0 + Duration::from_secs(5),
            [],
            |b| out.extend_from_slice(b),
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        let ok: &[u8] = b"\x1b_Gi=1;OK\x1b\\";
        assert_eq!(
            (fed, out.as_slice(), row0(&t).as_str()),
            (Fed::Some, ok, "AB")
        );
        assert_eq!(pace.deadline(), None);
        drop(release);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **What the text held behind a file read sets is set on the turn the
    /// read ends**: a title written after a `t=f` is the terminal's once
    /// the call that hands over the read's end returns, with no output
    /// after it, and that call says the core was fed -- what both drivers
    /// act on the output's effects by (`the_title_and_pointer_follow_every_read_fed`
    /// in the macOS app; the Linux loop's feed sends the title on every
    /// call).
    #[test]
    fn a_title_held_behind_a_file_read_is_set_on_the_turn_it_ends() {
        use std::os::unix::ffi::OsStrExt;
        let dir = kitty_dir("kft");
        let file = dir.join("titled.raw");
        std::fs::write(&file, [7u8; 3 * 2 * 4]).unwrap();
        let (files, release) = stalled_at(&dir, &file);
        let mut s = Owned::new(&WS).with_images(baud_domain::ImageBudget::of(4096));
        let mut t = Term::new(s.storage(), &WS);
        t.set_cell_size(baud_domain::ImagePx::of(10), baud_domain::ImagePx::of(20));
        let (mut pace, _wakes) = window_pace(&mut t, files);
        let mut out = Vec::new();
        let t0 = Instant::now();
        let mut read = kitty_apc("a=T,i=1,t=f,f=32,s=3,v=2", file.as_os_str().as_bytes());
        read.extend_from_slice(b"\x1b]2;held\x07");
        paced(
            &mut t,
            &mut pace,
            t0,
            [read.as_slice()],
            |b| out.extend_from_slice(b),
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        assert_eq!(t.title(), b"", "held behind the read");
        let (reading, feeder) = crate::kitty_files::Reading::fed_by_test();
        pace.reading = Some((reading, ()));
        feeder.piece(&[7u8; 3 * 2 * 4]);
        feeder.end(Ok(()));
        let fed = paced(
            &mut t,
            &mut pace,
            t0,
            [],
            |b| out.extend_from_slice(b),
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        let ok: &[u8] = b"\x1b_Gi=1;OK\x1b\\";
        assert_eq!(
            (fed, out.as_slice(), t.title()),
            (Fed::Some, ok, &b"held"[..])
        );
        drop(release);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **Both drivers read kitty file mediums off the thread that feeds
    /// the window** ([`hold_kitty_files`]): the macOS app on the pace it
    /// keeps, woken through its view; the Linux loop on its pace when it
    /// has a wake of its own, which its wait polls and which is drained
    /// before the turn's pieces are taken, so no wake is lost between the
    /// two. Perturbations: either call taken out, the Linux wake left out
    /// of the wait or drained after the feed.
    #[test]
    fn both_drivers_read_kitty_files_off_the_feeding_thread() {
        let bare = |s: &str| s.split_whitespace().collect::<String>();
        let app = bare(crate::app_source::app_source());
        let linux = bare(include_str!("linux.rs"));
        let hold = concat!("crate::reads::hold_", "kitty_files(&mutterm,&mutpace,");
        let mac = concat!(
            "letmutpace=crate::reads::Pace::new();",
            "crate::reads::hold_",
            "kitty_files(&mutterm,&mutpace,std::sync::Arc::new(move||waker.wake()),);"
        );
        assert_eq!(
            app.matches(hold).count(),
            1,
            "the macOS app holds them once"
        );
        assert!(
            app.contains(mac),
            "on the pace it keeps, woken through its view"
        );
        assert!(
            !app.contains(concat!("pace:crate::reads::", "Pace::new(),")),
            "and keeps that pace"
        );
        assert_eq!(
            linux.matches(hold).count(),
            1,
            "the Linux loop holds them once"
        );
        assert!(
            linux.contains(concat!(
                "Ok((w,wake))=>{crate::reads::hold_",
                "kitty_files(&mutterm,&mutpace,std::sync::Arc::new(wake));Some(w)}"
            )),
            "only with a wake of its own"
        );
        assert!(
            !linux.contains(concat!("pace:crate::reads::", "Pace::new(),")),
            "and keeps that pace"
        );
        assert!(
            linux.contains(concat!(
                "ifletSome(w)=&d.files_",
                "woken{transfers.push((w.as_fd(),crate::pty::Interest::Read));}"
            )),
            "its wait polls the wake"
        );
        assert!(
            linux.contains(concat!(
                "fnfeed_released(&mutself){ifletSome(w)=&self.files_",
                "woken{w.drain();}ifself.pace.due("
            )),
            "drained before the turn's pieces are taken"
        );
    }

    /// **A held DSR `?15` waits for the driver's printer, and the reads
    /// behind it wait for the answer**: nothing is answered or drawn until
    /// the driver says what it found, and then `?10n` goes out ahead of the
    /// text after the question, which lands in order. The control: a
    /// driver that never answers is answered at [`PRINTER_WAIT`] from the
    /// printer the core last had, `?13n` with none since power-up.
    #[test]
    fn a_held_printer_question_waits_for_the_drivers_answer() {
        for answer in [Some(baud_core::PrinterPort::Ready), None] {
            let mut s = Owned::new(&WS);
            let mut t = Term::new(s.storage(), &WS);
            t.set_printer_hold(baud_core::PrinterHold::On);
            let mut pace = Pace::new();
            let mut out = Vec::new();
            let t0 = Instant::now();
            let reads: [&[u8]; 2] = [b"\x1b[?15nAB", b"CD"];
            let mut asked = 0;
            paced(
                &mut t,
                &mut pace,
                t0,
                reads,
                |b| out.extend_from_slice(b),
                |t| asked += usize::from(t.printer_asked() == PrinterAsked::Owed),
                &mut crate::hostlog::NoLog,
            );
            assert_eq!(asked, 1, "the driver is asked once");
            assert!(pace.waits_for_printer());
            assert_eq!((out.as_slice(), row0(&t).as_str()), (&b""[..], ""));
            let early = t0 + PRINTER_WAIT / 2;
            paced(
                &mut t,
                &mut pace,
                early,
                [&b"EF"[..]],
                |b| out.extend_from_slice(b),
                |_| {},
                &mut crate::hostlog::NoLog,
            );
            assert_eq!(row0(&t), "", "{answer:?}: still waiting");
            let at = match answer {
                Some(port) => {
                    t.set_printer(port);
                    early
                }
                None => t0 + PRINTER_WAIT,
            };
            let fed = paced(
                &mut t,
                &mut pace,
                at,
                [],
                |b| out.extend_from_slice(b),
                |_| {},
                &mut crate::hostlog::NoLog,
            );
            let want: &[u8] = match answer {
                Some(_) => b"\x1b[?10n",
                None => b"\x1b[?13n",
            };
            assert_eq!((fed, out.as_slice()), (Fed::Some, want), "{answer:?}");
            assert_eq!(row0(&t), "ABCDEF", "{answer:?}");
            assert!(!pace.waits_for_printer());
            assert_eq!(t.printer_asked(), PrinterAsked::No);
        }
    }

    /// **A held window report is answered in the `paced` call that read
    /// it**, from the window the driver's `after` reads at the question, as
    /// `pump`'s does (`report_now`): ahead of the CPR the same read asks
    /// next, and, where the question is the read's last byte -- the common
    /// case, a program that asks and waits -- on the empty rest the hold
    /// leaves, with nothing more read. The driver reads its window once a
    /// question.
    #[test]
    fn a_held_window_report_is_answered_in_the_call_that_read_it() {
        use baud_core::{ScreenCoord, ScreenPoint, WindowAsked, WindowFacts, WindowHold};
        let now = WindowFacts {
            position: Some(ScreenPoint {
                x: ScreenCoord::of(300),
                y: ScreenCoord::of(20),
            }),
            ..WindowFacts::UNKNOWN
        };
        for (read, want) in [
            (&b"\x1b[13tA\x1b[6n"[..], &b"\x1b[3;300;20t\x1b[1;2R"[..]),
            (&b"A\x1b[13t"[..], &b"\x1b[3;300;20t"[..]),
        ] {
            let mut s = Owned::new(&WS);
            let mut t = Term::new(s.storage(), &WS);
            t.set_window_hold(WindowHold::On);
            let mut pace = Pace::new();
            let mut out = Vec::new();
            let mut reads = 0;
            let fed = paced(
                &mut t,
                &mut pace,
                Instant::now(),
                [read],
                |b| out.extend_from_slice(b),
                |t| {
                    if t.window_asked() != WindowAsked::No {
                        reads += 1;
                        t.answer_window(now);
                    }
                },
                &mut crate::hostlog::NoLog,
            );
            assert_eq!(reads, 1, "{read:?}: the window read once");
            assert_eq!((fed, out.as_slice()), (Fed::Some, want), "{read:?}");
            assert_eq!(t.window_asked(), WindowAsked::No, "{read:?}");
        }
    }

    /// **A held `p=alive` waits for the driver's platform list, and the
    /// reads behind it wait for the answer**: nothing is answered or drawn
    /// until the driver answers, from the live table its list left -- here
    /// with `a` dropped, as a list no longer showing it does -- and then the
    /// answer goes out ahead of the text after the question, which lands in
    /// order. The control: a driver that never answers is answered at
    /// [`NOTICE_WAIT`] from the table as it stands. Break: the reads not
    /// held behind it (`paced_one`'s arm) -- the driver is asked again
    /// on every part after it, "the driver is asked once" fails.
    #[test]
    fn a_held_alive_question_waits_for_the_drivers_answer() {
        let support = baud_core::NoticeSupport {
            actions: baud_core::Activation::FOCUS,
            close_events: baud_core::CloseEvents::Tracked,
            occasions: baud_core::Occasions::UnfocusedAndInvisible,
            urgencies: baud_core::Urgencies::All,
            sounds: baud_core::Sounds::Standard,
            expiry: baud_core::ExpirySupport::Expires,
            icons: baud_core::IconSupport::NamesAndImages,
            buttons: baud_core::ButtonSupport::Shown,
        };
        for answer in [true, false] {
            let mut s = Owned::new(&WS).with_notices(baud_core::NoticeBudget::with_icon(4096));
            let mut t = Term::new(s.storage(), &WS);
            t.set_notice_support(Some(support));
            let posts = b"\x1b]99;i=a;one\x1b\\\x1b]99;i=b;two\x1b\\";
            let _ = t.feed_slot(
                &mut <[u8]>::to_vec(posts),
                BytePos::ZERO,
                baud_domain::HostTime::ZERO,
            );
            let a = t.notices().next().expect("one").token;
            t.clear_notices();
            t.set_notice_hold(baud_core::NoticeHold::On);
            let mut pace = Pace::new();
            let mut out = Vec::new();
            let t0 = Instant::now();
            let reads: [&[u8]; 2] = [b"\x1b]99;i=m:p=alive;\x1b\\AB", b"CD"];
            let mut asked = 0;
            paced(
                &mut t,
                &mut pace,
                t0,
                reads,
                |b| out.extend_from_slice(b),
                |t| asked += usize::from(t.notices_alive_asked() == NoticeAsked::Owed),
                &mut crate::hostlog::NoLog,
            );
            assert_eq!(asked, 1, "the driver is asked once");
            assert!(pace.waits_for_notices());
            assert_eq!((out.as_slice(), row0(&t).as_str()), (&b""[..], ""));
            let early = t0 + NOTICE_WAIT / 2;
            paced(
                &mut t,
                &mut pace,
                early,
                [&b"EF"[..]],
                |b| out.extend_from_slice(b),
                |_| {},
                &mut crate::hostlog::NoLog,
            );
            assert_eq!(row0(&t), "", "{answer:?}: still waiting");
            let (at, want): (Instant, &[u8]) = match answer {
                true => {
                    t.notice_dropped(a);
                    t.answer_notices_alive();
                    (early, b"\x1b]99;i=m:p=alive;b\x1b\\")
                }
                false => (t0 + NOTICE_WAIT, b"\x1b]99;i=m:p=alive;a,b\x1b\\"),
            };
            let fed = paced(
                &mut t,
                &mut pace,
                at,
                [],
                |b| out.extend_from_slice(b),
                |_| {},
                &mut crate::hostlog::NoLog,
            );
            assert_eq!((fed, out.as_slice()), (Fed::Some, want), "{answer:?}");
            assert_eq!(row0(&t), "ABCDEF", "{answer:?}");
            assert!(!pace.waits_for_notices());
            assert_eq!(t.notices_alive_asked(), NoticeAsked::No);
        }
    }

    /// **A program writing through a long delay ends it early** once more
    /// than [`HELD_MAX`] bytes wait, and it is counted.
    #[test]
    fn a_delay_ends_early_past_its_bound() {
        let mut s = Owned::new(&WS);
        let mut t = Term::new(s.storage(), &WS);
        t.set_regis_hold(baud_core::RegisHold::On);
        let mut pace = Pace::new();
        let t0 = Instant::now();
        paced(
            &mut t,
            &mut pace,
            t0,
            [&b"\x1bPpS(T32767)\x1b\\"[..]],
            |_| {},
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        let chunk = vec![b'x'; READ_CHUNK];
        let n = HELD_MAX / READ_CHUNK + 1;
        let fed = paced(
            &mut t,
            &mut pace,
            t0,
            (0..n).map(|_| &chunk[..]),
            |_| {},
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        assert_eq!((fed, pace.cut), (Fed::Nothing, DelaysCut::NONE));
        let fed = paced(
            &mut t,
            &mut pace,
            t0,
            [],
            |_| {},
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        assert_eq!((fed, pace.cut), (Fed::Some, DelaysCut(1)));
        assert_eq!(pace.deadline(), None);
    }

    /// **Reads held through one delay are weighed once each**: `k` reads,
    /// each in a call of its own before the deadline, look at the held
    /// bytes `k` times in all, never once per read already held. Break:
    /// the waits walk the queue for its bytes, a look per read held on
    /// each call, `k * (k + 1) / 2` with the delay's own terminator.
    #[test]
    fn reads_held_through_a_delay_are_weighed_once_each() {
        let k = 40;
        let mut s = Owned::new(&WS);
        let mut t = Term::new(s.storage(), &WS);
        t.set_regis_hold(baud_core::RegisHold::On);
        let mut pace = Pace::new();
        let t0 = Instant::now();
        paced(
            &mut t,
            &mut pace,
            t0,
            [&b"\x1bPpS(T60)\x1b\\"[..]],
            |_| {},
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        assert_eq!(pace.deadline(), Some(t0 + Duration::from_secs(1)));
        for _ in 0..k {
            let fed = paced(
                &mut t,
                &mut pace,
                t0,
                [&b"x"[..]],
                |_| {},
                |_| {},
                &mut crate::hostlog::NoLog,
            );
            assert_eq!(fed, Fed::Nothing);
        }
        assert_eq!(pace.looks, HeldLooks(k));
        let fed = paced(
            &mut t,
            &mut pace,
            t0 + Duration::from_secs(1),
            [],
            |_| {},
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        assert_eq!((fed, row0(&t)), (Fed::Some, "x".repeat(k)));
    }

    /// **The held total is the bytes the queue holds after every change to
    /// it**: the rest of a read a delay stops part way through, a read held
    /// whole behind it, the queue taken at the deadline, and a delay met
    /// again in a held read, its rest held anew with a read behind it.
    /// Break: a held read not added to the total, or the total not cleared
    /// as the queue is taken.
    #[test]
    fn the_held_total_is_the_bytes_the_queue_holds() {
        fn walked<T>(p: &Pace<T>) -> ReadLen {
            ReadLen::from_index(p.held.iter().map(|(b, _)| b.len()).sum())
        }
        let mut s = Owned::new(&WS);
        let mut t = Term::new(s.storage(), &WS);
        t.set_regis_hold(baud_core::RegisHold::On);
        let mut pace = Pace::new();
        let t0 = Instant::now();
        let second = t0 + Duration::from_secs(1);
        let third = second + Duration::from_secs(1);
        let steps: [(Instant, &[&[u8]], &str); 4] = [
            // Fed part way: `AB` drawn, the rest after the delay held.
            (t0, &[&b"AB\x1bPpS(T60)\x1b\\CD"[..]], "AB"),
            // Held whole behind the delay.
            (t0, &[&b"E\x1bPpS(T60)\x1b\\F"[..]], "AB"),
            // Taken at the deadline and fed until the delay in `E`'s read,
            // whose rest is held with `GH` behind it.
            (second, &[&b"GH"[..]], "ABCDE"),
            (third, &[], "ABCDEFGH"),
        ];
        let mut lens = Vec::new();
        for (now, reads, row) in steps {
            paced(
                &mut t,
                &mut pace,
                now,
                reads.iter().copied(),
                |_| {},
                |_| {},
                &mut crate::hostlog::NoLog,
            );
            assert_eq!(pace.held_len, walked(&pace), "at {row}");
            assert_eq!(row0(&t), row);
            lens.push(pace.held_len);
        }
        let at = ReadLen::from_index;
        assert_eq!(lens, [at(4), at(17), at(5), at(0)]);
    }

    /// **A call with no read on an idle pace does nothing but clear the
    /// re-cuts**: the macOS pump makes one on every turn, a caret's tick
    /// included, and the log is not followed on it, while a window resize's
    /// re-cut made between calls is still cleared, as every call clears it.
    /// The control: a read is followed before it and after it. Break: the
    /// gate after the log's follow (`follows` is 1), or the gate ahead of
    /// the re-cuts' clearing (the resize's is still told).
    #[test]
    fn a_call_with_no_read_on_an_idle_pace_does_nothing() {
        let mut s = Owned::new(&WS);
        let mut t = Term::new(s.storage(), &WS);
        t.set_logging(baud_core::Logging::On);
        let mut pace = Pace::new();
        let mut log = Parts::default();
        let smaller = WinSize {
            ws_row: WS.ws_row - 1,
            ws_col: WS.ws_col,
        };
        let _ = pace.recuts.resize(&mut t, &smaller);
        assert!(
            pace.recuts.last().is_some(),
            "a window resize between calls"
        );
        let now = Instant::now();
        let fed = paced(&mut t, &mut pace, now, [], |_| {}, |_| {}, &mut log);
        assert_eq!((fed, log.follows.len()), (Fed::Nothing, 0), "an idle call");
        assert!(
            pace.recuts.last().is_none(),
            "its re-cut cleared all the same"
        );
        let fed = paced(
            &mut t,
            &mut pace,
            now,
            [&b"x"[..]],
            |_| {},
            |_| {},
            &mut log,
        );
        assert_eq!(
            (fed, log.follows.len()),
            (Fed::Some, 2),
            "the control: a read, followed before and after"
        );
    }

    /// **The pace is idle only with nothing held, waited on or owed**
    /// ([`Pace::idle`]): a reply the core queued between calls, a ReGIS
    /// delay, a one-shot input and a held DSR `?15` each make the call with
    /// no read act, and each, once the call that ends it has run, leaves the
    /// pace idle again. A reply owed goes out on a call with no read.
    /// Break: the idle test ignoring the deadline (a delay's held reads
    /// would wait for a read to carry them) or the reply (it would wait for
    /// the next flush instead of going ahead of everything).
    #[test]
    fn the_pace_is_idle_only_with_nothing_held_waited_on_or_owed() {
        let mut s = Owned::new(&WS);
        let mut t = Term::new(s.storage(), &WS);
        let mut pace: Pace = Pace::new();
        assert_eq!(pace.idle(&t), Idle::Yes, "a fresh pace");
        // A reply queued between calls: owed, and handed on by a call
        // with no read.
        let _ = t.feed_slot(
            &mut <[u8]>::to_vec(b"\x1b[5n"),
            BytePos::ZERO,
            baud_domain::HostTime::ZERO,
        );
        assert_eq!(pace.idle(&t), Idle::No, "a reply owed");
        let mut out = Vec::new();
        let now = Instant::now();
        paced(
            &mut t,
            &mut pace,
            now,
            [],
            |b| out.extend_from_slice(b),
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        assert_eq!(out, b"\x1b[0n", "the reply, on a call with no read");
        assert_eq!(pace.idle(&t), Idle::Yes, "and idle after it");
        // A ReGIS delay, until its deadline's call feeds what it held.
        t.set_regis_hold(baud_core::RegisHold::On);
        paced(
            &mut t,
            &mut pace,
            now,
            [&b"\x1bPpS(T60)\x1b\\AB"[..]],
            |_| {},
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        assert_eq!(pace.idle(&t), Idle::No, "a delay holds a read");
        let fed = paced(
            &mut t,
            &mut pace,
            now + Duration::from_secs(1),
            [],
            |_| {},
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        assert_eq!((fed, row0(&t).as_str()), (Fed::Some, "AB"));
        assert_eq!(pace.idle(&t), Idle::Yes, "the delay over");
        // A one-shot input, with no deadline.
        paced(
            &mut t,
            &mut pace,
            now,
            [&b"\x1bPpR(P(I))\x1b\\"[..]],
            |_| {},
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        assert_eq!(pace.deadline(), None);
        assert_eq!(pace.idle(&t), Idle::No, "an input waited on");
        t.regis_input_abandon();
        paced(
            &mut t,
            &mut pace,
            now,
            [],
            |_| {},
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        assert_eq!(pace.idle(&t), Idle::Yes, "the input over");
        // A held DSR `?15`, the driver's answer owed.
        t.set_printer_hold(baud_core::PrinterHold::On);
        paced(
            &mut t,
            &mut pace,
            now,
            [&b"\x1b[?15n"[..]],
            |_| {},
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        assert!(pace.waits_for_printer());
        assert_eq!(pace.idle(&t), Idle::No, "a printer answer owed");
        t.set_printer(baud_core::PrinterPort::Ready);
        paced(
            &mut t,
            &mut pace,
            now,
            [],
            |_| {},
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        assert_eq!(pace.idle(&t), Idle::Yes, "the answer sent");
    }

    /// **A key behind answers that nearly fill the buffer is kept.** The
    /// Linux loop fed a read, then queued the keys that arrived beside it,
    /// and drained once after both: behind 63 `DSR 5` answers -- 252 bytes --
    /// a six-byte arrow key, `CSI 1 ; 6 A`, did not fit, was dropped and counted, and
    /// `Term::key`'s `false` was ignored. Here the answers are left pending,
    /// the way any writer that did not drain would leave them.
    #[test]
    fn a_key_behind_pending_answers_reaches_the_child() {
        use baud_core::{KeyCode, KeyEvent, Modifiers};
        let mut s = Owned::new(&WS);
        let mut t = Term::new(s.storage(), &WS);
        let read = b"\x1b[5n".repeat(63);
        let _ = t.feed_slot(
            &mut <[u8]>::to_vec(&read),
            BytePos::ZERO,
            baud_domain::HostTime::ZERO,
        );
        assert_eq!(t.reply().len(), 252, "the answers are pending");
        let before = t.reply_counts().overflows;
        let mut child = Vec::new();
        let up = KeyEvent::press(KeyCode::Up, Modifiers::SHIFT.with(Modifiers::CTRL));
        let queued = input(&mut t, |t| t.key(up), |b| child.extend_from_slice(b));
        assert!(queued, "the key is queued");
        let mut want = b"\x1b[0n".repeat(63);
        want.extend_from_slice(b"\x1b[1;6A");
        assert_eq!(child, want, "the answers, then the key");
        assert_eq!(t.reply_counts().overflows, before, "and nothing overflowed");
    }

    /// Base64, padded, for the kitty payload below.
    fn b64(data: &[u8]) -> Vec<u8> {
        const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = Vec::new();
        for q in data.chunks(3) {
            let n = q
                .iter()
                .enumerate()
                .fold(0u32, |n, (k, &b)| n | u32::from(b) << (16 - 8 * k));
            for k in 0..4 {
                let six = usize::try_from((n >> (18 - 6 * k)) & 63).unwrap_or(0);
                out.push(if k <= q.len() { A[six] } else { b'=' });
            }
        }
        out
    }

    /// **A transmitted PNG completes with no display link**: fed the way
    /// both drivers feed, it is placed and not shown, and [`decode_step`]
    /// called as the Linux loop calls it -- each turn, the wait not blocking
    /// while [`decode_wait`] says so -- shows it and owes its `OK`.
    #[test]
    fn a_kitty_png_completes_through_the_loops_step() {
        const PNG: &[u8] = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../baud-font/tests/png/rgba16-33x17-n.png"
        ));
        let mut owned = Owned::new(&WS).with_images(baud_domain::ImageBudget::of(1 << 12));
        let mut t = Term::new(owned.storage(), &WS);
        let mut cmd = b"\x1b_Ga=T,f=100,i=7;".to_vec();
        cmd.extend(b64(PNG));
        cmd.extend_from_slice(b"\x1b\\");
        let mut out = Vec::new();
        feed(
            &mut t,
            cmd.chunks(READ_CHUNK),
            |b| out.extend_from_slice(b),
            |_| {},
            &mut crate::hostlog::NoLog,
        );
        let (_, p) = t.images().placements().next().expect("placed at once");
        let image = p.image;
        assert!(
            t.images().image(image).is_none(),
            "not shown before its steps"
        );
        assert!(out.is_empty(), "nothing owed yet: {out:?}");
        let mut turns = 0;
        let mut shown = Shown::Same;
        let mut wait = Some(Duration::ZERO);
        while wait == Some(Duration::ZERO) {
            let (progress, s) = decode_step(&mut t);
            if s == Shown::Changed {
                shown = s;
            }
            owed(&mut t, &mut |b: &[u8]| out.extend_from_slice(b));
            wait = decode_wait(progress);
            turns += 1;
            assert!(turns < 100, "a decode that never ends");
        }
        assert!(turns >= 1, "stepped, not decoded in the feed: {turns}");
        assert_eq!(shown, Shown::Changed, "the frame is owed");
        let v = t.images().image(image).expect("shown");
        assert_eq!((v.width.raw(), v.height.raw()), (33, 17));
        assert_eq!(out, b"\x1b_Gi=7;OK\x1b\\");
        assert_eq!(decode_wait(DecodeProgress::Idle), None, "idle waits");
    }

    /// **A kitty query is answered in the read that ends it**, never a
    /// decode step or a read later: Chawan's `a=q` (RGBA, implied), kitten's
    /// direct one (RGB) and a PNG one, each fed whole and then split at every
    /// byte into two reads through [`paced`], as both drivers feed. Its `OK`
    /// is in the sink of the call that carried the query's last byte, and in
    /// no earlier one; the core's reply buffer and its decode are empty
    /// after it, so nothing waits for [`decode_step`], which the macOS pump
    /// takes a step a turn, after its flush. The control: a transmit of the
    /// same PNG, `a=T`, owes its `OK` only after its decode steps, so the
    /// check tells a reply that waits from one that does not.
    #[test]
    fn a_kitty_query_is_answered_in_the_read_that_ends_it() {
        const PNG: &[u8] = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../baud-font/tests/png/rgba16-33x17-n.png"
        ));
        let with = |head: &str, payload: &[u8]| {
            let mut c = head.as_bytes().to_vec();
            c.extend(b64(payload));
            c.extend_from_slice(b"\x1b\\");
            c
        };
        let cases = [
            ("Chawan's", with("\x1b_Gi=1,s=1,v=1,a=q;", &[0; 4]), "1"),
            (
                "kitten's",
                with("\x1b_Ga=q,f=24,s=1,v=1,S=3,i=2;", b"123"),
                "2",
            ),
            ("a PNG", with("\x1b_Ga=q,f=100,i=3;", PNG), "3"),
        ];
        let budget = baud_domain::ImageBudget::of(1 << 12);
        // Each call's answers, one entry a call.
        let calls = |t: &mut Term<'_>, reads: &[&[u8]]| -> Vec<Vec<u8>> {
            let mut pace = Pace::new();
            reads
                .iter()
                .map(|r| {
                    let mut out = Vec::new();
                    let _ = paced(
                        t,
                        &mut pace,
                        Instant::now(),
                        [*r],
                        |b| out.extend_from_slice(b),
                        |_| {},
                        &mut crate::hostlog::NoLog,
                    );
                    out
                })
                .collect()
        };
        for (whose, q, id) in &cases {
            let ok = format!("\x1b_Gi={id};OK\x1b\\").into_bytes();
            for cut in 0..q.len() {
                let mut owned = Owned::new(&WS).with_images(budget);
                let mut t = Term::new(owned.storage(), &WS);
                let (a, b) = q.split_at(cut);
                let got = calls(&mut t, &[a, b]);
                assert_eq!(got[0], b"", "{whose}, cut at {cut}: nothing before its end");
                assert_eq!(
                    got[1], ok,
                    "{whose}, cut at {cut}: answered in the read ending it"
                );
                assert!(t.reply().is_empty(), "{whose}, cut at {cut}: nothing left");
                assert_eq!(
                    t.decode_step(baud_domain::DecodeBudget::ALL),
                    DecodeProgress::Idle,
                    "{whose}, cut at {cut}: no decode left to answer later"
                );
                assert!(
                    t.reply().is_empty(),
                    "{whose}, cut at {cut}: nor a step's reply"
                );
            }
        }
        // The control: a transmit's `OK` waits for its decode.
        let mut owned = Owned::new(&WS).with_images(budget);
        let mut t = Term::new(owned.storage(), &WS);
        let sent = with("\x1b_Ga=T,f=100,i=4;", PNG);
        let got = calls(&mut t, &[&sent]);
        assert_eq!(
            got[0], b"",
            "the control: a transmit owes nothing at its read"
        );
        while decode_step(&mut t).0 == DecodeProgress::More {}
        assert_eq!(
            t.reply(),
            b"\x1b_Gi=4;OK\x1b\\",
            "the control: after its steps"
        );
    }
}
