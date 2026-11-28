//! **The storage's size on Linux, from the outputs**: the most columns and
//! the most rows any connected output shows at the smallest cell the zoom
//! reaches, so a window grown to an output's full size, or zoomed out to
//! the smallest font, needs no more storage than it was given. The core
//! holds the whole of it, in one rendition table or in bands
//! ([`Provision::fit`]), and the driver asks for no grid larger than that.
//!
//! **A frame side is at most [`SIDE_MAX`] pixels**: the renderer places
//! a glyph's pixel y as an `i16`, so an output with a longer side is
//! refused ([`TooLong`]) rather than drawn at a clamped coordinate. With no
//! output it can read, the storage takes [`MAX_GRID`].

use crate::host::MAX_GRID;
use baud_core::{Provision, WinSize};
use baud_present_wayland::{OutputPx, Px};
use baud_render::Metrics;

/// The longest frame side drawn, in pixels: `i16::MAX`.
pub const SIDE_MAX: Px = Px(32_767);

/// An output with a side past [`SIDE_MAX`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooLong {
    pub side: Px,
}

/// **The grid `out` shows at `cell`**: its pixels over the cell's, each at
/// least one; refused when a side is past [`SIDE_MAX`].
pub fn grid_on(out: &OutputPx, cell: &Metrics) -> Result<WinSize, TooLong> {
    for side in [out.width, out.height] {
        if side.0 > SIDE_MAX.0 {
            return Err(TooLong { side });
        }
    }
    let cells = |px: Px, c: baud_font::Px| {
        u16::try_from((px.0 / c.value().max(1)).max(1)).unwrap_or(u16::MAX)
    };
    Ok(WinSize {
        ws_col: cells(out.width, cell.cell_w),
        ws_row: cells(out.height, cell.cell_h),
    })
}

/// **The provision for `grids`**: each side the most any of them has, or
/// [`MAX_GRID`] when there is none, held whole ([`Provision::fit`]).
pub fn provision(grids: impl IntoIterator<Item = WinSize>) -> Provision {
    let most = grids.into_iter().reduce(|a, b| WinSize {
        ws_col: a.ws_col.max(b.ws_col),
        ws_row: a.ws_row.max(b.ws_row),
    });
    Provision::fit(&most.unwrap_or(MAX_GRID))
}

#[cfg(test)]
mod tests {
    use super::*;
    use baud_core::Mode;
    use baud_domain::{Cols, Rows};

    fn out(width: Px, height: Px) -> OutputPx {
        OutputPx {
            width,
            height,
            scale: 1,
        }
    }

    /// The embedded face's metrics with a `w` by `h` cell.
    fn cell(w: baud_font::Px, h: baud_font::Px) -> Metrics {
        let mut m = Metrics::of(
            &baud_font::Face::parse(crate::embedded::REGULAR.bytes).expect("the embedded face"),
            baud_render::PxSize::of(16.0).expect("a size"),
        )
        .expect("metrics");
        m.cell_w = w;
        m.cell_h = h;
        m
    }

    /// The grid an output `width` by `height` shows at a 10x23 cell.
    fn on(width: Px, height: Px) -> Result<(Cols, Rows), TooLong> {
        grid_on(
            &out(width, height),
            &cell(baud_font::Px::of(10), baud_font::Px::of(23)),
        )
        .map(|g| g.geometry())
    }

    /// **An output's grid is its pixels over the cell's**, rounded down,
    /// each side at least one.
    #[test]
    fn an_output_shows_its_pixels_over_the_cells() {
        let grid = |c, r| Ok((Cols::of_index(c), Rows::of_index(r)));
        assert_eq!(on(Px(3840), Px(2160)), grid(384, 93));
        assert_eq!(on(Px(7680), Px(4320)), grid(768, 187));
        assert_eq!(on(Px(5), Px(5)), grid(1, 1));
    }

    /// **A side of 32,767 pixels is drawn; 32,768 is refused**, either way
    /// round, not clamped.
    #[test]
    fn an_output_side_past_the_frame_limit_is_refused() {
        assert_eq!(
            on(Px(32_767), Px(100)),
            Ok((Cols::of_index(3_276), Rows::of_index(4)))
        );
        assert_eq!(on(Px(32_768), Px(100)), Err(TooLong { side: Px(32_768) }));
        assert_eq!(on(Px(100), Px(32_768)), Err(TooLong { side: Px(32_768) }));
    }

    const WIDE: WinSize = WinSize {
        ws_col: 200,
        ws_row: 50,
    };
    const TALL: WinSize = WinSize {
        ws_col: 100,
        ws_row: 150,
    };
    const SMALL: WinSize = WinSize {
        ws_col: 120,
        ws_row: 40,
    };

    /// **The provision takes each side's most**, a portrait output's rows
    /// and a landscape one's columns together; with no output, `MAX_GRID`.
    #[test]
    fn the_provision_takes_each_sides_most() {
        let both = WinSize {
            ws_col: 200,
            ws_row: 150,
        };
        assert_eq!(provision([WIDE, TALL]).geometry(), both.geometry());
        assert_eq!(provision([SMALL]).geometry(), SMALL.geometry());
        assert_eq!(provision([]).geometry(), MAX_GRID.geometry());
    }

    /// **A 4K output's full screen keeps every row**: sized at a 5x12
    /// cell, the provision is 768x180, banded, where one table would hold
    /// 84 rows; the grid the output shows at a 10x23 cell, 384x93, fits
    /// inside it whole.
    #[test]
    fn a_4k_output_keeps_its_full_screen_rows() {
        let uhd = out(Px(3840), Px(2160));
        let p =
            provision([grid_on(&uhd, &cell(baud_font::Px::of(5), baud_font::Px::of(12))).unwrap()]);
        let (cols, rows) = p.geometry();
        assert_eq!((cols.index(), rows.index()), (768, 180));
        assert!(matches!(p.mode(), Mode::Banded(_)), "{:?}", p.mode());
        let full = grid_on(&uhd, &cell(baud_font::Px::of(10), baud_font::Px::of(23))).unwrap();
        let (c, r) = full.geometry();
        let shown = crate::run_arg::Grid::of(c, r).within(&p.size());
        assert_eq!(shown.geometry(), full.geometry());
    }
}
