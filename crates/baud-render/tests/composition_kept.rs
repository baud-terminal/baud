//! **A composition set after one ended reuses its buffers**: the renderer
//! keeps one composition for its life, so ending a composition keeps its
//! `text` and `hints`, and the next one no longer than it is copied into
//! them with no allocation; a composition set again unchanged returns
//! before any copy.

mod support;

use baud_domain::{Codepoint, Col, Row};
use baud_font::Face;
use baud_render::{Caret, Composition, Hints, Measure, Tally};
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
