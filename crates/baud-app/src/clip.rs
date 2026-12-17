//! What an `OSC 52` write the core published does to the clipboard: the
//! policy, pure, so its tests run on every platform.
//!
//! **On by default, with `[clipboard] osc52 = "off"` to turn it off**. No
//! focus gate, because a yank that arrives a round trip after the user
//! switched away would be refused and the old clipboard pasted.
//!
//! **macOS has one pasteboard**, so a write that names the clipboard (`c`),
//! the primary (`p`) or xterm's select (`s`, which an empty `Pc` means) lands
//! on it. The secondary (`q`) and the cut buffers (`0`-`7`) have no
//! counterpart, and a write naming only those is refused rather than put
//! somewhere the user did not ask. The pasteboard holds text, so octets that
//! are not UTF-8 are refused too; a `Pd` that was not base64 clears it, which
//! is `[[source: ctlseqs]]`'s "the selection is cleared".
//!
//! **Wayland has two**, the clipboard and the primary selection, so there a
//! write lands on each it names (`boards`): `c` the clipboard, `p` the
//! primary, and `s` -- which an empty `Pc` means -- xterm's SELECT, the
//! primary while `?1041` is reset and the clipboard while it is set
//! (`[[source: ctlseqs]]`, rather than foot's, alacritty's and kitty's
//! reading of an empty `Pc` as the clipboard). The rest of the policy is
//! the same on both.
//!
//! **Every accepted write is counted** in the five-second report, and every
//! refusal warns once a reason: an accepted write is the risk -- anything
//! printed to the terminal can replace the clipboard -- and its count is an
//! `info` line, which the default `warn` level does not show; whether an
//! accepted write should warn is open.

use crate::config::Osc52;
use baud_core::{ClipboardContent, ClipboardWrite, ClipboardWrites, Selection, Term};
use baud_domain::{ClipboardBudget, ClipboardRefusals};
use baud_render::Tally;

/// Which system the writes land on, for what a refusal says.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Host {
    /// macOS's one general pasteboard.
    Pasteboard,
    /// A Wayland seat's clipboard and primary selection.
    #[cfg(any(target_os = "linux", test))]
    Wayland,
}

/// A Wayland seat's two selections.
#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Board {
    Clipboard,
    Primary,
}

/// The selections one write names, on a host with both.
#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Boards {
    Clipboard,
    Primary,
    Both,
}

#[cfg(any(target_os = "linux", test))]
impl Boards {
    /// **The one a paste of SELECT reads and a selection's offer is kept
    /// for**: the primary whenever it is named.
    #[cfg(target_os = "linux")]
    pub fn pasted(self) -> Board {
        match self {
            Boards::Clipboard => Board::Clipboard,
            Boards::Both | Boards::Primary => Board::Primary,
        }
    }

    /// The selections, the clipboard first.
    pub fn each(self) -> impl Iterator<Item = Board> {
        let (c, p) = match self {
            Boards::Clipboard => (Some(Board::Clipboard), None),
            Boards::Primary => (None, Some(Board::Primary)),
            Boards::Both => (Some(Board::Clipboard), Some(Board::Primary)),
        };
        c.into_iter().chain(p)
    }
}

/// **What SELECT names now**, SELECT being the configurable
/// primary/clipboard selection (`[[source: ctlseqs]]`): the clipboard while
/// `?1041`, use the CLIPBOARD selection, is set, else what `[clipboard]
/// select` names. Where a finished selection goes and where an `OSC 52`
/// `s`, or an empty selection field, lands.
#[cfg(any(target_os = "linux", test))]
pub fn select_board(term: &Term<'_>, s: crate::config::Select) -> Boards {
    use crate::config::Select;
    match (term.resource(baud_core::Resource::SelectToClipboard), s) {
        (true, _) | (false, Select::Clipboard) => Boards::Clipboard,
        (false, Select::Primary) => Boards::Primary,
        (false, Select::Both) => Boards::Both,
    }
}

/// **Whether a finished selection goes to the macOS pasteboard**: always
/// under `[clipboard] copy_on_select = "on"`, and under
/// `"off"` only while a program has set `?1041`, the copy-to-clipboard
/// selection target, putting SELECT on CLIPBOARD (the program's mode is honoured; the key
/// stops only the copy it adds).
#[cfg(any(target_os = "macos", test))]
pub fn selected_to_pasteboard(term: &Term<'_>, c: crate::config::CopyOnSelect) -> bool {
    c == crate::config::CopyOnSelect::On || term.resource(baud_core::Resource::SelectToClipboard)
}

