//! The bounded list of findings: the smallest findings in the documented order, a count of the rest.

use crate::{Finding, Report, Verdict};

/// A sorted window onto the caller's list. A finding that sorts past the end of the list is
/// counted and not stored; a finding that sorts inside it pushes the last stored one out, which
/// is then counted instead. What is stored is therefore the first findings of the whole set in
/// the documented order, whatever order they were found in.
// A7.2: cold struct, size guard waived
pub(crate) struct Sink<'a> {
    out: &'a mut [Finding],
    stored: usize,
    blocking: usize,
    near_misses: usize,
    /// How much work reached the exact tests; only the tests read it.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) tested: Tested,
}

/// The counts of the pairs and vertices that reached an exact test, after any prefilter: edge
/// pairs for crossings, edge and vertex pairs for splitting, vertex and edge pairs for near
/// misses.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub(crate) struct Tested {
    pub(crate) crossings: usize,
    pub(crate) splits: usize,
    pub(crate) near: usize,
}

impl<'a> Sink<'a> {
    pub(crate) fn new(out: &'a mut [Finding]) -> Sink<'a> {
        Sink {
            out,
            stored: 0,
            blocking: 0,
            near_misses: 0,
            tested: Tested {
                crossings: 0,
                splits: 0,
                near: 0,
            },
        }
    }

    /// The length of the caller's list.
    pub(crate) fn room(&self) -> usize {
        self.out.len()
    }

    pub(crate) fn push(&mut self, finding: Finding) {
        if finding.is_near_miss() {
            self.near_misses += 1;
        } else {
            self.blocking += 1;
        }
        let stored = self.out.get(..self.stored).unwrap_or(&[]);
        let pos = stored.partition_point(|f| *f <= finding);
        if pos >= self.out.len() {
            return;
        }
        let end = (self.stored + 1).min(self.out.len());
        self.out.copy_within(pos..end - 1, pos + 1);
        if let Some(slot) = self.out.get_mut(pos) {
            *slot = finding;
        }
        self.stored = end;
    }

    pub(crate) fn report(&self, tiling_checked: bool) -> Report {
        let verdict = if self.blocking == 0 {
            Verdict::Pass
        } else {
            Verdict::Fail
        };
        Report {
            verdict,
            stored: self.stored,
            overflow: self.blocking + self.near_misses - self.stored,
            blocking: self.blocking,
            near_misses: self.near_misses,
            tiling_checked,
        }
    }
}
