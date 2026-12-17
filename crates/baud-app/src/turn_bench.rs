//! **The Linux driver's read turn, fed from a recording** (the test-only
//! `turn-bench` feature): `baud --turn-bench RECORDING CUTS` builds the
//! terminal as `linux::run` does, with no window and no pty, plays the
//! reads `CUTS` lists as the master ([`Played`]), runs on them the turn
//! `linux.rs` runs on a readable master -- the reads through
//! `pty::TurnReads`, then the turn's bytes sniffed once and fed as one, in
//! one `reads::paced` call -- prints what it counted, and exits.
//!
//! `CUTS` is one read a line: its length in bytes, what `read(2)` returned
//! on the master, or `-` for a read that found nothing (`EAGAIN`), which
//! ends the turn. The lengths must add up to the recording's.
//!
//! The turn is two out-of-line functions, [`sniff`] and [`turn`], whose
//! symbols (`baud::turn_bench::sniff`, `baud::turn_bench::turn`) a
//! callgrind `--toggle-collect` names; `turn` holds its sniff. Every
//! window-side action of the read's `after` is a counter here, and each is
//! cleared from the core as the driver clears it.
//!
//! The turn reads no clock: each turn runs at the bench's start plus
//! [`STEP`] for every turn before it, its sniff at that time too, so the
//! pace's decisions, and the instructions the turn runs, are the same on
//! every run.

use crate::probe::{GroupAsk, ReadLinked, Sampler, Watched, Writers};
use crate::pty::{Batch, READ_CHUNK, TurnBudget, TurnReads};
use crate::reads::Pace;
use baud_core::{Owned, Term};
use baud_domain::{ReadLen, Row, WinSize};
use std::ffi::OsString;
use std::time::{Duration, Instant};
use zerocopy::IntoBytes;

/// The flag that asks for the bench.
const FLAG: &str = "--turn-bench";

/// The time between two turns on the bench's clock.
const STEP: Duration = Duration::from_millis(1);

/// Where in its second the bench's clock starts.
const START: Duration = Duration::ZERO;

/// What a read is fed with, as the Linux driver tags it.
type Taken = (Writers, ReadLinked);

/// The grid the recordings were made at.
const GRID: WinSize = WinSize {
    ws_col: 200,
    ws_row: 50,
};

/// One line of the cuts file.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Cut {
    /// A read that returned this many bytes.
    Read(usize),
    /// A read that found nothing: the turn ends there.
    Again,
}

/// How many of something.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
struct Count(usize);

/// **The master as the cuts file plays it**, read through [`TurnReads`]
/// as the driver reads the pty's: each read returns the next cut, as much
/// of it as the read's room holds, and what the turn's budget cut off a
/// cut is the next read's, as `read(2)` leaves it waiting. A [`Cut::Again`]
/// reads nothing, and so does every read once the cuts are played. The
/// bytes are the recording's, put in the turn's buffer before the turn
/// ([`Played::place`]) as the kernel puts them there, so the turn copies
/// nothing the driver's does not.
struct Played<'c> {
    /// The cuts not yet read in full, the first maybe in part.
    cuts: &'c [Cut],
    /// What the reads have taken of the first cut.
    part: ReadLen,
    /// The recording's bytes not yet read.
    rest: &'c [u8],
    /// The reads that brought bytes.
    reads: Count,
}

impl<'c> Played<'c> {
    fn new(cuts: &'c [Cut], recording: &'c [u8]) -> Self {
        Played {
            cuts,
            part: ReadLen::ZERO,
            rest: recording,
            reads: Count::default(),
        }
    }

    /// **The next turn's bytes put where its reads land**: the recording up
    /// to the next [`Cut::Again`], or its end, at the front of `buf`, as much
    /// as `buf` holds. What a turn reads never passes them.
    fn place(&self, buf: &mut [u8]) -> ReadLen {
        let whole: usize = self
            .cuts
            .iter()
            .map_while(|c| match c {
                Cut::Read(n) => Some(*n),
                Cut::Again => None,
            })
            .sum();
        let n = (whole - self.part.index()).min(buf.len());
        buf[..n].copy_from_slice(&self.rest[..n]);
        ReadLen::from_index(n)
    }