/// **The selections a write naming `targets` lands on**, with SELECT
/// naming `select`; `None` when it names neither the clipboard, the primary
/// nor SELECT, which `decide` has refused already.
#[cfg(any(target_os = "linux", test))]
pub fn boards(targets: baud_core::Selections, select: Boards) -> Option<Boards> {
    let s = targets.contains(Selection::Select);
    let named = |b: Board| s && select.each().any(|x| x == b);
    let c = targets.contains(Selection::Clipboard) || named(Board::Clipboard);
    let p = targets.contains(Selection::Primary) || named(Board::Primary);
    match (c, p) {
        (true, true) => Some(Boards::Both),
        (true, false) => Some(Boards::Clipboard),
        (false, true) => Some(Boards::Primary),
        (false, false) => None,
    }
}

/// Why a write the core published was not put on the pasteboard.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Refusal {
    /// `[clipboard] osc52 = "off"`.
    Off,
    /// It named only the secondary selection or the cut buffers, which the
    /// pasteboard is not.
    NotThePasteboard,
    /// Its octets are not UTF-8, or a typed write carried no `text/plain`
    /// part that is, and the pasteboard holds text.
    NotText,
}

/// What to do with one write.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Decision<'a> {
    /// Replace the pasteboard's contents with this.
    Set(&'a str),
    /// Empty the pasteboard.
    Clear,
    Refused(Refusal),
}

/// The policy: what `w` does under `policy`.
pub fn decide<'a>(policy: Osc52, w: &ClipboardWrite<'a>) -> Decision<'a> {
    if policy == Osc52::Off {
        return Decision::Refused(Refusal::Off);
    }
    let t = w.targets;
    if !(t.contains(Selection::Clipboard)
        || t.contains(Selection::Primary)
        || t.contains(Selection::Select))
    {
        return Decision::Refused(Refusal::NotThePasteboard);
    }
    match w.content {
        ClipboardContent::Set(bytes) => match core::str::from_utf8(bytes) {
            Ok(s) => Decision::Set(s),
            Err(_) => Decision::Refused(Refusal::NotText),
        },
        ClipboardContent::Cleared => Decision::Clear,
        ClipboardContent::Typed(parts) => match parts.text() {
            Some(s) => Decision::Set(s),
            None => Decision::Refused(Refusal::NotText),
        },
    }
}

/// Whether a reason has been warned about yet.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Said {
    No,
    Yes,
}

/// The driver's side: the last write it acted on, and the counts.
pub struct Clips {
    seen: ClipboardWrites,
    pub written: Tally,
    pub cleared: Tally,
    pub refused: Tally,
    said: [Said; 3],
    /// The core's refusals as of the last report, for the warning that says
    /// which limit refused a write.
    core: ClipboardRefusals,
    host: Host,
    /// Copies the Wayland driver sent while the window lacked the
    /// keyboard, and those of them the compositor cancelled before it came
    /// back, each said once.
    #[cfg(any(target_os = "linux", test))]
    pub unfocused: Tally,
    #[cfg(any(target_os = "linux", test))]
    pub cancelled: Tally,
    #[cfg(any(target_os = "linux", test))]
    away_said: [Said; 2],
}

impl Clips {
    /// Nothing acted on: the core's count as it stands now, so a write the
    /// core published before this driver existed is not replayed.
    pub fn new(term: &Term<'_>) -> Clips {
        Clips {
            seen: term.clipboard_writes(),
            written: Tally::default(),
            cleared: Tally::default(),
            refused: Tally::default(),
            said: [Said::No; 3],
            core: term.clipboard_refusals(),
            host: Host::Pasteboard,
            #[cfg(any(target_os = "linux", test))]
            unfocused: Tally::default(),
            #[cfg(any(target_os = "linux", test))]
            cancelled: Tally::default(),
            #[cfg(any(target_os = "linux", test))]
            away_said: [Said::No; 2],
        }
    }

    /// The same for a Wayland seat, whose refusals say Wayland.
    #[cfg(any(target_os = "linux", test))]
    pub fn for_wayland(term: &Term<'_>) -> Clips {
        Clips {
            host: Host::Wayland,
            ..Clips::new(term)
        }
    }

