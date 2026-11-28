//! **A row painted without being converted, or painted in part, draws
//! what a whole frame draws**: across a blink flip, a cursor blink and a
//! cursor's moves, steps of the screen fade and of the bell's tint, and
//! a trail's sweep, each frame drawn by the rows it names -- into the
//! kept frame, and into lent buffers that each miss what the others were
//! drawn since -- equals, pixel for pixel, the same frame drawn whole.

mod support;

use baud_core::{Owned, Term};
use baud_domain::{Chan, Col, Cols, FrameDamage, Row, Rows, WinSize};
use baud_font::{Face, Px};
use baud_render::{
    Age, Argb, BellTint, Blend, Blink, BlinkPhases, Damage, PxSize, Renderer, Stack, SurfaceRows,
    Target, Theme, Trail, TrailLook, Transition,
};
use support::{Canvas, PX, feed, font, paint};

const WS: WinSize = WinSize {
    ws_col: 40,
    ws_row: 8,
};

/// Text on most rows, SGR 5 on row 3, the cursor visible on row 5.
const SCREEN: &[u8] = b"\x1b[1;1Hplain\x1b[3;1Hmore text\x1b[4;1H\x1b[5mblinking\x1b[0m\
\x1b[5;3Hbeside\x1b[6;1Hcursor   here\x1b[8;1Hlast\x1b[6;11H";

fn renderer<'f>(faces: &'f [Face<'f>]) -> Renderer<'f, 'f> {
    Renderer::new(
        Stack::new(faces).unwrap(),
        PxSize::of(PX).unwrap(),
        Theme::dark(),
        Blend::Native,
        Cols::of_index(usize::from(WS.ws_col)),
        Rows::of_index(usize::from(WS.ws_row)),
    )
    .unwrap()
}

fn trail(to: usize, progress: f32) -> Option<TrailLook> {
    Some(TrailLook::Ghost(Trail {
        from: (Row::from_index(1), Col::at_index(2)),
        to: (Row::from_index(2), Col::at_index(to)),
        progress,
        origin_dy: 0.0,
        lift: Px::of(0),
        strength: baud_render::Strength::Full,
    }))
}

/// **The events, one a frame**, each set on renderer `r` before frame
/// `i`; `None` past the last.
fn event(r: &mut Renderer<'_, '_>, i: usize) -> Option<&'static str> {
    let bell = |a: u8| {
        Some(BellTint {
            colour: Argb(0xFF_80_40_20),
            alpha: Chan::from_u8(a),
        })
    };
    Some(match i {
        0 => "the first frame",
        1 => {
            r.set_blink(BlinkPhases {
                slow: Blink::Hidden,
                rapid: Blink::Shown,
            });
            "a slow flip"
        }
        2 => {
            r.set_cursor_blink(Blink::Hidden);
            "the cursor hidden"
        }
        3 => {
            r.set_cursor_blink(Blink::Shown);
            "the cursor shown"
        }
        4 => "the cursor moved along its row",
        5 => "the cursor moved to another row",
        6 => {
            r.set_screen_fade(Some(Transition::fade(0.25)));
            "a fade begun"
        }
        7 => {
            r.set_screen_fade(Some(Transition::fade(0.5)));
            "a fade stepped"
        }
        8 => {
            r.set_screen_fade(None);
            "a fade cleared"
        }
        9 => {
            r.set_bell_tint(bell(0x60));
            "a bell rung"
        }
        10 => {
            r.set_bell_tint(bell(0x20));
            "a bell fading"
        }
        11 => {
            r.set_bell_tint(None);
            "a bell gone"
        }
        12 => {
            r.set_trail(trail(12, 0.3));
            "a trail begun"
        }
        13 => {
            r.set_trail(trail(12, 0.7));
            "a trail stepped"
        }
        14 => {
            r.set_trail(None);
            "a trail gone"
        }
        _ => return None,
    })
}

