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

/// An output with room for any glyph of the cell size.
fn room() -> RasterOut {
    RasterOut::room_for(baud_font::Extent::new(Px::of(256), Px::of(256)))
}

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
    let mut out = room();
    let mut compared = 0;
    for c in 0x21..0x7f {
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
    let mut out = room();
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

/// Whether a test worker answers the jobs it takes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Answers {
    /// Each job, at the next take.
    Each,
    /// None: the jobs are taken and dropped.
    Never,
}

/// A worker's frame end over a pool of outputs: a job takes a free output,
/// is drawn into it as it is pushed and answered at the next take, which
/// frees the output again; with no output free the push answers full.
/// `Never` takes jobs and never answers.
struct InPlace {
    stage: RasterStage<'static, 'static>,
    free: Vec<RasterOut>,
    ready: Vec<(CellKey, RasterOut)>,
    answers: Answers,
    jobs: std::rc::Rc<std::cell::RefCell<Vec<RasterJob>>>,
}

impl baud_render::RasterFrame for InPlace {
    fn push(&mut self, job: RasterJob) -> baud_render::Pushed {
        let Some(mut out) = self.free.pop() else {
            return baud_render::Pushed::Full;
        };
        self.jobs.borrow_mut().push(job);
        if self.answers == Answers::Each {
            raster_step(&mut self.stage, &job, &mut out);
            self.ready.push((job.key, out));
        }
        baud_render::Pushed::Queued
    }

    fn take(&mut self, place: &mut dyn FnMut(baud_render::Rastered<'_>)) {
        let ready = std::mem::take(&mut self.ready);
        for (key, mut out) in ready {
            place(baud_render::Rastered { key, out: &mut out });
            self.free.push(out);
        }
    }

    fn wait(&mut self, _: baud_render::WaitBudget) -> baud_render::Waited {
        match self.answers {
            Answers::Never => baud_render::Waited::Late,
            Answers::Each => baud_render::Waited::Woken,
        }
    }
}

/// Faces for the life of the test binary, as a worker's stage holds them.
fn leaked(path: &str) -> &'static [Face<'static>] {
    let data: &'static [u8] = Box::leak(repo_file(path).into_boxed_slice());
    Box::leak(Box::new([Face::parse(data).expect("the face")]))
}

const MONO: &str = "crates/baud-app/fonts/jetbrains-mono/JetBrainsMono-Regular.ttf";

fn renderer(faces: &'static [Face<'static>]) -> baud_render::Renderer<'static, 'static> {
    baud_render::Renderer::new(
        baud_render::Stack::new(faces).expect("a stack"),
        baud_render::PxSize::of(PX).expect("a size"),
        baud_render::Theme::dark(),
        baud_render::Blend::Native,
        baud_domain::Cols::of_index(20),
        baud_domain::Rows::of_index(4),
    )
    .expect("a renderer")
}

/// A link over `faces` with eight outputs of room for any glyph, that
/// records each job pushed.
fn link(
    faces: &'static [Face<'static>],
    answers: Answers,
) -> (
    Box<InPlace>,
    std::rc::Rc<std::cell::RefCell<Vec<RasterJob>>>,
) {
    link_over(faces, answers, (0..8).map(|_| room()).collect())
}

/// A link over `faces` whose pool is `free`.
fn link_over(
    faces: &'static [Face<'static>],
    answers: Answers,
    free: Vec<RasterOut>,
) -> (
    Box<InPlace>,
    std::rc::Rc<std::cell::RefCell<Vec<RasterJob>>>,
) {
    let jobs = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let l = InPlace {
        stage: RasterStage::new(faces, FaceList::FIRST),
        free,
        ready: Vec::new(),
        answers,
        jobs: jobs.clone(),
    };
    (Box::new(l), jobs)
}

fn budget() -> baud_render::WaitBudget {
    baud_render::WaitBudget::within(std::time::Duration::from_millis(4))
}

