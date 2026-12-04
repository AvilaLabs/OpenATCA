//! The table of suspected splits a net is given each cycle: which tracks are shown as one target.
//! Core (pure).
//!
//! When radars cannot tell one aircraft from two, the tracker keeps both tracks behind one
//! presented target. The nets take that as a small table of `(key, group id)` pairs, handed over
//! by the caller before each cycle and empty by default. Two tracks in the same group are one
//! suspected aircraft: conflict alert does not evaluate the pair, and the low-altitude warning
//! raises one warning for the group. A pair is never suppressed by retuning an alert parameter,
//! only by this table, and a track outside the group is evaluated against every track in it.
//!
//! The table is a fixed array of [`GROUPS_MAX`] rows (C1, C2: the longest table a sector of
//! suspected splits can need is a few dozen rows, two per split; 256 rows is 2 KiB). Rows past
//! the capacity and rows repeating a key are refused and counted, never silently kept.

/// Most rows of the table: one per track in a group.
pub const GROUPS_MAX: usize = 256;

/// What the last [`GroupTable::set`] did and what the nets have done with the table since.
// A7.2: cold struct, size guard waived
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GroupCounts {
    /// Rows refused by the last `set` because the table was full.
    pub refused_full: u64,
    /// Rows refused by the last `set` because their key was already in the table.
    pub refused_duplicate: u64,
    /// Groups of one row in the table the last `set` kept (they suppress nothing).
    pub singletons: u64,
    /// Rows whose key was not among the tracks of the last cycle (they suppress nothing).
    pub absent_keys: u64,
    /// Pairs the last cycle did not evaluate because both tracks were in one group.
    pub pairs_skipped: u64,
    /// Violating tracks the last cycle folded into the alert of their group (the low-altitude
    /// warning): those that found it already raised or kept this cycle by another track.
    pub tracks_folded: u64,
    /// Rows refused over every `set` so far (full and duplicate).
    pub refused_total: u64,
    /// Pairs not evaluated over every cycle so far.
    pub pairs_skipped_total: u64,
    /// Tracks folded over every cycle so far.
    pub tracks_folded_total: u64,
}

/// The table, sorted by key.
// A7.2: cold struct (one per net), size guard waived
#[derive(Debug, Clone, Copy)]
pub struct GroupTable {
    rows: [(u32, u32); GROUPS_MAX],
    len: usize,
    counts: GroupCounts,
}

impl GroupTable {
    /// An empty table: no pair is ever in one group.
    pub const fn new() -> Self {
        Self {
            rows: [(0, 0); GROUPS_MAX],
            len: 0,
            counts: GroupCounts {
                refused_full: 0,
                refused_duplicate: 0,
                singletons: 0,
                absent_keys: 0,
                pairs_skipped: 0,
                tracks_folded: 0,
                refused_total: 0,
                pairs_skipped_total: 0,
                tracks_folded_total: 0,
            },
        }
    }

    /// Replaces the table with `pairs` of `(key, group id)`. A row past [`GROUPS_MAX`] is refused
    /// (the first rows are kept, in the order given); of rows with one key the one with the least
    /// group id is kept and the others are refused, so a track is in one group at most. Returns
    /// the number of rows refused. Never allocates.
    pub fn set(&mut self, pairs: &[(u32, u32)]) -> u64 {
        let mut full = 0u64;
        let mut dup = 0u64;
        let mut n = 0usize;
        for p in pairs {
            match self.rows.get_mut(n) {
                Some(slot) => {
                    *slot = *p;
                    n += 1;
                }
                None => full = full.saturating_add(1),
            }
        }
        if let Some(kept) = self.rows.get_mut(..n) {
            kept.sort_unstable();
        }
        // Keep the first row of each key (the least group id, the rows being sorted whole).
        let mut w = 0usize;
        for r in 0..n {
            let Some(row) = self.rows.get(r).copied() else {
                break;
            };
            let same_key = w > 0 && self.rows.get(w - 1).is_some_and(|k| k.0 == row.0);
            if same_key {
                dup = dup.saturating_add(1);
            } else {
                if let Some(slot) = self.rows.get_mut(w) {
                    *slot = row;
                }
                w += 1;
            }
        }
        self.len = w;
        let mut singletons = 0u64;
        for r in 0..w {
            let Some(g) = self.rows.get(r).map(|x| x.1) else {
                break;
            };
            let members = self
                .rows
                .get(..w)
                .map_or(0, |all| all.iter().filter(|x| x.1 == g).count());
            if members == 1 {
                singletons += 1;
            }
        }
        self.counts.refused_full = full;
        self.counts.refused_duplicate = dup;
        self.counts.singletons = singletons;
        let refused = full.saturating_add(dup);
        self.counts.refused_total = self.counts.refused_total.saturating_add(refused);
        refused
    }

    /// The group of a key, if it is in the table.
    pub fn group_of(&self, key: u32) -> Option<u32> {
        let kept = self.rows.get(..self.len)?;
        kept.binary_search_by_key(&key, |r| r.0)
            .ok()
            .and_then(|i| kept.get(i))
            .map(|r| r.1)
    }