    /// **One read into `room`**, its bytes already there ([`Played::place`]).
    fn read(&mut self, room: &mut [u8]) -> Batch {
        let Some((cut, after)) = self.cuts.split_first() else {
            return Batch::Bytes(ReadLen::ZERO);
        };
        match *cut {
            Cut::Again => {
                self.cuts = after;
                Batch::Bytes(ReadLen::ZERO)
            }
            Cut::Read(n) => {
                let left = ReadLen::from_index(n).less(self.part);
                let took = ReadLen::from_index(left.index().min(room.len()));
                self.rest = &self.rest[took.index()..];
                self.reads.0 += 1;
                self.part = match took == left {
                    true => {
                        self.cuts = after;
                        ReadLen::ZERO
                    }
                    false => self.part.plus(took),
                };
                Batch::Bytes(took)
            }
        }
    }
}

/// **The cuts file read**: a length from 1 to [`READ_CHUNK`] a line, or
/// `-`.
fn parse_cuts(text: &str) -> Result<Vec<Cut>, String> {
    text.lines()
        .enumerate()
        .map(|(i, line)| match line.trim() {
            "-" => Ok(Cut::Again),
            l => match l.parse() {
                Ok(n) if (1..=READ_CHUNK).contains(&n) => Ok(Cut::Read(n)),
                _ => Err(format!(
                    "line {}: {l:?} is neither a read of 1 to {READ_CHUNK} bytes nor -",
                    i + 1
                )),
            },
        })
        .collect()
}

/// **The sniff of one turn**, as the driver's readable-master turn does it:
/// the read asked about, and the writers taken with it. No master's group
/// is known here, as for a master with no foreground group.
#[inline(never)]
fn sniff(groups: &mut Sampler, bytes: &[u8], now: Instant) -> Taken {
    match groups.read(now, bytes) {
        GroupAsk::Yes(l) => (groups.writers(None, Watched::Nothing), l),
        GroupAsk::No => (groups.unasked(), ReadLinked::No),
    }
}

/// **One turn on a readable master**, as the driver's loop runs it: the
/// reads through [`TurnReads`] into `buf`, each after the last, then the
/// turn's bytes sniffed once and fed as one, in one `reads::paced` call as
/// the driver's `feed_turn` makes it, and nothing fed when the first read
/// finds nothing. The pace is kept across turns and `took` cleared each.
/// The read the lights are shown is the window's, left out with the rest
/// of the window's side.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn turn(
    term: &mut Term<'_>,
    pace: &mut Pace<Taken>,
    now: Instant,
    buf: &mut [u8],
    master: &mut Played<'_>,
    groups: &mut Sampler,
    side: &mut Side,
    took: &mut Vec<Taken>,
) {
    took.clear();
    let got = TurnReads::new(&mut *buf, |b: &mut [u8]| master.read(b))
        .fold(ReadLen::ZERO, |n, read| n.plus(ReadLen::of(read)));
    if got.is_zero() {
        return;
    }
    let bytes = &buf[..got.index()];
    let tag = sniff(groups, bytes, now);
    let Side {
        stubs,
        replied,
        hostlog,
    } = side;
    crate::reads::paced(
        term,
        pace,
        now,
        [(bytes, tag)],
        |b| replied.0 += b.len(),
        |t, _| stubs.after(t),
        hostlog,
        took,
    );
}

/// What a read's `after` reaches outside the core, each a counter here.
struct Stubs {
    clips: crate::clip::Clips,
    osc52: crate::config::Osc52,
    widths: crate::width::Widths,
    prints: crate::print::Prints,
    copies: Count,
    width_requests: Count,
    font_requests: Count,
    window_requests: Count,
    notices: Count,
    print_jobs: Count,
}

impl Stubs {
    /// The driver's `after`, each window-side action counted.
    fn after(&mut self, t: &mut Term<'_>) {
        if self.clips.poll(t, self.osc52).is_some() {
            self.copies.0 += 1;
        }
        if self.widths.poll(t, crate::width::Host::NoResize).is_some() {
            self.width_requests.0 += 1;
        }
        self.font_requests.0 += t.font_requests().len();
        t.clear_font_requests();
        self.window_requests.0 += t.window_requests().len();
        t.clear_window_requests();
        self.notices.0 += t.notices().count();
        self.print_jobs.0 += t.print_jobs().count();
        self.prints.take(t);
        t.clear_notices();
    }
}