/// **A new glyph is drawn off the frame and placed by the wait**: with a
/// link lent, a glyph the frame meets for the first time is handed to the
/// worker, not rasterised by the atlas; the wait places its answer, and the
/// glyph's slot then holds the bytes the atlas draws for it on a renderer
/// with no link.
#[test]
fn a_new_glyph_is_not_rasterised_on_the_frame() {
    let faces = leaked(MONO);
    let mut r = renderer(faces);
    let (l, jobs) = link(faces, Answers::Each);
    r.offload(l, budget());
    let span = baud_render::CellSpan::One;
    let style = baud_render::TextFace::default();
    let a = Codepoint::new(0x41).expect("A");
    let first = r.single(a, style, span).expect("A is drawn");
    assert!(first.slot.is_none(), "pending until the wait places it");
    assert_eq!(jobs.borrow().len(), 1, "handed to the worker");
    let mut backing = baud_render::GlyphMap::backing();
    let mut map = baud_render::GlyphMap::over(&mut backing);
    let generation = map.generation();
    let waits = map.wait_glyphs(&mut r);
    assert_ne!(
        map.generation(),
        generation,
        "the landing moves the map's generation"
    );
    assert_eq!(waits.inline.value(), 0, "nothing drawn on the frame");
    assert_eq!(
        r.atlas_stats().rasterised.value(),
        0,
        "the atlas rasterised nothing"
    );
    let placed_slot = r.single(a, style, span).expect("A").slot.expect("placed");
    assert_eq!(jobs.borrow().len(), 1, "placed once, not handed again");
    let mut plain = renderer(faces);
    let inline_slot = plain
        .single(a, style, span)
        .expect("A")
        .slot
        .expect("drawn inline");
    assert_eq!(
        plain.atlas_stats().rasterised.value(),
        1,
        "the premise: inline rasterises"
    );
    assert_eq!(
        placed(r.atlas(), &placed_slot),
        placed(plain.atlas(), &inline_slot),
        "the worker's glyph is the inline one"
    );
    assert_eq!(
        (placed_slot.left, placed_slot.top),
        (inline_slot.left, inline_slot.top)
    );
}

/// **A worker that does not answer makes the wait late, and the frame
/// returns**: the job is taken and never answered; the wait counts one late
/// and returns, the glyph still pending and drawn by no one on the frame.
#[test]
fn a_skipped_step_is_late_and_the_frame_returns() {
    let faces = leaked(MONO);
    let mut r = renderer(faces);
    let (l, jobs) = link(faces, Answers::Never);
    r.offload(l, budget());
    let single = r
        .single(
            Codepoint::new(0x42).expect("B"),
            baud_render::TextFace::default(),
            baud_render::CellSpan::One,
        )
        .expect("B");
    assert!(
        single.slot.is_none() && jobs.borrow().len() == 1,
        "the premise: handed on"
    );
    let mut backing = baud_render::GlyphMap::backing();
    let mut map = baud_render::GlyphMap::over(&mut backing);
    let waits = map.wait_glyphs(&mut r);
    assert_eq!(waits.late.value(), 1, "one wait ran out");
    assert_eq!(waits.waited.value(), 0, "no answer arrived");
    assert_eq!(
        r.atlas_stats().rasterised.value(),
        0,
        "not drawn on the frame"
    );
}

/// **A colour glyph with a link lent is drawn on the frame and counted**:
/// the emoji face's glyph is a colour copy, which stays on the frame in
/// this commit, and counts once in `inline_colour`; no job is handed on.
#[test]
fn a_colour_glyph_with_a_link_counts_inline_colour() {
    let mono: &'static [u8] = Box::leak(repo_file(MONO).into_boxed_slice());
    let noto: &'static [u8] = Box::leak(
        repo_file("crates/baud-font/tests/fonts/NotoColorEmoji-subset.ttf").into_boxed_slice(),
    );
    let faces: &'static [Face<'static>] = Box::leak(Box::new([
        Face::parse(mono).expect("JetBrains Mono"),
        Face::parse(noto).expect("the emoji subset"),
    ]));
    let mut r = renderer(faces);
    let (l, jobs) = link(faces, Answers::Each);
    r.offload(l, budget());
    let cp = (0x80..=0x10_ffff)
        .filter_map(Codepoint::new)
        .find(|&c| faces[1].glyph(c).is_some() && faces[0].glyph(c).is_none())
        .expect("an emoji the subset carries");
    let single = r
        .single(
            cp,
            baud_render::TextFace::default(),
            baud_render::CellSpan::Two,
        )
        .expect("the emoji");
    assert!(single.slot.is_some(), "copied on the frame");
    assert_eq!(
        r.glyph_waits().inline_colour.value(),
        1,
        "counted inline_colour"
    );
    assert!(jobs.borrow().is_empty(), "no job handed on");
}

