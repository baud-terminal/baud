//! A terminal window's shot read as cells: where the grid lies in it, and
//! which of its cells hold ink. `scripts/linux-ab-read.sh` and
//! `scripts/linux-pty-read.sh` run it on the shots `scripts/vt-child.sh`
//! has saved, so two terminals' screens compare cell for cell whatever
//! their fonts, cell sizes and padding.
//!
//! ```text
//! ppm-cells cal <ppm> [r g b] [cols=200 rows=50]
//! ppm-cells mask <ppm> x0 y0 cw ch [cols=200 rows=50]
//! ppm-cells diff <maskA> <maskB>
//! ppm-cells majority <mask>...
//! ppm-cells near <mask> <majority>
//! ```
//!
//! `cal` reads a calibration shot -- the grid's first and last cell painted
//! in the calibration colour, `ESC[48;2;1;254;3m`, on a cleared screen --
//! and prints the box round every pixel of that colour as `x0 y0 cw ch`,
//! the grid's origin and its cell size, when that box is a whole number of
//! pixels a cell across `cols` and down `rows`; otherwise it prints
//! `bad <w>x<h>` and exits 1. With no colour given, a pixel is the
//! calibration colour when it is a strong green, `g >= 80`, `r <= 40`,
//! `b <= 40` and `g > 3 * (r + b)`, so a window that paints its background
//! at less than full opacity (1 254 3 at 0.7 over black is 1 178 2) still
//! calibrates; with `r g b` given, only pixels of exactly that colour count.
//! A window's own chrome, a tab bar or a border, is not that colour and
//! lies outside the box.
//!
//! `mask` prints `rows` lines of `cols` characters: `#` for a cell whose
//! pixels are not all one colour (ink), `.` for a cell of one colour, a
//! coloured background included.
//!
//! `diff` prints the number of cells two masks differ in, then the first
//! ten, one a line as `row,col` counted from 1. A cell one mask has and the
//! other lacks differs.
//!
//! `majority` prints the mask whose cell is ink where more than half the
//! masks given have ink.
//!
//! `near` counts, in the format of `diff`, the cells where a mask and the
//! majority differ and neither holds ink beside or above the cell in
//! question: ink the mask has and the majority lacks is passed over when
//! the majority has ink in the cell left of it, right of it or above it,
//! and ink the majority has and the mask lacks when the mask has ink there.
//! A wide glyph whose ink reaches its second cell in one terminal only, a
//! glyph whose underscore reaches the top of the row below, and a column of
//! text one terminal draws a cell over are each passed over that way; a
//! row the mask lacks entirely is not.
//!
//! The shot is binary PPM (`P6`) with at most 255 levels a channel.

use std::io::Write;

/// The grid a shot is read at unless the arguments name another.
const COLS: usize = 200;
const ROWS: usize = 50;
/// How many differing cells `diff` names.
const NAMED: usize = 10;
/// Which pixels `cal` takes for the calibration colour.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Marker {
    /// A strong green: the colour `scripts/vt-child.sh` paints the
    /// calibration's two cells, `ESC[48;2;1;254;3m`, one no terminal's own
    /// chrome uses, drawn at any opacity over a dark window.
    Green,
    /// Exactly this colour.
    Exact([u8; 3]),
}

impl Marker {
    fn is(self, p: [u8; 3]) -> bool {
        match self {
            Marker::Exact(c) => p == c,
            Marker::Green => {
                let [r, g, b] = p.map(u32::from);
                g >= 80 && r <= 40 && b <= 40 && g > 3 * (r + b)
            }
        }
    }
}

/// A decoded binary PPM: `w` by `h` pixels, three bytes each, row-major.
struct Ppm {
    w: usize,
    h: usize,
    px: Vec<u8>,
}

