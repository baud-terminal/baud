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

use crate::cellmap::CellKey;
use crate::units::{Coverage, Tally};
use baud_domain::GlyphId;
use baud_font::{Fit, Scale};
use core::time::Duration;

/// **A glyph the frame needs and has not placed**: its cell's key and the
/// size it is drawn at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RasterJob {
    pub key: CellKey,
    pub size: Scale,
}

/// **A glyph's coverage as a worker drew it**: where its mask goes and the
/// glyph, none until a job is drawn, and one coverage byte per pixel of the
/// mask.
#[derive(Clone, Debug, Default)]
pub struct RasterOut {
    pub fit: Option<Fit>,
    pub glyph: Option<GlyphId>,
    pub coverage: Vec<Coverage>,
}

/// **A worker's answer**: the job's key and the coverage it drew, lent until
/// the frame has placed it.
#[derive(Debug)]
pub struct Rastered<'a> {
    pub key: CellKey,
    pub out: &'a RasterOut,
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

/// **A raster worker's frame end as the renderer is lent it.**
pub type RasterLink<'a> = &'a mut dyn RasterFrame;

/// **What a frame's glyph wait counted**: answers waited for, waits that ran
/// out, glyphs the frame drew itself, and of those the colour ones.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GlyphWaits {
    pub waited: Tally,
    pub late: Tally,
    pub inline: Tally,
    pub inline_colour: Tally,
}