    /// True if the table has no row.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Rows in the table.
    pub fn len(&self) -> usize {
        self.len
    }

    /// True when both keys are in the table with the same group id.
    pub fn same_group(&self, a: u32, b: u32) -> bool {
        if self.len == 0 {
            return false;
        }
        match (self.group_of(a), self.group_of(b)) {
            (Some(x), Some(y)) => x == y,
            _ => false,
        }
    }

    /// Starts a cycle's counts: the rows whose key is not among `present` (sorted, unique keys)
    /// are counted, and the pairs skipped are reset.
    pub fn begin_cycle(&mut self, present: impl Fn(u32) -> bool) {
        let mut absent = 0u64;
        if let Some(kept) = self.rows.get(..self.len) {
            for r in kept {
                if !present(r.0) {
                    absent += 1;
                }
            }
        }
        self.counts.absent_keys = absent;
        self.counts.pairs_skipped = 0;
        self.counts.tracks_folded = 0;
    }

    /// Counts one violating track folded into its group's alert.
    pub fn count_fold(&mut self) {
        self.counts.tracks_folded = self.counts.tracks_folded.saturating_add(1);
        self.counts.tracks_folded_total = self.counts.tracks_folded_total.saturating_add(1);
    }

    /// Counts one pair left out because both tracks are in one group.
    pub fn count_skip(&mut self) {
        self.counts.pairs_skipped = self.counts.pairs_skipped.saturating_add(1);
        self.counts.pairs_skipped_total = self.counts.pairs_skipped_total.saturating_add(1);
    }

    /// The counts.
    pub fn counts(&self) -> GroupCounts {
        self.counts
    }
}

impl Default for GroupTable {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing, clippy::unwrap_used)]
    use super::*;

    #[test]
    fn empty_table_has_no_group() {
        let t = GroupTable::new();
        assert!(t.is_empty());
        assert_eq!(t.group_of(1), None);
        assert!(!t.same_group(1, 1));
    }

    #[test]
    fn same_group_needs_both_keys_and_one_id() {
        let mut t = GroupTable::new();
        assert_eq!(t.set(&[(5, 9), (3, 9), (7, 2), (8, 2)]), 0);
        assert!(t.same_group(3, 5));
        assert!(t.same_group(7, 8));
        assert!(!t.same_group(3, 7));
        assert!(!t.same_group(3, 4));
        assert!(!t.same_group(4, 4));
        assert_eq!(t.group_of(5), Some(9));
    }

    #[test]
    fn duplicate_key_keeps_least_group_and_counts() {
        let mut t = GroupTable::new();
        assert_eq!(t.set(&[(5, 9), (5, 3), (6, 3)]), 1);
        assert_eq!(t.group_of(5), Some(3));
        assert_eq!(t.counts().refused_duplicate, 1);
        assert_eq!(t.len(), 2);
    }

    #[test]
    fn exactly_the_cap_is_kept_and_one_more_is_refused() {
        let rows: alloc_free::Rows = alloc_free::rows(GROUPS_MAX + 1);
        let mut t = GroupTable::new();
        assert_eq!(t.set(&rows.0[..GROUPS_MAX]), 0);
        assert_eq!(t.len(), GROUPS_MAX);
        assert_eq!(t.set(&rows.0[..=GROUPS_MAX]), 1);
        assert_eq!(t.len(), GROUPS_MAX);
        assert_eq!(t.counts().refused_full, 1);
        assert_eq!(t.counts().refused_total, 1);
        // The refused row is the last given.
        assert_eq!(t.group_of(rows.0[GROUPS_MAX].0), None);
        assert_eq!(
            t.group_of(rows.0[GROUPS_MAX - 1].0),
            Some(rows.0[GROUPS_MAX - 1].1)
        );
    }

    #[test]
    fn singletons_are_counted_and_set_replaces() {
        let mut t = GroupTable::new();
        t.set(&[(1, 10), (2, 10), (3, 20)]);
        assert_eq!(t.counts().singletons, 1);
        t.set(&[]);
        assert!(t.is_empty());
        assert_eq!(t.counts().singletons, 0);
    }

    #[test]
    fn cycle_counts_absent_keys_and_skips() {
        let mut t = GroupTable::new();
        t.set(&[(1, 10), (2, 10), (3, 10)]);
        t.begin_cycle(|k| k != 3);
        assert_eq!(t.counts().absent_keys, 1);
        t.count_skip();
        t.count_skip();
        assert_eq!(t.counts().pairs_skipped, 2);
        t.begin_cycle(|_| true);
        assert_eq!(t.counts().pairs_skipped, 0);
        assert_eq!(t.counts().pairs_skipped_total, 2);
        assert_eq!(t.counts().absent_keys, 0);
    }

    mod alloc_free {
        use super::GROUPS_MAX;
        pub struct Rows(pub [(u32, u32); GROUPS_MAX + 1]);
        pub fn rows(n: usize) -> Rows {
            let mut r = [(0u32, 0u32); GROUPS_MAX + 1];
            for (i, s) in r.iter_mut().enumerate().take(n) {
                *s = (i as u32 + 1, (i as u32 / 2) + 1);
            }
            Rows(r)
        }
    }
}
