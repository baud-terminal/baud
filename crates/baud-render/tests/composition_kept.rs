//! **A composition set after one ended reuses its buffers**: the renderer
//! keeps one composition for its life, so ending a composition keeps its
//! `text` and `hints`, and the next one no longer than it is copied into
//! them with no allocation; a composition set again unchanged returns
//! before any copy.

mod support;

use baud_core::{Owned, Term};
use baud_domain::{BytePos, Codepoint, Col, Cols, Row, Rows, WinSize};
use baud_font::Face;
use baud_render::{
    Blend, Caret, Composition, Damage, Hints, Instance, Measure, PxSize, Renderer, Stack, Tally,
    Target, Tex, Theme,
};
use support::{font, renderer};

#[global_allocator]
static HEAP: heap::Counting = heap::Counting;

/// **Every allocation, counted on the thread that made it and in the
/// process.** The system's allocator does the work; this counts each
/// `alloc`, and `alloc_zeroed` and `realloc`, which reach it through the
/// trait's own defaults. An atomic and `const` thread-locals with nothing
/// to drop, so counting allocates nothing.
mod heap {
    use baud_render::Tally;
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;
    use std::sync::atomic::{AtomicU64, Ordering};

    pub struct Counting;

    /// The allocations every thread of the process made.
    static PROCESS: AtomicU64 = AtomicU64::new(0);

    std::thread_local! {
        static THIS_THREAD: Cell<u64> = const { Cell::new(0) };
        /// [`PROCESS`] when this thread's span started.
        static SPAN_FROM: Cell<u64> = const { Cell::new(0) };
    }

    // SAFETY: every call is forwarded to the system allocator with the
    // layout and pointer it was given; the counts are an atomic add and a
    // plain store.
    #[allow(unsafe_code)]
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            PROCESS.fetch_add(1, Ordering::Relaxed);
            let _ = THIS_THREAD.try_with(|c| c.set(c.get().wrapping_add(1)));
            // SAFETY: the caller's contract, passed on.
            unsafe { System.alloc(layout) }
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            // SAFETY: the caller's contract, passed on.
            unsafe { System.dealloc(ptr, layout) }
        }
    }

    fn tally(n: u64) -> Tally {
        Tally::of(usize::try_from(n).unwrap_or(usize::MAX))
    }

    /// A span counted from here: this thread's count and the process's
    /// started again.
    pub fn start() {
        THIS_THREAD.with(|c| c.set(0));
        SPAN_FROM.with(|c| c.set(PROCESS.load(Ordering::Relaxed)));
    }

    /// The allocations this thread made since [`start`], and the process.
    pub fn counts() -> (Tally, Tally) {
        let this = THIS_THREAD.with(Cell::get);
        let all = PROCESS
            .load(Ordering::Relaxed)
            .wrapping_sub(SPAN_FROM.with(Cell::get));
        (tally(this), tally(all))
    }

    /// **The allocations this thread made since [`start`]**, once the
    /// guard holds: the process made none but those. A frame whose work
    /// another thread did fails here rather than count it as none.
    pub fn take() -> Tally {
        let (this, all) = counts();
        assert_eq!(
            all, this,
            "the guard: a counted span's allocations, the process's and this thread's"
        );
        this
    }
}

/// The variable that tells this binary, run again, which test to run.
const ALONE: &str = "BAUD_COMPOSITION_KEPT_ALONE";

/// **`body` as the only work of a process**: this test binary run again
/// for the test `name` alone, on one thread (`--exact`,
/// `--test-threads=1`), and `body` run there after [`guard_control`], so
/// the process counts no other test's allocations in a frame
/// ([`heap::take`]). The run's output is printed here, and it must pass,
/// and pass one test: a `name` that names none fails rather than pass
/// with nothing run.
fn isolated(name: &str, body: impl FnOnce()) {
    if std::env::var_os(ALONE).is_some_and(|v| v.to_str() == Some(name)) {
        guard_control();
        body();
        return;
    }
    let exe = std::env::current_exe().expect("this test's binary");
    let out = std::process::Command::new(exe)
        .args([name, "--exact", "--test-threads=1", "--nocapture"])
        .env(ALONE, name)
        .output()
        .expect("this test's binary runs again");
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    print!("{stdout}");
    eprint!("{stderr}");
    assert!(
        out.status.success() && stdout.contains("test result: ok. 1 passed;"),
        "{name}, run alone: {}",
        out.status
    );
}

