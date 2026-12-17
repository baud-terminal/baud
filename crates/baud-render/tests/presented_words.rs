//! **The words a presenter shows hold.** A fixed corpus of frames, each
//! drawn as a driver draws it and premultiplied as a presenter converts
//! it for its surface, is hashed word by word and compared with the hash
//! the same corpus gave when the guard was recorded. A change that moves
//! one presented word moves its frame's hash, and the failure prints the
//! whole table this build draws.
//!
//! The corpus: the kept buffer and lent buffers at ages `Whole`, 1, 2 and
//! 3; an opaque page and glass pages, under the `Native` blend; blink, the
//! cursor, the screen's fade, the bell's tint, a trail, an image with
//! partial alpha, an effect under the screen mix and under the multiply
//! mix; the margins, the exit-status strip, the gutter and the lights'
//! line of a lent surface; and a slide between two screens.

mod support;

use baud_core::{Owned, Term};
use baud_domain::{
    BytePos, Chan, Col, Cols, FrameDamage, ImageBudget, ImagePx, Pixel, Premultiplied, Row, Rows,
    WinSize,
};
use baud_font::{Face, Px};
use baud_render::effect::{Effect, Ignition, Seed, Vfx};
use baud_render::{
    Age, Argb, BellTint, Blend, Blink, BlinkPhases, ByLed, Damage, Glow, Leaving, Light, LineEdge,
    Mix, Pt, PxSize, Rect, Renderer, ScreenSlide, Segment, Shape, Shown, Smear, Stack, StatusMarks,
    Strength, SurfaceRows, Target, Theme, Toward, Trail, TrailLook, Transition, WrapMarker,
    compose_slide, slide_offsets,
};
use support::{font, kitty};
use zerocopy::{FromBytes, IntoBytes};

const WS: WinSize = WinSize {
    ws_col: 40,
    ws_row: 8,
};

/// A pixel count as an index.
fn at(p: Px) -> usize {
    usize::try_from(p.value()).unwrap()
}

fn feed(t: &mut Term<'_>, bytes: &[u8]) {
    let _ = t.feed_slot(
        &mut <[u8]>::to_vec(bytes),
        BytePos::ZERO,
        baud_domain::HostTime::ZERO,
    );
}

/// FNV-1a over the words' bytes as they lie in the surface.
fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The hash of what a presenter shows of `frame`: each word premultiplied.
fn shown(frame: &[u32]) -> u64 {
    let straight = <[Pixel]>::ref_from_bytes(frame.as_bytes()).unwrap();
    let mut out = vec![Premultiplied::CLEAR; frame.len()];
    baud_domain::premultiply_row(straight, &mut out);
    fnv(out.as_bytes())
}

