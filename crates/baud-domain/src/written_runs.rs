//! **What was written into lent memory since it was last given**: the
//! cached copy a [`MarkedSlice`] lends records the element runs each write
//! touched in a [`WrittenRuns`], and an upload copies just those runs into the
//! device's memory -- a [`WcSlice`](crate::WcSlice) where the host memory is
//! not cached. Each build of a lent copy begins its runs again and carries
//! the serial it began from, so a copy whose last runs never reached the
//! device is owed whole.
//!
//! ```compile_fail,E0616
//! use baud_domain::{MarkedSlice, WrittenRuns};
//! let mut cells = [0_u8; 4];
//! let mut runs = WrittenRuns::new();
//! let lent = MarkedSlice::new(&mut cells, &mut runs);
//! lent.slice[0] = 1;
//! ```
//!
//! ```
//! use baud_domain::{MarkedSlice, RunsOwed, WriteOnly, WrittenRuns};
//! let mut cells = [0_u8; 4];
//! let mut runs = WrittenRuns::new();
//! runs.begin();
//! let given = Some(runs.base());
//! MarkedSlice::new(&mut cells, &mut runs).set(2, 1);
//! assert_eq!(runs.owes(given), RunsOwed::Runs(&[2..3]));
//! ```

use crate::write_combined::WriteOnly;
use core::ops::Range;

/// **Which build a lent copy's runs were begun at**: the serial a build's
/// runs carry, and what the device was last given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WrittenSerial(u64);

/// **What an upload owes**: the runs written since the copy it was given,
/// or the whole copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunsOwed<'a> {
    /// Just these element runs.
    Runs(&'a [Range<u32>]),
    /// Every element.
    Whole,
}

/// Whether the runs still name every write, or spilled to the whole.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kept {
    Runs,
    Whole,
}

/// **The element runs written into one lent copy since its build began**,
/// at most [`WrittenRuns::CAP`] of them; past that, or for a run past `u32`,
/// the copy is owed whole and the spill counted.
#[derive(Debug)]
pub struct WrittenRuns {
    runs: [Range<u32>; WrittenRuns::CAP],
    len: usize,
    kept: Kept,
    base: WrittenSerial,
    serial: WrittenSerial,
    spills: u64,
}

impl Default for WrittenRuns {
    fn default() -> WrittenRuns {
        WrittenRuns::new()
    }
}

impl WrittenRuns {
    /// The runs a build keeps before it is owed whole.
    pub const CAP: usize = 256;

    /// No build begun: owed whole until one is.
    pub fn new() -> WrittenRuns {
        WrittenRuns {
            runs: [const { 0..0 }; Self::CAP],
            len: 0,
            kept: Kept::Whole,
            base: WrittenSerial(0),
            serial: WrittenSerial(0),
            spills: 0,
        }
    }

    /// **A new build begun**: its runs start empty, and it is based on the
    /// build before it.
    pub fn begin(&mut self) {
        self.base = self.serial;
        self.serial = WrittenSerial(self.serial.0.wrapping_add(1));
        self.len = 0;
        self.kept = Kept::Runs;
    }

    /// **`r` written**, joined to the last run where it meets it.
    pub fn mark(&mut self, r: Range<u32>) {
        if self.kept == Kept::Whole || r.is_empty() {
            return;
        }
        if let Some(last) = self.len.checked_sub(1).and_then(|i| self.runs.get_mut(i)) {
            if r.start <= last.end && last.start <= r.end {
                last.start = last.start.min(r.start);
                last.end = last.end.max(r.end);
                return;
            }
        }
        match self.runs.get_mut(self.len) {
            Some(next) => {
                *next = r;
                self.len += 1;
            }
            None => self.mark_all(),
        }
    }

    /// **Every element written**: the build is owed whole.
    pub fn mark_all(&mut self) {
        if self.kept == Kept::Runs {
            self.spills = self.spills.wrapping_add(1);
        }
        self.kept = Kept::Whole;
        self.len = 0;
    }