impl Ppm {
    /// Parses `P6 <w> <h> <maxval>`, its comments and whitespace, then the
    /// pixels.
    fn parse(bytes: &[u8]) -> Result<Ppm, String> {
        let mut at = 0;
        let mut fields = [0usize; 3];
        if bytes.get(..2) != Some(b"P6") {
            return Err("not a binary PPM (P6)".to_string());
        }
        at += 2;
        for field in &mut fields {
            loop {
                match bytes.get(at) {
                    Some(b) if b.is_ascii_whitespace() => at += 1,
                    Some(b'#') => {
                        while bytes.get(at).is_some_and(|&b| b != b'\n') {
                            at += 1;
                        }
                    }
                    _ => break,
                }
            }
            let start = at;
            while bytes.get(at).is_some_and(u8::is_ascii_digit) {
                at += 1;
            }
            *field = std::str::from_utf8(&bytes[start..at])
                .ok()
                .and_then(|s| s.parse().ok())
                .ok_or("a PPM header field is not a number")?;
        }
        let [w, h, max] = fields;
        if max == 0 || max > 255 {
            return Err(format!("maxval {max}: only 1-255 is read"));
        }
        // One whitespace byte ends the header.
        at += 1;
        let len = w * h * 3;
        let px = bytes
            .get(at..at + len)
            .ok_or("the PPM is shorter than its header says")?;
        Ok(Ppm {
            w,
            h,
            px: px.to_vec(),
        })
    }

    fn pixel(&self, x: usize, y: usize) -> [u8; 3] {
        let i = (y * self.w + x) * 3;
        [self.px[i], self.px[i + 1], self.px[i + 2]]
    }

    /// `x0 y0 cw ch` of the box round every pixel `cal` takes, or
    /// `bad <w>x<h>` when that box is not `cols` by `rows` whole cells.
    fn calibrate(&self, cal: Marker, cols: usize, rows: usize) -> Result<String, String> {
        let mut lo = (usize::MAX, usize::MAX);
        let mut hi = (0, 0);
        for y in 0..self.h {
            for x in 0..self.w {
                if cal.is(self.pixel(x, y)) {
                    lo = (lo.0.min(x), lo.1.min(y));
                    hi = (hi.0.max(x), hi.1.max(y));
                }
            }
        }
        if lo.0 == usize::MAX {
            return Err("bad 0x0".to_string());
        }
        let (w, h) = (hi.0 - lo.0 + 1, hi.1 - lo.1 + 1);
        if w % cols != 0 || h % rows != 0 {
            return Err(format!("bad {w}x{h}"));
        }
        Ok(format!("{} {} {} {}", lo.0, lo.1, w / cols, h / rows))
    }

    /// One line a grid row: `#` for a cell of more than one colour, `.`
    /// for a cell of one.
    fn mask(&self, grid: Grid) -> Result<String, String> {
        let Grid {
            x0,
            y0,
            cw,
            ch,
            cols,
            rows,
        } = grid;
        if cw == 0 || ch == 0 || x0 + cols * cw > self.w || y0 + rows * ch > self.h {
            return Err(format!(
                "a {cols}x{rows} grid of {cw}x{ch} cells at {x0},{y0} leaves the {}x{} shot",
                self.w, self.h
            ));
        }
        let mut out = String::with_capacity(rows * (cols + 1));
        for r in 0..rows {
            for c in 0..cols {
                let (x, y) = (x0 + c * cw, y0 + r * ch);
                let first = self.pixel(x, y);
                let uniform =
                    (y..y + ch).all(|py| (x..x + cw).all(|px| self.pixel(px, py) == first));
                out.push(if uniform { '.' } else { '#' });
            }
            out.push('\n');
        }
        Ok(out)
    }
}

/// Where the grid lies in a shot and its size in cells.
#[derive(Clone, Copy)]
struct Grid {
    x0: usize,
    y0: usize,
    cw: usize,
    ch: usize,
    cols: usize,
    rows: usize,
}

/// The cells two masks differ in, and the first [`NAMED`] of them as
/// `row,col` from 1.
fn diff(a: &str, b: &str) -> String {
    let (la, lb): (Vec<&[u8]>, Vec<&[u8]>) = (
        a.lines().map(str::as_bytes).collect(),
        b.lines().map(str::as_bytes).collect(),
    );
    let mut n = 0;
    let mut named = Vec::new();
    for r in 0..la.len().max(lb.len()) {
        let (ra, rb) = (
            la.get(r).copied().unwrap_or(&[]),
            lb.get(r).copied().unwrap_or(&[]),
        );
        for c in 0..ra.len().max(rb.len()) {
            if ra.get(c) != rb.get(c) {
                n += 1;
                if named.len() < NAMED {
                    named.push(format!("{},{}", r + 1, c + 1));
                }
            }
        }
    }
    let mut out = format!("{n}\n");
    for cell in named {
        out.push_str(&cell);
        out.push('\n');
    }
    out
}