/// **The control that the guard sees work done on another thread**: a
/// thread spawned in a counted span allocates there, and the process's
/// count is more than this thread's.
fn guard_control() {
    heap::start();
    let made = std::thread::scope(|s| {
        s.spawn(|| std::hint::black_box(Vec::<u8>::with_capacity(64)).capacity())
            .join()
            .expect("the control's thread")
    });
    let (this, all) = heap::counts();
    assert!(
        made >= 64 && all.value() > this.value(),
        "the control: the guard sees another thread's allocation: process {} this thread {}",
        all.value(),
        this.value()
    );
}

/// A composition over `s` at the screen's first cell, every codepoint
/// hinted as the input method's whole text.
fn composition(s: &str) -> Composition {
    let text: Vec<Codepoint> = s
        .chars()
        .map(|c| Codepoint::new(u32::from(c)).unwrap())
        .collect();
    Composition {
        row: Row::ZERO,
        col: Col::ZERO,
        hints: text.iter().map(|_| Hints::WHOLE).collect(),
        text,
        measure: Measure::default(),
        caret: Caret::End,
    }
}

/// **Type, end, type again**: the first composition allocates its
/// buffers (the control), and the second, as long as the first, set
/// after none, allocates nothing, and nor does setting it again.
#[test]
fn a_second_composition_reuses_the_first_ones_buffers() {
    isolated("a_second_composition_reuses_the_first_ones_buffers", || {
        let data = font("JetBrainsMono-Regular.ttf");
        let faces = [Face::parse(&data).unwrap()];
        let mut r = renderer(&faces);
        let (a, b) = (composition("kana"), composition("kanb"));
        heap::start();
        r.set_composition(Some(&a));
        let first = heap::take();
        assert!(
            first.value() > 0,
            "the control: the first composition is seen to allocate"
        );
        r.set_composition(None);
        heap::start();
        r.set_composition(Some(&b));
        assert_eq!(
            heap::take(),
            Tally::ZERO,
            "a composition set after one ended, as long as it, allocates nothing"
        );
        heap::start();
        r.set_composition(Some(&b));
        assert_eq!(
            heap::take(),
            Tally::ZERO,
            "the same composition set again allocates nothing"
        );
    });
}

/// **A composition copied into a kept one of the same length allocates
/// nothing**: `clone_from` reuses the kept `text` and `hints`, so a changed
/// composition costs its setter no allocation.
#[test]
fn clone_from_keeps_the_text_buffer() {
    isolated("clone_from_keeps_the_text_buffer", || {
        let mut kept = composition("kana");
        let mut next = composition("kanb");
        next.hints.iter_mut().for_each(|h| *h = Hints::SELECTION);
        heap::start();
        kept.clone_from(&next);
        let copied = heap::take();
        assert_eq!(kept, next, "the control: clone_from copies the composition");
        assert_eq!(
            copied,
            Tally::ZERO,
            "clone_from of an equal-length composition keeps its text and hints buffers"
        );
    });
}

/// The window the composing frames are drawn in.
const WS: WinSize = WinSize {
    ws_col: 40,
    ws_row: 10,
};

/// The composition's cell: row 3, column 2.
const AT: (usize, usize) = (3, 2);

/// The frames typed before the counted one, which build what it keeps.
const WARM: usize = 5;

/// A renderer for [`WS`], on one thread, so a frame's work is this
/// thread's to count.
fn made<'f, 'a>(faces: &'f [Face<'a>]) -> Renderer<'f, 'a> {
    let mut r = Renderer::new(
        Stack::new(faces).unwrap(),
        PxSize::of(14.0).unwrap(),
        Theme::dark(),
        Blend::Native,
        Cols::of_index(usize::from(WS.ws_col)),
        Rows::of_index(usize::from(WS.ws_row)),
    )
    .unwrap();
    r.set_threads(core::num::NonZeroUsize::MIN);
    r
}

/// `bytes` fed to the terminal, as one read.
fn feed(t: &mut Term<'_>, bytes: &[u8]) {
    let _ = t.feed_slot(
        &mut <[u8]>::to_vec(bytes),
        BytePos::ZERO,
        baud_domain::HostTime::ZERO,
    );
}

/// **One CPU frame of the live view onto `px`**, the writes sealed first
/// as a driver seals them.
fn frame(r: &mut Renderer<'_, '_>, t: &mut Term<'_>, px: &mut Vec<u32>) {
    r.fit(t);
    let (w, h) = r.pixel_size();
    let n = usize::try_from(w.value() * h.value()).unwrap();
    if px.len() != n {
        *px = vec![0; n];
    }
    let mut target = Target::new(&mut px[..], w, w, h).unwrap();
    let seal = t.seal_writes();
    r.render_at(t, seal, Rows::ZERO, &mut target, Damage::Incremental);
}