/// **A face-list change with the link in place names the new list**: the
/// stack handed as the next list, every job after carries it, never the old.
#[test]
fn a_job_after_a_face_list_change_names_the_new_list() {
    let faces = leaked(MONO);
    let mut r = renderer(faces);
    let (l, jobs) = link(faces, Answers::Never);
    r.offload(l, budget());
    let next = FaceList::FIRST.next();
    let stack = baud_render::Stack::new(faces)
        .expect("a stack")
        .handed(next);
    r.restack(stack, baud_render::PxSize::of(PX).expect("a size"))
        .expect("restacked");
    r.single(
        Codepoint::new(0x43).expect("C"),
        baud_render::TextFace::default(),
        baud_render::CellSpan::One,
    );
    let named: Vec<FaceList> = jobs.borrow().iter().map(|j| j.face.list).collect();
    assert_eq!(named, vec![next], "the job names the new list");
}

/// **A full pool draws the rest on the frame, and nothing waits**: a pool
/// of two outputs, four new glyphs; the first two are handed to the worker,
/// and the other two, finding no output free, are drawn on the frame at
/// once and counted in `inline`, with no job handed on for them.
#[test]
fn a_full_pool_rasterises_inline_and_never_blocks() {
    let faces = leaked(MONO);
    let mut r = renderer(faces);
    let (l, jobs) = link_over(faces, Answers::Each, vec![room(), room()]);
    r.offload(l, budget());
    let style = baud_render::TextFace::default();
    let span = baud_render::CellSpan::One;
    let slots: Vec<bool> = "WXYZ"
        .chars()
        .map(|c| {
            let cp = Codepoint::new(u32::from(c)).expect("a codepoint");
            r.single(cp, style, span).expect("drawn").slot.is_some()
        })
        .collect();
    assert_eq!(
        slots,
        [false, false, true, true],
        "two handed on, two drawn on the frame"
    );
    assert_eq!(jobs.borrow().len(), 2, "no job handed on past the pool");
    assert_eq!(r.glyph_waits().inline.value(), 2, "the two counted inline");
    assert_eq!(
        r.atlas_stats().rasterised.value(),
        2,
        "and rasterised by the atlas"
    );
}

/// **A glyph larger than an output's room is drawn on the frame**: one
/// output with room for a mask of two by two pixels; the worker answers the
/// glyph too big, and the wait draws it on the frame, counted in `inline`.
#[test]
fn an_oversized_glyph_rasterises_inline() {
    let faces = leaked(MONO);
    let mut r = renderer(faces);
    let tiny = RasterOut::room_for(baud_font::Extent::new(Px::of(2), Px::of(2)));
    let (l, jobs) = link_over(faces, Answers::Each, vec![tiny]);
    r.offload(l, budget());
    let w = Codepoint::new(0x57).expect("W");
    let style = baud_render::TextFace::default();
    let span = baud_render::CellSpan::One;
    assert!(
        r.single(w, style, span).expect("W").slot.is_none(),
        "handed to the worker"
    );
    assert_eq!(jobs.borrow().len(), 1, "the premise: one job");
    let mut backing = baud_render::GlyphMap::backing();
    let mut map = baud_render::GlyphMap::over(&mut backing);
    let waits = map.wait_glyphs(&mut r);
    assert_eq!(waits.inline.value(), 1, "drawn on the frame");
    assert_eq!(r.atlas_stats().rasterised.value(), 1, "by the atlas");
    assert!(
        r.single(w, style, span).expect("W").slot.is_some(),
        "placed"
    );
}
