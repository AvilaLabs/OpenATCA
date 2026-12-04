//! The may-be-two setting of the session: the suspected-split table of the nets and the target
//! that is not drawn (row w1-10). Shell (B1).
//!
//! With the setting on, each cycle after fusion the session builds the table from the tracker's
//! may-be-two groups, the group id being the presented track's key, and gives it to conflict alert
//! and the terrain warning before their cycles. A track whose row carries `O_SHOWN_UNDER` is not
//! drawn as its own target; the presenter of a group carries `O_CODE_CONFLICT`, which the scope
//! already draws as the tag `2AC?` (OA-DSP-131). A shown-under track is still given to both nets,
//! so it is checked against every aircraft outside its group.
//!
//! Off by default. With the setting off this module reads nothing, sets no table and hides no
//! row: the nets keep their empty table and every frame is what it was without it. The session
//! has no radar fusion of its own yet (the automation mode `Fusion` is refused, see `runtime`),
//! so the caller that owns a fusion hands the table over with [`MaybeTwo::feed`].

use oa_track::fusion::{fusion_maybe_pairs, Fusion};
use oa_track::O_SHOWN_UNDER;

/// What the setting did, counted per frame and over the session; never silent.
// A7.2: cold struct, size guard waived (one per session)
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MaybeTwoCounts {
    /// Groups in the table given to the nets for the last frame.
    pub groups: u64,
    /// Rows of the last frame not drawn as their own target.
    pub shown_under_rows: u64,
    /// Rows the nets refused from the table of the last frame (table full, key repeated).
    pub refused_rows: u64,
    /// Groups given over every frame so far.
    pub groups_total: u64,
    /// Rows not drawn over every frame so far.
    pub shown_under_total: u64,
}

/// The setting and its table. Plain data.
// A7.2: cold struct, size guard waived (one per session)
#[derive(Debug, Default)]
pub struct MaybeTwo {
    on: bool,
    pairs: Vec<(u32, u32)>,
    groups: u64,
    counts: MaybeTwoCounts,
}

impl MaybeTwo {
    /// Off, with no table.
    pub const fn new() -> Self {
        Self {
            on: false,
            pairs: Vec::new(),
            groups: 0,
            counts: MaybeTwoCounts {
                groups: 0,
                shown_under_rows: 0,
                refused_rows: 0,
                groups_total: 0,
                shown_under_total: 0,
            },
        }
    }

    /// The setting and the totals of a session this one was copied from; the table is not copied,
    /// the next `feed` makes it.
    pub fn restored(&self) -> Self {
        Self {
            on: self.on,
            pairs: Vec::new(),
            groups: 0,
            counts: self.counts,
        }
    }

    /// Turns the setting on or off. Turning it off drops the table, so the next cycle after it
    /// gives the nets an empty one again.
    pub fn set_on(&mut self, on: bool) {
        self.on = on;
        if !on {
            self.pairs.clear();
            self.groups = 0;
        }
    }

    /// Whether the setting is on.
    pub const fn is_on(&self) -> bool {
        self.on
    }

    /// Builds the table for the coming cycle from the fusion's groups over the live `keys`.
    /// Nothing happens with the setting off.
    pub fn feed(&mut self, f: &Fusion, keys: &[u32]) {
        if self.on {
            self.groups = fusion_maybe_pairs(f, keys, &mut self.pairs);
        }
    }

    /// The table for the coming cycle: `(key, presented key)` rows, empty when off.
    pub fn pairs(&self) -> &[(u32, u32)] {
        if self.on {
            &self.pairs
        } else {
            &[]
        }
    }

    /// Hands the table to conflict alert and, when the session has one, the terrain warning, and
    /// counts the groups. With the setting off it touches neither net. With it on, an empty table
    /// replaces the last one, so a group that ended stops suppressing.
    pub(crate) fn apply(
        &mut self,
        ca: &mut oa_ca::CaState,
        msaw: Option<&mut crate::msaw_bridge::RegionalMsaw>,
    ) {
        if !self.on {
            return;
        }
        let mut refused = oa_ca::ca_set_groups(ca, &self.pairs);
        if let Some(service) = msaw {
            let msaw_refused = crate::msaw_bridge::regional_msaw_set_groups(service, &self.pairs);
            if msaw_refused > refused {
                refused = msaw_refused;
            }
        }
        self.counts.groups = self.groups;
        self.counts.refused_rows = refused;
        self.counts.groups_total = self.counts.groups_total.saturating_add(self.groups);
    }

    /// Whether a row with the tracker's `flags` is left off the scope as its own target.
    pub const fn hides(&self, flags: u16) -> bool {
        self.on && flags & O_SHOWN_UNDER != 0
    }

    /// Notes the rows of a finished frame that were not drawn.
    pub fn note_hidden(&mut self, rows: u64) {
        self.counts.shown_under_rows = rows;
        self.counts.shown_under_total = self.counts.shown_under_total.saturating_add(rows);
    }

    /// The counts so far.
    pub const fn counts(&self) -> MaybeTwoCounts {
        self.counts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_gives_no_rows_hides_nothing_and_counts_nothing() {
        let m = MaybeTwo::new();
        assert!(!m.is_on());
        assert!(m.pairs().is_empty());
        assert!(!m.hides(O_SHOWN_UNDER));
        assert_eq!(m.counts(), MaybeTwoCounts::default());
    }

    #[test]
    fn on_hides_exactly_the_shown_under_rows() {
        let mut m = MaybeTwo::new();
        m.set_on(true);
        assert!(m.hides(O_SHOWN_UNDER));
        assert!(m.hides(O_SHOWN_UNDER | oa_track::O_COAST));
        assert!(!m.hides(oa_track::O_CODE_CONFLICT));
        assert!(!m.hides(0));
    }

    #[test]
    fn restored_keeps_the_setting_and_the_totals_but_not_the_table() {
        let mut m = MaybeTwo::new();
        m.set_on(true);
        m.pairs.push((5, 4));
        m.note_hidden(3);
        let r = m.restored();
        assert!(r.is_on());
        assert!(r.pairs.is_empty());
        assert_eq!(r.counts().shown_under_total, 3);
    }
}
