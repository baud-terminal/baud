//! **The Linux driver's GPU arm**: a terminal's frame built as the cell
//! path's (`baud_render::cell_frame::build`), drawn into one of two exported
//! targets ([`Gpu::draw_cells`]) and handed back for `present_dmabuf` -- or
//! refused, so the driver draws it on the CPU arm as before.
//!
//! **What takes the CPU arm**, each counted ([`Cpu`]): a cell pipeline still
//! building, a trail's among them, which is never waited for -- its build
//! runs on the worker and wakes the loop through [`Presenter::ready_fd`];
//! and an image on screen, which the cell path does not draw. A smear, an
//! effect trail and the fireworks are drawn in the cell pass by their own
//! stages. A frame on
//! the CPU arm leaves both targets lacking what it changed
//! ([`Presenter::drawn_elsewhere`]).
//!
//! **A frame with no free target is owed** ([`Frame::Owed`]): both are the
//! compositor's, which is behind, and a CPU frame is the costliest answer.
//! The rows stay owed to the next frame drawn. A target is the compositor's
//! from the frame shown into it until its release -- the `wl_buffer.release`
//! of a frame shown without points ([`Presenter::released`]), or its release
//! point reached for one shown with points, which a descriptor the loop
//! polls says ([`Presenter::release_fd`]).
//!
//! **One frame flies at a time** ([`Frame::Busy`]): where the target has a
//! timeline, the frame's own submission signals its acquire point, nothing
//! waits for it, and its end is a sync file the loop polls
//! ([`Presenter::done_fd`]); a frame asked for meanwhile is owed and drawn
//! once it lands ([`Presenter::land`]). Without points the end is put on the
//! target's dmabuf as its write fence, which the compositor's reads wait on;
//! where the device or the targets take no sync file, or the device is a CPU
//! device, whose export of one returns only once the frame has ended, a
//! frame is finished before it is shown, counted ([`Flies`],
//! [`Counts::waited`]). An end exported as `-1`, a semaphore already
//! signalled, is a frame finished at its export, counted
//! ([`Counts::signalled`]).
//!
//! The driver passes no smooth scroll: no pan and no leaving row
//! ([`Inputs`]).

use crate::cells::{
    Caret, CellDraw, CellLast, CellMemory, CellSizes, CellSlices, Cu, CursorKind, End, Finish,
    Landing, MapSide, Met, ShapeDraw, TrailU, Uploads,
};
use crate::chrome::Chrome;
use crate::damage::{TARGETS, TargetIx};
use crate::frame::{Failed, Gpu, Target, Timeline};
use crate::lend::{Arm, Elems};
use crate::pipeline::{Blend as PipeBlend, Fragment, Fx, Pipelines, Skipped};
use crate::sheets::Sheets;
use baud_core::{Seal, Term};
use baud_domain::{Cols, FrameDamage, PackedCell, Row, RowExtent, Rows, WholeWhy};
use baud_font::Px as FontPx;
use baud_present_wayland::dmabuf::Point;
use baud_present_wayland::{Changed, Px};
use baud_render::cell_frame::{CellInputs, CellParts, build_with};
use baud_render::screens::{SETS, Screens, SetIx};
use baud_render::{
    BaseStamp, Candidate, Composition, Damage, GlyphMap, Instance, Kind, Leaving, Lent, MapKept,
    Overlay, Redraw, Renderer, SelectedSpan, StyleStamp,
};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

/// The cell path's pipelines, every one a frame may draw through.
const CELL_PIPES: [(Fragment, PipeBlend); 5] = [
    (Fragment::CellBg, PipeBlend::Replace),
    (Fragment::CellGlyph, PipeBlend::Normal),
    (Fragment::CellShape, PipeBlend::Normal),
    (Fragment::Glyph, PipeBlend::Normal),
    (Fragment::CellRing, PipeBlend::Normal),
];

/// Why a frame is drawn on the CPU arm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cpu {
    /// A cell pipeline is still building.
    Building,
    /// An image is on screen.
    Images,
    /// A trail's records that no stage of this path draws: none of the
    /// smear, the effects and the fireworks.
    Trail,
}

/// What [`Presenter::frame`] did with a frame.
#[derive(Debug, PartialEq, Eq)]
pub enum Frame {
    /// Drawn into `target`, for `present_dmabuf` with
    /// [`Presenter::damage`] and [`Presenter::points`].
    Drew(TargetIx),
    /// No target is free: nothing drawn, the rows owed.
    Owed,
    /// The frame before is still in flight: nothing drawn, the rows owed,
    /// and the frame drawn when it lands ([`Presenter::land`]).
    Busy,
    /// The CPU arm draws it.
    Cpu(Cpu),
    /// **Nothing changed of the frame the surface shows, and nothing is
    /// owed**: nothing drawn, submitted or presented, and no frame
    /// callback to wait for.
    Same,
}

/// How often each arm was taken.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub drew: Skipped,
    pub owed: Skipped,
    pub busy: Skipped,
    /// Frames that were the one the surface shows ([`Frame::Same`]).
    pub same: Skipped,
    pub building: Skipped,
    pub images: Skipped,
    pub trail: Skipped,
    /// Frames drawn and finished on the CPU before they returned
    /// ([`Flies::Waits`], or an end the device or the target refused for
    /// that frame).
    pub waited: Skipped,
    /// Frames whose end exported as `-1`, the answer for a semaphore
    /// already signalled: finished by the time the export returned, met
    /// there rather than left in flight or waited for.
    pub signalled: Skipped,
    /// Frames owed to a release point with nothing to wake the loop when
    /// it is reached: no wake was made ([`crate::sys::wake_at`] answered
    /// none), so the frame waits for the next thing that wakes the loop.
    pub unwoken: Skipped,
}

/// **Whether a frame drawn is left in flight**, answered once per target
/// set, or finished on the CPU before it is shown, and why.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flies {
    Yes,
    Waits(Why),
}

/// Why a frame is finished on the CPU before it is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// The device hands out no sync file for a frame's end.
    NoSyncFile,
    /// The device's export of a frame's end returns only once the frame
    /// has ended ([`crate::vk::SyncExport::WaitsForFrame`]): the frame is
    /// finished by the time it could fly.
    ExportWaits,
    /// Without points, the targets' dmabufs take no sync file
    /// ([`crate::sys::takes_sync_files`]), so nothing would make the
    /// compositor's reads wait for the frame.
    FenceRefused,
}