/// The cursor's moves, written before frame `i`: along its row, then to
/// another.
fn moved(i: usize) -> &'static [u8] {
    match i {
        4 => b"\x1b[6;14H",
        5 => b"\x1b[3;5H",
        _ => b"",
    }
}

/// **Into the kept frame**: each event's frame drawn by its rows equals
/// the frame drawn whole.
#[test]
fn a_kept_frame_painted_by_rows_is_the_whole_frame() {
    let data = font("JetBrainsMono-Regular.ttf");
    let faces = [Face::parse(&data).unwrap()];
    let mut owned = Owned::new(&WS);
    let mut t = Term::new(owned.storage(), &WS);
    feed(&mut t, SCREEN);
    let (mut r, mut whole) = (renderer(&faces), renderer(&faces));
    let (mut c, mut full) = (Canvas::for_renderer(&r), Canvas::for_renderer(&whole));
    let mut i = 0;
    while let Some(what) = event(&mut r, i) {
        event(&mut whole, i);
        feed(&mut t, moved(i));
        paint(&mut r, &mut t, &mut c, Damage::Incremental);
        let before = full.pixels.clone();
        paint(&mut whole, &mut t, &mut full, Damage::Full);
        assert!(
            i == 0 || full.pixels != before,
            "the control: {what} changes the frame"
        );
        let wrong = c.pixels.iter().zip(&full.pixels).filter(|(a, b)| a != b);
        assert_eq!(
            wrong.count(),
            0,
            "{what}: pixels differ from the whole frame"
        );
        i += 1;
    }
    assert_eq!(i, 15, "the control: every event drawn");
}

/// **Into lent buffers**: three buffers drawn in turn, each missing the
/// rows the other two were painted on since, as a presenter keeps them;
/// each frame equals the frame drawn whole into the kept one.
#[test]
fn a_lent_frame_painted_by_rows_is_the_whole_frame() {
    let data = font("JetBrainsMono-Regular.ttf");
    let faces = [Face::parse(&data).unwrap()];
    let mut owned = Owned::new(&WS);
    let mut t = Term::new(owned.storage(), &WS);
    feed(&mut t, SCREEN);
    let (mut l, mut whole) = (renderer(&faces), renderer(&faces));
    let mut full = Canvas::for_renderer(&whole);
    l.fit(&t);
    let (w, h) = l.whole_size();
    let size = usize::try_from(w.value() * h.value()).unwrap();
    let mut bufs = [vec![0u32; size], vec![0u32; size], vec![0u32; size]];
    let mut ages = [Age::Whole; 3];
    let mut i = 0;
    while let Some(what) = event(&mut l, i) {
        event(&mut whole, i);
        feed(&mut t, moved(i));
        let k = i % bufs.len();
        let seal = t.seal_writes();
        let damage = l.damage(&t, Rows::ZERO);
        let mut target = Target::new(&mut bufs[k], w, w, h).unwrap();
        let painted = l.draw_lent(&t, seal, Rows::ZERO, &damage, &mut target, ages[k]);
        for (j, a) in ages.iter_mut().enumerate() {
            *a = match (j == k, *a, damage) {
                (true, _, _) => Age::Stale(SurfaceRows::NONE),
                (false, _, FrameDamage::Whole(_)) | (false, Age::Whole, _) => Age::Whole,
                (false, Age::Stale(s), FrameDamage::Rows { .. }) => {
                    Age::Stale(s.union(painted.changed()))
                }
            };
        }
        let before = full.pixels.clone();
        paint(&mut whole, &mut t, &mut full, Damage::Full);
        assert!(
            i == 0 || full.pixels != before,
            "the control: {what} changes the frame"
        );
        let wrong = bufs[k].iter().zip(&full.pixels).filter(|(a, b)| a != b);
        assert_eq!(
            wrong.count(),
            0,
            "{what}: buffer {k} differs from the whole frame"
        );
        i += 1;
    }
    assert_eq!(i, 15, "the control: every event drawn");
}