/// The masks as rows of cells, `true` for ink.
fn cells(mask: &str) -> Vec<Vec<bool>> {
    mask.lines()
        .map(|l| l.bytes().map(|b| b == b'#').collect())
        .collect()
}

/// Whether `m` has ink at row `r`, column `c`; outside it, none.
fn at(m: &[Vec<bool>], r: usize, c: usize) -> bool {
    m.get(r)
        .and_then(|row| row.get(c))
        .copied()
        .unwrap_or(false)
}

/// The mask whose cell is ink where more than half of `masks` have ink.
fn majority(masks: &[String]) -> String {
    let all: Vec<Vec<Vec<bool>>> = masks.iter().map(|m| cells(m)).collect();
    let rows = all.iter().map(Vec::len).max().unwrap_or(0);
    let mut out = String::new();
    for r in 0..rows {
        let cols = all
            .iter()
            .map(|m| m.get(r).map_or(0, Vec::len))
            .max()
            .unwrap_or(0);
        for c in 0..cols {
            let ink = all.iter().filter(|m| at(m, r, c)).count();
            out.push(if 2 * ink > all.len() { '#' } else { '.' });
        }
        out.push('\n');
    }
    out
}

/// Whether `m` has ink left of, right of or above row `r`, column `c`.
fn beside(m: &[Vec<bool>], r: usize, c: usize) -> bool {
    (c > 0 && at(m, r, c - 1)) || at(m, r, c + 1) || (r > 0 && at(m, r - 1, c))
}

/// The cells `mask` and `maj` differ in that neither's neighbouring ink
/// explains, counted and the first [`NAMED`] named as `diff` does.
fn near(mask: &str, maj: &str) -> String {
    let (a, m) = (cells(mask), cells(maj));
    let mut n = 0;
    let mut named = Vec::new();
    for r in 0..a.len().max(m.len()) {
        let cols = a
            .get(r)
            .map_or(0, Vec::len)
            .max(m.get(r).map_or(0, Vec::len));
        for c in 0..cols {
            let (ia, im) = (at(&a, r, c), at(&m, r, c));
            let explained = match (ia, im) {
                (true, false) => beside(&m, r, c),
                (false, true) => beside(&a, r, c),
                _ => true,
            };
            if !explained {
                n += 1;
                if named.len() < NAMED {
                    named.push(format!("{},{}", r + 1, c + 1));
                }
            }
        }
    }
    let mut out = format!("{n}\n");
    for cell in named {
        out.push_str(&cell);
        out.push('\n');
    }
    out
}

fn number(s: &str) -> Result<usize, String> {
    s.parse().map_err(|_| format!("not a number: {s}"))
}

fn read(path: &str) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|e| format!("{path}: {e}"))
}

/// The grid size the arguments from `at` name, or [`COLS`] by [`ROWS`].
fn size(args: &[String], at: usize) -> Result<(usize, usize), String> {
    match args.get(at..) {
        Some([cols, rows]) => Ok((number(cols)?, number(rows)?)),
        Some([]) | None => Ok((COLS, ROWS)),
        Some(_) => Err("give both cols and rows, or neither".to_string()),
    }
}

/// The calibration colour and grid size `cal`'s arguments from `at` name:
/// none, `cols rows`, `r g b`, or `r g b cols rows`.
fn cal_args(args: &[String], at: usize) -> Result<(Marker, (usize, usize)), String> {
    let rest = args.get(at..).unwrap_or(&[]);
    let (colour, grid) = match rest.len() {
        3 | 5 => (Some(&rest[..3]), at + 3),
        _ => (None, at),
    };
    let colour = match colour {
        Some([r, g, b]) => {
            let c = |s: &str| {
                s.parse::<u8>()
                    .map_err(|_| format!("not a colour level: {s}"))
            };
            Marker::Exact([c(r)?, c(g)?, c(b)?])
        }
        _ => Marker::Green,
    };
    Ok((colour, size(args, grid)?))
}