impl Flies {
    /// **Whether frames on `gpu` fly**, `targets` the dmabuf answer where
    /// frames carry no points: explicit sync needs only the device's sync
    /// file, implicit sync its targets' too, and neither flies where the
    /// device's export of that sync file waits for the frame. Targets that
    /// refuse a sync file are named before such an export: they keep a
    /// frame from flying on any device.
    fn of(gpu: &Gpu, targets: crate::sys::SyncFiles) -> Flies {
        use crate::choose::Sync;
        use crate::sys::SyncFiles;
        use crate::vk::{Has, SyncExport};
        match (gpu.sync_fd, gpu.choice.sync, targets, gpu.sync_export) {
            (Has::No, _, _, _) => Flies::Waits(Why::NoSyncFile),
            (_, Sync::Implicit, SyncFiles::Refused, _) => Flies::Waits(Why::FenceRefused),
            (_, _, _, SyncExport::WaitsForFrame) => Flies::Waits(Why::ExportWaits),
            (_, Sync::Explicit, _, SyncExport::Pending)
            | (_, Sync::Implicit, SyncFiles::Taken, SyncExport::Pending) => Flies::Yes,
        }
    }
}

/// **Whether a frame was asked for while the one before flew**, so its
/// landing owes the loop a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owes {
    Frame,
    Nothing,
}

/// **What a frame is built from beyond the terminal and the renderer**: the
/// view's look back, the selection and the composition. No pan and no
/// leaving row: the Linux driver draws none.
pub struct Inputs<'i> {
    pub back: Rows,
    pub highlight: Option<SelectedSpan>,
    pub composition: &'i Option<Composition>,
}

/// Who holds a target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Holder {
    /// Free to draw into.
    Us,
    /// Drawn and not yet shown.
    Drawn,
    /// Shown without points, until its release.
    Compositor,
    /// Shown with points, until the release point.
    Until(Point),
}

/// One of the two targets, and its timeline where frames are synchronised
/// explicitly.
struct Slot {
    target: Target,
    timeline: Option<Timeline>,
    holder: Holder,
    /// The last point signalled or waited on this target's timeline.
    point: Point,
    /// The acquire point the frame drawn into it signals, and the release
    /// point after it, until the frame is shown ([`Presenter::points`]).
    points: Option<(Point, Point)>,
}

/// **The cell path's state from frame to frame, apart from the device**:
/// the glyph map, the overlay, each set's screen, table and lending, the
/// records and grounds a frame builds, and the frame drawn last. The
/// slices a frame is built into are lent to each [`CellState::build`].
pub struct CellState {
    /// The glyph map without its entries, resumed over the entries each
    /// frame is lent; none only while a build holds it.
    map: Option<MapKept>,
    exceptions: Overlay,
    screens: Screens,
    stamps: [StyleStamp; SETS],
    lending: [Lent; SETS],
    candidates: Vec<Candidate>,
    records: Vec<Instance>,
    grounds: Vec<Instance>,
    lent_used: Vec<RowExtent>,
    used: Vec<RowExtent>,
    /// What the frame drawn last was handed, for the next to be compared
    /// with: none before the first, and none after a frame made ready and
    /// not drawn ([`Prepared::commit`]).
    pub(crate) last: Option<Box<CellLast>>,
    /// The builds that made a frame ready to draw.
    #[cfg(feature = "gate-count")]
    built: baud_render::Tally,
}

/// **What [`CellState::build`] made of a frame**: the cell path's, ready to
/// draw, or the CPU arm's and why.
///
/// It moves once a frame, from the build to its caller, which draws the frame
/// ready in place: held whole rather than boxed, so a frame allocates nothing
/// for it.
#[allow(clippy::large_enum_variant)]
pub enum Built<'f> {
    Cells(Prepared<'f>),
    Cpu(Cpu),
}

/// **A cell frame ready to draw** ([`Gpu::draw_cells`]): what it draws
/// from, through the slices it was built into, what it read off the
/// renderer, what it changed of the frame drawn last, and the last frame it
/// becomes once drawn ([`Prepared::commit`]).
pub struct Prepared<'f> {
    pub(crate) input: CellDraw<'f>,
    pub(crate) grid: (Cols, Rows),
    /// The images placed, which the cell path does not draw.
    pub(crate) images: u64,
    pub(crate) cu: Cu,
    pub(crate) kind: CursorKind,
    pub(crate) metrics: baud_render::Metrics,
    pub(crate) frame_px: (FontPx, FontPx),
    pub(crate) framed: Chrome,
    /// The mask and colour sheets' sides.
    pub(crate) side: (f32, f32),
    pub(crate) shape_draw: ShapeDraw,
    /// The rows a glyph reaches past its own, up and down.
    pub(crate) reach: (usize, usize),
    /// How many of `next`'s strip records are the strip's marks, before the
    /// word wrap's.
    pub(crate) strip_len: usize,
    pub(crate) changed: Redraw,
    pub(crate) trail: Option<TrailU>,
    pub(crate) grid_w: Px,
    pub(crate) based: BaseStamp,
    /// Whether the frame's build drew into the atlas.
    pub(crate) cold: baud_render::Cold,
    /// Whether its `CU` is the last committed frame's.
    pub(crate) caret: crate::cells::Caret,
    pub(crate) next: Box<CellLast>,
    pub(crate) slot: &'f mut Option<Box<CellLast>>,
}

impl CellState {
    /// **The state of a cell path whose glyph map, split from its entries,
    /// is `map`**, before its first frame.
    pub fn new(map: MapKept) -> CellState {
        CellState {
            map: Some(map),
            exceptions: Overlay::new(),
            screens: Screens::ringed(),
            stamps: [StyleStamp::default(); SETS],
            lending: core::array::from_fn(|_| Lent::default()),
            candidates: Vec::new(),
            records: Vec::new(),
            grounds: Vec::new(),
            lent_used: Vec::new(),
            used: Vec::new(),
            last: None,
            #[cfg(feature = "gate-count")]
            built: baud_render::Tally::default(),
        }
    }