    /// **What an upload owes a device last given `given`**: nothing, when it
    /// was given this build; the runs, when it was given the build this one
    /// is based on; else the whole copy.
    pub fn owes(&self, given: Option<WrittenSerial>) -> RunsOwed<'_> {
        if given == Some(self.serial) {
            return RunsOwed::Runs(&[]);
        }
        match (self.kept, given == Some(self.base)) {
            (Kept::Runs, true) => RunsOwed::Runs(&self.runs[..self.len]),
            _ => RunsOwed::Whole,
        }
    }

    /// The build these runs are.
    pub fn serial(&self) -> WrittenSerial {
        self.serial
    }

    /// The build they are based on.
    pub fn base(&self) -> WrittenSerial {
        self.base
    }

    /// Builds that spilled to the whole copy.
    pub fn spills(&self) -> u64 {
        self.spills
    }
}

/// **A lent copy that marks every write**: the cached memory a build writes
/// and reads, and the runs its writes touched, from `at` in the copy.
#[derive(Debug)]
pub struct MarkedSlice<'a, T> {
    slice: &'a mut [T],
    runs: &'a mut WrittenRuns,
    at: usize,
}

impl<'a, T> MarkedSlice<'a, T> {
    /// `slice`, its writes marked in `runs`.
    pub fn new(slice: &'a mut [T], runs: &'a mut WrittenRuns) -> MarkedSlice<'a, T> {
        MarkedSlice { slice, runs, at: 0 }
    }

    /// `r`, from where this view starts in its copy, marked.
    fn mark(&mut self, r: Range<usize>) {
        let (Some(start), Some(end)) = (
            self.at
                .checked_add(r.start)
                .and_then(|s| u32::try_from(s).ok()),
            self.at
                .checked_add(r.end)
                .and_then(|e| u32::try_from(e).ok()),
        ) else {
            self.runs.mark_all();
            return;
        };
        self.runs.mark(start..end);
    }
}

impl<T> AsRef<[T]> for MarkedSlice<'_, T> {
    fn as_ref(&self) -> &[T] {
        self.slice
    }
}

impl<T> WriteOnly<T> for MarkedSlice<'_, T> {
    type Part<'b>
        = MarkedSlice<'b, T>
    where
        Self: 'b;

    #[inline]
    fn len(&self) -> usize {
        self.slice.len()
    }

    #[inline]
    fn set(&mut self, i: usize, v: T) {
        self.slice[i] = v;
        self.mark(i..i + 1);
    }

    #[inline]
    fn slice(&mut self, r: Range<usize>) -> MarkedSlice<'_, T> {
        let at = self.at + r.start;
        MarkedSlice {
            slice: &mut self.slice[r],
            runs: self.runs,
            at,
        }
    }

    #[inline]
    fn copy_from(&mut self, src: &[T])
    where
        T: Copy,
    {
        self.slice.copy_from_slice(src);
        self.mark(0..src.len());
    }

    #[inline]
    fn fill(&mut self, v: T)
    where
        T: Copy,
    {
        self.slice.fill(v);
        self.mark(0..self.slice.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **Writes join into runs, and the runs are owed only to the build
    /// they are based on**: two touching writes are one run, a gap starts
    /// another, a device given another build is owed whole, and a build
    /// with no begin is owed whole.
    #[test]
    fn a_build_owes_its_runs_only_from_its_base() {
        let mut runs = WrittenRuns::new();
        assert_eq!(runs.owes(None), RunsOwed::Whole, "no build begun");
        runs.begin();
        let base = runs.base();
        let mut cells = [0_u8; 16];
        {
            let mut lent = MarkedSlice::new(&mut cells, &mut runs);
            lent.slice(2..4).copy_from(&[1, 1]);
            lent.set(4, 1);
            lent.slice(8..10).fill(2);
        }
        assert_eq!(runs.owes(Some(base)), RunsOwed::Runs(&[2..5, 8..10]));
        assert_eq!(
            runs.owes(Some(runs.serial())),
            RunsOwed::Runs(&[]),
            "given this build"
        );
        assert_eq!(runs.owes(None), RunsOwed::Whole, "never given");
        assert_eq!(cells[4], 1, "the write reached the copy");
    }

    /// **Past the run cap the build is owed whole, and the spill counted.**
    #[test]
    fn too_many_runs_spill_to_the_whole() {
        let mut runs = WrittenRuns::new();
        runs.begin();
        let base = runs.base();
        let mut cells = [0_u8; 2 * (WrittenRuns::CAP + 1)];
        let mut lent = MarkedSlice::new(&mut cells, &mut runs);
        for i in 0..=WrittenRuns::CAP {
            lent.set(2 * i, 1);
        }
        assert_eq!(runs.owes(Some(base)), RunsOwed::Whole);
        assert_eq!(runs.spills(), 1);
    }
}