/// The pages: the name, the theme, the page's alpha and the mix the
/// plasma lights it by.
fn pages() -> [(&'static str, Theme, u8, Mix); 3] {
    [
        ("dark opaque", Theme::dark(), 0xFF, Mix::Screen),
        ("dark glass", Theme::dark(), 56, Mix::Screen),
        ("light glass", Theme::light(), 0xB0, Mix::Multiply),
    ]
}

fn renderer<'f>(faces: &'f [Face<'f>], theme: Theme, alpha: u8) -> Renderer<'f, 'f> {
    let mut r = Renderer::new(
        Stack::new(faces).unwrap(),
        PxSize::of(14.0).unwrap(),
        Theme::dark(),
        Blend::Native,
        Cols::of_index(usize::from(WS.ws_col)),
        Rows::of_index(usize::from(WS.ws_row)),
    )
    .unwrap();
    r.set_theme(Theme {
        bg_alpha: Chan::from_u8(alpha),
        ..theme
    });
    r
}

/// The screen every frame starts from: a prompt with its exit status,
/// plain and blinking text, the cursor shown, and an image whose pixels
/// are half covered.
fn screen(r: &Renderer<'_, '_>, t: &mut Term<'_>) {
    let m = r.metrics();
    t.set_cell_size(
        ImagePx::of(u16::try_from(m.cell_w.value()).unwrap()),
        ImagePx::of(u16::try_from(m.cell_h.value()).unwrap()),
    );
    feed(
        t,
        b"\x1b]133;A\x07$ \x1b]133;B\x07ls\x1b]133;C\x07\r\nfiles\r\n\x1b]133;D;1\x07\x1b[5mblinking\x1b[0m plain\r\n",
    );
    let half: Vec<u8> = (0..16 * 16)
        .flat_map(|i: u32| [200, 40, u8::try_from(i % 256).unwrap(), 0x80])
        .collect();
    feed(t, &kitty("a=T,f=32,s=16,v=16,i=1,C=1,q=2", &half));
    feed(t, b"\x1b[3;20Hcursor");
}

fn ghost() -> TrailLook {
    TrailLook::Ghost(Trail {
        from: (Row::from_index(1), Col::at_index(2)),
        to: (Row::from_index(5), Col::at_index(20)),
        progress: 0.4,
        origin_dy: 0.0,
        lift: Px::of(0),
        strength: Strength::Full,
    })
}

/// The plasma part way from one cell to another: lit by the screen mix on
/// a dark theme and by the multiply mix on a light one.
fn plasma(r: &Renderer<'_, '_>) -> TrailLook {
    let unit = f32::from(u16::try_from(r.metrics().cell_h.value()).unwrap());
    let from = Rect {
        left: 10.0,
        top: 10.0,
        right: 18.0,
        bottom: 26.0,
    };
    let to = Rect {
        left: 120.0,
        top: 60.0,
        right: 128.0,
        bottom: 76.0,
    };
    let lit = Ignition::ignite(Pt { x: 14.0, y: 18.0 }, to, Seed(9), unit);
    let age = 0.3 * Effect::Plasma.end(&lit);
    TrailLook::Vfx(Vfx {
        effect: Effect::Plasma,
        emitter: Smear {
            corners: Segment::new(from.corners(), to).at(age),
            hole: to,
            shape: Shape::Quad,
            strength: Strength::Full,
            opacity: Smear::OPAQUE,
        },
        ignition: lit.at(age),
        axis: lit.dir,
    })
}

/// Each state a frame of the corpus is drawn in, set on `r` before it, in
/// order; each holds until the next names what it undoes.
fn states() -> [&'static str; 8] {
    [
        "first", "blink", "cursor", "fade", "bell", "trail", "effect", "quiet",
    ]
}

fn set_state(r: &mut Renderer<'_, '_>, t: &mut Term<'_>, state: &str) {
    match state {
        "blink" => r.set_blink(BlinkPhases {
            slow: Blink::Hidden,
            rapid: Blink::Shown,
        }),
        "cursor" => feed(t, b"\x1b[6;4H"),
        "fade" => r.set_screen_fade(Some(Transition::fade(0.5))),
        "bell" => {
            r.set_screen_fade(None);
            r.set_bell_tint(Some(BellTint {
                colour: Argb(0xFF_80_40_20),
                alpha: Chan::from_u8(0x60),
            }));
        }
        "trail" => {
            r.set_bell_tint(None);
            r.set_trail(Some(ghost()));
        }
        "effect" => {
            let look = plasma(r);
            r.set_trail(Some(look));
        }
        "quiet" => r.set_trail(None),
        _ => {}
    }
}

/// **The kept buffer**: the frame rendered into one buffer frame after
/// frame, the first whole and each state's over the last, then a slide
/// half way from it to the next screen.
fn kept<'f>(faces: &'f [Face<'f>], got: &mut Vec<(String, u64)>) {
    for (name, theme, alpha, mix) in pages() {
        let mut owned = Owned::new(&WS).with_images(ImageBudget::of(4 << 20));
        let mut t = Term::new(owned.storage(), &WS);
        let mut r = renderer(faces, theme, alpha);
        screen(&r, &mut t);
        let (w, h) = r.pixel_size();
        let mut frame = vec![0u32; at(w) * at(h)];
        for (i, state) in states().into_iter().enumerate() {
            set_state(&mut r, &mut t, state);
            if state == "effect" {
                assert_eq!(r.trail_mix(), mix, "{name}: the mix the effect is lit by");
            }
            r.set_images(&t, Rows::ZERO);
            let damage = match i {
                0 => Damage::Full,
                _ => Damage::Incremental,
            };
            let seal = t.seal_writes();
            r.render(
                &t,
                seal,
                &mut Target::new(&mut frame, w, w, h).unwrap(),
                damage,
            );
            got.push((format!("kept {name} {state}"), shown(&frame)));
        }
        let old = frame.clone();
        feed(&mut t, b"\x1b[2J\x1b[Hthe next screen");
        r.set_images(&t, Rows::ZERO);
        let seal = t.seal_writes();
        r.render(
            &t,
            seal,
            &mut Target::new(&mut frame, w, w, h).unwrap(),
            Damage::Incremental,
        );
        let slide = ScreenSlide {
            progress: 0.5,
            toward: Toward::Alternate,
        };
        let mut out = vec![0u32; frame.len()];
        let o = slide_offsets(slide, h);
        assert!(
            compose_slide(&frame, &old, &mut out, w, h, o),
            "the slide's buffers"
        );
        got.push((format!("slide {name}"), shown(&out)));
    }
}

/// **Lent buffers**: `n` lent in turn, so each after its first draw is
/// drawn `n` frames old, the first at `Age::Whole`, on a surface 30 pixels
/// wider and 23 taller than the frame with the margins and their marks,
/// the exit-status strip, the gutter and the lights' line, two lights lit.
/// Each frame writes one row besides its state.
fn lent<'f>(faces: &'f [Face<'f>], got: &mut Vec<(String, u64)>) {
    for (name, theme, alpha, _) in pages() {
        for n in 1..=3usize {
            let mut owned = Owned::new(&WS).with_images(ImageBudget::of(4 << 20));
            let mut t = Term::new(owned.storage(), &WS);
            let mut r = renderer(faces, theme.clone(), alpha);
            screen(&r, &mut t);
            r.set_wrap_marker(WrapMarker::On);
            r.set_margins(Px::of(6));
            r.set_status_marks(StatusMarks::On);
            r.set_gutter(Px::of(5));
            r.set_lights_line(Some(LineEdge::Bottom), 2.0);
            let lit = ByLed {
                rd: Light::Lit,
                oh: Light::Lit,
                cd: Light::Unread,
                ..Shown::DARK
            };
            r.set_lights(lit, Glow::Full);
            r.fit(&t);
            let (w, h) = r.whole_size();
            let (sw, sh) = (Px::of(w.value() + 30), Px::of(h.value() + 23));
            r.set_lent_surface((sw, sh), (Px::of(15), Px::of(9)));
            let mut ring: Vec<(Vec<u32>, Age)> = (0..n)
                .map(|_| (vec![0u32; at(sw) * at(sh)], Age::Whole))
                .collect();
            for (i, state) in states().into_iter().enumerate() {
                set_state(&mut r, &mut t, state);
                feed(&mut t, format!("\x1b[{};30Hrow {i}", i % 7 + 1).as_bytes());
                r.place_marks(&t, Rows::ZERO, Leaving::None, Px::of(0));
                r.set_images(&t, Rows::ZERO);
                let seal = t.seal_writes();
                let damage = r.damage(&t, Rows::ZERO);
                let (buf, age) = &mut ring[0];
                let drawn_at = match *age {
                    Age::Whole => String::from("whole"),
                    Age::Stale(_) => format!("age {n}"),
                };
                let mut target = Target::new(buf, sw, sw, sh).unwrap();
                let painted = r.draw_lent(&t, seal, Rows::ZERO, &damage, &mut target, *age);
                got.push((format!("lent {name} {n} {state} {drawn_at}"), shown(buf)));
                ring[0].1 = Age::Stale(SurfaceRows::NONE);
                for (_, a) in &mut ring[1..] {
                    *a = match (*a, damage) {
                        (_, FrameDamage::Whole(_)) | (Age::Whole, _) => Age::Whole,
                        (Age::Stale(s), FrameDamage::Rows { .. }) => {
                            Age::Stale(s.union(painted.changed()))
                        }
                    };
                }
                ring.rotate_left(1);
            }
        }
    }
}

/// **The words a presenter shows hold**: every frame of the corpus hashes
/// to the hash recorded for it.
#[test]
fn presented_words_hold() {
    const PINNED: &[(&str, u64)] = &[
        ("kept dark opaque first", 0xd8cb89e6c69ca63e),
        ("kept dark opaque blink", 0x355bb4f35491b185),
        ("kept dark opaque cursor", 0xb7b158c2bc9b10c5),
        ("kept dark opaque fade", 0x3729a1bf91361659),
        ("kept dark opaque bell", 0x1c3aa218b2e09c28),
        ("kept dark opaque trail", 0x69e5b9995f69112d),
        ("kept dark opaque effect", 0xa39c15474a576d34),
        ("kept dark opaque quiet", 0xb7b158c2bc9b10c5),
        ("slide dark opaque", 0xec9bdaea1ce2cf8c),
        ("kept dark glass first", 0x9f623a40194032e7),
        ("kept dark glass blink", 0xa4e1818541d1e8a7),
        ("kept dark glass cursor", 0x9023ce79ec8e2ae7),
        ("kept dark glass fade", 0xc337abf9d1b1f69a),
        ("kept dark glass bell", 0x1a11b94e88ec5cdb),
        ("kept dark glass trail", 0x33f97f7a85792207),
        ("kept dark glass effect", 0xa0eafef42c59fb63),
        ("kept dark glass quiet", 0x9023ce79ec8e2ae7),
        ("slide dark glass", 0x6fe0ea8e6881ad1a),
        ("kept light glass first", 0x4ceccc54596554a3),
        ("kept light glass blink", 0x8190be093bd7ad69),
        ("kept light glass cursor", 0x58b1459ad7c7cf29),
        ("kept light glass fade", 0x212b236bb2243409),
        ("kept light glass bell", 0x8b5b283e9667b255),
        ("kept light glass trail", 0x8c10c7b32a43071f),
        ("kept light glass effect", 0xfcebf62711a9ca4a),
        ("kept light glass quiet", 0x58b1459ad7c7cf29),
        ("slide light glass", 0x1a10351f7ad09e97),
        ("lent dark opaque 1 first whole", 0xf1c80105970f6955),
        ("lent dark opaque 1 blink age 1", 0xaa6745f84e9482be),
        ("lent dark opaque 1 cursor age 1", 0x522e0b48704dcbb7),
        ("lent dark opaque 1 fade age 1", 0xa44895b6c4ceac85),
        ("lent dark opaque 1 bell age 1", 0xce9e83d587b8093c),
        ("lent dark opaque 1 trail age 1", 0x30df68e0cb765737),
        ("lent dark opaque 1 effect age 1", 0x91742d6a79ff220b),
        ("lent dark opaque 1 quiet age 1", 0x15c78fa6755b612c),
        ("lent dark opaque 2 first whole", 0xf1c80105970f6955),
        ("lent dark opaque 2 blink whole", 0xaa6745f84e9482be),
        ("lent dark opaque 2 cursor age 2", 0x522e0b48704dcbb7),
        ("lent dark opaque 2 fade age 2", 0xa44895b6c4ceac85),
        ("lent dark opaque 2 bell age 2", 0xce9e83d587b8093c),
        ("lent dark opaque 2 trail age 2", 0x30df68e0cb765737),
        ("lent dark opaque 2 effect age 2", 0x91742d6a79ff220b),
        ("lent dark opaque 2 quiet age 2", 0x15c78fa6755b612c),
        ("lent dark opaque 3 first whole", 0xf1c80105970f6955),
        ("lent dark opaque 3 blink whole", 0xaa6745f84e9482be),
        ("lent dark opaque 3 cursor whole", 0x522e0b48704dcbb7),
        ("lent dark opaque 3 fade age 3", 0xa44895b6c4ceac85),
        ("lent dark opaque 3 bell age 3", 0xce9e83d587b8093c),
        ("lent dark opaque 3 trail age 3", 0x30df68e0cb765737),
        ("lent dark opaque 3 effect age 3", 0x91742d6a79ff220b),
        ("lent dark opaque 3 quiet age 3", 0x15c78fa6755b612c),
        ("lent dark glass 1 first whole", 0x131c8ab105eb0b1c),
        ("lent dark glass 1 blink age 1", 0x76b2d59c10305e69),
        ("lent dark glass 1 cursor age 1", 0xfd68f0cde5577b07),
        ("lent dark glass 1 fade age 1", 0x3a9b9487e810043f),
        ("lent dark glass 1 bell age 1", 0xeef788246afe9c86),
        ("lent dark glass 1 trail age 1", 0x13909d7f54dc5cff),
        ("lent dark glass 1 effect age 1", 0xbfcdb09c696f4f28),
        ("lent dark glass 1 quiet age 1", 0x8eea6184459e50e4),
        ("lent dark glass 2 first whole", 0x131c8ab105eb0b1c),
        ("lent dark glass 2 blink whole", 0x76b2d59c10305e69),
        ("lent dark glass 2 cursor age 2", 0xfd68f0cde5577b07),
        ("lent dark glass 2 fade age 2", 0x3a9b9487e810043f),
        ("lent dark glass 2 bell age 2", 0xeef788246afe9c86),
        ("lent dark glass 2 trail age 2", 0x13909d7f54dc5cff),
        ("lent dark glass 2 effect age 2", 0xbfcdb09c696f4f28),
        ("lent dark glass 2 quiet age 2", 0x8eea6184459e50e4),
        ("lent dark glass 3 first whole", 0x131c8ab105eb0b1c),
        ("lent dark glass 3 blink whole", 0x76b2d59c10305e69),
        ("lent dark glass 3 cursor whole", 0xfd68f0cde5577b07),
        ("lent dark glass 3 fade age 3", 0x3a9b9487e810043f),
        ("lent dark glass 3 bell age 3", 0xeef788246afe9c86),
        ("lent dark glass 3 trail age 3", 0x13909d7f54dc5cff),
        ("lent dark glass 3 effect age 3", 0xbfcdb09c696f4f28),
        ("lent dark glass 3 quiet age 3", 0x8eea6184459e50e4),
        ("lent light glass 1 first whole", 0xa3b0712b29777681),
        ("lent light glass 1 blink age 1", 0x0a1764afa1199094),
        ("lent light glass 1 cursor age 1", 0x922bc964ead7932f),
        ("lent light glass 1 fade age 1", 0xf528c72174b2013f),
        ("lent light glass 1 bell age 1", 0x61cb9e794a30d558),
        ("lent light glass 1 trail age 1", 0x640c113b03a4d3fa),
        ("lent light glass 1 effect age 1", 0x8701567769069e98),
        ("lent light glass 1 quiet age 1", 0xe66b025d08d788da),
        ("lent light glass 2 first whole", 0xa3b0712b29777681),
        ("lent light glass 2 blink whole", 0x0a1764afa1199094),
        ("lent light glass 2 cursor age 2", 0x922bc964ead7932f),
        ("lent light glass 2 fade age 2", 0xf528c72174b2013f),
        ("lent light glass 2 bell age 2", 0x61cb9e794a30d558),
        ("lent light glass 2 trail age 2", 0x640c113b03a4d3fa),
        ("lent light glass 2 effect age 2", 0x8701567769069e98),
        ("lent light glass 2 quiet age 2", 0xe66b025d08d788da),
        ("lent light glass 3 first whole", 0xa3b0712b29777681),
        ("lent light glass 3 blink whole", 0x0a1764afa1199094),
        ("lent light glass 3 cursor whole", 0x922bc964ead7932f),
        ("lent light glass 3 fade age 3", 0xf528c72174b2013f),
        ("lent light glass 3 bell age 3", 0x61cb9e794a30d558),
        ("lent light glass 3 trail age 3", 0x640c113b03a4d3fa),
        ("lent light glass 3 effect age 3", 0x8701567769069e98),
        ("lent light glass 3 quiet age 3", 0xe66b025d08d788da),
    ];
    let data = font("JetBrainsMono-Regular.ttf");
    let faces = [Face::parse(&data).unwrap()];
    let mut got = Vec::new();
    kept(&faces, &mut got);
    lent(&faces, &mut got);
    let table: String = got
        .iter()
        .map(|(n, h)| format!("        (\"{n}\", 0x{h:016x}),\n"))
        .collect();
    let moved: Vec<&str> = got
        .iter()
        .zip(PINNED)
        .filter(|(g, p)| g.0 != p.0 || g.1 != p.1)
        .map(|(g, _)| g.0.as_str())
        .collect();
    assert!(
        got.len() == PINNED.len() && moved.is_empty(),
        "presented words moved in {moved:?}; the table this build draws:\n{table}"
    );
}