    /// **`term`'s frame built for the cell path** through `renderer` under
    /// `seal`, into the slices `lent`: the frame fitted, the selection,
    /// composition and images placed; the CPU arm's where an image is on
    /// screen or `ready` answers one; else the lights placed, the cursor
    /// found, the frame built into set 0 off `damage` -- the whole, or what
    /// `renderer` reads off `term` -- and made ready to draw into a target
    /// of `size` ([`Prepared::of`]).
    #[allow(clippy::too_many_arguments)]
    pub fn build<'f>(
        &'f mut self,
        lent: CellSlices<'f>,
        renderer: &mut Renderer<'_, '_>,
        term: &impl baud_domain::TermRead,
        seal: Seal,
        inputs: &Inputs<'_>,
        damage: Damage,
        size: (FontPx, FontPx),
        ready: impl FnOnce(&Renderer<'_, '_>) -> Option<Cpu>,
    ) -> Result<Built<'f>, Failed> {
        renderer.fit(term);
        renderer.set_highlight(inputs.highlight);
        renderer.set_composition(inputs.composition.as_ref());
        renderer.set_image_places(term, inputs.back);
        if !renderer.image_placements().is_empty() {
            return Ok(Built::Cpu(Cpu::Images));
        }
        if let Some(cpu) = ready(renderer) {
            return Ok(Built::Cpu(cpu));
        }
        renderer.place_lights(term);
        let live_screen = term.looking_back(inputs.back).index() == 0;
        let style = term.cursor_style();
        let status = term
            .status_line()
            .and_then(|l| l.cursor)
            .map(|c| (Row::from_index(term.geometry().1.index()), c, style));
        let live = status.filter(|_| live_screen).or_else(|| {
            (term.cursor_visible() && live_screen).then(|| {
                let (row, col) = term.cursor();
                (row, col, style)
            })
        });
        let cell_inputs = CellInputs {
            back: inputs.back,
            live,
            composition: inputs.composition,
            highlight: renderer.highlight(),
            leaving: Leaving::None,
            pan: FontPx::of(0),
        };
        let damage = match damage {
            Damage::Full => FrameDamage::Whole(WholeWhy::Requested),
            Damage::Incremental => renderer.damage(term, inputs.back),
        };
        let CellSlices {
            mut copies,
            mut styles,
            mut overlay,
            maps: [first, _],
        } = lent;
        let (Some(entries), Some(kept)) = (first, self.map.take()) else {
            return Err(Failed::Outside);
        };
        let mut map = GlyphMap::resume(entries, kept);
        let frame = build_with(
            renderer,
            term,
            seal,
            &damage,
            &cell_inputs,
            &mut CellParts {
                map: &mut map,
                exceptions: &mut self.exceptions,
                screens: &mut self.screens,
                copies_mem: &mut copies,
                styles_mem: &mut styles,
                overlay_mem: &mut overlay,
                style_stamps: &mut self.stamps,
                lent: &mut self.lending,
                candidates: &mut self.candidates,
                records: &mut self.records,
                grounds: &mut self.grounds,
                lent_used: &mut self.lent_used,
            },
            &mut self.used,
            || Some(SetIx(0)),
        );
        let (reach, map_gen) = (map.reach(), map.generation());
        let (entries, kept) = map.into_parts();
        self.map = Some(kept);
        let (Some(frame), Some(kept)) = (frame, self.map.as_ref()) else {
            return Err(Failed::Outside);
        };
        let at = frame.at.0;
        let (Some(cells), Some(styles), Some(overlay)) = (
            copies.into_iter().nth(at),
            styles.into_iter().nth(at),
            overlay.into_iter().nth(at),
        ) else {
            return Err(Failed::Outside);
        };
        let input = CellDraw {
            set: frame.at,
            stride: term.stride(),
            rotation: frame.rot,
            ring: frame.ring,
            cursor: frame.cursor,
            cursor_drawn: self.exceptions.cursor_drawn(),
            highlight: renderer.highlight(),
            records: &self.records,
            grounds: &self.grounds,
            under: self.exceptions.under(),
            chrome: frame.chrome,
            slide: None,
            table: self.stamps[at],
            reach,
            map: (&*entries, MapSide::First),
            screen: self.screens.now(),
            grid_written: self.screens.written(SetIx(at)),
            styles_written: self.screens.styles_written(SetIx(at)),
            overlay,
            cells,
            styles,
            moving: (Elems(frame.moving.0), Elems(frame.moving.1)),
            map_gen,
            map_written: kept.written(),
        };
        let mut prepared = Prepared::with(renderer, input, size, &mut self.last);
        prepared.cold = frame.cold;
        #[cfg(feature = "gate-count")]
        self.built.bump();
        Ok(Built::Cells(prepared))
    }

    /// **How many builds made a frame ready to draw.**
    #[cfg(feature = "gate-count")]
    pub fn built(&self) -> baud_render::Tally {
        self.built
    }
}

/// **The CPU arm's frame where `renderer` holds a trail** that no stage of
/// the cell path draws, or one whose stage is still building; none where
/// the cell path draws it. A smear, an effect and the fireworks are drawn
/// in the cell pass by their own stages, which a frame never waits for.
fn trail_arm(gpu: &Gpu, pipes: &mut Pipelines, renderer: &Renderer<'_, '_>) -> Option<Cpu> {
    let trail = renderer
        .trail()
        .iter()
        .any(|r| matches!(r.kind, Kind::Quad | Kind::Band | Kind::Particle));
    if !trail {
        return None;
    }
    let needs: Vec<(Fragment, PipeBlend)> = match (
        renderer.fireworks_uniform([0.0; 2]),
        renderer.smear(),
        renderer.vfx(),
    ) {
        (Some(_), _, _) => vec![(Fragment::Fireworks, PipeBlend::Normal)],
        (None, Some(_), _) => vec![(Fragment::Quad, PipeBlend::Normal)],
        (None, None, Some(v)) => {
            let (fx, blend) = Fx::mixed(v.effect, renderer.trail_mix());
            gpu.passes(fx, blend)
                .into_iter()
                .map(|(fx, b)| (Fragment::Effect(fx), b))
                .collect()
        }
        (None, None, None) => return Some(Cpu::Trail),
    };
    let building = needs
        .iter()
        .filter(|(f, b)| pipes.ready(*f, *b).is_none())
        .count();
    (building > 0).then_some(Cpu::Building)
}

