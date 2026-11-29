//! **Glyph raster off the frame**: what the frame hands a raster worker, what
//! the worker hands back, and the end of the frame that waits for it.
//!
//! The frame names a glyph it has not placed as a [`RasterJob`]; a worker
//! draws its coverage into a [`RasterOut`] and answers it as [`Rastered`]; the
//! frame places it. Placement stays on the frame: the atlas is the frame's
//! alone, so it cannot reach a worker's thread.
//!
//! ```compile_fail,E0277
//! fn sent<T: Send>(_: T) {}
//! sent(baud_render::Atlas::new());
//! ```
//!
//! ```
//! fn sent<T: Send>(_: T) {}
//! sent(baud_render::RasterOut::default());
//! ```
//!
//! baud-render names none of the worker's threads, rings or pool:
//! [`RasterFrame`] is the frame end, and its holder implements it over
//! whatever carries the jobs.

use crate::atlas::{Room, Stretch, Undrawn, draw_coverage};
use crate::cellmap::CellKey;
use crate::stack::{FaceId, FaceList};
use crate::units::Tally;
use baud_domain::GlyphId;
use baud_font::{Extent, Face, Fit, Phase, Scale, VarPoint};
use core::time::Duration;

/// **A glyph the frame needs and has not placed**: its cell's key, and the
/// face, glyph, size, phase and stretch the frame would draw it at, so a
/// worker draws it without shaping.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RasterJob {
    pub key: CellKey,
    pub face: FaceId,
    pub glyph: GlyphId,
    pub size: Scale,
    pub phase: Phase,
    pub stretch: Stretch,
}

/// **A glyph's coverage as a worker drew it**: where its mask goes and the
/// glyph, none until a job is drawn, and the mask's coverage bytes, as the
/// atlas holds them.
#[derive(Clone, Debug, Default)]
pub struct RasterOut {
    pub fit: Option<Fit>,
    pub glyph: Option<GlyphId>,
    pub coverage: Vec<u8>,
}

impl RasterOut {
    /// **An output with room for a mask of `largest`**, made once: a worker
    /// draws into it without growing it, and a glyph larger than it answers
    /// [`Stepped::TooBig`] for the frame to draw.
    pub fn room_for(largest: Extent) -> RasterOut {
        RasterOut {
            fit: None,
            glyph: None,
            coverage: Vec::with_capacity(largest.cells().unwrap_or(0)),
        }
    }
}

/// **A raster worker's own state**: the face list it draws from and its own
/// variation points and scratch. It holds no atlas.
pub struct RasterStage<'f, 'a> {
    faces: &'f [Face<'a>],
    list: FaceList,
    var: Vec<VarPoint>,
    scratch: Vec<f32>,
    stale: Tally,
}

impl<'f, 'a> RasterStage<'f, 'a> {
    /// A stage drawing from `faces`, handed as `list`.
    pub fn new(faces: &'f [Face<'a>], list: FaceList) -> RasterStage<'f, 'a> {
        RasterStage {
            faces,
            list,
            var: Vec::new(),
            scratch: Vec::new(),
            stale: Tally::default(),
        }
    }

    /// Jobs dropped because they named a face list not its own.
    pub fn stale(&self) -> Tally {
        self.stale
    }
}

/// **What a raster step did with its job.**
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stepped {
    /// Its coverage is in the output.
    Drawn,
    /// Its outline has no coverage to draw: refused, or no mask fits.
    Undrawn,
    /// It named another face list, and was dropped and counted.
    Stale,
    /// Its mask is larger than the output's coverage may hold: the frame
    /// draws it itself.
    TooBig,
}

/// **One job drawn into `out`**: its face found in the stage's own list,
/// and its coverage drawn as the atlas draws it. A job from another list is
/// dropped and counted in [`RasterStage::stale`], never drawn with the face
/// at its place in this one.
pub fn raster_step(
    stage: &mut RasterStage<'_, '_>,
    job: &RasterJob,
    out: &mut RasterOut,
) -> Stepped {
    let face = match stage.faces.get(job.face.ix.index()) {
        Some(face) if job.face.list == stage.list => face,
        _ => {
            stage.stale.bump();
            return Stepped::Stale;
        }
    };
    out.glyph = Some(job.glyph);
    let stretch = (job.stretch.xf(), job.stretch.yf());
    let drawn = draw_coverage(
        (&mut stage.var, &mut stage.scratch, &mut out.coverage),
        face,
        job.glyph,
        (job.size, job.phase, stretch),
        Room::Held,
    );
    match drawn {
        Ok(fit) => {
            out.fit = Some(fit);
            Stepped::Drawn
        }
        Err(Undrawn::TooBig) => {
            out.fit = None;
            Stepped::TooBig
        }
        Err(Undrawn::Refused | Undrawn::Unfit) => {
            out.fit = None;
            Stepped::Undrawn
        }
    }
}

/// **A worker's answer**: the job's key and the coverage it drew, lent until
/// the frame has placed it.
#[derive(Debug)]
pub struct Rastered<'a> {
    pub key: CellKey,
    pub out: &'a mut RasterOut,
}

/// **What handing a job on found.**
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pushed {
    /// The job is with the worker.
    Queued,
    /// The worker's ring is full: the frame draws the glyph itself.
    Full,
}

/// **What a wait for answers found.**
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Waited {
    /// An answer arrived within the budget.
    Woken,
    /// The budget ran out first.
    Late,
}

/// **How long a frame waits for its glyphs**: a share of its period, never
/// longer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WaitBudget(Duration);

impl WaitBudget {
    /// A wait of at most `d`.
    pub fn within(d: Duration) -> WaitBudget {
        WaitBudget(d)
    }

    /// Its length.
    pub fn get(self) -> Duration {
        self.0
    }
}

/// **The frame end of a raster worker**, lent to the renderer: a job handed
/// on, the answers taken, and a bounded wait.
pub trait RasterFrame {
    /// Hands `job` on, or says the worker's ring is full.
    fn push(&mut self, job: RasterJob) -> Pushed;
    /// Each answer ready now, lent to `place` and given back after it.
    fn take(&mut self, place: &mut dyn FnMut(Rastered<'_>));
    /// Waits for an answer at most `budget`.
    fn wait(&mut self, budget: WaitBudget) -> Waited;
}

/// **A raster worker's frame end, as the renderer holds it** once it is
/// offloaded to (`Renderer::offload`).
pub type RasterLink = Box<dyn RasterFrame>;

/// **What a frame's glyph wait counted**: answers waited for, waits that ran
/// out, glyphs the frame drew itself, and of those the colour ones.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GlyphWaits {
    pub waited: Tally,
    pub late: Tally,
    pub inline: Tally,
    pub inline_colour: Tally,
}

/// **A glyph handed to the worker and not yet placed**: what the frame
/// needs to place its answer and write its map entry.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Pending {
    pub(crate) key: CellKey,
    pub(crate) cp: baud_domain::Codepoint,
    pub(crate) single: crate::renderer::Single,
    pub(crate) job: RasterJob,
    /// The glyph's own offset in its cell, added to the slot's.
    pub(crate) nudge: (i32, i32),
}