/// [`composition`] at [`AT`].
fn composing(s: &str) -> Composition {
    Composition {
        row: Row::from_index(AT.0),
        col: Col::at_index(AT.1),
        ..composition(s)
    }
}

/// The screen the composing frames draw: a line of text on the
/// composition's row, and the cursor there past it, where a program's
/// echo writes.
fn typed_screen() -> Vec<u8> {
    format!("\x1b[{};1Hx =\x1b[{};13H", AT.0 + 1, AT.0 + 1).into_bytes()
}

/// **A frame under a composition allocates nothing**: after [`WARM`]
/// frames typing `ab` on the row under "kana", typing `a` there costs its
/// frame no allocation; and after a text longer than any before, a
/// shorter changed text and an equal-length one, each set and drawn,
/// cost none either. The control after: the same typing with no
/// composition costs no allocation.
#[test]
fn a_composing_frame_allocates_nothing() {
    isolated("a_composing_frame_allocates_nothing", || {
        let data = font("JetBrainsMono-Regular.ttf");
        let faces = [Face::parse(&data).unwrap()];
        let mut r = made(&faces);
        let mut owned = Owned::new(&WS);
        let mut t = Term::new(owned.storage(), &WS);
        let mut px = Vec::new();
        feed(&mut t, &typed_screen());
        r.set_composition(Some(&composing("kana")));
        heap::start();
        frame(&mut r, &mut t, &mut px);
        assert!(
            heap::take().value() > 0,
            "the control: the first composing frame is seen to allocate"
        );
        for k in 0..WARM {
            feed(&mut t, &b"ab"[k % 2..k % 2 + 1]);
            frame(&mut r, &mut t, &mut px);
        }
        feed(&mut t, b"a");
        heap::start();
        frame(&mut r, &mut t, &mut px);
        assert_eq!(
            heap::take(),
            Tally::ZERO,
            "a frame typing a character under a composition allocates nothing"
        );
        // Longer than the reserve, the visible columns. The texts after it
        // draw glyphs the frames before drew, so none is rasterised.
        let long = "kana".repeat(usize::from(WS.ws_col) / 2);
        r.set_composition(Some(&composing(&long)));
        frame(&mut r, &mut t, &mut px);
        for (s, what) in [
            ("anak", "a shorter changed text"),
            ("naka", "an equal-length changed text"),
        ] {
            let next = composing(s);
            heap::start();
            r.set_composition(Some(&next));
            frame(&mut r, &mut t, &mut px);
            assert_eq!(
                heap::take(),
                Tally::ZERO,
                "{what}, set and drawn after a longer one, allocates nothing"
            );
        }
        // The control, after: the same frames with no composition allocate
        // nothing, so the frames above count only the composition's work.
        let mut plain = made(&faces);
        let mut owned_plain = Owned::new(&WS);
        let mut tp = Term::new(owned_plain.storage(), &WS);
        feed(&mut tp, &typed_screen());
        for k in 0..WARM {
            feed(&mut tp, &b"ab"[k % 2..k % 2 + 1]);
            frame(&mut plain, &mut tp, &mut px);
        }
        feed(&mut tp, b"a");
        heap::start();
        frame(&mut plain, &mut tp, &mut px);
        assert_eq!(
            heap::take(),
            Tally::ZERO,
            "the control: a frame typing a character with no composition allocates nothing"
        );
    });
}

/// What a frame drew: its pixels and its records.
type Look = (Vec<u32>, Vec<Instance>);

/// **A screen and a renderer kept across its frames**, with every byte
/// the screen was fed, so a fresh renderer can draw the same screen.
struct Kept<'f, 'a> {
    r: Renderer<'f, 'a>,
    fed: Vec<u8>,
    px: Vec<u32>,
}

impl<'f, 'a> Kept<'f, 'a> {
    fn new(faces: &'f [Face<'a>], screen: &[u8]) -> Kept<'f, 'a> {
        let mut k = Kept {
            r: made(faces),
            fed: Vec::new(),
            px: Vec::new(),
        };
        k.type_in(screen);
        k
    }

    fn type_in(&mut self, bytes: &[u8]) {
        self.fed.extend_from_slice(bytes);
    }

    /// One frame of the kept renderer, and what it drew.
    fn draw(&mut self) -> Look {
        let mut owned = Owned::new(&WS);
        let mut t = Term::new(owned.storage(), &WS);
        feed(&mut t, &self.fed);
        frame(&mut self.r, &mut t, &mut self.px);
        (self.px.clone(), placed(self.r.instances()))
    }
}