/// **The GPU arm's state**: the cell path's memory and its frame's parts,
/// as the macOS app holds them, and the two targets.
pub struct Presenter {
    pipes: Pipelines,
    mem: CellMemory,
    sheets: Sheets,
    cells: CellState,
    slots: Vec<Slot>,
    next: TargetIx,
    /// Whether the surface shows the last frame committed.
    surface: Surface,
    counts: Counts,
    /// What the last frame landed cost: the CPU's part, from its target in
    /// hand to its submission, and the GPU's pass (`timing.rs`), or with a
    /// wait from target to fence. What effect pacing weighs.
    cost: std::time::Duration,
    /// Whether the last frame landed's build drew into the atlas.
    cold: baud_render::Cold,
    /// The CPU's part of the frame in flight.
    cpu_cost: std::time::Duration,
    /// Whether the frame in flight's build drew into the atlas.
    cpu_cold: baud_render::Cold,
    /// Whether a frame was asked for while the one in flight flew.
    owes: Owes,
    /// Whether a frame drawn flies, answered when the targets are made.
    flies: Flies,
    /// Readable once a release point a frame is owed to is reached.
    release: Option<OwnedFd>,
}

impl Presenter {
    /// **The arm for a terminal like `term`**, its memory on the arm the
    /// device's heaps allow, and no target yet ([`Presenter::fit`]).
    pub fn new(gpu: &Gpu, term: &Term<'_>) -> Result<Presenter, Failed> {
        let pipes = Pipelines::new(gpu)?;
        // **Every set holds the largest grid the storage is provisioned
        // for**: as many rows as a resize can grow to
        // (`Term::row_capacity`), each the pitch wide, which no width can
        // pass. A window that grows after the arm starts draws into the
        // memory it has, the status line's row included.
        let rows = term.row_capacity();
        let cols = baud_domain::Cols::of_index(term.stride().index());
        let sizes = CellSizes {
            cols,
            rows,
            stride: term.stride(),
            styles: Elems(baud_render::cell_styles_len(term, cols, rows).0),
        };
        // The copies, the larger part of what the sets hold.
        let need =
            term.stride().index() * (rows.index() + 1) * core::mem::size_of::<PackedCell>() * SETS;
        let arm = gpu.arm(u64::try_from(need).unwrap_or(u64::MAX));
        // A failure part way destroys what the steps before it made: the
        // memory when the glyph map or the sheets fail, the pipelines when
        // anything after them does.
        let made = CellMemory::new(gpu, &pipes, arm, sizes).and_then(|mut mem| {
            let map = mem
                .lease()
                .and_then(|lease| lease.lend().0.take_map(MapSide::First))
                .map(|m| GlyphMap::over(m).into_parts().1)
                .ok_or(Failed::Outside);
            let held = map.and_then(|m| Ok((m, gpu.sheets(&baud_domain::contrast::CURVES[..])?)));
            match held {
                Ok((map, sheets)) => Ok((mem, sheets, map)),
                Err(e) => {
                    mem.destroy(gpu);
                    Err(e)
                }
            }
        });
        let (mem, sheets, map) = match made {
            Ok(made) => made,
            Err(e) => {
                pipes.destroy();
                return Err(e);
            }
        };
        Ok(Presenter {
            pipes,
            mem,
            sheets,
            cells: CellState::new(map),
            slots: Vec::new(),
            next: TargetIx(0),
            surface: Surface::Behind,
            counts: Counts::default(),
            cost: std::time::Duration::ZERO,
            cold: baud_render::Cold::No,
            cpu_cost: std::time::Duration::ZERO,
            cpu_cold: baud_render::Cold::No,
            owes: Owes::Nothing,
            // Until the targets answer, a frame without points waits.
            flies: Flies::of(gpu, crate::sys::SyncFiles::Refused),
            release: None,
        })
    }

    /// **Two targets of `size`**, made anew when they are not that size:
    /// whether they were, so the driver imports each ([`Presenter::target`]).
    /// A new target holds no frame and draws its first whole.
    pub fn fit(&mut self, gpu: &Gpu, size: (Px, Px)) -> Result<Remade, Failed> {
        if self.slots.len() == TARGETS
            && self
                .slots
                .iter()
                .all(|s| (s.target.width, s.target.height) == size)
        {
            return Ok(Remade::No);
        }
        // A target the frame in flight draws into stays until it lands.
        if self.land(gpu)? == Landing::Flying {
            self.counts.busy.0 += 1;
            self.owes = Owes::Frame;
            return Ok(Remade::Busy);
        }
        self.drop_slots(gpu);
        // Both targets or none: a failure part way drops what was made.
        if let Err(e) = self.make_slots(gpu, size) {
            self.drop_slots(gpu);
            return Err(e);
        }
        self.next = TargetIx(0);
        Ok(Remade::Yes)
    }

    /// Both targets made, each with its timeline where frames carry points;
    /// a failure part way leaves the ones made in `slots`.
    fn make_slots(&mut self, gpu: &Gpu, size: (Px, Px)) -> Result<(), Failed> {
        for _ in 0..TARGETS {
            let target = gpu.target(size.0, size.1)?;
            let timeline = match gpu.choice.sync {
                crate::choose::Sync::Explicit => match gpu.timeline() {
                    Ok(tl) => Some(tl),
                    Err(e) => {
                        gpu.drop_target(target);
                        return Err(e);
                    }
                },
                crate::choose::Sync::Implicit => None,
            };
            self.slots.push(Slot {
                target,
                timeline,
                holder: Holder::Us,
                point: Point(0),
                points: None,
            });
        }
        // Asked of one target: both are made alike, on one device.
        let takes = match (gpu.choice.sync, self.slots.first()) {
            (crate::choose::Sync::Implicit, Some(s)) => {
                crate::sys::takes_sync_files(s.target.plane().fd)
            }
            _ => crate::sys::SyncFiles::Refused,
        };
        #[cfg(feature = "test-hooks")]
        let takes = gpu.hooks.sync_files(takes);
        self.flies = Flies::of(gpu, takes);
        Ok(())
    }

    /// Target `k`, for the driver to import, and its timeline's fd.
    pub fn target(&self, k: TargetIx) -> Option<(&Target, Option<&Timeline>)> {
        self.slots
            .get(k.0)
            .map(|s| (&s.target, s.timeline.as_ref()))
    }