/// What a turn's feed writes besides the core: the stubs, the reply bytes
/// and the host log.
struct Side {
    stubs: Stubs,
    replied: Count,
    hostlog: crate::hostlog::HostLog,
}

/// **The visible screen as one FNV-1a 64 hash**: each row's cells, each as
/// its content, its rendition resolved through its row's table and its
/// flags, then the cursor's row and column. The same function is in
/// `baud-bench/benches/ingest2.rs`, so the two can be compared.
struct ScreenHash(u64);

impl std::fmt::Display for ScreenHash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:016x}", self.0)
    }
}

fn screen_hash(t: &Term<'_>) -> ScreenHash {
    let mut h = ScreenHash(0xcbf2_9ce4_8422_2325);
    let mut eat = |bytes: &[u8]| {
        for b in bytes {
            h.0 ^= u64::from(*b);
            h.0 = h.0.wrapping_mul(0x0100_0000_01b3);
        }
    };
    let (_, rows) = t.geometry();
    let mut y = Some(Row::ZERO);
    while let Some(r) = y {
        let styles = t.row_styles(r);
        for cell in t.row(r).expect("a row within the geometry") {
            eat(cell.content.as_bytes());
            eat(t.style_in(styles, *cell).as_bytes());
            eat(cell.flags.as_bytes());
        }
        y = r.next(rows);
    }
    let (row, col) = t.cursor();
    eat(&u64::try_from(row.index()).unwrap_or(u64::MAX).to_le_bytes());
    eat(&u64::try_from(col.index()).unwrap_or(u64::MAX).to_le_bytes());
    h
}

/// **`main`'s door**: with `--turn-bench` first, the bench runs and the
/// process exits, 2 on a bad argument or file; otherwise this returns.
pub(crate) fn if_asked() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if args.first().is_none_or(|a| a != FLAG) {
        return;
    }
    match run(&args[1..]) {
        Ok(()) => std::process::exit(0),
        Err(why) => {
            eprintln!("baud: {FLAG}: {why}");
            std::process::exit(2)
        }
    }
}

/// **The bench's clock at its start, on a whole second of the monotonic
/// clock**: `Instant` arithmetic carries or borrows a second by its
/// sub-second part, and the turn adds to and subtracts from `now`, so a
/// start that varied from run to run would vary the instructions the turn
/// runs. A start the bench cannot place on a whole second is an error.
fn start() -> Result<Instant, String> {
    let now = Instant::now();
    let to_second = sub_second(now).and_then(|s| Duration::from_secs(1).checked_sub(s));
    let start = to_second.map(|d| now + d + START);
    match start {
        Some(s) if sub_second(s) == Some(START) => Ok(s),
        _ => Err(format!("cannot place the clock on a whole second: {now:?}")),
    }
}

/// An `Instant`'s part below a second, read from its `Debug` form.
fn sub_second(t: Instant) -> Option<Duration> {
    let text = format!("{t:?}");
    let after = &text[text.find("tv_nsec")?..];
    let digits: String = after
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok().map(Duration::from_nanos)
}

/// **The counter gate's layout arm**, `BAUD_BENCH_PLANT`: one live
/// allocation of that many bytes, made before anything the turn allocates,
/// so the heap places the turn's buffers elsewhere while the code and the
/// stack stay as they are. It is five digits, so the environment is one
/// length on every plant, and `00000` allocates nothing. The line it prints
/// is what the gate reads back, so a plant it never set cannot pass as
/// `00000`.
fn heap_plant() -> Result<Vec<u8>, String> {
    let Ok(v) = std::env::var("BAUD_BENCH_PLANT") else {
        eprintln!("heap plant: unset");
        return Ok(Vec::new());
    };
    match v.parse() {
        Ok(n) if v.len() == 5 && v.bytes().all(|b| b.is_ascii_digit()) => {
            eprintln!("heap plant: {v} B");
            Ok(vec![0u8; n])
        }
        _ => Err(format!(
            "BAUD_BENCH_PLANT={v:?} is not five digits, as 00200"
        )),
    }
}

