//! **A blink flip names its rows**: on the CPU arm, under
//! `Damage::Incremental`, a phase flip converts and paints the rows whose
//! cells blink at the rate that flipped, and no others, so a driver owes
//! the flip a frame and not the whole window.

mod support;

use baud_core::{Owned, Term};
use baud_domain::{BytePos, Cols, Rows, WinSize};
use baud_font::Face;
use baud_render::{Blend, Blink, BlinkPhases, Damage, PxSize, Renderer, Stack, Theme, Transition};
use support::{Canvas, PX, font, paint};

const WS: WinSize = WinSize {
    ws_col: 80,
    ws_row: 24,
};

fn feed(t: &mut Term<'_>, bytes: &[u8]) {
    let _ = t.feed_slot(
        &mut <[u8]>::to_vec(bytes),
        BytePos::ZERO,
        baud_domain::HostTime::ZERO,
    );
}

/// **A slow flip converts only the blinking row**: SGR 5 text on row 3
/// of 24, the cursor hidden. The first frame converts every row and a
/// quiet frame none, the controls; then the slow phase flips, and the
/// frame converts one row and paints row 3's band alone.
#[test]
fn a_blink_flip_converts_only_the_blinking_row() {
    let data = font("JetBrainsMono-Regular.ttf");
    let faces = [Face::parse(&data).unwrap()];
    let mut r = Renderer::new(
        Stack::new(&faces).unwrap(),
        PxSize::of(PX).unwrap(),
        Theme::dark(),
        Blend::Native,
        Cols::of_index(usize::from(WS.ws_col)),
        Rows::of_index(usize::from(WS.ws_row)),
    )
    .unwrap();
    let mut owned = Owned::new(&WS);
    let mut t = Term::new(owned.storage(), &WS);
    feed(
        &mut t,
        b"\x1b[?25l\x1b[1;1Hplain\x1b[4;1H\x1b[5mblinking\x1b[0m\x1b[9;1Hplain",
    );
    let shown = BlinkPhases {
        slow: Blink::Shown,
        rapid: Blink::Shown,
    };
    let hidden = BlinkPhases {
        slow: Blink::Hidden,
        rapid: Blink::Shown,
    };
    r.set_blink(shown);
    let mut c = Canvas::for_renderer(&r);
    let first = paint(&mut r, &mut t, &mut c, Damage::Incremental);
    assert_eq!(first.rows_dirty.value(), 24, "the first frame, whole");
    let quiet = paint(&mut r, &mut t, &mut c, Damage::Incremental);
    assert_eq!(quiet.rows_dirty.value(), 0, "a quiet frame converts none");
    r.set_blink(hidden);
    let flip = paint(&mut r, &mut t, &mut c, Damage::Incremental);
    assert_eq!(flip.rows_dirty.value(), 1, "the flip converts one row");
    let h = r.metrics().cell_h.value();
    let bands: Vec<(u32, u32)> = r
        .painted()
        .map(|b| (b.top.value(), b.bottom.value()))
        .collect();
    assert_eq!(bands, vec![(3 * h, 4 * h)], "row 3's band alone");
}

/// A renderer over the 80x24 screen, `bytes` written, and its canvas, the
/// first frame and a quiet one drawn.
fn settled<'f>(
    faces: &'f [Face<'f>],
    t: &mut Term<'_>,
    bytes: &[u8],
) -> (Renderer<'f, 'f>, Canvas) {
    let mut r = Renderer::new(
        Stack::new(faces).unwrap(),
        PxSize::of(PX).unwrap(),
        Theme::dark(),
        Blend::Native,
        Cols::of_index(usize::from(WS.ws_col)),
        Rows::of_index(usize::from(WS.ws_row)),
    )
    .unwrap();
    feed(t, bytes);
    let mut c = Canvas::for_renderer(&r);
    paint(&mut r, t, &mut c, Damage::Incremental);
    let quiet = paint(&mut r, t, &mut c, Damage::Incremental);
    assert_eq!(quiet.rows_dirty.value(), 0, "the control: a quiet frame");
    (r, c)
}

/// The bands the last frame painted, in pixel rows.
fn bands(r: &Renderer<'_, '_>) -> Vec<(u32, u32)> {
    r.painted()
        .map(|b| (b.top.value(), b.bottom.value()))
        .collect()
}

/// **A fade step converts no row and paints every one**: the screen fade
/// is its own record over the rows, so a step of it draws every row
/// again from the instances the row holds, and takes none from the
/// terminal. Two steps, each against the frame before.
#[test]
fn a_fade_step_paints_every_row_and_converts_none() {
    let data = font("JetBrainsMono-Regular.ttf");
    let faces = [Face::parse(&data).unwrap()];
    let mut owned = Owned::new(&WS);
    let mut t = Term::new(owned.storage(), &WS);
    let (mut r, mut c) = settled(&faces, &mut t, b"\x1b[?25l\x1b[1;1Hplain\x1b[12;1Hrows");
    let every = (0, 24 * r.metrics().cell_h.value());
    for step in [0.25, 0.5] {
        r.set_screen_fade(Some(Transition::fade(step)));
        let f = paint(&mut r, &mut t, &mut c, Damage::Incremental);
        assert_eq!(
            f.rows_dirty.value(),
            0,
            "a fade step at {step} converts none"
        );
        assert_eq!(
            bands(&r),
            vec![every],
            "a fade step at {step} paints every row"
        );
    }
}

/// **A cursor blink converts the cursor's row and paints its cell alone**:
/// the row is taken again with the cursor hidden, and only the columns
/// the conversion changed are drawn -- the cursor cell's reach. Row 5's
/// band is poisoned before the flip: the cursor's cell is painted as a
/// whole frame draws it, and every pixel of the band a cell or more
/// away from it is left as it was.
#[test]
fn a_cursor_blink_paints_the_cursor_cell_alone() {
    const POISON: u32 = 0x12_C0_FF_EE;
    let data = font("JetBrainsMono-Regular.ttf");
    let faces = [Face::parse(&data).unwrap()];
    let mut owned = Owned::new(&WS);
    let mut t = Term::new(owned.storage(), &WS);
    let bytes = b"\x1b[1;1Hplain\x1b[6;1Hcursor   here\x1b[6;11H";
    let (mut r, mut c) = settled(&faces, &mut t, bytes);
    let (mut whole, mut full) = settled(&faces, &mut t, b"");
    let (w, h) = (r.metrics().cell_w.value(), r.metrics().cell_h.value());
    let at = |v: u32| usize::try_from(v).unwrap();
    let width = c.width;
    let band = at(5 * h) * width..at(6 * h) * width;
    c.pixels[band.clone()].fill(POISON);
    for x in [&mut r, &mut whole] {
        x.set_cursor_blink(Blink::Hidden);
    }
    let f = paint(&mut r, &mut t, &mut c, Damage::Incremental);
    paint(&mut whole, &mut t, &mut full, Damage::Full);
    assert_eq!(f.rows_dirty.value(), 1, "the cursor's row converted");
    assert_eq!(bands(&r), vec![(5 * h, 6 * h)], "row 5's band alone");
    let (cell, near) = (at(10 * w)..at(11 * w), at(9 * w)..at(12 * w));
    for i in band {
        let x = i % width;
        if cell.contains(&x) {
            assert_eq!(
                c.pixels[i], full.pixels[i],
                "the cursor's cell, as drawn whole"
            );
        } else if !near.contains(&x) {
            assert_eq!(
                c.pixels[i], POISON,
                "a pixel away from the cursor's cell, painted"
            );
        }
    }
}