    /// **The frame drawn into target `k`**, built from `term` through
    /// `renderer` under `seal`: the CPU arm's where a pipeline builds or the
    /// frame shows what the cell path does not draw, owed where no target
    /// is free, else drawn.
    pub fn frame(
        &mut self,
        gpu: &Gpu,
        renderer: &mut Renderer<'_, '_>,
        term: &Term<'_>,
        seal: Seal,
        inputs: &Inputs<'_>,
    ) -> Result<Frame, Failed> {
        // One frame flies at a time: nothing the one in flight reads is
        // written, and asked meanwhile, a frame is owed and never waited for.
        if self.land(gpu)? == Landing::Flying {
            self.counts.busy.0 += 1;
            self.owes = Owes::Frame;
            return Ok(Frame::Busy);
        }
        let building = CELL_PIPES
            .iter()
            .filter(|(f, b)| self.pipes.ready(*f, *b).is_none())
            .count();
        if building > 0 {
            self.counts.building.0 += 1;
            return Ok(Frame::Cpu(Cpu::Building));
        }
        let Some(k) = self.free(gpu)? else {
            self.counts.owed.0 += 1;
            self.wake_at_release(gpu);
            return Ok(Frame::Owed);
        };
        // The frame's cost runs from here, a target in hand, to its fence.
        let started = std::time::Instant::now();
        let size = {
            let t = &self.slots[k.0].target;
            (FontPx::of(t.width.0), FontPx::of(t.height.0))
        };
        let pipes = &mut self.pipes;
        // The lease is there: the frame in flight landed above.
        let Some(lease) = self.mem.lease() else {
            return Err(Failed::Outside);
        };
        let (slices, mut launch) = lease.lend();
        let built = self.cells.build(
            slices,
            renderer,
            term,
            seal,
            inputs,
            Damage::Incremental,
            size,
            |r| trail_arm(gpu, pipes, r),
        )?;
        let prepared = match built {
            Built::Cells(prepared) => prepared,
            Built::Cpu(cpu) => {
                let counted = match cpu {
                    Cpu::Images => &mut self.counts.images,
                    Cpu::Trail => &mut self.counts.trail,
                    Cpu::Building => &mut self.counts.building,
                };
                counted.0 += 1;
                return Ok(Frame::Cpu(cpu));
            }
        };
        // **The frame the surface shows already**: committed, so the next is
        // compared with it, and neither drawn nor presented.
        let facts = (
            &prepared.changed,
            self.surface,
            launch.uploads(&prepared.input),
            prepared.cold,
            prepared.caret,
        );
        if sameness(facts).is_ok() {
            launch.given_unchanged(&prepared.input);
            prepared.commit();
            self.counts.same.0 += 1;
            return Ok(Frame::Same);
        }
        let slot = &mut self.slots[k.0];
        // The acquire point is the frame's own submission's to signal, so
        // the compositor reads the target once the GPU has drawn it; the
        // release point is the one after.
        let points = slot
            .timeline
            .as_ref()
            .map(|tl| (tl, Point(slot.point.0 + 1)));
        // In flight where the compositor waits on the GPU itself: at the
        // acquire point, or without points on the target's write fence the
        // frame's end is put on (`Gpu::sync_file`); else finished before it
        // is shown.
        let finish = Finish {
            end: match self.flies {
                Flies::Yes => End::Fly,
                Flies::Waits(_) => End::Wait,
            },
            acquire: points,
        };
        let drawn = gpu.draw_cells(
            &mut self.pipes,
            launch,
            &mut self.sheets,
            &prepared,
            renderer.atlas_mut(),
            &slot.target,
            finish,
        )?;
        let cold = prepared.cold;
        prepared.commit();
        if let Some((_, acquire)) = points {
            slot.point = Point(acquire.0 + 1);
            slot.points = Some((acquire, slot.point));
        }
        slot.holder = Holder::Drawn;
        self.cpu_cost = started.elapsed();
        self.cpu_cold = cold;
        // A frame met before `draw_cells` returned costs what it took, and
        // is counted as waited for, or as finished by its export.
        match drawn.met {
            Met::Flying => {}
            Met::Waited => {
                (self.cost, self.cold) = (self.cpu_cost, self.cpu_cold);
                self.counts.waited.0 += 1;
            }
            Met::Signalled => {
                (self.cost, self.cold) = (self.cpu_cost, self.cpu_cold);
                self.counts.signalled.0 += 1;
            }
        }
        self.surface = Surface::Drawn(k);
        self.next = TargetIx((k.0 + 1) % TARGETS);
        self.counts.drew.0 += 1;
        // The frame a release point was owed is drawn.
        self.release = None;
        Ok(Frame::Drew(k))
    }

    /// **The screen as it stands made ready to draw**, off `term`'s window
    /// `back` lines up under `seal` (`cell_frame::prepare`): the atlas, the
    /// shaper's caches and the map warmed, no set written. What the driver
    /// calls on a map and a resize, before the first frame is asked for.
    /// Nothing is warmed while a frame flies: the map's entries are its.
    pub fn prepare(
        &mut self,
        renderer: &mut Renderer<'_, '_>,
        term: &Term<'_>,
        seal: Seal,
        back: Rows,
    ) {
        let Some(lease) = self.mem.lease() else {
            return;
        };
        let (mut slices, _) = lease.lend();
        let (Some(entries), Some(kept)) = (slices.take_map(MapSide::First), self.cells.map.take())
        else {
            return;
        };
        let mut map = GlyphMap::resume(entries, kept);
        baud_render::cell_frame::prepare(
            renderer,
            term,
            seal,
            back,
            &mut CellParts {
                map: &mut map,
                exceptions: &mut self.cells.exceptions,
                screens: &mut self.cells.screens,
                copies_mem: &mut slices.copies,
                styles_mem: &mut slices.styles,
                overlay_mem: &mut slices.overlay,
                style_stamps: &mut self.cells.stamps,
                lent: &mut self.cells.lending,
                candidates: &mut self.cells.candidates,
                records: &mut self.cells.records,
                grounds: &mut self.cells.grounds,
                lent_used: &mut self.cells.lent_used,
            },
        );
        self.cells.map = Some(map.into_parts().1);
    }