const USAGE: &str = "usage: ppm-cells cal <ppm> [r g b] [cols rows]\n       \
     ppm-cells mask <ppm> x0 y0 cw ch [cols rows]\n       \
     ppm-cells diff <maskA> <maskB>\n       \
     ppm-cells majority <mask>...\n       \
     ppm-cells near <mask> <majority>";

/// Runs the program; `Ok` is printed and exits 0, `Err` exits 1, and a
/// `bad` calibration is printed on stdout as well.
fn run(args: &[String], out: &mut dyn Write) -> Result<(), String> {
    let text = match args {
        [cmd, ppm, ..] if cmd == "cal" => {
            let (colour, (cols, rows)) = cal_args(args, 2)?;
            match Ppm::parse(&read(ppm)?)?.calibrate(colour, cols, rows) {
                Ok(s) => s + "\n",
                Err(bad) => {
                    let _ = writeln!(out, "{bad}");
                    return Err(String::new());
                }
            }
        }
        [cmd, ppm, x0, y0, cw, ch, ..] if cmd == "mask" => {
            let (cols, rows) = size(args, 6)?;
            let grid = Grid {
                x0: number(x0)?,
                y0: number(y0)?,
                cw: number(cw)?,
                ch: number(ch)?,
                cols,
                rows,
            };
            Ppm::parse(&read(ppm)?)?.mask(grid)?
        }
        [cmd, a, b] if cmd == "diff" => {
            let text = |p: &str| read(p).map(|b| String::from_utf8_lossy(&b).into_owned());
            diff(&text(a)?, &text(b)?)
        }
        [cmd, a, b] if cmd == "near" => {
            let text = |p: &str| read(p).map(|b| String::from_utf8_lossy(&b).into_owned());
            near(&text(a)?, &text(b)?)
        }
        [cmd, masks @ ..] if cmd == "majority" && !masks.is_empty() => {
            let texts = masks
                .iter()
                .map(|p| read(p).map(|b| String::from_utf8_lossy(&b).into_owned()))
                .collect::<Result<Vec<_>, _>>()?;
            majority(&texts)
        }
        _ => return Err(USAGE.to_string()),
    };
    out.write_all(text.as_bytes()).map_err(|e| e.to_string())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut out = std::io::stdout();
    if let Err(e) = run(&args, &mut out) {
        if !e.is_empty() {
            eprintln!("ppm-cells: {e}");
        }
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The colour `scripts/vt-child.sh` paints the calibration's two cells.
    const CAL: [u8; 3] = [1, 254, 3];

    /// A `w` by `h` PPM of `bg` but for the pixels given.
    fn ppm(w: usize, h: usize, bg: [u8; 3], lit: &[(usize, usize, [u8; 3])]) -> Vec<u8> {
        let mut px: Vec<u8> = bg.iter().copied().cycle().take(w * h * 3).collect();
        for &(x, y, c) in lit {
            px[(y * w + x) * 3..][..3].copy_from_slice(&c);
        }
        let mut out = format!("P6\n# a comment\n{w} {h}\n255\n").into_bytes();
        out.extend(px);
        out
    }

    /// Every pixel of the cell at `row`, `col` of `cw` by `ch` cells from
    /// (`x0`, `y0`).
    fn cell(
        x0: usize,
        y0: usize,
        cw: usize,
        ch: usize,
        row: usize,
        col: usize,
        c: [u8; 3],
    ) -> Vec<(usize, usize, [u8; 3])> {
        let (x, y) = (x0 + col * cw, y0 + row * ch);
        (y..y + ch)
            .flat_map(|py| (x..x + cw).map(move |px| (px, py, c)))
            .collect()
    }

    const BLACK: [u8; 3] = [0; 3];
    const GREY: [u8; 3] = [200; 3];

    #[test]
    fn the_calibration_box_is_the_grid() {
        // A 200x50 grid of 3x5 cells at (7, 4) in a 620x262 shot.
        let mut lit = cell(7, 4, 3, 5, 0, 0, CAL);
        lit.extend(cell(7, 4, 3, 5, 49, 199, CAL));
        let shot = Ppm::parse(&ppm(620, 262, BLACK, &lit)).unwrap();
        assert_eq!(
            shot.calibrate(Marker::Green, COLS, ROWS),
            Ok("7 4 3 5".to_string())
        );
    }

    #[test]
    fn the_window_s_chrome_is_outside_the_calibration_box() {
        // The grid of the test above, under a grey bar across the top
        // three rows of pixels and beside a grey border on the right: a
        // box round everything not the background would take both in.
        let mut lit = cell(7, 4, 3, 5, 0, 0, CAL);
        lit.extend(cell(7, 4, 3, 5, 49, 199, CAL));
        lit.extend((0..620).flat_map(|x| (0..3).map(move |y| (x, y, GREY))));
        lit.extend((0..262).map(|y| (619, y, GREY)));
        let shot = Ppm::parse(&ppm(620, 262, BLACK, &lit)).unwrap();
        assert_eq!(
            shot.calibrate(Marker::Green, COLS, ROWS),
            Ok("7 4 3 5".to_string())
        );
        // Painted in another colour, the cells are found by that one.
        let mut red = cell(7, 4, 3, 5, 0, 0, [255, 0, 0]);
        red.extend(cell(7, 4, 3, 5, 49, 199, [255, 0, 0]));
        let shot = Ppm::parse(&ppm(620, 262, BLACK, &red)).unwrap();
        assert_eq!(
            shot.calibrate(Marker::Green, COLS, ROWS),
            Err("bad 0x0".to_string())
        );
        assert_eq!(
            shot.calibrate(Marker::Exact([255, 0, 0]), COLS, ROWS),
            Ok("7 4 3 5".to_string())
        );
    }

    #[test]
    fn a_translucent_calibration_is_found_by_default_and_not_exactly() {
        // The calibration colour and a dark background both drawn at 0.7
        // over black: 1 254 3 becomes 1 178 2, 30 30 40 becomes 21 21 28.
        let mut lit = cell(7, 4, 3, 5, 0, 0, [1, 178, 2]);
        lit.extend(cell(7, 4, 3, 5, 49, 199, [1, 178, 2]));
        let shot = Ppm::parse(&ppm(620, 262, [21, 21, 28], &lit)).unwrap();
        assert_eq!(
            shot.calibrate(Marker::Green, COLS, ROWS),
            Ok("7 4 3 5".to_string())
        );
        assert_eq!(
            shot.calibrate(Marker::Exact(CAL), COLS, ROWS),
            Err("bad 0x0".to_string())
        );
    }

    #[test]
    fn green_is_a_strong_green_and_nothing_else() {
        for p in [[1, 254, 3], [1, 178, 2], [0, 80, 0], [40, 255, 40]] {
            assert!(Marker::Green.is(p), "{p:?}");
        }
        // Too dark, red or blue too high, or green not three times both.
        for p in [
            [0, 79, 0],
            [41, 255, 0],
            [0, 255, 41],
            [30, 150, 20],
            [200; 3],
            [0; 3],
        ] {
            assert!(!Marker::Green.is(p), "{p:?}");
        }
    }

    #[test]
    fn the_majority_is_ink_in_more_than_half() {
        let m = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(majority(&m(&["#.#\n", "##.\n", "#..\n"])), "#..\n");
        assert_eq!(majority(&m(&["##\n", "#.\n", ".#\n"])), "##\n");
        // A tie is not more than half.
        assert_eq!(majority(&m(&["#.\n", ".#\n"])), "..\n");
        // A row or a cell some masks lack is no ink in those.
        assert_eq!(majority(&m(&["#\n#\n", "#\n", "#\n#\n"])), "#\n#\n");
    }

    #[test]
    fn near_passes_over_ink_beside_or_above_and_not_below() {
        let maj = "....\n.##.\n....\n";
        assert_eq!(near(maj, maj), "0\n");
        // A wide glyph's tail: ink right of the majority's.
        assert_eq!(near("....\n.###\n....\n", maj), "0\n");
        // And left of it.
        assert_eq!(near("....\n###.\n....\n", maj), "0\n");
        // An underscore reaching the row below: ink under the majority's.
        assert_eq!(near("....\n.##.\n.##.\n", maj), "0\n");
        // Ink above the majority's has none of the majority's above it.
        assert_eq!(near(".##.\n.##.\n....\n", maj), "2\n1,2\n1,3\n");
        // The majority's ink the mask draws a cell over.
        assert_eq!(near("....\n.#..\n....\n", maj), "0\n");
        // A row the mask lacks entirely.
        assert_eq!(near("....\n....\n....\n", maj), "2\n2,2\n2,3\n");
        // A column of chrome far from any text.
        assert_eq!(near("...#\n.###\n...#\n", maj), "2\n1,4\n3,4\n");
    }

    #[test]
    fn a_box_that_is_not_whole_cells_is_bad() {
        // The last cell painted one column short: 599 pixels across.
        let mut lit = cell(7, 4, 3, 5, 0, 0, CAL);
        lit.extend(cell(6, 4, 3, 5, 49, 199, CAL));
        let shot = Ppm::parse(&ppm(620, 262, BLACK, &lit)).unwrap();
        assert_eq!(
            shot.calibrate(Marker::Green, COLS, ROWS),
            Err("bad 599x250".to_string())
        );
        let blank = Ppm::parse(&ppm(620, 262, BLACK, &[])).unwrap();
        assert_eq!(
            blank.calibrate(Marker::Green, COLS, ROWS),
            Err("bad 0x0".to_string())
        );
    }

    #[test]
    fn cal_takes_a_colour_a_grid_both_or_neither() {
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let a = args(&["cal", "x.ppm"]);
        assert_eq!(cal_args(&a, 2), Ok((Marker::Green, (COLS, ROWS))));
        let a = args(&["cal", "x.ppm", "80", "24"]);
        assert_eq!(cal_args(&a, 2), Ok((Marker::Green, (80, 24))));
        let a = args(&["cal", "x.ppm", "9", "8", "7"]);
        assert_eq!(
            cal_args(&a, 2),
            Ok((Marker::Exact([9, 8, 7]), (COLS, ROWS)))
        );
        let a = args(&["cal", "x.ppm", "9", "8", "7", "80", "24"]);
        assert_eq!(cal_args(&a, 2), Ok((Marker::Exact([9, 8, 7]), (80, 24))));
        assert!(cal_args(&args(&["cal", "x.ppm", "9", "8", "256"]), 2).is_err());
        assert!(cal_args(&args(&["cal", "x.ppm", "9"]), 2).is_err());
    }

    #[test]
    fn one_pixel_makes_a_cell_ink() {
        // A 4x2 grid of 2x2 cells at (1, 1): one pixel off in row 2, col 3.
        let shot = Ppm::parse(&ppm(10, 6, BLACK, &[(6, 4, [1, 0, 0])])).unwrap();
        let grid = Grid {
            x0: 1,
            y0: 1,
            cw: 2,
            ch: 2,
            cols: 4,
            rows: 2,
        };
        assert_eq!(shot.mask(grid), Ok("....\n..#.\n".to_string()));
    }

    #[test]
    fn a_cell_of_one_colour_is_not_ink() {
        // Row 1, col 2 filled red, the background of a program's cell.
        let shot = Ppm::parse(&ppm(10, 6, BLACK, &cell(1, 1, 2, 2, 0, 1, [255, 0, 0]))).unwrap();
        let grid = Grid {
            x0: 1,
            y0: 1,
            cw: 2,
            ch: 2,
            cols: 4,
            rows: 2,
        };
        assert_eq!(shot.mask(grid), Ok("....\n....\n".to_string()));
    }

    #[test]
    fn a_grid_past_the_shot_is_refused() {
        let shot = Ppm::parse(&ppm(10, 6, BLACK, &[])).unwrap();
        let grid = Grid {
            x0: 3,
            y0: 1,
            cw: 2,
            ch: 2,
            cols: 4,
            rows: 2,
        };
        assert!(shot.mask(grid).is_err());
    }

    #[test]
    fn diff_counts_and_names_the_cells() {
        assert_eq!(diff("..#\n...\n", "..#\n...\n"), "0\n");
        assert_eq!(diff("..#\n...\n", "...\n#..\n"), "2\n1,3\n2,1\n");
        // A row one mask lacks differs in every cell the other has.
        assert_eq!(diff("..\n", "..\n.#\n"), "2\n2,1\n2,2\n");
    }

    #[test]
    fn a_short_ppm_is_refused() {
        let mut bytes = ppm(4, 2, BLACK, &[]);
        bytes.pop();
        assert!(Ppm::parse(&bytes).is_err());
        assert!(Ppm::parse(b"P3\n1 1\n255\n0 0 0\n").is_err());
    }
}
