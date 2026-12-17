//! The driving loop, once, for the conformance suites.
//!
//! **Not a compatibility shim.** `baud-core2`'s suites each repeated five
//! lines of `read_slot`/`base`/`write`/`feed`/`commit_read`, and the
//! temptation when moving them was to re-spell that API on top of
//! `write_at`/`feed` so the files could come across untouched. That would have
//! hidden the one difference that matters: `viewport()` strode by `MAX_COLS`
//! in core2 and the pitch here is `Term::stride`, chosen from the cache line
//! and the provisioned width, not a number -- so `screen(t)[..8]` and
//! `t.row(Row::from_index(1))` did not mean the same thing in the two crates.
//! Fifty-two `viewport()` call sites would have passed vacuously.
//!
//! **`screen` is the test's owned copy of the viewport, and the core makes
//! none.** `Term::viewport` is a view -- the ring's own cells, indexed at the
//! pitch through the rotation -- and a test that wants to compare two
//! screens whole takes this copy, where an allocation is free.
//!
//! So this is `baud-core`'s own loop factored once, and the ported tests were
//! read rather than rewritten by pattern.

#![allow(dead_code)]

use baud_core::*;

/// The geometry `baud-core2` started at, so a ported test measures the grid it
/// was written against. `baud-core2::Term::new` hard-coded it; here it is the
/// `WinSize` a caller passes, and the suites passed nothing.
pub const CORPUS: WinSize = WinSize {
    ws_row: 50,
    ws_col: 200,
};