    /// After a read: the decision for the write that read published, or
    /// `None` when it published none. **Called after every read, not after
    /// the batch**: a write is an event, and the core keeps only the last
    /// one finished, so two reads of a batch each finishing a write would
    /// lose the first if this ran once after both. Counts what it decides,
    /// and hands back a refusal's warning the first time its reason comes.
    pub fn poll<'t>(
        &mut self,
        term: &'t Term<'_>,
        policy: Osc52,
    ) -> Option<(Decision<'t>, Option<String>)> {
        let now = term.clipboard_writes();
        if now == self.seen {
            return None;
        }
        self.seen = now;
        let w = term.clipboard()?;
        let d = decide(policy, &w);
        let warn = match d {
            Decision::Set(_) => {
                self.written.bump();
                None
            }
            Decision::Clear => {
                self.cleared.bump();
                None
            }
            Decision::Refused(why) => {
                self.refused.bump();
                self.first(why).then(|| describe(why, self.host))
            }
        };
        Some((d, warn))
    }

    /// Whether `why` is new, marking it said.
    fn first(&mut self, why: Refusal) -> bool {
        let slot = &mut self.said[match why {
            Refusal::Off => 0,
            Refusal::NotThePasteboard => 1,
            Refusal::NotText => 2,
        }];
        let new = *slot == Said::No;
        *slot = Said::Yes;
        new
    }

    /// **A copy sent while the window lacked the keyboard**, counted, and
    /// said the first time: neither selection protocol asks for the
    /// keyboard, but GNOME's compositor refuses a client without it (sent
    /// with the last serial, not held).
    #[cfg(any(target_os = "linux", test))]
    pub fn sent_unfocused(&mut self) -> Option<String> {
        self.unfocused.bump();
        once(&mut self.away_said[0]).then(|| {
            "clipboard: a copy was made while the window lacked the keyboard, named with \
             the last key's serial; a compositor that requires the keyboard refuses it, \
             and that is said"
                .to_string()
        })
    }

    /// **A copy sent without the keyboard was cancelled** before the
    /// keyboard came back: counted, and said the first time.
    #[cfg(any(target_os = "linux", test))]
    pub fn cancelled_unfocused(&mut self) -> Option<String> {
        self.cancelled.bump();
        once(&mut self.away_said[1]).then(|| {
            "clipboard: a copy made while the window lacked the keyboard was cancelled: \
             the compositor refused it, or another application copied after it"
                .to_string()
        })
    }

    /// One warning for the writes the core refused since the last call --
    /// over the budget, no selection, no area -- naming the limit and the
    /// `[clipboard]` key that raises it; `None` when it refused none.
    pub fn core_refusals(&mut self, term: &Term<'_>, budget: ClipboardBudget) -> Option<String> {
        let (before, after) = (self.core, term.clipboard_refusals());
        self.core = after;
        let mut said = Vec::new();
        if after.body > before.body {
            let len = after.body_len.index();
            said.push(format!(
                "a copy of {len} bytes refused against a {}-byte clipboard area; \
                 [clipboard] body_kb raises it",
                budget.text()
            ));
        }
        if after.no_selection > before.no_selection {
            said.push("a copy naming no selection refused".to_string());
        }
        if after.unprovisioned > before.unprovisioned {
            said.push("a copy refused: this driver keeps no clipboard area".to_string());
        }
        (!said.is_empty()).then(|| format!("clipboard: {}", said.join("; ")))
    }

    /// The five-second report's line, or `None` before any write.
    pub fn report(&self) -> Option<String> {
        let (w, c, r) = (
            self.written.value(),
            self.cleared.value(),
            self.refused.value(),
        );
        (w + c + r > 0).then(|| format!("clipboard: {w} written, {c} cleared, {r} refused"))
    }
}

/// Whether `slot` had not been said, marking it said.
#[cfg(any(target_os = "linux", test))]
fn once(slot: &mut Said) -> bool {
    let new = *slot == Said::No;
    *slot = Said::Yes;
    new
}

