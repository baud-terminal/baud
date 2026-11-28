//! **A blink flip names its rows**: on the CPU arm, under
//! `Damage::Incremental`, a phase flip converts and paints the rows whose
//! cells blink at the rate that flipped, and no others, so a driver owes
//! the flip a frame and not the whole window.

mod support;

use baud_core::{Owned, Term};
use baud_domain::{BytePos, Cols, ReadLen, Rows, WinSize};
use baud_font::Face;
use baud_render::{Blend, Blink, BlinkPhases, Damage, PxSize, Renderer, Stack, Theme};
use support::{Canvas, PX, font, paint};

const WS: WinSize = WinSize {
    ws_col: 80,
    ws_row: 24,
};

fn feed(t: &mut Term<'_>, bytes: &[u8]) {
    t.write_at(BytePos::ZERO, bytes);
    t.feed(BytePos::ZERO, ReadLen::from_index(bytes.len()));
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
