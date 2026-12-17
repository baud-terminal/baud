//! **A mark that changes repaints its band**: into the kept frame, a
//! mark of the margins or of the exit-status strip that arrives, leaves
//! or moves with nothing else changed repaints and reports the rows its
//! old and new records meet (`Renderer::painted`), not the frame's
//! height; a change of the clear colour still repaints every row.

use baud_core::{Owned, Term};
use baud_domain::{BytePos, Cols, Rows, WinSize};
use baud_font::{Face, Px};
use baud_render::{
    Band, Blend, Damage, Leaving, PxSize, Renderer, Stack, StatusMarks, Target, Theme,
};

mod support;
use support::font;

const WS: WinSize = WinSize {
    ws_row: 8,
    ws_col: 10,
};

/// The margin each side lends.
const BAND: Px = Px::of(16);

fn feed(t: &mut Term<'_>, bytes: &str) {
    let _ = t.feed_slot(
        &mut <[u8]>::to_vec(bytes.as_bytes()),
        BytePos::ZERO,
        baud_domain::HostTime::ZERO,
    );
}

fn renderer<'f, 'a>(faces: &'f [Face<'a>]) -> Renderer<'f, 'a> {
    Renderer::new(
        Stack::new(faces).unwrap(),
        PxSize::of(14.0).unwrap(),
        Theme::dark(),
        Blend::Native,
        Cols::of_index(usize::from(WS.ws_col)),
        Rows::of_index(usize::from(WS.ws_row)),
    )
    .unwrap()
}

/// One frame into the kept buffer `px`, its marks placed first; the
/// bands it reports.
fn frame(r: &mut Renderer<'_, '_>, t: &mut Term<'_>, px: &mut [u32], d: Damage) -> Vec<Band> {
    r.fit(t);
    r.place_marks(t, Rows::ZERO, Leaving::None, Px::of(0));
    let (w, h) = r.whole_size();
    let mut target = Target::new(px, w, w, h).unwrap();
    let seal = t.seal_writes();
    r.render_at(t, seal, Rows::ZERO, &mut target, d);
    r.painted().collect()
}

/// The pixel rows of window row `y`.
fn band(r: &Renderer<'_, '_>, y: u32) -> Band {
    let h = r.metrics().cell_h.value();
    Band {
        top: Px::of(y * h),
        bottom: Px::of((y + 1) * h),
    }
}

/// A buffer the size of `r`'s whole frame.
fn buffer(r: &Renderer<'_, '_>) -> Vec<u32> {
    let (w, h) = r.whole_size();
    vec![0; usize::try_from(w.value() * h.value()).unwrap()]
}

/// One frame into the kept buffer `px` with the marks placed for the
/// frame before; the bands it reports.
fn unplaced(r: &mut Renderer<'_, '_>, t: &mut Term<'_>, px: &mut [u32]) -> Vec<Band> {
    r.fit(t);
    let (w, h) = r.whole_size();
    let mut target = Target::new(px, w, w, h).unwrap();
    let seal = t.seal_writes();
    r.render_at(t, seal, Rows::ZERO, &mut target, Damage::Incremental);
    r.painted().collect()
}

/// The window rows `records` sit on.
fn rows_of(r: &Renderer<'_, '_>, records: &[baud_render::Instance]) -> Vec<i32> {
    let ch = i32::try_from(r.metrics().cell_h.value()).unwrap();
    records
        .iter()
        .map(|i| i32::from(i.y.0).div_euclid(ch))
        .collect()
}

/// A finished paragraph on rows 4 and 5, its second line one the display
/// re-wrapped: the margin's mark is on row 5.
const PARAGRAPH: &str = "h0\r\nh1\r\nh2\r\nh3\r\naaaa bbbbb cc\r\n\x1b]133;A\x07";

/// **A margin mark that arrives repaints its row's band**: the frame
/// drawn before the marks were placed, then the frame they are placed
/// for, with no cell written between.
#[test]
fn a_new_margin_mark_repaints_its_band() {
    let data = font("JetBrainsMono-Regular.ttf");
    let faces = [Face::parse(&data).unwrap()];
    let mut r = renderer(&faces);
    r.set_margins(BAND);
    let mut owned = Owned::new(&WS);
    let mut t = Term::new(owned.storage(), &WS);
    feed(&mut t, PARAGRAPH);
    r.fit(&t);
    let mut px = buffer(&r);
    let _ = unplaced(&mut r, &mut t, &mut px);
    assert!(r.margin_records().is_empty(), "the control: none placed");
    let painted = frame(&mut r, &mut t, &mut px, Damage::Incremental);
    assert_eq!(rows_of(&r, r.margin_records()), [5], "the control");
    assert_eq!(painted, [band(&r, 5)], "only the mark's band");
}

/// A prompt on row 5 whose command has not finished.
const RUNNING: &str =
    "h0\r\nh1\r\nh2\r\nh3\r\nh4\r\n\x1b]133;A\x07$ \x1b]133;B\x07ls\x1b]133;C\x07\r\nout\r\n";

/// **A strip mark that arrives repaints its row's band**: the command's
/// exit status, which writes no cell, marks its prompt's row.
#[test]
fn a_new_strip_mark_repaints_its_band() {
    let data = font("JetBrainsMono-Regular.ttf");
    let faces = [Face::parse(&data).unwrap()];
    let mut r = renderer(&faces);
    r.set_status_marks(StatusMarks::On);
    let mut owned = Owned::new(&WS);
    let mut t = Term::new(owned.storage(), &WS);
    feed(&mut t, RUNNING);
    r.fit(&t);
    let mut px = buffer(&r);
    let _ = frame(&mut r, &mut t, &mut px, Damage::Incremental);
    assert!(r.strip_records().is_empty(), "the control: no status yet");
    feed(&mut t, "\x1b]133;D;1\x07");
    let painted = frame(&mut r, &mut t, &mut px, Damage::Incremental);
    assert_eq!(rows_of(&r, r.strip_records()), [5], "the control");
    assert_eq!(painted, [band(&r, 5)], "only the mark's band");
}

/// **A change of the clear colour repaints every row** of the margins and
/// the strip, and reports the frame's whole height.
#[test]
fn a_clear_colour_change_repaints_the_whole_height() {
    let data = font("JetBrainsMono-Regular.ttf");
    let faces = [Face::parse(&data).unwrap()];
    let mut r = renderer(&faces);
    r.set_margins(BAND);
    r.set_status_marks(StatusMarks::On);
    let mut owned = Owned::new(&WS);
    let mut t = Term::new(owned.storage(), &WS);
    feed(&mut t, PARAGRAPH);
    r.fit(&t);
    let mut px = buffer(&r);
    let _ = frame(&mut r, &mut t, &mut px, Damage::Incremental);
    let was = r.clear_color_of(&t);
    feed(&mut t, "\x1b]11;rgb:20/40/60\x07");
    assert_ne!(r.clear_color_of(&t), was, "the control: the colour changed");
    let painted = frame(&mut r, &mut t, &mut px, Damage::Incremental);
    let whole = Band {
        top: Px::of(0),
        bottom: r.frame_size().1,
    };
    assert!(painted.contains(&whole), "{painted:?}");
}