/// Run `f` against a fresh terminal at `ws`.
///
/// A closure rather than a returned `Term`, because `Term<'b>` borrows its
/// storage: the `Owned` has to outlive it, and only the caller's frame can own
/// that. The borrow checker is stating the design -- storage is
/// caller-provided -- rather than getting in the way.
pub fn with_term<R>(ws: &WinSize, f: impl FnOnce(&mut Term<'_>) -> R) -> R {
    let mut owned = Owned::new(ws);
    let mut t = Term::new(owned.storage(), ws);
    f(&mut t)
}

/// **`f` on a terminal of `ws` in one table, then on one in bands of four
/// rows**, each fed `bytes` first: the two answers, named, to compare. The
/// banded mode resolves a row's ids through its own band's table, so a
/// reader of a row off the cursor's band reads what the one table does.
pub fn one_and_banded<R>(
    ws: &WinSize,
    bytes: &[u8],
    f: impl Fn(&mut Term<'_>) -> R,
) -> [(&'static str, R); 2] {
    let banded = Provision::banded_in(ws, BandRows::of(Rows::of_index(4)), BandSlots(1_024))
        .expect("admitted banded");
    [("one table", Provision::from(ws)), ("banded", banded)].map(|(name, p)| {
        let mut owned = Owned::new(p).with_printer(PrintBudget::of_bytes(4096));
        let mut t = Term::new(owned.storage(), ws);
        t.set_printer(PrinterPort::Ready);
        feed(&mut t, bytes);
        (name, f(&mut t))
    })
}

/// [`with_term`] on a storage lent no generations (`Owned::without_frozen`):
/// a full table whose cells name every slot refuses the next rendition
/// rather than freezing what lies off the screen.
pub fn with_term_unfrozen<R>(ws: &WinSize, f: impl FnOnce(&mut Term<'_>) -> R) -> R {
    let mut owned = Owned::new(ws).without_frozen();
    let mut t = Term::new(owned.storage(), ws);
    f(&mut t)
}

/// Room to grow to `rows`, for a test that resizes upward.
///
/// **`Owned::new` provisions exactly the geometry it is given**, and
/// `Term::resize` returns `Truncated` rather than growing past it -- the grid
/// is caller-provided, so the library cannot allocate on the caller's behalf.
/// `baud-core2` could always grow to `MAX_ROWS` because its `Storage` was a
/// fixed `[PackedCell; GRID]`; here the caller says how much. A test that
/// grows says so here.
pub fn with_room<R>(rows: u16, f: impl FnOnce(&mut Term<'_>) -> R) -> R {
    let big = WinSize {
        ws_row: rows,
        ws_col: CORPUS.ws_col,
    };
    let mut owned = Owned::new(&big);
    let mut t = Term::new(owned.storage(), &CORPUS);
    f(&mut t)
}

/// The same, at the corpus geometry.
pub fn with_corpus<R>(f: impl FnOnce(&mut Term<'_>) -> R) -> R {
    with_term(&CORPUS, f)
}

/// Feed every byte, in `READ_CHUNK` reads.
///
/// The chunking is not decoration: a control sequence split across two reads
/// is the case this repo's chunk-invariance properties exist for, and a helper
/// that fed the whole slice at once would take the suites off that path.
pub fn feed(t: &mut Term<'_>, bytes: &[u8]) {
    let mut i = 0;
    while i < bytes.len() {
        let n = READ_CHUNK.min(bytes.len() - i);
        let _ = t.feed_slot(
            &mut <[u8]>::to_vec(&bytes[i..i + n]),
            BytePos::ZERO,
            baud_domain::HostTime::ZERO,
        );
        i += n;
    }
}

/// A 7-bit DCS program, `ESC P ... ESC \ ...`, under ISO 8859-1 in each of
/// the four spellings its introducer and terminator have there: `ESC P` or
/// `90`, and `ESC \` or `9C`. The program holds one `ESC \`.
pub fn latin1_framings(seven: &[u8]) -> [(&'static str, Vec<u8>); 4] {
    let body = seven.strip_prefix(b"\x1bP").expect("a 7-bit DCS");
    let st = body.windows(2).position(|w| w == b"\x1b\\").expect("an ST");
    let (inner, tail) = (&body[..st], &body[st + 2..]);
    let frame = |intro: &[u8], end: &[u8]| [b"\x1b%@".as_slice(), intro, inner, end, tail].concat();
    [
        ("ESC P and ESC \\", frame(b"\x1bP", b"\x1b\\")),
        ("90 and 9C", frame(b"\x90", b"\x9c")),
        ("ESC P and 9C", frame(b"\x1bP", b"\x9c")),
        ("90 and ESC \\", frame(b"\x90", b"\x1b\\")),
    ]
}

/// Boot at `ws`, feed `bytes`, and hand the terminal to `f`.
pub fn render<R>(ws: &WinSize, bytes: &[u8], f: impl FnOnce(&mut Term<'_>) -> R) -> R {
    with_term(ws, |t| {
        feed(t, bytes);
        f(t)
    })
}

/// Shrink to `ws` and assert the resize was not truncated.
///
/// **Asserted, not discarded**, which is the rule the suites already carry:
/// `Resized::Truncated` means the geometry exceeded a bound, and swallowing it
/// is the silent-clamp bug the return value exists to catch. Here there are
/// two bounds rather than one -- `MAX_COLS`/`MAX_ROWS` and the row capacity the
/// caller provisioned -- so a helper that resized *up* from the corpus
/// geometry would trip on the second and be right to.
pub fn shrink(t: &mut Term<'_>, ws: &WinSize) {
    assert_eq!(
        t.resize(ws),
        Resized::Ok,
        "{}x{} is a shrink from the corpus geometry",
        ws.ws_row,
        ws.ws_col
    );
}

/// Assert a suite's `#[ignore]` list is exactly `want`.
///
/// **An `#[ignore]` nobody counts is a test nobody runs**, which is the
/// probe-that-cannot-fire this repo records eight times. Every ported suite
/// that still has gaps calls this, so the list is a pinned number in the same
/// sense a pinned gap is: a new ignore fails it, and **closing a
/// gap fails it too**, which is the direction that matters -- the pin has to
/// move when the gap does.
pub fn ignores_are(dir: &str, files: &[&str], want: &[&str]) {
    let mut found = Vec::new();
    for f in files {
        let p = format!("{}/tests/{dir}/{f}", env!("CARGO_MANIFEST_DIR"));
        let src = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{p}: {e}"));
        let lines: Vec<&str> = src.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            if !line.trim_start().starts_with("#[ignore") {
                continue;
            }
            let name = lines[i..]
                .iter()
                .find_map(|l| l.trim_start().strip_prefix("fn "))
                .map(|n| n.split('(').next().unwrap_or(n).to_string())
                .unwrap_or_else(|| "<no fn follows the attribute>".into());
            found.push(name);
        }
    }
    found.sort();
    let mut want: Vec<String> = want.iter().map(|s| s.to_string()).collect();
    want.sort();
    assert_eq!(
        found, want,
        "{dir}: the ignore list moved -- a gap was added or closed, and this \
         pin has to move with it"
    );
}

/// The viewport copied out, `rows * stride` cells in screen order, so a test
/// can hold two screens and compare them. The core itself never makes this
/// copy: `Term::viewport` reads in place.
pub fn screen(t: &Term<'_>) -> Vec<PackedCell> {
    t.viewport().iter().collect()
}

/// A `CSI` form as the specification writes it: optional marker, parameters,
/// optional intermediate, final byte.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct Form {
    marker: Option<u8>,
    inter: Option<u8>,
    final_byte: u8,
}

impl Form {
    /// The form with this marker, intermediate and final byte.
    pub fn of(marker: Option<u8>, inter: Option<u8>, final_byte: u8) -> Self {
        Self {
            marker,
            inter,
            final_byte,
        }
    }

    /// The bytes an application would send. `1` stands in for any parameter --
    /// a real value, and the default for every counted operation.
    pub fn wire(self) -> Vec<u8> {
        let mut v = vec![0x1b, b'['];
        if let Some(m) = self.marker {
            v.push(m);
        }
        v.push(b'1');
        if let Some(i) = self.inter {
            v.push(i);
        }
        v.push(self.final_byte);
        v
    }
}

/// Parse one `CSI ...` line into a [`Form`].
///
/// Tokens are a marker (`?`, `>`, `<`, `=`), parameter placeholders (`Ps`,
/// `Pm`, `Pl`, `Pc`, `Pt`) and separators, an intermediate (`SP` or a byte in
/// `20..2F`), then the final. Anything else -- a `Pt` string form, a multi-byte
/// tail -- returns `None` rather than being guessed at.
pub fn parse_form(seq: &str) -> Option<Form> {
    let rest = seq.strip_prefix("CSI")?;
    let toks: Vec<&str> = rest.split_whitespace().collect();
    let (last, head) = toks.split_last()?;
    let fb = last.as_bytes();
    if fb.len() != 1 || !(0x40..=0x7e).contains(&fb[0]) {
        return None;
    }
    let (mut marker, mut inter) = (None, None);
    for (n, t) in head.iter().enumerate() {
        let b = t.as_bytes();
        if *t == "SP" {
            inter = Some(0x20);
            continue;
        }
        if t.starts_with('P') || *t == ";" || t.chars().all(|c| c.is_ascii_digit() || c == ';') {
            continue;
        }
        if b.len() != 1 {
            return None; // something this parser does not model
        }
        if n == 0 && matches!(b[0], b'?' | b'>' | b'<' | b'=') {
            marker = Some(b[0]);
        } else if (0x20..=0x2f).contains(&b[0]) {
            inter = Some(b[0]);
        } else {
            return None;
        }
    }
    Some(Form {
        marker,
        inter,
        final_byte: fb[0],
    })
}