fn run(args: &[OsString]) -> Result<(), String> {
    let [recording, cuts] = args else {
        return Err("takes RECORDING CUTS".into());
    };
    let plant = heap_plant()?;
    std::hint::black_box(&plant);
    let data = std::fs::read(recording).map_err(|e| format!("{}: {e}", recording.display()))?;
    let text = std::fs::read_to_string(cuts).map_err(|e| format!("{}: {e}", cuts.display()))?;
    let cuts = parse_cuts(&text)?;
    let sum: usize = cuts
        .iter()
        .map(|c| match c {
            Cut::Read(n) => *n,
            Cut::Again => 0,
        })
        .sum();
    if sum != data.len() {
        return Err(format!(
            "the cuts add up to {sum} bytes and the recording holds {}",
            data.len()
        ));
    }
    // The terminal as `linux::run` builds it, with the default config's
    // budgets; only what needs a window, a bus or a display is left out.
    let cfg = crate::config::Config::defaults();
    let owned: &'static mut Owned = Box::leak(Box::new(
        Owned::with_geometry(&crate::host::MAX_GRID, &crate::host::host_geometry())
            .with_images(cfg.images)
            .with_clipboard(cfg.clipboard.budget)
            .with_printer(crate::print::budget(cfg.printing))
            .with_notices(crate::notify::BUDGET),
    ));
    let mut term = Term::new(owned.storage(), &GRID);
    term.set_kitty_files(Box::leak(Box::new(crate::kitty_files::LocalFiles::new())));
    term.set_regis_font(crate::regis_font::glyph);
    term.set_regis_hold(baud_core::RegisHold::On);
    crate::reads::hold_replies(&mut term);
    if let Some(release) = crate::pages::release() {
        term.set_page_release(release);
    }

    let mut groups = Sampler::for_shell(None);
    let mut pace: Pace<Taken> = Pace::new();
    let mut took = Vec::new();
    let mut side = Side {
        stubs: Stubs {
            clips: crate::clip::Clips::for_wayland(&term),
            osc52: cfg.clipboard.osc52,
            widths: crate::width::Widths::new(&term),
            prints: crate::print::Prints::new(),
            copies: Count::default(),
            width_requests: Count::default(),
            font_requests: Count::default(),
            window_requests: Count::default(),
            notices: Count::default(),
            print_jobs: Count::default(),
        },
        replied: Count::default(),
        // One directory on every run: the start directory is the working
        // directory here, and a path whose length follows the run's would
        // move every allocation after it.
        hostlog: crate::hostlog::HostLog::new(std::path::PathBuf::from("/")),
    };
    // The buffer a turn's reads land in, a budget long and kept across
    // turns as the driver keeps it, and placed on a boundary of
    // `READ_CHUNK`, so how the turn's reads run does not follow where the
    // heap put it.
    let mut held_buf = vec![0u8; TurnBudget::BYTES + READ_CHUNK];
    let at = held_buf.as_ptr().align_offset(READ_CHUNK);
    let buf = &mut held_buf[at..at + TurnBudget::BYTES];
    let mut master = Played::new(&cuts, &data);
    let mut turns = Count::default();
    let mut held = Count::default();
    let mut now = start()?;
    while !master.cuts.is_empty() {
        let placed = master.place(buf);
        let unread = ReadLen::of(master.rest);
        turn(
            &mut term,
            &mut pace,
            now,
            buf,
            &mut master,
            &mut groups,
            &mut side,
            &mut took,
        );
        let read = unread.less(ReadLen::of(master.rest));
        if read.index() > placed.index() {
            return Err(format!(
                "turn {}: read {} bytes past the {} placed",
                turns.0 + 1,
                read.index(),
                placed.index()
            ));
        }
        // A wake that read nothing fed nothing, and took no time.
        if read.is_zero() {
            continue;
        }
        turns.0 += 1;
        if pace.holds() {
            held.0 += 1;
        }
        now += STEP;
    }

    let s = &side.stubs;
    println!("bytes: {}", data.len());
    println!("reads: {}", master.reads.0);
    println!("turns: {}", turns.0);
    println!("osc 52 copies: {}", s.copies.0);
    println!("width requests: {}", s.width_requests.0);
    println!("font requests: {}", s.font_requests.0);
    println!("window requests: {}", s.window_requests.0);
    println!("notices: {}", s.notices.0);
    println!("print jobs: {}", s.print_jobs.0);
    println!("reply bytes: {}", side.replied.0);
    println!("pace held: {}", held.0);
    println!("screen hash: {}", screen_hash(&term));
    std::hint::black_box(&plant);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **The reads of each turn**, as [`turn`] takes them from `cuts` over a
    /// recording as long as they add up to: each turn's read lengths, after
    /// checking that every read holds the recording's next bytes, that a
    /// turn reads no further than [`Played::place`] put them, and that the
    /// turns read the whole recording.
    fn turns(cuts: &[Cut]) -> Vec<Vec<usize>> {
        let whole: usize = cuts
            .iter()
            .map(|c| match c {
                Cut::Read(n) => *n,
                Cut::Again => 0,
            })
            .sum();
        let recording: Vec<u8> = (0..whole)
            .map(|i| u8::try_from(i % 251).expect("below 251"))
            .collect();
        let mut buf = vec![0u8; TurnBudget::BYTES];
        let mut master = Played::new(cuts, &recording);
        let mut at = 0;
        let mut out = Vec::new();
        while !master.cuts.is_empty() {
            let placed = master.place(&mut buf);
            let mut lens = Vec::new();
            for read in TurnReads::new(&mut buf, |b: &mut [u8]| master.read(b)) {
                assert_eq!(read, &recording[at..at + read.len()], "read {}", lens.len());
                at += read.len();
                lens.push(read.len());
            }
            assert!(lens.iter().sum::<usize>() <= placed.index(), "{lens:?}");
            out.push(lens);
        }
        assert_eq!(at, recording.len(), "every byte read");
        out
    }

    /// **Sixteen full reads spend a turn**, and the seventeenth is the next
    /// turn's.
    #[test]
    fn full_reads_spend_a_turn_at_sixteen() {
        assert_eq!(
            turns(&[Cut::Read(READ_CHUNK); 17]),
            [vec![READ_CHUNK; 16], vec![READ_CHUNK]]
        );
    }

    /// **Short reads fill a turn to its budget, as the driver's do**: the
    /// 66th of 1,000-byte reads is offered the 536 bytes left of 65,536, and
    /// the 464 it leaves are the next turn's first read.
    #[test]
    fn short_reads_fill_the_turn_to_its_budget() {
        let mut first = vec![1000; 65];
        first.push(536);
        assert_eq!(
            turns(&[Cut::Read(1000); 70]),
            [first, vec![464, 1000, 1000, 1000, 1000]]
        );
    }

    /// **`-` ends a turn**, and a turn whose first read finds nothing reads
    /// nothing.
    #[test]
    fn again_ends_a_turn_and_a_wake_with_nothing_reads_nothing() {
        let cuts = [
            Cut::Again,
            Cut::Read(10),
            Cut::Read(20),
            Cut::Again,
            Cut::Again,
            Cut::Read(5),
        ];
        assert_eq!(turns(&cuts), [vec![], vec![10, 20], vec![], vec![5]]);
    }

    /// **A spent turn ends before the `-` after it is read**: the `-` is the
    /// next turn's, which finds nothing.
    #[test]
    fn a_spent_turn_leaves_the_again_after_it_to_the_next() {
        let mut cuts = vec![Cut::Read(READ_CHUNK); 16];
        cuts.push(Cut::Again);
        cuts.push(Cut::Read(7));
        assert_eq!(turns(&cuts), [vec![READ_CHUNK; 16], vec![], vec![7]]);
    }

    /// No cuts, no turns.
    #[test]
    fn no_cuts_no_turns() {
        assert_eq!(turns(&[]), Vec::<Vec<usize>>::new());
    }

    /// **The cuts file**: lengths, `-`, and a refusal naming the line for
    /// a length out of range or anything else.
    #[test]
    fn the_cuts_file_takes_lengths_and_dashes() {
        assert_eq!(
            parse_cuts("1024\n-\n4096\n"),
            Ok(vec![Cut::Read(1024), Cut::Again, Cut::Read(READ_CHUNK)])
        );
        assert!(parse_cuts("0\n").is_err_and(|e| e.starts_with("line 1:")));
        let past = format!("1\n{}\n", READ_CHUNK + 1);
        assert!(parse_cuts(&past).is_err_and(|e| e.starts_with("line 2:")));
        assert!(parse_cuts("x\n").is_err());
    }
}