/// **Records as they are placed**: each one's place in the atlas left out,
/// which a renderer that rasterised other glyphs first packed elsewhere;
/// the pixels compare what those places hold.
fn placed<'i>(records: impl Iterator<Item = &'i Instance>) -> Vec<Instance> {
    records
        .map(|i| Instance {
            u: Tex(0),
            v: Tex(0),
            ..*i
        })
        .collect()
}

/// **What a fresh renderer draws** of the screen `fed` built, under `c`.
fn fresh(faces: &[Face<'_>], fed: &[u8], c: Option<&Composition>) -> Look {
    let mut r = made(faces);
    let mut owned = Owned::new(&WS);
    let mut t = Term::new(owned.storage(), &WS);
    feed(&mut t, fed);
    r.set_composition(c);
    let mut px = Vec::new();
    frame(&mut r, &mut t, &mut px);
    (px, placed(r.instances()))
}

/// `look` and a fresh renderer's look of the same screen are the same,
/// pixel for pixel and record for record.
fn same_as_fresh(faces: &[Face<'_>], k: &Kept<'_, '_>, look: &Look, c: &Composition, what: &str) {
    let other = fresh(faces, &k.fed, Some(c));
    assert!(
        look.0 == other.0,
        "{what}: the kept renderer's pixels are a fresh one's"
    );
    assert_eq!(
        look.1, other.1,
        "{what}: the kept renderer's records are a fresh one's"
    );
}

/// [`composing`] of `s`, with `hints` and `caret`.
fn hinted(s: &str, hints: &[Hints], caret: Caret) -> Composition {
    Composition {
        hints: hints.to_vec(),
        caret,
        ..composing(s)
    }
}

/// A row in another order: a Hebrew word on the composition's row, the
/// bidirectional mode set.
fn reordered_screen() -> Vec<u8> {
    format!(
        "\x1b[8h\x1b[{};1H\u{5D0}\u{5D1}\u{5D2} \x1b[{};13H",
        AT.0 + 1,
        AT.0 + 1
    )
    .into_bytes()
}

/// **The look is unchanged**: each fixture drawn by a renderer that drew
/// the ones before it is what a fresh renderer draws of the same screen
/// under the same composition, pixel for pixel and record for record --
/// kana, Hangul syllables, a joining Arabic text, wide CJK, a text with
/// hints, a caret mid-text, an edit to the row under the composition, and
/// a composition on a row drawn in another order.
#[test]
fn a_kept_layout_draws_what_a_fresh_one_draws() {
    let data = font("JetBrainsMono-Regular.ttf");
    let faces = [Face::parse(&data).unwrap()];
    let all = [
        Hints::WHOLE,
        Hints::SELECTION,
        Hints::PREDICTION,
        Hints::SPELLING_ERROR,
    ];
    let fixtures = [
        ("kana", composing("kana")),
        ("Hangul syllables", composing("\u{D55C}\u{AD6D}\u{C5B4}")),
        (
            "a joining Arabic text",
            composing("\u{633}\u{644}\u{627}\u{645}"),
        ),
        ("wide CJK", composing("\u{6F22}\u{5B57}")),
        ("a text with hints", hinted("kana", &all, Caret::End)),
        ("a caret mid-text", hinted("kana", &[], Caret::At(2))),
    ];
    let mut k = Kept::new(&faces, &typed_screen());
    let _ = k.draw();
    for (what, c) in &fixtures {
        k.r.set_composition(Some(c));
        let look = k.draw();
        same_as_fresh(&faces, &k, &look, c, what);
    }
    // An edit to the row under the composition, drawn again.
    let c = composing("kana");
    k.r.set_composition(Some(&c));
    let _ = k.draw();
    k.type_in(b"zz");
    let look = k.draw();
    same_as_fresh(
        &faces,
        &k,
        &look,
        &c,
        "an edit to the row under the composition",
    );
    // A composition on a row drawn in another order.
    let mut k = Kept::new(&faces, &reordered_screen());
    k.r.set_composition(Some(&composing("ab")));
    let _ = k.draw();
    let c = composing("kana");
    k.r.set_composition(Some(&c));
    let look = k.draw();
    same_as_fresh(&faces, &k, &look, &c, "a composition on a reordered row");
}

/// The characters the property's texts and edits are made of: ASCII,
/// Hangul, CJK and kana, the wide ones two cells. Each is drawn in the
/// warm-up, so no step rasterises a glyph the frames before did not.
const ALPHABET: [char; 6] = ['a', 'k', 'n', '\u{D55C}', '\u{6F22}', '\u{30AB}'];

/// One step: a composition's text (by [`ALPHABET`] index), where its
/// caret is (at a codepoint, or after it), and a character typed on the
/// row under it first, if any, over the cell the warm-up typed first.
type Step = (Vec<usize>, Option<usize>, Option<usize>);

fn step() -> impl proptest::strategy::Strategy<Value = Step> {
    use proptest::prelude::*;
    (
        prop::collection::vec(0..ALPHABET.len(), 1..=8),
        prop::option::of(0..=8usize),
        prop::option::of(0..ALPHABET.len()),
    )
}

/// **A composition laid out as it changes draws what a fresh renderer
/// draws, and allocates nothing at or under its high-water mark**: random
/// texts, caret places and edits to the row under it, each step's frame
/// the same as a fresh renderer's of the same screen, pixel for pixel and
/// record for record, and each step whose text is no longer than the
/// warm-up's set and drawn with no allocation. The cases come from a fixed
/// seed, so every run draws the same ones and a failure replays.
#[test]
fn incremental_composition_matches_fresh() {
    isolated("incremental_composition_matches_fresh", || {
        use proptest::prelude::*;
        use proptest::test_runner::TestRunner;
        let data = font("JetBrainsMono-Regular.ttf");
        let faces = [Face::parse(&data).unwrap()];
        let warm: String = ALPHABET.iter().chain(ALPHABET.iter()).collect();
        let typed: String = ALPHABET.iter().collect();
        let high = warm.chars().count();
        let mut runner = TestRunner::deterministic();
        let cases = runner.config().cases;
        let result = runner.run(&prop::collection::vec(step(), 1..6), |steps| {
            let mut r = made(&faces);
            let mut owned = Owned::new(&WS);
            let mut t = Term::new(owned.storage(), &WS);
            let mut fed = typed_screen();
            fed.extend_from_slice(typed.as_bytes());
            feed(&mut t, &fed);
            let mut px = Vec::new();
            // The warm-up: the whole alphabet composed with its caret after,
            // at its head and mid-text, a short text, and a character typed
            // under it, so the steps meet no buffer the frames have not grown.
            for at in [Caret::End, Caret::At(0), Caret::At(high / 2), Caret::End] {
                r.set_composition(Some(&hinted(&warm, &[], at)));
                frame(&mut r, &mut t, &mut px);
                frame(&mut r, &mut t, &mut px);
            }
            r.set_composition(Some(&composing("a")));
            frame(&mut r, &mut t, &mut px);
            feed(&mut t, b"a");
            fed.push(b'a');
            frame(&mut r, &mut t, &mut px);
            r.set_composition(Some(&composing(&warm)));
            frame(&mut r, &mut t, &mut px);
            for (text, caret, edit) in steps {
                let s: String = text.iter().map(|&i| ALPHABET[i]).collect();
                let at = caret.map_or(Caret::End, |i| Caret::At(i.min(text.len())));
                let c = hinted(&s, &[], at);
                // Typed over the row's first typed cell, so the row never holds
                // more than the warm-up drew there.
                if let Some(e) = edit {
                    let b = format!("\x1b[{};13H{}", AT.0 + 1, ALPHABET[e]);
                    feed(&mut t, b.as_bytes());
                    fed.extend_from_slice(b.as_bytes());
                }
                heap::start();
                r.set_composition(Some(&c));
                frame(&mut r, &mut t, &mut px);
                let allocated = heap::take();
                if text.len() <= high {
                    prop_assert_eq!(
                        allocated,
                        Tally::ZERO,
                        "{:?}: a step at or under the high-water mark allocates nothing",
                        s
                    );
                }
                let other = fresh(&faces, &fed, Some(&c));
                prop_assert!(px == other.0, "{:?}: the pixels are a fresh renderer's", s);
                prop_assert_eq!(
                    placed(r.instances()),
                    other.1,
                    "{:?}: the records are a fresh renderer's",
                    s
                );
            }
            Ok(())
        });
        println!("incremental_composition_matches_fresh: {cases} cases");
        if let Err(e) = result {
            panic!("{e}");
        }
    });
}