    /// **A wake for the frame owed**, where every target waits for its
    /// release point: one descriptor the kernel signals when any of them is
    /// reached ([`crate::sys::wake_at`]), registered once per owed frame. A
    /// target shown without points is freed by its `wl_buffer.release`,
    /// which wakes the loop itself. Refused, the frame waits for the next
    /// thing that wakes the loop, counted.
    fn wake_at_release(&mut self, gpu: &Gpu) {
        if self.release.is_some() {
            return;
        }
        let points: Vec<(BorrowedFd<'_>, Point)> = self
            .slots
            .iter()
            .filter_map(|s| match (s.holder, &s.timeline) {
                (Holder::Until(p), Some(tl)) => Some((tl.fd.as_fd(), p)),
                _ => None,
            })
            .collect();
        if points.is_empty() {
            return;
        }
        self.release = gpu
            .render_node()
            .and_then(|node| crate::sys::wake_at(node, &points));
        #[cfg(feature = "test-hooks")]
        if gpu.hooks.wakes() == crate::hooks::Wakes::Refused {
            self.release = None;
        }
        if self.release.is_none() {
            self.counts.unwoken.0 += 1;
        }
    }

    /// The descriptor a release point the frame owed waits for makes
    /// readable, for the loop to poll beside [`Presenter::done_fd`].
    pub fn release_fd(&self) -> Option<BorrowedFd<'_>> {
        self.release.as_ref().map(AsFd::as_fd)
    }

    /// **A release point the owed frame waited for is reached**, as
    /// [`Presenter::release_fd`] turned readable: the wake given up, and
    /// the frame owed.
    pub fn release_reached(&mut self) -> Owes {
        match self.release.take() {
            Some(_) => Owes::Frame,
            None => Owes::Nothing,
        }
    }

    /// **The frame in flight, met if it has finished** (`CellMemory::land`):
    /// its cost then the CPU's part and the GPU's pass. What the loop calls
    /// when [`Presenter::done_fd`] turns readable, and each frame first.
    pub fn land(&mut self, gpu: &Gpu) -> Result<Landing, Failed> {
        let landing = self.mem.land(gpu, &self.sheets)?;
        if landing == Landing::Landed {
            self.cost = self.cpu_cost + self.mem.times.pass;
            self.cold = self.cpu_cold;
        }
        Ok(landing)
    }

    /// **Whether a frame asked for while the one before flew is owed**, read
    /// once the frame in flight has landed, and cleared.
    pub fn owed_on_landing(&mut self) -> Owes {
        core::mem::replace(&mut self.owes, Owes::Nothing)
    }

    /// **Whether a frame drawn flies**, as the targets made last answered.
    pub fn flies(&self) -> Flies {
        self.flies
    }

    /// The frame in flight's end, readable once it has finished: for the
    /// loop to poll beside the pipeline builds' ([`Presenter::ready_fd`]).
    pub fn done_fd(&self) -> Option<BorrowedFd<'_>> {
        self.mem.done_fd()
    }

    /// **A free target**, the one after the last drawn first: one the
    /// compositor released, or whose release point is reached.
    fn free(&mut self, gpu: &Gpu) -> Result<Option<TargetIx>, Failed> {
        for i in 0..self.slots.len() {
            let k = (self.next.0 + i) % self.slots.len();
            let s = &mut self.slots[k];
            if let (Holder::Until(p), Some(tl)) = (s.holder, s.timeline.as_ref()) {
                if gpu.reached(tl)?.0 >= p.0 {
                    s.holder = Holder::Us;
                }
            }
            if matches!(s.holder, Holder::Us | Holder::Drawn) {
                return Ok(Some(TargetIx(k)));
            }
        }
        Ok(None)
    }

    /// **The points target `k`'s frame is shown with**, where frames are
    /// synchronised explicitly: its acquire point, which the frame's own
    /// submission signals once the GPU has drawn it, and its release point
    /// the one after. Taken once, by the present that shows it.
    pub fn points(&mut self, k: TargetIx) -> Option<(Point, Point)> {
        self.slots.get_mut(k.0)?.points.take()
    }

    /// **The rows the frame drawn last changed**, for `present_dmabuf`.
    pub fn damage(&self) -> Changed<'_> {
        self.mem.damage()
    }

    /// **The compositor took target `k`'s frame, or did not**: taken, the
    /// target is its until released; refused, its rows stay owed.
    pub fn shown(&mut self, k: TargetIx, shown: baud_present_wayland::DmabufShown) {
        let Some(s) = self.slots.get_mut(k.0) else {
            return;
        };
        match shown {
            baud_present_wayland::DmabufShown::Yes => {
                s.holder = match s.timeline {
                    Some(_) => Holder::Until(s.point),
                    None => Holder::Compositor,
                };
                if self.surface == Surface::Drawn(k) {
                    self.surface = Surface::Holds;
                }
            }
            _ => {
                s.holder = Holder::Us;
                self.mem.refused(&s.target);
                self.surface = Surface::Behind;
            }
        }
    }

    /// Target `k`'s buffer released: free to draw into again.
    pub fn released(&mut self, k: TargetIx) {
        if let Some(s) = self.slots.get_mut(k.0) {
            if s.holder == Holder::Compositor {
                s.holder = Holder::Us;
            }
        }
    }

    /// **A frame drawn on the CPU arm**: neither target holds it, so the
    /// next frame into each draws whole.
    pub fn drawn_elsewhere(&mut self) {
        self.surface = Surface::Behind;
        self.mem.drawn_elsewhere(Redraw::Whole);
    }

    /// The descriptor a finished pipeline build makes readable, for the
    /// loop's wait.
    pub fn ready_fd(&self) -> Option<BorrowedFd<'_>> {
        self.pipes.ready_fd()
    }

    /// **Whether a build finished since the last call**: a frame owed.
    pub fn finished(&mut self) -> crate::pipeline::Built {
        self.pipes.finished()
    }

    /// **What the last frame drawn cost the GPU** (`timing.rs`): its pass and,
    /// where it drew a trail, the trail's draws and their fragments.
    pub fn gpu_times(&self) -> crate::timing::GpuTimes {
        self.mem.times
    }

    /// **What the last frame landed cost**: the CPU's part and the GPU's
    /// pass, or with a wait from its target in hand to its fence.
    pub fn cost(&self) -> std::time::Duration {
        self.cost
    }

    /// **Whether the last frame landed's build drew into the atlas**: a
    /// cold build, whose cost is the atlas's.
    pub fn cold(&self) -> baud_render::Cold {
        self.cold
    }

    pub fn counts(&self) -> Counts {
        self.counts
    }

    /// **How many of its frames reached the cell path's build**
    /// ([`CellState::built`]).
    #[cfg(feature = "gate-count")]
    pub fn built(&self) -> baud_render::Tally {
        self.cells.built()
    }

    /// **The cell uniform the frame drawn last was drawn with**.
    pub fn uniforms(&self) -> crate::cells::Cu {
        self.mem.uniforms(SetIx(0))
    }

    /// **The memory types behind the lent slices its frames' builds read
    /// back** ([`CellMemory::read_back`]).
    #[cfg(feature = "test-hooks")]
    pub fn read_back(&self, gpu: &Gpu) -> Vec<(&'static str, crate::lend::SliceMemory)> {
        self.mem.read_back(gpu)
    }

    /// The pipelines, for a test to hold their builds.
    pub fn pipes(&self) -> &Pipelines {
        &self.pipes
    }

    /// **The arm its cell memory was made on**, from the device's heaps at
    /// the size of its terminal's copies.
    pub fn arm(&self) -> Arm {
        self.mem.arm()
    }

    fn drop_slots(&mut self, gpu: &Gpu) {
        self.surface = Surface::Behind;
        self.release = None;
        for s in self.slots.drain(..) {
            self.mem.forget(gpu, &s.target);
            if let Some(tl) = s.timeline {
                gpu.drop_timeline(tl);
            }
            gpu.drop_target(s.target);
        }
    }

    /// Everything destroyed, the frame in flight met first and the device
    /// idle.
    pub fn destroy(mut self, gpu: &Gpu) {
        // Teardown waits for the frame in flight: it is off the frame path.
        let _ = self.mem.settle(gpu, &self.sheets);
        self.drop_slots(gpu);
        self.mem.destroy(gpu);
        self.sheets.destroy(gpu);
        self.pipes.destroy();
    }
}

