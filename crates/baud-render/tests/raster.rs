//! **A raster worker draws what the frame draws**: its coverage for a job is
//! the atlas's own for the same glyph, byte for byte, and a job named under
//! another face list is dropped and counted, never drawn with the face at
//! its place in the worker's list.

use baud_domain::{Codepoint, GlyphId};
use baud_font::{Face, Phase, Px, Scale};
use baud_render::{
    Atlas, CellKey, FaceId, FaceIx, FaceList, Kind, RasterJob, RasterOut, RasterStage, Slot,
    Stepped, Stretch, raster_step,
};

/// A file of the repository, from its root.
fn repo_file(path: &str) -> Vec<u8> {
    std::fs::read(format!("{}/../../{path}", env!("CARGO_MANIFEST_DIR"))).expect(path)
}

/// The cell size the jobs are drawn at.
const PX: f32 = 16.0;

/// The atlas's mask bytes under `slot`, row by row.
fn placed(atlas: &Atlas, slot: &Slot) -> Vec<u8> {
    let side = usize::try_from(atlas.side().value()).expect("a side");
    let (x, y) = (usize::from(slot.x.0), usize::from(slot.y.0));
    let (w, h) = (usize::from(slot.w.0), usize::from(slot.h.0));
    let px = atlas.pixels();
    (0..h)
        .flat_map(|r| {
            px[(y + r) * side + x..(y + r) * side + x + w]
                .iter()
                .copied()
        })
        .collect()
}

/// A job for `glyph` of the first face, at `phase` and `stretch`.
fn job(glyph: GlyphId, size: Scale, phase: Phase, stretch: Stretch) -> RasterJob {
    RasterJob {
        key: CellKey(0),
        face: FaceId {
            list: FaceList::FIRST,
            ix: FaceIx::PRIMARY,
        },
        glyph,
        size,
        phase,
        stretch,
    }
}

/// **Each job is answered with the coverage the atlas places for it**:
/// every printable ASCII glyph of JetBrains Mono at the cell size, at no
/// phase and at a centring phase, and stretched wide and tall, drawn by a
/// worker and by the atlas from the same face; the worker's coverage, fit
/// and glyph are the atlas's slot's, byte for byte.
#[test]
fn raster_step_answers_each_job_with_its_coverage() {
    let data = repo_file("crates/baud-app/fonts/jetbrains-mono/JetBrainsMono-Regular.ttf");
    let faces = [Face::parse(&data).expect("JetBrains Mono")];
    let face = &faces[0];
    let size = Scale::of(PX, face.units_per_em());
    let mut stage = RasterStage::new(&faces, FaceList::FIRST);
    let mut atlas = Atlas::new();
    let mut out = RasterOut::default();
    let mut compared = 0;
    for c in 0x21_u32..0x7f {
        let Some(glyph) = face.glyph(Codepoint::new(c).expect("a codepoint")) else {
            continue;
        };
        let centred = face
            .advance(glyph)
            .and_then(|a| Phase::centring(size, a, Px::of(12)))
            .unwrap_or(Phase::ZERO);
        for (phase, stretch) in [
            (Phase::ZERO, Stretch::One),
            (centred, Stretch::One),
            (Phase::ZERO, Stretch::Wide),
            (Phase::ZERO, Stretch::Tall),
        ] {
            let stepped = raster_step(&mut stage, &job(glyph, size, phase, stretch), &mut out);
            let slot = atlas.slot_at(face, FaceIx::PRIMARY, glyph, size, phase, stretch);
            match (stepped, slot) {
                (Stepped::Drawn, Some(slot)) if slot.kind == Kind::Mask => {
                    let fit = out.fit.expect("a drawn job has its fit");
                    assert_eq!(
                        (fit.left, fit.top),
                        (slot.left, slot.top),
                        "U+{c:04X}: offsets"
                    );
                    let cells = usize::from(slot.w.0) * usize::from(slot.h.0);
                    assert_eq!(
                        &out.coverage[..cells],
                        placed(&atlas, &slot).as_slice(),
                        "U+{c:04X} {phase:?} {stretch:?}: coverage"
                    );
                    assert_eq!(out.glyph, Some(glyph), "U+{c:04X}: the glyph");
                    compared += 1;
                }
                (Stepped::Undrawn, None) => {}
                (stepped, slot) => panic!("U+{c:04X}: worker {stepped:?}, atlas {slot:?}"),
            }
        }
    }
    assert!(
        compared > 300,
        "the premise: the set was drawn, {compared} compared"
    );
    assert_eq!(stage.stale().value(), 0, "no job was stale");
}

/// **A job named under another face list is dropped, not drawn with the
/// face now at its place**: the worker holds a second list whose first face
/// is another font; a job queued under the first list for the first face
/// answers stale and leaves the output as it was, while the same job under
/// the worker's own list is drawn from the face that list puts there.
#[test]
fn the_two_stacks_agree_on_every_face_id() {
    let mono = repo_file("crates/baud-app/fonts/jetbrains-mono/JetBrainsMono-Regular.ttf");
    let fira = repo_file("crates/baud-font/tests/fonts/FiraCode-Regular.ttf");
    let first = [Face::parse(&mono).expect("JetBrains Mono")];
    let second = [Face::parse(&fira).expect("Fira Code")];
    let next = FaceList::FIRST.next();
    assert_ne!(
        next,
        FaceList::FIRST,
        "the premise: a new list is another list"
    );
    let mut stage = RasterStage::new(&second, next);
    let face = &first[0];
    let size = Scale::of(PX, face.units_per_em());
    let glyph = face
        .glyph(Codepoint::new(0x41).expect("A"))
        .expect("A in the face");
    let mut out = RasterOut::default();
    let old = job(glyph, size, Phase::ZERO, Stretch::One);
    assert_eq!(raster_step(&mut stage, &old, &mut out), Stepped::Stale);
    assert_eq!(stage.stale().value(), 1, "counted stale");
    assert!(
        out.fit.is_none() && out.glyph.is_none(),
        "nothing was drawn"
    );
    let fira_a = second[0]
        .glyph(Codepoint::new(0x41).expect("A"))
        .expect("A in Fira");
    let mut own = job(
        fira_a,
        Scale::of(PX, second[0].units_per_em()),
        Phase::ZERO,
        Stretch::One,
    );
    own.face.list = next;
    assert_eq!(raster_step(&mut stage, &own, &mut out), Stepped::Drawn);
    let mut atlas = Atlas::new();
    let slot = atlas
        .slot_at(
            &second[0],
            FaceIx::PRIMARY,
            fira_a,
            own.size,
            Phase::ZERO,
            Stretch::One,
        )
        .expect("a slot");
    let cells = usize::from(slot.w.0) * usize::from(slot.h.0);
    assert_eq!(
        &out.coverage[..cells],
        placed(&atlas, &slot).as_slice(),
        "drawn from its own list's face"
    );
}