/// The one warning for a refusal reason.
fn describe(why: Refusal, host: Host) -> String {
    match why {
        Refusal::Off => {
            "clipboard: a program's copy (OSC 52) was refused; [clipboard] osc52 = \"off\""
        }
        Refusal::NotThePasteboard => match host {
            Host::Pasteboard => {
                "clipboard: a program's copy named only the secondary selection or a cut \
                 buffer, which macOS does not have; refused"
            }
            #[cfg(any(target_os = "linux", test))]
            Host::Wayland => {
                "clipboard: a program's copy named only the secondary selection or a cut \
                 buffer, which Wayland does not have; refused"
            }
        },
        Refusal::NotText => "clipboard: a program's copy was not UTF-8 text; refused",
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use baud_core::{BytePos, Owned, Selections, WinSize};

    const WS: WinSize = WinSize {
        ws_row: 24,
        ws_col: 80,
    };

    /// **On macOS a finished selection goes to the pasteboard unless
    /// `copy_on_select` is off**, and then only under `?1041`.
    #[test]
    fn a_finished_selection_goes_to_the_pasteboard_unless_the_key_is_off() {
        use crate::config::CopyOnSelect::{Off, On};
        let mut s = Owned::new(&WS);
        let mut t = Term::new(s.storage(), &WS);
        assert!(selected_to_pasteboard(&t, On));
        assert!(!selected_to_pasteboard(&t, Off));
        let b = b"\x1b[?1041h";
        let _ = t.feed_slot(
            &mut <[u8]>::to_vec(b),
            BytePos::ZERO,
            baud_domain::HostTime::ZERO,
        );
        assert!(selected_to_pasteboard(&t, On));
        assert!(selected_to_pasteboard(&t, Off), "?1041 is the program's");
        let made = crate::app_source::split("Selected::Made => {")
            .nth(1)
            .expect("the finished selection's arm");
        let arm = &made[..made.find("Selected::").unwrap_or(made.len())];
        assert!(
            arm.contains(concat!("crate::clip::", "selected_to_pasteboard("))
                && arm.contains("self.app.clipboard.copy_on_select"),
            "the macOS driver asks it"
        );
    }

    /// **A copy without the keyboard, and its cancel, are counted and each
    /// said once**: every one counts, only the first of each says.
    #[test]
    fn a_copy_without_the_keyboard_and_its_cancel_are_counted() {
        let mut s = Owned::new(&WS);
        let t = Term::new(s.storage(), &WS);
        let mut c = Clips::for_wayland(&t);
        let first = c.sent_unfocused().expect("said");
        assert!(first.contains("lacked the keyboard"), "{first}");
        assert_eq!(c.sent_unfocused(), None);
        let cancel = c.cancelled_unfocused().expect("said");
        assert!(cancel.contains("cancelled"), "{cancel}");
        assert_eq!(c.cancelled_unfocused(), None);
        assert_eq!(c.cancelled_unfocused(), None);
        assert_eq!((c.unfocused.value(), c.cancelled.value()), (2, 3));
    }

    fn write<'a>(pc: &[u8], content: ClipboardContent<'a>) -> ClipboardWrite<'a> {
        ClipboardWrite {
            targets: pc
                .iter()
                .fold(Selections::NONE, |s, &b| s.push(b))
                .resolve(),
            content,
        }
    }

    /// **A typed write sets its first `text/plain` part that is UTF-8 as
    /// text**, and a write with none is refused as not text.
    #[test]
    fn a_typed_write_with_text_plain_sets_text_and_others_are_not_text() {
        use baud_domain::{ClipParts, ClipWritten, MimeType};
        fn gather(parts: &[(MimeType<'_>, &[u8])]) -> (ClipWritten, [u8; 16]) {
            let mut area = [0u8; 16];
            let mut w = ClipParts::new();
            for &(mime, chunk) in parts {
                w.data(&mut area, mime, chunk).expect("a part");
            }
            (w.end(&area).expect("a write"), area)
        }
        fn typed(w: &(ClipWritten, [u8; 16])) -> ClipboardContent<'_> {
            ClipboardContent::Typed(w.0.parts(&w.1).expect("the parts lie in the area"))
        }
        let plain = MimeType::parse(b"text/plain;charset=utf-8").expect("a type");
        let png = MimeType::parse(b"image/png").expect("a type");
        let both = gather(&[(png, &b"iVBORw=="[..]), (plain, &b"aGVsbG8="[..])]);
        assert_eq!(
            decide(Osc52::Write, &write(b"c", typed(&both))),
            Decision::Set("hello")
        );
        let image_only = gather(&[(png, &b"iVBORw=="[..])]);
        let latin_only = gather(&[(plain, &b"Y2Fm6Q=="[..])]);
        let none = gather(&[]);
        for others in [&image_only, &latin_only, &none] {
            assert_eq!(
                decide(Osc52::Write, &write(b"c", typed(others))),
                Decision::Refused(Refusal::NotText),
                "{others:?}"
            );
        }
        assert_eq!(
            decide(Osc52::Off, &write(b"c", typed(&both))),
            Decision::Refused(Refusal::Off)
        );
    }

    #[test]
    fn a_copy_to_the_clipboard_primary_or_select_is_written() {
        for pc in [&b"c"[..], b"p", b"s", b"", b"cq", b"s0"] {
            let w = write(pc, ClipboardContent::Set(b"hello"));
            assert_eq!(
                decide(Osc52::Write, &w),
                Decision::Set("hello"),
                "{pc:?} {:?}",
                w.targets
            );
        }
    }

    #[test]
    fn off_refuses_every_copy() {
        let w = write(b"c", ClipboardContent::Set(b"hello"));
        assert_eq!(decide(Osc52::Off, &w), Decision::Refused(Refusal::Off));
        let w = write(b"c", ClipboardContent::Cleared);
        assert_eq!(decide(Osc52::Off, &w), Decision::Refused(Refusal::Off));
    }

    #[test]
    fn the_secondary_and_the_cut_buffers_are_not_the_pasteboard() {
        for pc in [&b"q"[..], b"0", b"7", b"q01234567"] {
            let w = write(pc, ClipboardContent::Set(b"x"));
            assert_eq!(
                decide(Osc52::Write, &w),
                Decision::Refused(Refusal::NotThePasteboard),
                "{pc:?}"
            );
        }
    }

    #[test]
    fn octets_that_are_not_utf8_are_refused() {
        let w = write(b"c", ClipboardContent::Set(b"\xff\xfe"));
        assert_eq!(
            decide(Osc52::Write, &w),
            Decision::Refused(Refusal::NotText)
        );
    }

    #[test]
    fn a_clear_empties_the_pasteboard() {
        let w = write(b"c", ClipboardContent::Cleared);
        assert_eq!(decide(Osc52::Write, &w), Decision::Clear);
    }

    /// **The driver acts on every write, read by read**, which is why the
    /// poll runs inside the feed loop: two reads, each finishing a copy, fed
    /// through `reads::feed` with the poll after each, put both on the
    /// pasteboard in order -- polled once after the batch, the first would
    /// be lost, the core keeping only the last finished.
    #[test]
    fn two_reads_each_finishing_a_copy_are_both_acted_on() {
        let mut s = Owned::new(&WS).with_clipboard(ClipboardBudget::of_text(64));
        let mut t = Term::new(s.storage(), &WS);
        let mut clips = Clips::new(&t);
        let mut board = Vec::new();
        let reads: [&[u8]; 2] = [b"\x1b]52;c;Zmlyc3Q=\x07", b"\x1b]52;c;c2Vjb25k\x07"];
        crate::reads::feed(
            &mut t,
            reads,
            |_| {},
            |t| {
                if let Some((Decision::Set(s), _)) = clips.poll(t, Osc52::Write) {
                    board.push(s.to_string());
                }
            },
            &mut crate::hostlog::NoLog,
        );
        assert_eq!(board, ["first", "second"]);
        assert_eq!(clips.written.value(), 2);
        assert_eq!(
            clips.report().as_deref(),
            Some("clipboard: 2 written, 0 cleared, 0 refused")
        );
    }

    #[test]
    fn a_refusal_warns_once_a_reason() {
        let mut s = Owned::new(&WS).with_clipboard(ClipboardBudget::of_text(64));
        let mut t = Term::new(s.storage(), &WS);
        let mut clips = Clips::new(&t);
        let mut warned = Vec::new();
        for _ in 0..3 {
            let b = b"\x1b]52;c;aGk=\x07";
            let _ = t.feed_slot(
                &mut <[u8]>::to_vec(b),
                BytePos::ZERO,
                baud_domain::HostTime::ZERO,
            );
            if let Some((d, w)) = clips.poll(&t, Osc52::Off) {
                assert_eq!(d, Decision::Refused(Refusal::Off));
                warned.extend(w);
            }
        }
        assert_eq!(warned.len(), 1, "one warning for three refusals");
        assert_eq!(clips.refused.value(), 3, "and all three counted");
    }

    #[test]
    fn a_copy_published_before_the_driver_is_not_replayed() {
        let mut s = Owned::new(&WS).with_clipboard(ClipboardBudget::of_text(64));
        let mut t = Term::new(s.storage(), &WS);
        let b = b"\x1b]52;c;aGk=\x07";
        let _ = t.feed_slot(
            &mut <[u8]>::to_vec(b),
            BytePos::ZERO,
            baud_domain::HostTime::ZERO,
        );
        let mut clips = Clips::new(&t);
        assert_eq!(clips.poll(&t, Osc52::Write), None);
    }

    /// **A program's copy of non-ASCII text is the UTF-8 it encoded**:
    /// pointed Hebrew, an accented letter and a four-byte emoji whose bytes
    /// straddle two base64 quanta, sent as a multiplexer's copy mode sends
    /// them -- `OSC 52` naming `c` or an empty `Pc`, ended by BEL or ST --
    /// and as `OSC 1337 ; Copy=:`, each split across two reads at every
    /// byte, reach the pasteboard writer as that exact text and nothing
    /// else.
    ///
    /// Perturbation: build the text in `decide` from each octet as a
    /// character of its own (`b as char`), and every non-ASCII letter comes
    /// out as two or more Latin-1 characters.
    #[test]
    fn a_programs_copy_of_non_ascii_text_is_the_utf8_it_encoded() {
        const TEXT: &str = "\u{5e9}\u{5b8}\u{5c1}\u{5dc}\u{5d5}\u{5b9}\u{5dd} caf\u{e9}, \u{1f980}";
        const B64: &str = "16nWuNeB15zXlda5150gY2Fmw6ksIPCfpoA=";
        let sent = [
            format!("\x1b]52;c;{B64}\x07"),
            format!("\x1b]52;;{B64}\x07"),
            format!("\x1b]52;c;{B64}\x1b\\"),
            format!("\x1b]52;;{B64}\x1b\\"),
            format!("\x1b]1337;Copy=:{B64}\x07"),
        ];
        for sent in &sent {
            let bytes = sent.as_bytes();
            for cut in 1..bytes.len() {
                let mut s = Owned::new(&WS).with_clipboard(ClipboardBudget::of_text(64));
                let mut t = Term::new(s.storage(), &WS);
                let mut clips = Clips::new(&t);
                let mut board = Vec::new();
                crate::reads::feed(
                    &mut t,
                    [&bytes[..cut], &bytes[cut..]],
                    |_| {},
                    |t| {
                        if let Some((d, _)) = clips.poll(t, Osc52::Write) {
                            board.push(match d {
                                Decision::Set(text) => Ok(text.to_string()),
                                other => Err(format!("{other:?}")),
                            });
                        }
                    },
                    &mut crate::hostlog::NoLog,
                );
                assert_eq!(board, [Ok(TEXT.to_string())], "{sent:?} cut at {cut}");
            }
        }
    }

    /// **On Wayland each selection named is its own**: `c` the clipboard,
    /// `p` the primary, and `s` -- an empty `Pc` too, ctlseqs' `s 0` --
    /// SELECT, the primary while `?1041` is reset and the clipboard while
    /// it is set, as xterm's selectToClipboard.
    #[test]
    fn on_wayland_each_selection_named_is_its_own() {
        use Boards::{Both, Clipboard as C, Primary as P};
        for (pc, reset, set) in [
            (&b"c"[..], C, C),
            (b"p", P, P),
            (b"s", P, C),
            (b"", P, C),
            (b"cp", Both, Both),
            (b"ps", P, Both),
            (b"cs", Both, C),
            (b"q0s", P, C),
        ] {
            let w = write(pc, ClipboardContent::Set(b"hi"));
            assert_eq!(boards(w.targets, Boards::Primary), Some(reset), "{pc:?}");
            assert_eq!(
                boards(w.targets, Boards::Clipboard),
                Some(set),
                "{pc:?} ?1041"
            );
        }
        let w = write(b"q7", ClipboardContent::Set(b"hi"));
        assert_eq!(boards(w.targets, Boards::Primary), None);
        assert_eq!(
            Both.each().collect::<Vec<_>>(),
            [Board::Clipboard, Board::Primary]
        );
        assert_eq!(P.each().collect::<Vec<_>>(), [Board::Primary]);
    }

    /// **`?1041` is what SELECT names**: the configured selections at
    /// power-on, the clipboard once set, the configured ones again once
    /// reset.
    #[test]
    fn select_is_the_setting_until_1041() {
        use crate::config::Select;
        let mut s = Owned::new(&WS);
        let mut t = Term::new(s.storage(), &WS);
        for (sel, want) in [
            (Select::Both, Boards::Both),
            (Select::Primary, Boards::Primary),
        ] {
            assert_eq!(select_board(&t, sel), want);
            feed(&mut t, b"\x1b[?1041h");
            assert_eq!(select_board(&t, sel), Boards::Clipboard);
            feed(&mut t, b"\x1b[?1041l");
            assert_eq!(select_board(&t, sel), want);
        }
    }

    /// **A mouse selection over ssh says where it went, and Ctrl+V finds
    /// it** (`ls` on the remote host, a selection, Ctrl+V on this one): by
    /// default the copy is set on both selections and the words name both,
    /// CLIPBOARD, which Ctrl+V reads, among them; `select = "primary"` sets
    /// and names the primary alone; `?1041` set sets and names the
    /// clipboard alone. Perturbations: words that ignore the selections; a
    /// default of the primary alone.
    #[test]
    fn a_selection_copied_names_the_selections_it_was_set_on() {
        use crate::config::Select;
        use crate::copied::{Characters, CopiedTo, Source, words};
        let to = |b: Boards| CopiedTo::of(&b.each().collect::<Vec<Board>>());
        let mut s = Owned::new(&WS);
        let mut t = Term::new(s.storage(), &WS);
        let named = select_board(&t, crate::config::Clipboard::DEFAULT.select);
        assert!(
            named.each().any(|b| b == Board::Clipboard),
            "Ctrl+V's selection holds the copy"
        );
        assert_eq!(
            words(Source::Selection(to(named)), Characters(9)),
            "Copied 9 characters to the clipboard and the primary selection"
        );
        assert_eq!(
            words(
                Source::Selection(to(select_board(&t, Select::Primary))),
                Characters(9)
            ),
            "Copied 9 characters to the primary selection"
        );
        feed(&mut t, b"\x1b[?1041h");
        assert_eq!(
            words(
                Source::Selection(to(select_board(&t, Select::Primary))),
                Characters(9)
            ),
            "Copied 9 characters to the clipboard"
        );
    }

    /// A terminal and the `[clipboard] select` read from `config`.
    fn configured<'a>(s: &'a mut Owned, config: &str) -> (Term<'a>, crate::config::Select) {
        let mut c = crate::config::Config::defaults();
        let _said = c.apply(config);
        (Term::new(s.storage(), &WS), c.clipboard.select)
    }

    fn feed(t: &mut Term<'_>, b: &[u8]) {
        let _ = t.feed_slot(
            &mut <[u8]>::to_vec(b),
            BytePos::ZERO,
            baud_domain::HostTime::ZERO,
        );
    }

    const PRIMARY_ONLY: &str = "[clipboard]\nselect = \"primary\"\n";

    /// A multiplexer's copy: `OSC 52`, an empty selection field, BEL.
    const EMPTY_PC: &[u8] = b"\x1b]52;;aGVsbG8=\x07";

    /// Where the Linux driver puts `bytes`' `OSC 52` write, the program's
    /// modes `modes` fed first.
    fn landed(config: &str, modes: &[u8], bytes: &[u8]) -> Option<Boards> {
        let mut s = Owned::new(&WS).with_clipboard(ClipboardBudget::of_text(64));
        let (mut t, sel) = configured(&mut s, config);
        feed(&mut t, modes);
        feed(&mut t, bytes);
        boards(t.clipboard()?.targets, select_board(&t, sel))
    }

    /// **A copy with an empty selection field lands on both selections by
    /// default**, so Ctrl+V pastes it; on the primary only under `select =
    /// "primary"`; on the clipboard while a program has set `?1041`.
    #[test]
    fn an_empty_selection_lands_on_both_by_default() {
        assert_eq!(landed("", b"", EMPTY_PC), Some(Boards::Both));
        assert_eq!(landed(PRIMARY_ONLY, b"", EMPTY_PC), Some(Boards::Primary));
        for config in ["", PRIMARY_ONLY] {
            assert_eq!(
                landed(config, b"\x1b[?1041h", EMPTY_PC),
                Some(Boards::Clipboard)
            );
        }
    }

    /// **A finished selection goes where SELECT names**: both selections by
    /// default, the clipboard among them, the primary only under `select =
    /// "primary"`, and the clipboard while a program has set `?1041`.
    #[test]
    fn a_finished_selection_goes_to_both_by_default() {
        for (config, want) in [("", Boards::Both), (PRIMARY_ONLY, Boards::Primary)] {
            let mut s = Owned::new(&WS);
            let (mut t, sel) = configured(&mut s, config);
            assert_eq!(select_board(&t, sel), want, "{config:?}");
            feed(&mut t, b"\x1b[?1041h");
            assert_eq!(select_board(&t, sel), Boards::Clipboard, "{config:?}");
        }
    }

    /// **A program's `?1041` reset returns SELECT to the setting**, and so
    /// does `RIS` after a set.
    #[test]
    fn a_program_resets_select_to_the_setting() {
        let mut s = Owned::new(&WS);
        let (mut t, sel) = configured(&mut s, PRIMARY_ONLY);
        for (b, want) in [
            (&b"\x1b[?1041h"[..], Boards::Clipboard),
            (b"\x1b[?1041l", Boards::Primary),
            (b"\x1b[?1041h", Boards::Clipboard),
            (b"\x1bc", Boards::Primary),
        ] {
            feed(&mut t, b);
            assert_eq!(select_board(&t, sel), want, "{b:?}");
        }
    }

    /// **`c` and `p` written out land where they say**, whatever `select`
    /// says.
    #[test]
    fn a_named_selection_ignores_the_setting() {
        for config in ["", PRIMARY_ONLY, "[clipboard]\nselect = \"clipboard\"\n"] {
            for (b, want) in [
                (&b"\x1b]52;c;aGVsbG8=\x07"[..], Boards::Clipboard),
                (b"\x1b]52;p;aGVsbG8=\x07", Boards::Primary),
            ] {
                assert_eq!(landed(config, b"", b), Some(want), "{config:?} {b:?}");
            }
        }
    }

    /// **A refusal says which host refused**: Wayland has no secondary
    /// selection or cut buffers, and its warning says so, not macOS's.
    #[test]
    fn a_wayland_refusal_names_wayland() {
        let mut s = Owned::new(&WS).with_clipboard(ClipboardBudget::of_text(64));
        let mut t = Term::new(s.storage(), &WS);
        let mut clips = Clips::for_wayland(&t);
        let b = b"\x1b]52;q;aGk=\x07";
        let _ = t.feed_slot(
            &mut <[u8]>::to_vec(b),
            BytePos::ZERO,
            baud_domain::HostTime::ZERO,
        );
        let (d, warn) = clips.poll(&t, Osc52::Write).expect("a write");
        assert_eq!(d, Decision::Refused(Refusal::NotThePasteboard));
        let warn = warn.expect("said once");
        assert!(
            warn.contains("Wayland") && !warn.contains("macOS"),
            "{warn}"
        );
    }

    /// **The Linux driver polls as the macOS pump does**, after every read
    /// and inside the feed's per-read callback, over a core given an area.
    /// The driver is Wayland-bound and no test drives it, so this holds its
    /// source, as `the_clipboard_is_polled_after_every_read` holds the
    /// macOS pump's.
    #[test]
    fn the_linux_driver_polls_after_every_read() {
        const SRC: &str = include_str!("linux.rs");
        // Spelled apart, so this test's own text is not what it finds.
        const FEED_FN: &str = concat!(
            "    fn feed_turn(&mut self, ",
            "bytes: &[u8], tag: Taken, shown: ShownRead) -> Vec<Taken> {"
        );
        const FEED: &str = concat!("crate::reads::", "paced(");
        const POLL: &str = concat!("clips.poll(", "t, osc52)");
        const AREA: &str = concat!(".with_clipboard(", "cfg.clipboard.budget)");
        assert_eq!(SRC.matches(FEED_FN).count(), 1, "one feed");
        let body = SRC.split(FEED_FN).nth(1).expect("the feed");
        let body = &body[..body.find("\n    }\n").expect("the feed ends")];
        assert_eq!(body.matches(FEED).count(), 1, "it feeds once");
        let call = body.split(FEED).nth(1).expect("the feed call");
        let call = &call[..call.find("\n        );").expect("the call ends")];
        assert!(call.contains(POLL), "the poll is not the per-read callback");
        assert_eq!(SRC.matches(POLL).count(), 1, "and nowhere else");
        assert_eq!(SRC.matches(AREA).count(), 1, "the core has an area");
    }

    #[test]
    fn the_core_refusals_name_the_limit() {
        let budget = ClipboardBudget::of_text(4);
        let mut s = Owned::new(&WS).with_clipboard(budget);
        let mut t = Term::new(s.storage(), &WS);
        let mut clips = Clips::new(&t);
        let b = b"\x1b]52;c;aGVsbG8=\x07";
        let _ = t.feed_slot(
            &mut <[u8]>::to_vec(b),
            BytePos::ZERO,
            baud_domain::HostTime::ZERO,
        );
        let line = clips.core_refusals(&t, budget).expect("one refusal");
        assert!(
            line.contains("5 bytes") && line.contains("4-byte") && line.contains("body_kb"),
            "{line}"
        );
        assert_eq!(clips.core_refusals(&t, budget), None, "said once");
    }
}