/// Whether [`Presenter::fit`] made the targets anew.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Remade {
    Yes,
    No,
    /// Not remade yet: the frame in flight draws into one of them, and a
    /// frame is owed when it lands.
    Busy,
}

/// **What the surface shows of the frames committed.**
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Surface {
    /// Not the last committed frame: none yet, refused, drawn elsewhere, or
    /// the targets made again.
    Behind,
    /// The last committed frame, drawn into this target and not yet taken.
    Drawn(TargetIx),
    /// The last committed frame.
    Holds,
}

/// **What makes a built frame other than the one the surface shows.**
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unlike {
    /// A row changed since the last committed frame.
    Rows,
    /// The surface does not show the last committed frame.
    Surface,
    /// A run of the grid, the table or the map is owed to a device buffer.
    Uploads,
    /// The build drew a glyph into the atlas.
    Atlas,
    /// The cursor's or the bell's words are not the last frame's.
    Caret,
}

/// **Whether a built frame is the one the surface shows, with nothing
/// owed**, the one test for [`Frame::Same`]: no row changed since
/// the last committed frame, the surface shows that frame, no run is owed
/// to a device buffer, the build drew nothing into the atlas, and the
/// cursor's and bell's words are the last frame's. The first term that
/// fails is the answer.
fn sameness(
    (changed, surface, uploads, cold, caret): (&Redraw, Surface, Uploads, baud_render::Cold, Caret),
) -> Result<(), Unlike> {
    if *changed != Redraw::NOTHING {
        return Err(Unlike::Rows);
    }
    if surface != Surface::Holds {
        return Err(Unlike::Surface);
    }
    if uploads != Uploads::None {
        return Err(Unlike::Uploads);
    }
    if cold != baud_render::Cold::No {
        return Err(Unlike::Atlas);
    }
    if caret != Caret::Still {
        return Err(Unlike::Caret);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Built, CellState, Inputs};

    /// **Each term of a frame being the one the surface shows breaks it
    /// alone**: with every other term met, each one failing answers itself,
    /// and all met answer the frame the same.
    #[test]
    fn each_term_alone_keeps_a_frame_from_being_the_same() {
        use super::{Caret, Surface, TargetIx, Unlike, Uploads, sameness};
        use baud_render::Cold;
        let rows = Redraw::NOTHING.with(baud_domain::Row::from_index(0));
        let met = (
            &Redraw::NOTHING,
            Surface::Holds,
            Uploads::None,
            Cold::No,
            Caret::Still,
        );
        assert_eq!(sameness(met), Ok(()), "every term met");
        let cases = [
            ((&rows, met.1, met.2, met.3, met.4), Unlike::Rows),
            (
                (met.0, Surface::Behind, met.2, met.3, met.4),
                Unlike::Surface,
            ),
            (
                (met.0, Surface::Drawn(TargetIx(0)), met.2, met.3, met.4),
                Unlike::Surface,
            ),
            (
                (met.0, met.1, Uploads::Pending, met.3, met.4),
                Unlike::Uploads,
            ),
            ((met.0, met.1, met.2, Cold::Yes, met.4), Unlike::Atlas),
            ((met.0, met.1, met.2, met.3, Caret::Moved), Unlike::Caret),
        ];
        for (facts, unlike) in cases {
            assert_eq!(sameness(facts), Err(unlike), "{unlike:?} alone");
        }
    }
    use crate::cells::CellSlices;
    use baud_core::{Owned, Term};
    use baud_domain::{BytePos, Cols, PackedCell, Rows, WinSize};
    use baud_render::screens::SETS;
    use baud_render::{Blend, Damage, GlyphMap, PxSize, Redraw, Renderer, Resolved, Stack, Theme};

    const WS: WinSize = WinSize {
        ws_col: 24,
        ws_row: 6,
    };

    /// Each set's memory on the heap, sized as the cell memory sizes it.
    struct Heap {
        copies: [Vec<PackedCell>; SETS],
        styles: [Vec<Resolved>; SETS],
        overlay: [Vec<u8>; SETS],
        map: Vec<baud_render::MapEntry>,
    }

    impl Heap {
        fn of(t: &Term<'_>) -> Heap {
            let (cols, rows) = t.geometry();
            let rows1 = rows.index() + 1;
            let styles = baud_render::cell_styles_len(t, cols, rows).0;
            Heap {
                copies: core::array::from_fn(|_| {
                    vec![PackedCell::EMPTY; t.stride().index() * rows1]
                }),
                styles: core::array::from_fn(|_| vec![Resolved::default(); styles]),
                overlay: core::array::from_fn(|_| vec![0; cols.index() * rows1]),
                map: GlyphMap::backing(),
            }
        }

        fn lend(&mut self) -> CellSlices<'_> {
            CellSlices::over(
                self.copies.each_mut().map(|v| &mut v[..]),
                self.styles.each_mut().map(|v| &mut v[..]),
                self.overlay.each_mut().map(|v| &mut v[..]),
                &mut self.map,
            )
        }
    }

    /// What becomes of a frame made ready: drawn, or dropped undrawn.
    #[derive(Clone, Copy)]
    enum Then {
        Commit,
        Drop,
    }

    /// What the frame of `t` changed of the last one `cells` drew, made
    /// ready and then drawn or dropped.
    fn changed(
        cells: &mut CellState,
        heap: &mut Heap,
        r: &mut Renderer<'_, '_>,
        t: &mut Term<'_>,
        then: Then,
    ) -> Redraw {
        let seal = t.seal_writes();
        let inputs = Inputs {
            back: Rows::ZERO,
            highlight: None,
            composition: &None,
        };
        let size = r.whole_size();
        let built = cells.build(
            heap.lend(),
            r,
            t,
            seal,
            &inputs,
            Damage::Incremental,
            size,
            |_| None,
        );
        let Ok(Built::Cells(prepared)) = built else {
            panic!("a cell frame")
        };
        let changed = prepared.changed;
        match then {
            Then::Commit => prepared.commit(),
            Then::Drop => drop(prepared),
        }
        changed
    }

    /// **A frame made ready and never drawn leaves the next one whole**:
    /// the same screen made ready twice and drawn, the second draws rows;
    /// made ready and dropped, the frame after it is the whole. Named break:
    /// a build that keeps its frame as the last whether or not it is drawn.
    #[test]
    fn an_abandoned_prepared_leaves_the_next_frame_whole() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../baud-font/tests/fonts/JetBrainsMono-Regular.ttf"
        );
        let data = std::fs::read(path).expect("the face");
        let faces = [baud_font::Face::parse(&data).expect("the face")];
        let mut r = Renderer::new(
            Stack::new(&faces).expect("a stack"),
            PxSize::of(14.0).expect("a size"),
            Theme::dark(),
            Blend::Native,
            Cols::of_index(usize::from(WS.ws_col)),
            Rows::of_index(usize::from(WS.ws_row)),
        )
        .expect("a renderer");
        let mut owned = Owned::new(&WS);
        let mut t = Term::new(owned.storage(), &WS);
        let text = b"hello\r\nworld";
        let _ = t.feed_slot(
            &mut <[u8]>::to_vec(text),
            BytePos::ZERO,
            baud_domain::HostTime::ZERO,
        );
        let mut heap = Heap::of(&t);
        let mut cells = CellState::new(GlyphMap::over(&mut heap.map).into_parts().1);
        assert_eq!(
            changed(&mut cells, &mut heap, &mut r, &mut t, Then::Commit),
            Redraw::Whole,
            "the first frame"
        );
        assert_ne!(
            changed(&mut cells, &mut heap, &mut r, &mut t, Then::Commit),
            Redraw::Whole,
            "the control: the same screen again draws rows"
        );
        changed(&mut cells, &mut heap, &mut r, &mut t, Then::Drop);
        assert_eq!(
            changed(&mut cells, &mut heap, &mut r, &mut t, Then::Commit),
            Redraw::Whole,
            "the frame after one made ready and dropped"
        );
    }

    /// The frames that warm the cell path: each set's first frame copies
    /// the whole window into it, and one frame more draws over the last
    /// list both sets agree with.
    const WARM: usize = SETS + 1;

    /// The caret frames counted once the path is warm.
    const CARET_FRAMES: usize = 4;

    /// **A caret frame copies and compares no cell** (the row-2 bound, on
    /// the cell path as the Linux driver builds it): once each set holds
    /// the screen, a frame with nothing written since its seal, as a
    /// cursor's blink is, copies no cell into its set and compares none, at
    /// the copy of the window, the conversion or the sized lines. The
    /// build is the same over either memory arm: it writes the lent slices,
    /// in place or staged. The control: the first frame copies into its
    /// set. Named break: a set nothing wrote since its seal copied again
    /// whole.
    #[test]
    fn a_caret_frame_copies_and_compares_no_cell() {
        use baud_render::Tally;
        use baud_render::counters::{self, Counter, Site};
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../baud-font/tests/fonts/JetBrainsMono-Regular.ttf"
        );
        let data = std::fs::read(path).expect("the face");
        let faces = [baud_font::Face::parse(&data).expect("the face")];
        let mut r = Renderer::new(
            Stack::new(&faces).expect("a stack"),
            PxSize::of(14.0).expect("a size"),
            Theme::dark(),
            Blend::Native,
            Cols::of_index(usize::from(WS.ws_col)),
            Rows::of_index(usize::from(WS.ws_row)),
        )
        .expect("a renderer");
        let mut owned = Owned::new(&WS);
        let mut t = Term::new(owned.storage(), &WS);
        let text = b"hello\r\nworld";
        let _ = t.feed_slot(
            &mut <[u8]>::to_vec(text),
            BytePos::ZERO,
            baud_domain::HostTime::ZERO,
        );
        let mut heap = Heap::of(&t);
        let mut cells = CellState::new(GlyphMap::over(&mut heap.map).into_parts().1);
        counters::take();
        let costs: Vec<_> = (0..WARM + CARET_FRAMES)
            .map(|_| {
                changed(&mut cells, &mut heap, &mut r, &mut t, Then::Commit);
                counters::take()
            })
            .collect();
        assert_ne!(
            costs
                .first()
                .map(|c| c.at(Site::Screens, Counter::CellsCopied)),
            Some(Tally::default()),
            "the control: the first frame copies into its set"
        );
        for (k, cost) in costs.iter().enumerate().skip(WARM) {
            for site in [Site::Screens, Site::Convert, Site::Sized] {
                for c in [Counter::CellsCompared, Counter::CellsCopied] {
                    assert_eq!(
                        cost.at(site, c),
                        Tally::default(),
                        "caret frame {k}: {} at {}",
                        c.name(),
                        site.name()
                    );
                }
            }
        }
    }
}
